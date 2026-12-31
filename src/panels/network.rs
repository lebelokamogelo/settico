use iced::Task;
use iced::widget::{column, row, space};

use super::{Effect, Panel, Watch, watched};
use crate::icon::Icon;
use crate::sys::network::{self, AccessPoint, Auth, Connection, Join, Network, Security};
use crate::sys::{Change, Result, rfkill};
use crate::theme::Tone;
use crate::ui::busy::Key;
use crate::ui::{Dialog, Element, Kind, Ui};

#[derive(Default)]
pub struct State {
    network: Option<Result<Network>>,
    /// The network whose dialog is open. A copy, because weak networks come and
    /// go between scans and must not take a half typed password with them.
    selected: Option<AccessPoint>,
    /// Identifier and name of the profile about to be forgotten.
    forgetting: Option<(String, String)>,
    password: String,
    revealed: bool,
    identity: String,
    skip_certificate: bool,
    scanning: bool,
    /// The dialog closes once this change has worked. Until then it stays, so
    /// that a password can be corrected.
    waiting: Option<Key>,
    /// The network that is being joined for the first time.
    joining: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Loaded(Box<Result<Network>>),
    Wifi(bool),
    Airplane(bool),
    Scan,
    Scanned(Result<()>),
    Select(String),
    Password(String),
    Reveal,
    Identity(String),
    CheckCertificate(bool),
    Join(String, Security),
    Up(String),
    Down(String),
    AskForget(String, String),
    Forget(String),
    Autoconnect(String, bool),
}

impl State {
    fn network(&self) -> Option<&Network> {
        self.network.as_ref()?.as_ref().ok()
    }

    fn join(&mut self, ssid: String, security: Security) -> Effect<Message> {
        let Some(device) = self.network().and_then(Network::wifi_device) else {
            return Effect::none();
        };
        let device = device.name.clone();
        let password = self.password.clone();
        let auth = match security {
            Security::Psk => Auth::Psk(password),
            Security::Sae => Auth::Sae(password),
            Security::Enterprise => Auth::Enterprise {
                identity: self.identity.clone(),
                password,
                check_certificate: !self.skip_certificate,
            },
            Security::Open | Security::Legacy => Auth::Open,
        };
        Effect::run(crate::sys::Op::Join(Join { device, ssid, auth, hotspot: false }))
    }

    fn can_join(&self, security: Security) -> bool {
        match security {
            Security::Open => true,
            // The limits are part of the WPA standard.
            Security::Psk => (8..=63).contains(&self.password.len()),
            Security::Sae => !self.password.is_empty(),
            Security::Enterprise => !self.identity.is_empty() && !self.password.is_empty(),
            Security::Legacy => false,
        }
    }

