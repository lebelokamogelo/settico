use iced::Task;

use super::{Effect, Panel, power};
use crate::icon::Icon;
use crate::sys::idle::{self, Stage};
use crate::sys::services::{self, Scope};
use crate::sys::{Cmd, Op, installed, packages};
use crate::theme::Tone;
use crate::ui::{Element, Kind, Ui};

const SERVICE: &str = "hypridle.service";

#[derive(Default)]
pub struct State {
    loaded: bool,
    text: Option<String>,
    running: Option<bool>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Loaded(Option<String>, Option<bool>),
    Running(bool),
    Timeout(Stage, Option<u32>),
    LockNow,
    EditLock,
    Install,
    SetUp,
}

impl Panel for State {
    type Message = Message;

    fn load(&self) -> Task<Message> {
        Task::perform(services::idle_active(), |running| Message::Loaded(idle::load(), running))
    }

    fn update(&mut self, message: Message) -> Effect<Message> {
        match message {
            Message::Loaded(text, running) => {
                self.loaded = true;
                self.text = text;
                self.running = running;
                Effect::none()
            }
            Message::Running(on) => Effect::change(services::set_active(Scope::User, SERVICE, on)),
            Message::Timeout(stage, seconds) => match &self.text {
                Some(text) => Effect::change(idle::set(text, stage, seconds)),
                None => Effect::none(),
            },
            Message::LockNow => Effect::run(Cmd::new("loginctl").arg("lock-session")),
            Message::EditLock => {
                let path = idle::lock_path().display().to_string();
                let open = Cmd::new("xdg-open").arg(path).detached();
                Effect::run(Op::Run(idle::ensure_lock().into_iter().chain([open]).collect()))
            }
            Message::SetUp => Effect::change(idle::set_up()),
            Message::Install => Effect::session(packages::install(&["hypridle", "hyprlock"])),
        }
    }

    fn view<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        const TITLE: &str = "Lock and idle";
        if !self.loaded {
            return ui.panel(TITLE, "", None, vec![ui.loading()]);
        }
        let lock = ui.button("Lock now", Kind::Secondary, Some(Message::LockNow));
        let Some(text) = &self.text else {
            // Installing it does not configure it, and it does not run without.
            let (hint, label, message) = if installed("hypridle") {
                (
                    "Starts with a lock after 10 minutes and a dark screen after 11.",
                    "Set up",
                    Message::SetUp,
                )
            } else {
                ("It dims, locks and suspends when you step away.", "Install", Message::Install)
            };
            let empty = ui.empty(
                Icon::Lock,
                "hypridle is not set up",
                hint,
                Some(ui.button(label, Kind::Primary, Some(message))),
            );
            return ui.panel(TITLE, "", Some(lock), vec![empty]);
        };
        let service = ui.group(
            "",
            vec![ui.toggle(
                "Act when you step away",
                if self.running.is_some() {
                    "Turn off to keep the computer awake"
                } else {
                    "hypridle.service is missing, failed or unavailable"
                },
                self.running.unwrap_or(false),
                self.running.map(|_| Message::Running),
            )],
        );
        let stages = ui.group("While away", power::idle_rows(ui, text, Message::Timeout));
        let screen = ui.group(
            "Lock screen",
            vec![ui.link(
                Icon::Image,
                Tone::Mute,
                "Edit the lock screen",
                "Opens hyprlock.conf",
                Message::EditLock,
            )],
        );
        ui.panel(TITLE, self.summary(), Some(lock), vec![service, ui.columns(stages, screen)])
    }

    fn summary(&self) -> String {
        match &self.text {
            None if self.loaded => "Not set up".to_owned(),
            None => String::new(),
            Some(_) if self.running.is_none() => "Status unavailable".to_owned(),
            Some(_) if self.running == Some(false) => "Keeping awake".to_owned(),
            Some(text) => match idle::timeout(text, Stage::Lock) {
                Some(seconds) => {
                    let delay = power::Delay(Some(seconds)).to_string();
                    format!("Locks {}", delay.to_lowercase())
                }
                None => "Does not lock".to_owned(),
            },
        }
    }
}
