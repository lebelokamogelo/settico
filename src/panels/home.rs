use std::collections::VecDeque;
use std::time::{Duration, Instant};

use iced::widget::{button, column, container, row, space};
use iced::{Center, Fill, Length, Subscription, Task};

use super::{Effect, Id, Panel, Request, SETTLE, Section, Watch, follow, quietly};
use crate::icon::Icon;
use crate::sys::levels::Source;
use crate::sys::{self, audio, desktop, network, packages, power, probe, storage};
use crate::theme::style::{self, Tone};
use crate::ui::busy::Wait;
use crate::ui::{Element, Throttle, Ui, chart};

/// Number of samples on the clock chart, one per second.
const HISTORY: usize = 40;
/// What announces its changes is followed. The rest of this panel changes slowly
/// and is read less often.
const REFRESH: u32 = 10;
/// A snapshot takes a while to gather. Levels read more recently than this are
/// newer than the ones in it.
const FRESH: Duration = Duration::from_secs(3);

/// A quick control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
    Wifi,
    Bluetooth,
    Power,
    Firewall,
    Dnd,
    NightLight,
    Vpn,
    Scheduler,
    Dark,
    Mute,
}

impl Tile {
    pub const ALL: [Tile; 10] = [
        Tile::Wifi,
        Tile::Bluetooth,
        Tile::Power,
        Tile::Firewall,
        Tile::Dnd,
        Tile::NightLight,
        Tile::Vpn,
        Tile::Scheduler,
        Tile::Dark,
        Tile::Mute,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Tile::Wifi => "wifi",
            Tile::Bluetooth => "bluetooth",
            Tile::Power => "power",
            Tile::Firewall => "firewall",
            Tile::Dnd => "dnd",
            Tile::NightLight => "night-light",
            Tile::Vpn => "vpn",
            Tile::Scheduler => "scheduler",
            Tile::Dark => "dark",
            Tile::Mute => "mute",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tile::Wifi => "Wi-Fi",
            Tile::Bluetooth => "Bluetooth",
            Tile::Power => "Power mode",
            Tile::Firewall => "Firewall",
            Tile::Dnd => "Do not disturb",
            Tile::NightLight => "Night light",
            Tile::Vpn => "VPN",
            Tile::Scheduler => "Scheduler",
            Tile::Dark => "Dark mode",
            Tile::Mute => "Mute",
        }
    }

    fn panel(self) -> Id {
        match self {
            Self::Wifi => Id::Network,
            Self::Bluetooth => Id::Bluetooth,
            Self::Power => Id::Power,
            Self::Firewall => Id::Firewall,
            Self::Dnd => Id::Notifications,
            Self::NightLight => Id::Displays,
            Self::Vpn => Id::Vpn,
            Self::Scheduler => Id::Scheduler,
            Self::Dark => Id::Appearance,
            Self::Mute => Id::Sound,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Tile::Wifi => Icon::Wifi,
            Tile::Bluetooth => Icon::Bluetooth,
            Tile::Power => Icon::Gauge,
            Tile::Firewall => Icon::Shield,
            Tile::Dnd => Icon::Dnd,
            Tile::NightLight => Icon::Moon,
            Tile::Vpn => Icon::Vpn,
            Tile::Scheduler => Icon::Chip,
            Tile::Dark => Icon::Contrast,
            Tile::Mute => Icon::Muted,
        }
    }
}

/// What the tiles and levels show. Read every few seconds.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    network: Option<network::Network>,
    bluetooth: Option<bool>,
    profiles: power::Profiles,
    firewall: Option<bool>,
    ufw_installed: bool,
    dnd: Option<bool>,
    night_light: Option<bool>,
    scheduler: packages::Scheduler,
    look: desktop::Look,
    brightness: Option<f32>,
    audio: Option<audio::Audio>,
}

/// What does not change while one looks at it. Read when the panel opens.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    root: Option<storage::Volume>,
    machine: probe::Machine,
    topology: probe::Topology,
}

async fn snapshot() -> Snapshot {
    let ((network, bluetooth, profiles, dnd), (scheduler, look, brightness, audio), night_light) = tokio::join!(
        async {
            tokio::join!(
                network::load(),
                sys::query("bluetoothctl", ["show"]),
                power::profiles(),
                desktop::do_not_disturb()
            )
        },
        async {
            tokio::join!(packages::scheduler(), desktop::look(), power::brightness(), audio::load())
        },
        night_light(),
    );
    let ufw = sys::ufw::load();
    Snapshot {
        network: network.ok(),
        bluetooth: bluetooth.map(|text| text.contains("Powered: yes")),
        profiles,
        firewall: ufw.installed.then_some(ufw.enabled).flatten(),
        ufw_installed: ufw.installed,
        dnd,
        night_light,
        scheduler,
        look,
        brightness,
        audio: audio.ok(),
    }
}