    fn access_point<'a>(
        ui: Ui<'a>,
        ap: &'a AccessPoint,
        known: Option<&'a Connection>,
    ) -> Element<'a, Message> {
        let tone = if ap.active { Tone::Accent } else { Tone::Mute };
        let icon = match ap.signal {
            0..=34 => Icon::WifiLow,
            35..=64 => Icon::WifiMid,
            _ => Icon::Wifi,
        };
        let state = match (ap.active, known) {
            (true, _) => "Connected",
            (false, Some(_)) => "Saved",
            (false, None) => ap.security.label(),
        };
        let hint = if ap.five_ghz { format!("{state}, 5 GHz") } else { state.to_owned() };
        ui.link(icon, tone, ap.ssid.as_str(), hint, Message::Select(ap.ssid.clone()))
    }

    fn details<'a>(
        &'a self,
        ui: Ui<'a>,
        ap: &'a AccessPoint,
        known: Option<&'a Connection>,
    ) -> Dialog<'a, Message> {
        let dialog = Dialog::new(ap.ssid.as_str());
        if let Some(connection) = known {
            let uuid = connection.uuid.clone();
            let connect = if ap.active {
                ui.button("Disconnect", Kind::Secondary, Some(Message::Down(uuid.clone())))
            } else {
                ui.button("Connect", Kind::Primary, Some(Message::Up(uuid.clone())))
            };
            let ask = Message::AskForget(uuid.clone(), connection.name.clone());
            let forget = ui.button("Forget", Kind::Danger, Some(ask));
            let auto = row![
                ui.switch(
                    connection.autoconnect,
                    Some(move |on| Message::Autoconnect(uuid.clone(), on))
                ),
                ui.text("Connect automatically"),
            ]
            .spacing(10)
            .align_y(iced::Center);
            let state = if ap.active { "Connected" } else { "Saved" };
            return dialog.hint(state).body(auto).close("Close").action(forget).action(connect);
        }
        let join = || Message::Join(ap.ssid.clone(), ap.security);
        let button = ui.button("Connect", Kind::Primary, self.can_join(ap.security).then(join));
        let password = ui.secret(
            "Password",
            &self.password,
            self.revealed,
            Message::Password,
            self.can_join(ap.security).then(join),
            Message::Reveal,
        );
        match ap.security {
            Security::Open => dialog
                .hint("Anyone nearby can read unencrypted traffic on this network.")
                .action(button),
            Security::Psk | Security::Sae => {
                dialog.hint(ap.security.label()).body(password).action(button)
            }
            Security::Enterprise => dialog.hint(ap.security.label()).action(button).body(
                column![
                    ui.field("User name", &self.identity, Message::Identity),
                    password,
                    row![
                        ui.switch(!self.skip_certificate, Some(Message::CheckCertificate)),
                        ui.text("Check the server's certificate"),
                    ]
                    .spacing(10)
                    .align_y(iced::Center),
                    ui.small(
                        "Without the check, a fake access point can collect your password. \
                     Turn it off only if your organisation says so."
                    ),
                ]
                .spacing(10),
            ),
            Security::Legacy => dialog.hint(
                "This network uses WEP, which can be broken in minutes. \
                 Connect with nmcli if you must.",
            ),
        }
    }

    fn wireless<'a>(&'a self, ui: Ui<'a>, network: &'a Network) -> Element<'a, Message> {
        if !network.wifi_present {
            return ui.empty(
                Icon::Wifi,
                "No wireless adapter",
                "Plug one in, or check that its firmware is installed under Drivers.",
                None,
            );
        }
        let mut rows = vec![ui.toggle("Wi-Fi", "", network.wifi_enabled, Some(Message::Wifi))];
        if network.wifi_enabled {
            rows.extend(
                network
                    .access_points
                    .iter()
                    .map(|ap| Self::access_point(ui, ap, network.known(&ap.ssid))),
            );
        }
        if self.scanning && network.wifi_enabled {
            rows.push(ui.cell(ui.waiting("Looking for networks")));
        }
        ui.group("", rows)
    }

    fn details_card<'a>(&'a self, ui: Ui<'a>, network: &'a Network) -> Element<'a, Message> {
        let mut rows = Vec::new();
        if let Some(address) = &network.address {
            rows.push(ui.value("Address", address.ip.as_str()));
            rows.push(ui.value("Gateway", address.gateway.as_str()));
            rows.push(ui.value("DNS", address.dns.join(", ")));
            rows.push(ui.value("Hardware address", address.hardware.as_str()));
        }
        if let Some(wired) = network.wired_device() {
            let state = match wired.state.as_str() {
                "connected" => wired.connection.as_str(),
                "unavailable" => "No cable",
                state => state,
            };
            rows.push(ui.value("Ethernet", state));
        }
        ui.group("This connection", rows)
    }

    fn saved<'a>(&'a self, ui: Ui<'a>, network: &'a Network) -> Element<'a, Message> {
        let rows: Vec<_> = network
            .connections
            .iter()
            .filter(|c| c.is_wifi() && c.name != network::HOTSPOT)
            .filter(|c| !network.access_points.iter().any(|ap| ap.ssid == c.name))
            .map(|c| {
                let forget = Message::AskForget(c.uuid.clone(), c.name.clone());
                ui.row(
                    c.name.as_str(),
                    "Out of range",
                    ui.button("Forget", Kind::Danger, Some(forget)),
                )
            })
            .collect();
        if rows.is_empty() { space().into() } else { ui.group("Saved networks", rows) }
    }
}

