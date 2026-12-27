use std::collections::HashMap;
use std::path::Path;

use iced::Task;
use iced::widget::column;

use super::{Effect, Panel, Request, Watch};
use crate::icon::Icon;
use crate::sys::network::{self, Connection, Network};
use crate::sys::vpn::{self, Import, Login};
use crate::sys::{Change, Op, Result, files};
use crate::theme::Tone;
use crate::ui::files::{PickMessage, Picker};
use crate::ui::{Dialog, Element, Kind, Ui};

#[derive(Default)]
pub struct State {
    network: Option<Result<Network>>,
    logins: HashMap<String, Login>,
    /// The profile whose password is being entered.
    asking: Option<String>,
    username: String,
    password: String,
    revealed: bool,
    /// Chooses a file to import.
    picker: Option<Picker>,
    /// An import is under way. A second click would add the profile twice.
    importing: bool,
    /// Identifier and name of the profile about to be removed.
    removing: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Loaded(Box<Result<Network>>, HashMap<String, Login>),
    Set(String, bool),
    Autoconnect(String, bool),
    AskRemove(String, String),
    Remove(String),
    Username(String),
    Password(String),
    Reveal,
    Connect,
    Adding,
    Pick(PickMessage),
    Import,
}

/// Both formats are often named `.conf`. Anything else can be typed in full.
fn is_profile(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("conf") || e.eq_ignore_ascii_case("ovpn"))
}

async fn load() -> (Result<Network>, HashMap<String, Login>) {
    let network = network::load().await;
    let mut logins = HashMap::new();
    if let Ok(network) = &network {
        for connection in network.connections.iter().filter(|c| c.kind == "vpn") {
            logins.insert(connection.uuid.clone(), vpn::login(&connection.uuid).await);
        }
    }
    (network, logins)
}

impl State {
    fn connections(&self) -> impl Iterator<Item = &Connection> {
        let connections = match &self.network {
            Some(Ok(network)) => network.connections.as_slice(),
            _ => &[],
        };
        connections.iter().filter(|connection| connection.is_vpn())
    }

    fn set(&mut self, uuid: String, on: bool) -> Effect<Message> {
        let login = self.logins.get(&uuid).cloned().unwrap_or_default();
        if on && login.needs_password {
            self.username = login.username;
            self.password.clear();
            self.revealed = false;
            self.asking = Some(uuid);
            return Effect::none();
        }
        let set = |on| if on { network::up(&uuid) } else { network::down(&uuid) };
        let change = Change::new(set(on));
        // Reconnecting would need the password again, so there is no Undo.
        Effect::change(if login.needs_password { change } else { change.undo(set(!on)) })
    }

    fn connect(&mut self) -> Effect<Message> {
        let Some(uuid) = self.asking.take() else { return Effect::none() };
        let before = self.logins.get(&uuid).cloned().unwrap_or_default();
        let password = std::mem::take(&mut self.password);
        let commands = vpn::connect(&uuid, &before, self.username.trim(), &password);
        Effect::change(Change::new(Op::Run(commands)).undo(network::down(&uuid)))
    }

    fn import(&mut self) -> Effect<Message> {
        let Some(path) = self.picker.as_ref().and_then(Picker::selected) else {
            return Effect::none();
        };
        match Import::new(path.to_owned()) {
            Ok(import) => {
                self.importing = true;
                Effect::run(Op::ImportVpn(import))
            }
            Err(error) => Effect::request(Request::Report(error)),
        }
    }

    fn entry<'a>(ui: Ui<'a>, connection: &'a Connection) -> Element<'a, Message> {
        let kind = if connection.kind == "wireguard" { "WireGuard" } else { "OpenVPN" };
        let uuid = &connection.uuid;
        let set = uuid.clone();
        let remove = Message::AskRemove(uuid.clone(), connection.name.clone());
        let automatic = ui.button(
            if connection.autoconnect { "Automatic" } else { "Manual" },
            Kind::Secondary,
            Some(Message::Autoconnect(uuid.clone(), !connection.autoconnect)),
        );
        let controls = ui.actions(vec![
            automatic,
            ui.icon_button(Icon::Close, Tone::Mute, Some(remove)),
            ui.switch(connection.active, Some(move |on| Message::Set(set.clone(), on))),
        ]);
        let tone = if connection.active { Tone::Accent } else { Tone::Mute };
        ui.icon_row(Icon::Vpn, tone, connection.name.as_str(), kind, controls)
    }

    fn login<'a>(&'a self, ui: Ui<'a>, name: &str) -> Dialog<'a, Message> {
        let ready = vpn::valid_username(self.username.trim()) && !self.password.is_empty();
        let username = ui.field("User name", &self.username, Message::Username);
        let password = ui.secret(
            "Password",
            &self.password,
            self.revealed,
            Message::Password,
            ready.then_some(Message::Connect),
            Message::Reveal,
        );
        Dialog::new(format!("Connect to {name}"))
            .hint("The password is used once and not saved.")
            .body(column![username, password].spacing(8))
            .action(ui.button("Connect", Kind::Primary, ready.then_some(Message::Connect)))
    }
}

impl Panel for State {
    type Message = Message;

    fn load(&self) -> Task<Message> {
        Task::perform(load(), |(network, logins)| Message::Loaded(Box::new(network), logins))
    }