async fn facts() -> Facts {
    let disks = storage::disks().await;
    Facts {
        root: disks.ok().and_then(|disks| storage::root(&disks).cloned()),
        machine: probe::identity(),
        topology: probe::topology(),
    }
}

/// `None` when hyprsunset is not installed.
pub(super) async fn night_light() -> Option<bool> {
    if !sys::installed("hyprsunset") {
        return None;
    }
    Some(sys::query("pgrep", ["-x", "hyprsunset"]).await.is_some())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Brightness,
    Speaker,
    Microphone,
}

#[derive(Default)]
pub struct State {
    snapshot: Option<Snapshot>,
    facts: Option<Facts>,
    sample: probe::Sample,
    load: f32,
    clock: VecDeque<f32>,
    battery: Option<power::Battery>,
    ticks: u32,
    query: String,
    recent: Vec<Id>,
    dragging: Option<(Level, f32)>,
    throttle: Throttle<(Level, f32)>,
    /// Reads of the volume and of the brightness, one of each at a time.
    hearing: Throttle<()>,
    seeing: Throttle<()>,
    /// When a level was last read because it had changed.
    followed: Option<Instant>,
    /// When a slider of this panel was last let go.
    released: Option<Instant>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Loaded(Box<Snapshot>),
    Facts(Box<Facts>),
    Storage(Option<storage::Volume>),
    Sampled(Box<(probe::Sample, Option<power::Battery>)>),
    Search(String),
    Open(Id),
    OpenFirst,
    Press(Tile),
    Drag(Level, f32),
    Release(Level),
    Sent,
    Changed(Source),
    Heard(Box<sys::Result<audio::Audio>>),
    Seen(Option<f32>),
}

/// The search field, focused by the application on Ctrl+K.
pub const SEARCH: &str = "home-search";

/// Reads only what has changed, which is what makes it quick.
fn read(source: Source) -> Task<Message> {
    match source {
        Source::Volume => Task::perform(audio::load(), |audio| Message::Heard(Box::new(audio))),
        Source::Brightness => Task::perform(power::brightness(), Message::Seen),
    }
}

impl State {
    pub fn remember(&mut self, id: Id) {
        if id != Id::Home {
            self.recent.retain(|item| *item != id);
            self.recent.insert(0, id);
            self.recent.truncate(4);
        }
    }

    /// Whether the sliders here are at rest, so that what is read can be shown.
    fn settled(&self) -> bool {
        self.dragging.is_none() && self.released.is_none_or(|at| at.elapsed() > SETTLE)
    }

    fn command(&self, level: Level, percent: f32) -> Option<sys::Cmd> {
        let audio = self.snapshot.as_ref()?.audio.as_ref();
        match level {
            Level::Brightness => Some(power::set_brightness(percent)),
            Level::Speaker => audio?
                .output()
                .map(|d| audio::set_volume(audio::Direction::Output, &d.name, percent)),
            Level::Microphone => {
                audio?.input().map(|d| audio::set_volume(audio::Direction::Input, &d.name, percent))
            }
        }
    }

    fn level(&self, level: Level) -> Option<f32> {
        if let Some((dragged, percent)) = self.dragging
            && dragged == level
        {
            return Some(percent);
        }
        let snapshot = self.snapshot.as_ref()?;
        let audio = snapshot.audio.as_ref();
        match level {
            Level::Brightness => snapshot.brightness,
            Level::Speaker => audio?.output().map(|device| device.volume),
            Level::Microphone => audio?.input().map(|device| device.volume),
        }
    }