impl Panel for State {
    type Message = Message;

    fn load(&self) -> Task<Message> {
        Task::perform(network::load(), |n| Message::Loaded(Box::new(n)))
    }

    fn update(&mut self, message: Message) -> Effect<Message> {
        let key = Key::of(&message);
        match message {
            Message::Loaded(network) => {
                self.network = Some(*network);
                Effect::none()
            }
            Message::Wifi(on) => {
                Effect::change(Change::new(network::set_wifi(on)).undo(network::set_wifi(!on)))
            }
            Message::Airplane(on) => match self.network() {
                Some(network) => Effect::change(rfkill::set_airplane(&network.radios, on)),
                None => Effect::none(),
            },
            Message::Scan => {
                self.scanning = true;
                Effect::task(watched(network::rescan(), Message::Scanned))
            }
            Message::Scanned(result) => {
                self.scanning = false;
                Effect::outcome(result).and(self.load())
            }
            Message::Select(ssid) => {
                self.password.clear();
                self.revealed = false;
                // Trusting one network must not carry over to the next.
                self.skip_certificate = false;
                self.selected = self.network().and_then(|network| {
                    network.access_points.iter().find(|ap| ap.ssid == ssid).cloned()
                });
                Effect::none()
            }
            Message::Password(password) => {
                self.password = password;
                Effect::none()
            }
            Message::Reveal => {
                self.revealed = !self.revealed;
                Effect::none()
            }
            Message::Identity(identity) => {
                self.identity = identity;
                Effect::none()
            }
            Message::CheckCertificate(on) => {
                self.skip_certificate = !on;
                Effect::none()
            }
            Message::Join(ssid, security) => {
                self.waiting = key;
                self.joining = Some(ssid.clone());
                self.join(ssid, security)
            }
            Message::Up(uuid) => {
                self.waiting = key;
                Effect::run(network::up(&uuid))
            }
            Message::Down(uuid) => {
                self.waiting = key;
                Effect::change(Change::new(network::down(&uuid)).undo(network::up(&uuid)))
            }
            Message::AskForget(uuid, name) => {
                self.forgetting = Some((uuid, name));
                Effect::none()
            }
            Message::Forget(uuid) => {
                self.forgetting = None;
                self.selected = None;
                Effect::run(network::forget(&uuid))
            }
            Message::Autoconnect(uuid, on) => Effect::change(
                Change::new(network::set_autoconnect(&uuid, on))
                    .undo(network::set_autoconnect(&uuid, !on)),
            ),
        }
    }