    fn update(&mut self, message: Message) -> Effect<Message> {
        match message {
            Message::Loaded(network, logins) => {
                let before = self.connections().count();
                self.network = Some(*network);
                self.logins = logins;
                // The dialog stays until there is a new profile, so that another
                // file can be chosen when an import fails.
                self.importing = false;
                if self.connections().count() > before {
                    self.picker = None;
                }
                Effect::none()
            }
            Message::Set(uuid, on) => self.set(uuid, on),
            Message::Autoconnect(uuid, on) => Effect::change(
                Change::new(network::set_autoconnect(&uuid, on))
                    .undo(network::set_autoconnect(&uuid, !on)),
            ),
            Message::AskRemove(uuid, name) => {
                self.removing = Some((uuid, name));
                Effect::none()
            }
            Message::Remove(uuid) => {
                self.removing = None;
                Effect::run(network::forget(&uuid))
            }
            Message::Username(username) => {
                self.username = username;
                Effect::none()
            }
            Message::Password(password) => {
                self.password = password;
                Effect::none()
            }
            Message::Connect => self.connect(),
            Message::Reveal => {
                self.revealed = !self.revealed;
                Effect::none()
            }
            Message::Adding => {
                let (picker, read) = Picker::new(is_profile, "VPN files", files::downloads());
                self.picker = Some(picker);
                Effect::task(read.map(Message::Pick))
            }
            Message::Pick(message) => match &mut self.picker {
                Some(picker) => Effect::task(picker.update(message).map(Message::Pick)),
                None => Effect::none(),
            },
            Message::Import => self.import(),
        }
    }

    fn view<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        match &self.network {
            None => return ui.panel("VPN", "", None, vec![ui.loading()]),
            Some(Err(error)) => {
                return ui.panel("VPN", "", None, vec![ui.failure(error.to_string())]);
            }
            Some(Ok(_)) => {}
        }
        let mut body = Vec::new();
        let rows: Vec<_> = self.connections().map(|c| Self::entry(ui, c)).collect();
        body.push(if rows.is_empty() {
            ui.empty(
                Icon::Vpn,
                "No VPN connections",
                "Import a WireGuard or OpenVPN file from your provider.",
                None,
            )
        } else {
            ui.group("", rows)
        });
        let add = ui.button("Add a connection", Kind::Primary, Some(Message::Adding));
        ui.panel("VPN", self.summary(), Some(add), body)
    }

    fn dialog<'a>(&'a self, ui: Ui<'a>) -> Option<Dialog<'a, Message>> {
        if let Some((uuid, name)) = &self.removing {
            return Some(Dialog::confirm(
                ui,
                format!("Remove {name}?"),
                "To use it again, you need the file from your provider.",
                "Remove",
                Message::Remove(uuid.clone()),
            ));
        }
        if let Some(uuid) = &self.asking {
            let known = self.connections().find(|connection| connection.uuid == *uuid);
            return Some(self.login(ui, known.map_or("VPN", |c| c.name.as_str())));
        }
        let label = if self.importing { "Importing" } else { "Import" };
        let import = (!self.importing).then_some(Message::Import);
        Some(self.picker.as_ref()?.dialog(ui, "Add a connection", label, Message::Pick, import))
    }

    fn dismiss(&mut self) -> Effect<Message> {
        self.removing = None;
        self.asking = None;
        self.picker = None;
        self.password.clear();
        Effect::none()
    }

    fn summary(&self) -> String {
        if !matches!(self.network, Some(Ok(_))) {
            return String::new();
        }
        match self.connections().find(|c| c.active) {
            Some(connection) => connection.name.clone(),
            None if self.connections().next().is_some() => "Not connected".to_owned(),
            None => "None set up".to_owned(),
        }
    }

    fn watch(&self) -> Watch {
        Watch::Command(&["nmcli", "monitor"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(count: usize) -> Box<Result<Network>> {
        let connection = |n: usize| Connection {
            uuid: n.to_string(),
            name: format!("vpn{n}"),
            kind: "vpn".into(),
            autoconnect: false,
            active: false,
        };
        Box::new(Ok(Network {
            connections: (0..count).map(connection).collect(),
            ..Network::default()
        }))
    }

    #[test]
    fn the_dialog_stays_open_after_a_failed_import() {
        let mut state = State::default();
        let _ = state.update(Message::Loaded(network(0), HashMap::new()));
        let _ = state.update(Message::Adding);
        let file = std::env::temp_dir().join(format!("settico-pick-{}.ovpn", std::process::id()));
        std::fs::write(&file, "client\n").unwrap();
        let _ = state.update(Message::Pick(PickMessage::Select(file.clone())));
        let first = state.update(Message::Import);
        std::fs::remove_file(&file).unwrap();
        assert!(first.change.is_some() && state.importing);
        // It failed: nothing new, and the choice is still there.
        let _ = state.update(Message::Loaded(network(0), HashMap::new()));
        assert!(!state.importing);
        assert_eq!(state.picker.as_ref().unwrap().selected(), Some(file.as_path()));
        let _ = state.update(Message::Loaded(network(1), HashMap::new()));
        assert!(state.picker.is_none());
    }

    #[test]
    fn a_profile_with_a_login_asks_before_connecting() {
        let mut state = State::default();
        let login = Login { username: "ada".into(), needs_password: true };
        let logins = HashMap::from([("0".to_owned(), login)]);
        let _ = state.update(Message::Loaded(network(1), logins));
        assert!(state.update(Message::Set("0".into(), true)).change.is_none());
        assert_eq!(state.username, "ada");
        let _ = state.update(Message::Password("secret".into()));
        let change = state.update(Message::Connect).change.unwrap();
        assert!(!change.apply.describe().contains("secret"));
        assert!(state.password.is_empty(), "the password must not linger");
    }
}