    fn press(&self, tile: Tile) -> Effect<Message> {
        let Some(s) = &self.snapshot else { return Effect::none() };
        match tile {
            Tile::Wifi => match &s.network {
                Some(network) => Effect::change(
                    sys::Change::new(network::set_wifi(!network.wifi_enabled))
                        .undo(network::set_wifi(network.wifi_enabled)),
                ),
                None => Effect::request(Request::Open(Id::Network)),
            },
            Tile::Bluetooth => match s.bluetooth {
                Some(on) => {
                    Effect::change(sys::bluetooth::set_power(!on, sys::bluetooth::Block::current()))
                }
                None => Effect::request(Request::Open(Id::Bluetooth)),
            },
            Tile::Power => {
                let available = &s.profiles.available;
                let at = available.iter().position(|name| *name == s.profiles.active);
                match at {
                    Some(at) => {
                        let next = &available[(at + 1) % available.len()];
                        Effect::change(power::set_profile(&s.profiles.active, next))
                    }
                    None => Effect::request(Request::Open(Id::Power)),
                }
            }
            Tile::Firewall => s
                .firewall
                .map_or_else(Effect::none, |on| Effect::change(sys::ufw::set_enabled(!on))),
            Tile::Dnd => match s.dnd {
                Some(on) => Effect::change(desktop::set_do_not_disturb(!on)),
                None => Effect::request(Request::Open(Id::Notifications)),
            },
            Tile::NightLight => match s.night_light {
                Some(true) => Effect::run(sys::Cmd::new("pkill").args(["-x", "hyprsunset"])),
                Some(false) => Effect::run(sys::night::start()),
                None => Effect::session(packages::install(&["hyprsunset"])),
            },
            Tile::Vpn => {
                let saved: Vec<_> = s.vpns().collect();
                match (saved.iter().find(|vpn| vpn.active), saved.as_slice()) {
                    (Some(vpn), _) => {
                        let change = sys::Change::new(network::down(&vpn.uuid));
                        // Connecting again may need the password.
                        Effect::change(if vpn.kind == "wireguard" {
                            change.undo(network::up(&vpn.uuid))
                        } else {
                            change
                        })
                    }
                    (None, [vpn]) if vpn.kind == "wireguard" => Effect::change(
                        sys::Change::new(network::up(&vpn.uuid)).undo(network::down(&vpn.uuid)),
                    ),
                    // There is one to choose, a password to enter or a file to add.
                    _ => Effect::request(Request::Open(Id::Vpn)),
                }
            }
            Tile::Scheduler => Effect::request(Request::Open(Id::Scheduler)),
            Tile::Dark => Effect::change(desktop::set_dark(&s.look, !s.look.dark)),
            Tile::Mute => match s.audio.as_ref().and_then(audio::Audio::output) {
                Some(device) => {
                    let set = |on| audio::set_mute(audio::Direction::Output, &device.name, on);
                    Effect::change(sys::Change::new(set(!device.muted)).undo(set(device.muted)))
                }
                None => Effect::request(Request::Open(Id::Sound)),
            },
        }
    }

    /// Whether the tile is lit, and its state in words.
    fn tile_state(&self, tile: Tile) -> (bool, String) {
        let on_off = |on: bool| (on, if on { "On" } else { "Off" }.to_owned());
        let missing = |text: &str| (false, text.to_owned());
        let Some(s) = &self.snapshot else { return missing("") };
        match tile {
            Tile::Wifi => match &s.network {
                Some(n) if !n.wifi_present => missing("No adapter"),
                Some(n) if n.active_wifi().is_some() => (true, "Connected".to_owned()),
                Some(n) if n.wifi_enabled => (true, "Not connected".to_owned()),
                Some(_) => on_off(false),
                None => missing("Unavailable"),
            },
            Tile::Bluetooth => s.bluetooth.map_or(missing("No adapter"), on_off),
            Tile::Power => match s.profiles.active.as_str() {
                "" => missing("Unavailable"),
                "performance" => (true, "Performance".to_owned()),
                "power-saver" => (true, "Power saver".to_owned()),
                _ => (true, "Balanced".to_owned()),
            },
            Tile::Firewall => s.firewall.map_or_else(
                || missing(if s.ufw_installed { "Unavailable" } else { "Not installed" }),
                on_off,
            ),
            Tile::Dnd => s.dnd.map_or(missing("Unavailable"), on_off),
            Tile::NightLight => s.night_light.map_or(missing("Not installed"), on_off),
            Tile::Vpn if s.network.is_none() => missing("Unavailable"),
            Tile::Vpn if s.vpns().any(|vpn| vpn.active) => (true, "Connected".to_owned()),
            Tile::Vpn if s.vpns().next().is_some() => missing("Not connected"),
            Tile::Vpn => missing("Not set up"),
            Tile::Scheduler => match &s.scheduler.running {
                Some((name, _)) => (true, name.clone()),
                None => missing("Kernel default"),
            },
            Tile::Dark => on_off(s.look.dark),
            Tile::Mute => {
                on_off(s.audio.as_ref().and_then(audio::Audio::output).is_some_and(|d| d.muted))
            }
        }
    }