    fn view<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let network = match &self.network {
            None => return ui.panel("Network", "", None, vec![ui.loading()]),
            Some(Err(error)) => {
                return ui.panel("Network", "", None, vec![ui.failure(error.to_string())]);
            }
            Some(Ok(network)) => network,
        };
        let scan = if self.scanning {
            ui.working("Scanning", Kind::Secondary)
        } else {
            let ready = network.wifi_enabled.then_some(Message::Scan);
            ui.button("Scan", Kind::Secondary, ready)
        };
        let airplane = ui.group(
            "",
            vec![ui.toggle(
                "Airplane mode",
                "Turns off Wi-Fi, Bluetooth and mobile data",
                rfkill::airplane(&network.radios),
                (!network.radios.is_empty()).then_some(Message::Airplane),
            )],
        );
        ui.panel(
            "Network",
            self.summary(),
            Some(scan),
            vec![ui.split(
                3,
                self.wireless(ui, network),
                2,
                ui.stack(vec![self.details_card(ui, network), airplane, self.saved(ui, network)]),
            )],
        )
    }

    fn dialog<'a>(&'a self, ui: Ui<'a>) -> Option<Dialog<'a, Message>> {
        if let Some((uuid, name)) = &self.forgetting {
            return Some(Dialog::confirm(
                ui,
                format!("Forget {name}?"),
                "Its password is deleted. You need it again to connect.",
                "Forget",
                Message::Forget(uuid.clone()),
            ));
        }
        let network = self.network()?;
        let selected = self.selected.as_ref()?;
        let current = network.access_points.iter().find(|ap| ap.ssid == selected.ssid);
        // Its profile exists from the start, but is not saved for good yet.
        let joining = self.joining.as_ref() == Some(&selected.ssid);
        let known = network.known(&selected.ssid).filter(|_| !joining);
        Some(self.details(ui, current.unwrap_or(selected), known))
    }

    fn dismiss(&mut self) -> Effect<Message> {
        if self.forgetting.take().is_none() {
            self.selected = None;
            self.password.clear();
        }
        Effect::none()
    }

    fn applied(&mut self, change: &Key, done: bool) {
        if self.waiting.as_ref() != Some(change) {
            return;
        }
        self.waiting = None;
        let joined = self.joining.take();
        if done {
            self.selected = None;
            self.password.clear();
        } else if let (Some(ssid), Some(Ok(network))) = (joined, &mut self.network) {
            // The profile has been removed again. Without this, the dialog would
            // take the network for a saved one until the panel is read.
            network.connections.retain(|known| !known.is_wifi() || known.name != ssid);
        }
    }

    fn summary(&self) -> String {
        let Some(network) = self.network() else { return String::new() };
        let wired = network.wired_device().filter(|device| device.state == "connected");
        match (wired, network.active_wifi()) {
            (Some(_), _) => "Wired".to_owned(),
            (None, Some(ap)) => ap.ssid.clone(),
            (None, None) if network.wifi_enabled => "Not connected".to_owned(),
            (None, None) => "Wi-Fi off".to_owned(),
        }
    }

    fn watch(&self) -> Watch {
        Watch::Command(&["nmcli", "monitor"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(ssids: &[&str]) -> Message {
        let point = |ssid: &&str| AccessPoint {
            ssid: (*ssid).to_owned(),
            signal: 50,
            security: Security::Enterprise,
            active: false,
            five_ghz: false,
        };
        let access_points = ssids.iter().map(point).collect();
        Message::Loaded(Box::new(Ok(Network { access_points, ..Network::default() })))
    }

    #[test]
    fn a_network_that_drops_out_keeps_its_password_field() {
        let mut state = State::default();
        let _ = state.update(loaded(&["a", "b"]));
        let _ = state.update(Message::Select("a".into()));
        let _ = state.update(Message::Password("half".into()));
        let _ = state.update(loaded(&["b"]));
        assert!(state.selected.is_some());
        assert_eq!(state.password, "half");
        let _ = state.dismiss();
        assert!(state.password.is_empty(), "the password must not linger");
    }

    #[test]
    fn a_wrong_password_can_be_corrected() {
        let mut state = State::default();
        let _ = state.update(loaded(&["a"]));
        let _ = state.update(Message::Select("a".into()));
        let _ = state.update(Message::Password("wrong".into()));
        let join = Message::Join("a".into(), Security::Psk);
        let key = Key::of(&join).unwrap();
        let _ = state.update(join.clone());
        // Something else in the same dialog is no answer to this.
        state.applied(&Key::of(&Message::Autoconnect("a".into(), true)).unwrap(), true);
        assert!(state.joining.is_some());
        state.applied(&key, false);
        assert!(state.selected.is_some() && state.joining.is_none());
        assert_eq!(state.password, "wrong");
        let _ = state.update(join);
        state.applied(&key, true);
        assert!(state.selected.is_none());
        assert!(state.password.is_empty(), "the password must not linger");
    }

    #[test]
    fn a_scan_that_fails_says_so() {
        let mut state = State::default();
        let _ = state.update(Message::Scan);
        let effect = state.update(Message::Scanned(Err(crate::sys::Error::new("No radio"))));
        assert!(!state.scanning);
        assert!(matches!(effect.request, Some(crate::panels::Request::Report(_))));
    }

    #[test]
    fn skipping_the_certificate_does_not_carry_over() {
        let mut state = State::default();
        let _ = state.update(loaded(&["a", "b"]));
        let _ = state.update(Message::Select("a".into()));
        let _ = state.update(Message::CheckCertificate(false));
        let _ = state.update(Message::Select("b".into()));
        assert!(!state.skip_certificate);
    }
}