    fn tile<'a>(&self, ui: Ui<'a>, tile: Tile) -> Element<'a, Message> {
        let (on, state) = self.tile_state(tile);
        let tone = if on { Tone::OnAccent } else { Tone::Dim };
        let message = Message::Press(tile);
        let wait = ui.busy.wait(&message);
        let mark = match wait {
            Some(Wait::Long) => ui.spinner(tone, 18.0),
            _ => ui.icon(tile.icon(), tone),
        };
        let compact = ui.content < 460.0;
        let diameter = if compact { 32.0 } else { 38.0 };
        let disc = container(mark).center(diameter).style(style::disc(on, diameter));
        let available = self.snapshot.as_ref().is_some_and(|s| match tile {
            Tile::Firewall => s.firewall.is_some(),
            Tile::Vpn => s.network.is_some(),
            Tile::Wifi => s.network.as_ref().is_some_and(|n| n.wifi_present),
            _ => true,
        });
        let labels = column![
            ui.bold(tile.label()).size(ui.metrics().text_size - if compact { 2.0 } else { 0.0 }),
            ui.small(state),
        ]
        .spacing(1);
        let quick = button(disc)
            .padding([ui.d(12.0), if compact { 5.0 } else { 10.0 }])
            .style(style::row)
            .on_press_maybe((available && wait.is_none()).then_some(message));
        let open = button(
            row![labels.width(Fill), ui.sized_icon(Icon::ChevronRight, Tone::Mute, 16.0)]
                .spacing(4)
                .align_y(Center),
        )
        .padding([ui.d(14.0), 8.0])
        .width(Fill)
        .clip(true)
        .style(style::row)
        .on_press(Message::Open(tile.panel()));
        container(row![quick, open].align_y(Center))
            .style(style::card)
            .clip(true)
            .width(Fill)
            .into()
    }

    fn levels<'a>(&self, ui: Ui<'a>) -> Element<'a, Message> {
        let rows = [
            (Level::Brightness, Icon::Sun),
            (Level::Speaker, Icon::Sound),
            (Level::Microphone, Icon::Mic),
        ]
        .into_iter()
        .filter_map(|(level, icon)| {
            let percent = self.level(level)?;
            let drag = move |percent| Message::Drag(level, percent);
            let id = match level {
                Level::Brightness => Id::Displays,
                Level::Speaker | Level::Microphone => Id::Sound,
            };
            let slide = ui.icon_slide(
                icon,
                percent.min(100.0),
                drag,
                Message::Release(level),
                Message::Open(id),
            );
            // The rows share the height of the card beside them.
            Some(if ui.beside() { container(slide).center_y(Fill).into() } else { slide })
        })
        .collect();
        ui.group("Levels", rows)
    }

    fn processor<'a>(&self, ui: Ui<'a>, facts: &Facts) -> Element<'a, Message> {
        let max = facts.topology.max_ghz;
        let header =
            row![ui.caption("Average clock").width(Fill), ui.small(format!("of {max:.1} GHz")),];
        let spark =
            chart::Spark { values: self.clock.iter().copied().collect(), max, span: HISTORY };
        let load = format!("{:.0}% busy", self.load * 100.0);
        let detail = match self.sample.celsius {
            Some(celsius) => format!("{celsius:.0} °C, {load}"),
            None => load,
        };
        let footer =
            row![ui.heading(format!("{:.2} GHz", self.sample.ghz)).width(Fill), ui.small(detail),]
                .align_y(Center);
        open_card(
            ui,
            Id::Scheduler,
            column![header, spark.view(ui.d(112.0)), footer].spacing(12).into(),
        )
    }

    fn results<'a>(&self, ui: Ui<'a>) -> Element<'a, Message> {
        let matches = Id::search(&self.query);
        if matches.is_empty() {
            return ui.empty(
                Icon::Search,
                "Nothing matches",
                "Try a shorter word, or the name of a tool such as pacman or ufw.",
                None,
            );
        }
        let rows = matches
            .into_iter()
            .map(|id| {
                ui.link(
                    id.icon(),
                    Tone::Accent,
                    id.title(),
                    id.section().title(),
                    Message::Open(id),
                )
            })
            .collect();
        ui.group("", rows)
    }

    /// Every panel by section, as a map of the program.
    fn index<'a>(&self, ui: Ui<'a>) -> Element<'a, Message> {
        let sections: Vec<_> =
            Section::ordered(ui.config).into_iter().filter(|s| *s != Section::Home).collect();
        let entry = |id: Id| {
            button(ui.text(id.title()).size(ui.metrics().text_size - 1.0))
                .padding([ui.d(4.0), 0.0])
                .style(style::ghost)
                .on_press(Message::Open(id))
                .into()
        };
        let list = |section: Section, columns: usize| -> Element<'a, Message> {
            let ids: Vec<Id> = section.panels(ui.config).collect();
            let rows = ids.len().div_ceil(columns).max(1);
            let lists =
                ids.chunks(rows).map(|chunk| column(chunk.iter().map(|id| entry(*id))).into());
            column![ui.bold(section.title()), row(lists).spacing(18)].spacing(6).into()
        };
        // Sections differ a lot in length. Giving them all the same width would
        // leave the short ones half empty and wrap the long ones.
        let content: Element<'a, Message> = if ui.content > 1180.0 {
            row(sections.into_iter().map(|section| {
                let share = match section.panels(ui.config).count() {
                    0..=4 => 8,
                    5..=6 => 10,
                    _ => 13,
                };
                container(list(section, 2)).width(Length::FillPortion(share)).into()
            }))
            .spacing(24)
            .into()
        } else {
            let items = sections.into_iter().map(|section| list(section, 1)).collect();
            ui.grid(168.0, ui.content, 24.0, items)
        };
        column![ui.divider(), space().height(20), content].into()
    }
}

impl Panel for State {
    type Message = Message;

    fn load(&self) -> Task<Message> {
        Task::batch([
            Task::perform(snapshot(), |s| Message::Loaded(Box::new(s))),
            Task::perform(facts(), |f| Message::Facts(Box::new(f))),
            sample(),
        ])
    }

    /// Runs every second, so it takes only the readings that cost nothing.
    fn refresh(&self) -> Task<Message> {
        sample()
    }

    fn update(&mut self, message: Message) -> Effect<Message> {
        match message {
            Message::Loaded(mut snapshot) => {
                if let Some(known) = &mut self.snapshot
                    && self.followed.is_some_and(|at| at.elapsed() < FRESH)
                {
                    snapshot.audio = known.audio.take();
                    snapshot.brightness = known.brightness;
                }
                self.snapshot = Some(*snapshot);
                Effect::none()
            }
            Message::Changed(source) => {
                let reads = match source {
                    Source::Volume => &mut self.hearing,
                    Source::Brightness => &mut self.seeing,
                };
                match reads.push(()) {
                    Some(()) => Effect::task(read(source)),
                    None => Effect::none(),
                }
            }
            Message::Heard(heard) => {
                if self.settled()
                    && let (Some(snapshot), Ok(heard)) = (&mut self.snapshot, *heard)
                {
                    snapshot.audio = Some(heard);
                    self.followed = Some(Instant::now());
                }
                match self.hearing.done() {
                    Some(()) => Effect::task(read(Source::Volume)),
                    None => Effect::none(),
                }
            }
            Message::Seen(seen) => {
                if self.settled()
                    && let (Some(snapshot), Some(seen)) = (&mut self.snapshot, seen)
                {
                    snapshot.brightness = Some(seen);
                    self.followed = Some(Instant::now());
                }
                match self.seeing.done() {
                    Some(()) => Effect::task(read(Source::Brightness)),
                    None => Effect::none(),
                }
            }
            Message::Facts(facts) => {
                self.facts = Some(*facts);
                Effect::none()
            }
            Message::Storage(root) => {
                if let Some(facts) = &mut self.facts {
                    facts.root = root;
                }
                Effect::none()
            }
            Message::Sampled(reading) => {
                let (sample, battery) = *reading;
                if self.sample.memory_total > 0 {
                    self.load = sample.cpu.load_since(self.sample.cpu);
                }
                if self.clock.len() == HISTORY {
                    self.clock.pop_front();
                }
                self.clock.push_back(sample.ghz);
                self.sample = sample;
                self.battery = battery;
                self.ticks += 1;
                if self.ticks.is_multiple_of(REFRESH) && self.dragging.is_none() {
                    let refresh = Task::perform(snapshot(), |s| Message::Loaded(Box::new(s)));
                    if self.ticks.is_multiple_of(60) {
                        return Effect::task(Task::batch([
                            refresh,
                            Task::perform(storage::disks(), |disks| {
                                Message::Storage(
                                    disks.ok().and_then(|d| storage::root(&d).cloned()),
                                )
                            }),
                        ]));
                    }
                    return Effect::task(refresh);
                }
                Effect::none()
            }
            Message::Search(query) => {
                self.query = query;
                Effect::none()
            }
            Message::OpenFirst => match Id::search(&self.query).first() {
                Some(id) => self.update(Message::Open(*id)),
                None => Effect::none(),
            },
            Message::Open(id) => {
                let query = std::mem::take(&mut self.query);
                Effect::request(if query.trim().is_empty() {
                    Request::Open(id)
                } else {
                    Request::Find(id, query)
                })
            }
            Message::Press(tile) => self.press(tile),
            Message::Drag(level, percent) => {
                self.dragging = Some((level, percent));
                match self.throttle.push((level, percent)) {
                    Some(_) => match self.command(level, percent) {
                        Some(command) => Effect::task(quietly(command, Message::Sent)),
                        None => Effect::none(),
                    },
                    None => Effect::none(),
                }
            }
            Message::Sent => match self.throttle.done() {
                Some((level, percent)) => match self.command(level, percent) {
                    Some(command) => Effect::task(quietly(command, Message::Sent)),
                    None => Effect::none(),
                },
                None => Effect::none(),
            },
            Message::Release(level) => {
                let Some((_, percent)) = self.dragging else { return Effect::none() };
                self.throttle.clear();
                self.released = Some(Instant::now());
                let apply = self.command(level, percent);
                // The snapshot still holds the value from before the drag.
                self.dragging = None;
                let before = self.level(level);
                let undo = before.and_then(|before| self.command(level, before));
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.store(level, percent);
                }
                match (apply, undo) {
                    (Some(apply), Some(undo)) => Effect::change(sys::Change::new(apply).undo(undo)),
                    _ => Effect::none(),
                }
            }
        }
    }

    fn view<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let search = ui.search(
            "Search every setting",
            "Ctrl K",
            |field| field.id(SEARCH).on_submit(Message::OpenFirst),
            &self.query,
            Message::Search,
        );

        let (Some(_), Some(facts)) = (&self.snapshot, &self.facts) else {
            return ui.panel(Id::Home.title(), "", Some(search), vec![ui.loading()]);
        };
        let m = &facts.machine;
        let subtitle = [m.os.as_str(), &m.kernel, &m.cpu]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let subtitle = format!("{subtitle}, {} memory", sys::bytes(self.sample.memory_total));
        let title = Id::Home.title();

        if !self.query.trim().is_empty() {
            return ui.panel(title, subtitle, Some(search), vec![self.results(ui)]);
        }

        let side_by_side = ui.content > 1100.0;
        let gap = ui.metrics().gap;
        let main_width = if side_by_side { ui.content - 404.0 - gap } else { ui.content };
        let tiles: Vec<_> = ui
            .config
            .tiles
            .iter()
            .filter_map(|key| Tile::ALL.into_iter().find(|tile| tile.key() == key))
            .map(|tile| self.tile(ui, tile))
            .collect();

        let memory = open_card(
            ui,
            Id::About,
            ui.meter(
                "Memory",
                format!(
                    "{} of {}",
                    sys::bytes(self.sample.memory_used),
                    sys::bytes(self.sample.memory_total)
                ),
                self.sample.memory_used as f32 / self.sample.memory_total.max(1) as f32,
            ),
        );
        let mut main =
            vec![ui.grid(if ui.content < 460.0 { 160.0 } else { 220.0 }, main_width, 12.0, tiles)];
        // Side by side, the levels are as high as the processor. Its width is
        // given so that it is measured first.
        let (levels, processor) = (self.levels(ui), self.processor(ui, facts));
        main.push(if ui.beside() {
            let half = (main_width - gap) / 2.0;
            row![container(levels).width(Fill), container(processor).width(half)]
                .height(Length::Shrink)
                .spacing(gap)
                .into()
        } else {
            ui.columns(levels, processor)
        });
        main.push(match &facts.root {
            Some(root) => {
                let shown = format!("{} of {}", sys::bytes(root.used), sys::bytes(root.size));
                ui.columns(
                    memory,
                    open_card(ui, Id::Storage, ui.meter("Storage", shown, root.fraction())),
                )
            }
            None => memory,
        });

        let mut side = Vec::new();
        if let Some(battery) = &self.battery {
            side.push(open_card(ui, Id::Power, battery_content(ui, battery)));
        }
        let mut recent = self
            .recent
            .iter()
            .filter(|id| !ui.config.hidden.iter().any(|s| s == id.key()))
            .map(|id| {
                ui.link(id.icon(), Tone::Mute, id.title(), id.section().title(), Message::Open(*id))
            })
            .collect::<Vec<_>>();
        // Beside the rest, the card keeps its place so that no gap is left there.
        if recent.is_empty() && side_by_side {
            let hint = ui.small("Settings you open show up here.");
            recent.push(container(hint).padding([ui.d(12.0), 18.0]).into());
        }
        if !recent.is_empty() {
            side.push(ui.group("Recently opened", recent));
        }

        let body: Element<'a, Message> = if side_by_side {
            row![container(ui.stack(main)).width(Fill), container(ui.stack(side)).width(404),]
                .spacing(gap)
                .into()
        } else {
            ui.stack(main.into_iter().chain(side).collect())
        };
        ui.panel(title, subtitle, Some(search), vec![body, self.index(ui)])
    }

    fn watch(&self) -> Watch {
        Watch::Every(Duration::from_secs(1))
    }

    fn events(&self) -> Subscription<Message> {
        Subscription::batch([
            follow(Source::Volume).map(|()| Message::Changed(Source::Volume)),
            follow(Source::Brightness).map(|()| Message::Changed(Source::Brightness)),
        ])
    }
}

impl Snapshot {
    fn vpns(&self) -> impl Iterator<Item = &network::Connection> {
        self.network.iter().flat_map(|n| &n.connections).filter(|connection| connection.is_vpn())
    }

    fn store(&mut self, level: Level, percent: f32) {
        fn default(devices: &mut [audio::Device]) -> Option<&mut audio::Device> {
            devices.iter_mut().find(|device| device.default)
        }
        match (level, &mut self.audio) {
            (Level::Brightness, _) => self.brightness = Some(percent),
            (Level::Speaker, Some(audio)) => {
                if let Some(device) = default(&mut audio.outputs) {
                    device.volume = percent;
                }
            }
            (Level::Microphone, Some(audio)) => {
                if let Some(device) = default(&mut audio.inputs) {
                    device.volume = percent;
                }
            }
            (_, None) => {}
        }
    }
}

fn sample() -> Task<Message> {
    Task::future(async { Message::Sampled(Box::new((probe::sample(), power::battery()))) })
}

fn open_card<'a>(ui: Ui<'a>, id: Id, body: Element<'a, Message>) -> Element<'a, Message> {
    let link =
        row![ui.small(id.title()).width(Fill), ui.sized_icon(Icon::ChevronRight, Tone::Mute, 16.0)]
            .align_y(Center);
    button(column![body, link].spacing(12))
        .width(Fill)
        .padding(18)
        .style(style::tile)
        .on_press(Message::Open(id))
        .into()
}

fn battery_content<'a, M: 'a>(ui: Ui<'a>, battery: &power::Battery) -> Element<'a, M> {
    let time = battery.summary();
    let (headline, detail) = match time.split_once(", ") {
        Some((headline, detail)) => {
            let mut detail = detail.to_owned();
            if let Some(first) = detail.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            (headline.to_owned(), detail)
        }
        None => (time, String::new()),
    };
    let header = row![
        container(ui.percentage(battery.percent)).width(Fill),
        column![ui.bold(headline), ui.small(detail)].align_x(iced::Right),
    ]
    .align_y(iced::Bottom);
    column![header, gauge(ui, battery)].spacing(14).into()
}

/// The gauge with its scale.
pub fn gauge<'a, M: 'a>(ui: Ui<'a>, battery: &power::Battery) -> Element<'a, M> {
    let mark = |value: f32, label: &'static str, align: iced::Alignment| {
        column![ui.bold(format!("{value:.1} Wh")), ui.small(label)].align_x(align)
    };
    let start = iced::Alignment::Start;
    let end = iced::Alignment::End;
    let health = battery.health();
    let now = mark(battery.now, "now", start);
    let full = mark(battery.full, "full today", end);
    let new = mark(battery.design, "when new", end);
    // Labels sit under the marks they name, unless wear is so small or so large
    // that they would collide.
    let scale: Element<'a, M> = if (0.4..0.82).contains(&health) {
        let share = (health * 100.0) as u16;
        row![
            row![now, space().width(Fill), full]
                .padding(iced::Padding::ZERO.right(6))
                .width(Length::FillPortion(share)),
            container(new).align_right(Length::FillPortion(100 - share)),
        ]
        .into()
    } else {
        row![now, space().width(Fill), full, space().width(Fill), new].into()
    };
    let gauge = chart::Gauge { now: battery.now, full: battery.full, design: battery.design };
    column![gauge.view(), scale].spacing(8).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_open_settings_without_changing_them() {
        let expected = [
            Id::Network,
            Id::Bluetooth,
            Id::Power,
            Id::Firewall,
            Id::Notifications,
            Id::Displays,
            Id::Vpn,
            Id::Scheduler,
            Id::Appearance,
            Id::Sound,
        ];
        for (tile, id) in Tile::ALL.into_iter().zip(expected) {
            let effect = state().update(Message::Open(tile.panel()));
            assert!(effect.change.is_none());
            assert!(matches!(effect.request,Some(Request::Open(opened)) if opened==id));
        }
    }

    #[test]
    fn the_vpn_tile_connects_only_where_no_password_can_be_needed() {
        let vpn = |kind: &str, active| network::Connection {
            uuid: format!("{kind}-{active}"),
            name: kind.to_owned(),
            kind: kind.to_owned(),
            autoconnect: false,
            active,
        };
        let press = |connections: Vec<network::Connection>| {
            let mut state = state();
            let network = network::Network { connections, ..network::Network::default() };
            state.snapshot.as_mut().unwrap().network = Some(network);
            let (on, words) = state.tile_state(Tile::Vpn);
            let effect = state.update(Message::Press(Tile::Vpn));
            let opens = matches!(effect.request, Some(Request::Open(Id::Vpn)));
            let change = effect.change.map(|c| (c.apply.describe(), c.undo.is_some()));
            (on, words, opens, change)
        };
        let wifi = vpn("802-11-wireless", true);
        let (on, words, opens, change) = press(vec![wifi.clone()]);
        assert_eq!((on, words.as_str(), opens, change), (false, "Not set up", true, None));

        let (on, words, opens, change) = press(vec![wifi, vpn("wireguard", false)]);
        assert_eq!((on, words.as_str(), opens), (false, "Not connected", false));
        let (command, undo) = change.unwrap();
        assert!(command.contains("up") && command.contains("wireguard-false") && undo);

        for saved in [vec![vpn("vpn", false)], vec![vpn("vpn", false), vpn("wireguard", false)]] {
            let (_, _, opens, change) = press(saved);
            assert!(opens && change.is_none());
        }
        for (kind, undoes) in [("vpn", false), ("wireguard", true)] {
            let (on, words, opens, change) = press(vec![vpn(kind, true), vpn("vpn", false)]);
            assert_eq!((on, words.as_str(), opens), (true, "Connected", false));
            let (command, undo) = change.unwrap();
            assert!(command.contains("down") && command.contains(kind));
            assert_eq!(undo, undoes, "{kind}");
        }
    }

    fn speaker(volume: f32) -> audio::Audio {
        let device = audio::Device {
            name: "speaker".to_owned(),
            label: "Speaker".to_owned(),
            volume,
            muted: false,
            default: true,
            headphones: false,
        };
        audio::Audio { outputs: vec![device], ..audio::Audio::default() }
    }

    fn state() -> State {
        let audio = Some(speaker(40.0));
        let snapshot = Snapshot { audio, brightness: Some(50.0), ..Snapshot::default() };
        State { snapshot: Some(snapshot), ..State::default() }
    }

    fn heard(volume: f32) -> Message {
        Message::Heard(Box::new(Ok(speaker(volume))))
    }

    #[test]
    fn levels_follow_the_keys() {
        let mut state = state();
        let _ = state.update(Message::Changed(Source::Volume));
        let _ = state.update(heard(45.0));
        let _ = state.update(Message::Seen(Some(60.0)));
        assert_eq!(state.level(Level::Speaker), Some(45.0));
        assert_eq!(state.level(Level::Brightness), Some(60.0));
        // A reading that did not work out changes nothing.
        let _ = state.update(Message::Seen(None));
        assert_eq!(state.level(Level::Brightness), Some(60.0));
    }

    #[test]
    fn a_held_key_is_read_one_at_a_time_and_to_the_end() {
        let mut state = state();
        assert_eq!(state.hearing.push(()), Some(()));
        let _ = state.update(Message::Changed(Source::Volume));
        let _ = state.update(Message::Changed(Source::Volume));
        let _ = state.update(heard(45.0));
        // Another read is under way for what changed in the meantime, then none.
        assert_eq!(state.hearing.done(), None);
    }

    #[test]
    fn a_snapshot_does_not_bring_back_an_older_level() {
        let mut state = state();
        let older = state.snapshot.clone().unwrap();
        let _ = state.update(heard(45.0));
        let _ = state.update(Message::Loaded(Box::new(older)));
        assert_eq!(state.level(Level::Speaker), Some(45.0));
    }

    #[test]
    fn sliders_in_use_are_left_alone() {
        let mut state = state();
        let _ = state.update(Message::Drag(Level::Speaker, 70.0));
        let _ = state.update(heard(62.0));
        assert_eq!(state.level(Level::Speaker), Some(70.0));
        // Read before the final value was applied, but reported after.
        let _ = state.update(Message::Release(Level::Speaker));
        let _ = state.update(heard(62.0));
        assert_eq!(state.level(Level::Speaker), Some(70.0));
    }
}
