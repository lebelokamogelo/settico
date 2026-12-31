use std::collections::BTreeSet;

use iced::Task;
use iced::widget::column;

use super::options::{OptionMessage, Options};
use super::{Effect, Panel};
use crate::icon::Icon;
use crate::sys::hypr::{self, Animated, Animation, Edit, Store};
use crate::sys::{Change, Op, Result};
use crate::theme::Tone;
use crate::ui::{Dialog, Element, Kind, Ui};

const KEYS: &[&str] = &["animations.enabled"];

const GLOBAL: &str = "global";

/// The leaves worth a control. The rest inherit from these.
const LEAVES: [(&str, &str); 8] = [
    (GLOBAL, "Everything"),
    ("windowsIn", "Opening windows"),
    ("windowsOut", "Closing windows"),
    ("windowsMove", "Moving windows"),
    ("workspaces", "Switching workspaces"),
    ("specialWorkspace", "Special workspace"),
    ("layers", "Bars and menus"),
    ("fade", "Fades"),
];

const STYLES: [(&str, &str); 5] = [
    ("", "Default"),
    ("slide", "Slide"),
    ("popin 80%", "Pop in"),
    ("fade", "Fade"),
    ("slidevert", "Slide vertically"),
];

#[derive(Default)]
pub struct State {
    options: Options,
    animations: Option<Result<(Vec<Animated>, Vec<String>)>>,
    dragging: Option<(&'static str, f32)>,
    editing: Option<&'static str>,
    /// Leaves that are set here and not in the user's own files.
    stored: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Option(OptionMessage),
    Loaded(Result<(Vec<Animated>, Vec<String>)>),
    Edit(&'static str),
    Reset(&'static str),
    Speed(&'static str, f32),
    SaveSpeed,
    Curve(&'static str, String),
    Style(&'static str, &'static str),
    Enabled(&'static str, bool),
}

impl State {
    fn find(&self, leaf: &str) -> Option<&Animated> {
        match &self.animations {
            Some(Ok((animations, _))) => animations.iter().find(|a| a.leaf == leaf),
            _ => None,
        }
    }

    /// The animation in effect. Leaves without their own follow "global".
    fn effective(&self, leaf: &str) -> Option<Animation> {
        let own = self.find(leaf)?;
        if own.overridden {
            return Some(own.spec.clone());
        }
        self.find(GLOBAL).map(|global| global.spec.clone())
    }

    fn set(&self, leaf: &str, edit: impl FnOnce(&mut Animation)) -> Effect<Message> {
        let Some(before) = self.effective(leaf) else { return Effect::none() };
        let mut after = before.clone();
        edit(&mut after);
        let leaf = leaf.to_owned();
        let undo = if Store::load().animations.contains_key(&leaf) {
            Edit::Animate(leaf.clone(), before)
        } else {
            Edit::ResetAnimation(leaf.clone(), before)
        };
        Effect::change(
            Change::new(Op::Hypr(vec![Edit::Animate(leaf, after)])).undo(Op::Hypr(vec![undo])),
        )
    }

    /// The state of a leaf in a few words.
    fn describe(&self, leaf: &str) -> String {
        let Some(own) = self.find(leaf) else { return String::new() };
        if !own.overridden && leaf != GLOBAL {
            return "Same as everything".to_owned();
        }
        if !own.spec.enabled {
            return "Off".to_owned();
        }
        format!("{}, {}", duration(own.spec.speed), own.spec.bezier)
    }

    fn rows<'a>(
        &self,
        ui: Ui<'a>,
        leaves: &[(&'static str, &'static str)],
    ) -> Element<'a, Message> {
        let rows = leaves
            .iter()
            .filter(|(leaf, _)| self.find(leaf).is_some())
            .map(|(leaf, label)| {
                let on = self.effective(leaf).is_some_and(|spec| spec.enabled);
                let tone = if on { Tone::Accent } else { Tone::Mute };
                ui.link(Icon::Wave, tone, *label, self.describe(leaf), Message::Edit(leaf))
            })
            .collect();
        ui.group("", rows)
    }
}

/// Hyprland counts in tenths of a second.
fn duration(speed: f32) -> String {
    format!("{:.0} ms", speed * 100.0)
}

impl Panel for State {
    type Message = Message;

    fn load(&self) -> Task<Message> {
        Task::batch([
            Options::load(KEYS).map(Message::Option),
            Task::perform(hypr::animations(), Message::Loaded),
        ])
    }

    fn update(&mut self, message: Message) -> Effect<Message> {
        match message {
            Message::Option(message) => self.options.update(message).map(Message::Option),
            Message::Loaded(animations) => {
                self.animations = Some(animations);
                self.stored = Store::load().animations.into_keys().collect();
                Effect::none()
            }
            Message::Edit(leaf) => {
                self.editing = Some(leaf);
                Effect::none()
            }
            Message::Reset(leaf) => {
                let Some(before) = self.effective(leaf) else { return Effect::none() };
                let leaf = leaf.to_owned();
                Effect::change(
                    Change::new(Op::Hypr(vec![Edit::ResetAnimation(leaf.clone(), before.clone())]))
                        .undo(Op::Hypr(vec![Edit::Animate(leaf, before)])),
                )
            }
            Message::Enabled(leaf, on) => self.set(leaf, |spec| spec.enabled = on),
            Message::Speed(leaf, speed) => {
                self.dragging = Some((leaf, speed));
                Effect::none()
            }
            Message::SaveSpeed => match self.dragging.take() {
                Some((leaf, speed)) => self.set(leaf, |spec| spec.speed = speed),
                None => Effect::none(),
            },
            Message::Curve(leaf, curve) => self.set(leaf, |spec| spec.bezier = curve),
            Message::Style(leaf, style) => self.set(leaf, |spec| style.clone_into(&mut spec.style)),
        }
    }

    fn view<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let (Some(animations), true) = (&self.animations, self.options.ready()) else {
            return ui.panel("Animations", "", None, vec![ui.loading()]);
        };
        let mut body: Vec<_> = self
            .options
            .toggle(
                ui,
                "animations.enabled",
                "Animations",
                "Turn off to save power",
                Message::Option,
            )
            .map(|toggle| ui.group("", vec![toggle]))
            .into_iter()
            .collect();
        match animations {
            Err(error) => body.push(ui.failure(error.to_string())),
            Ok(_) if self.options.bool("animations.enabled") => {
                let (left, right) = LEAVES.split_at(LEAVES.len() / 2);
                body.push(ui.columns(self.rows(ui, left), self.rows(ui, right)));
            }
            Ok(_) => {}
        }
        ui.panel("Animations", "", None, body)
    }

    fn dialog<'a>(&'a self, ui: Ui<'a>) -> Option<Dialog<'a, Message>> {
        let leaf = self.editing?;
        let Some(Ok((_, curves))) = &self.animations else { return None };
        let (_, label) = LEAVES.into_iter().find(|(known, _)| *known == leaf)?;
        let spec = self.effective(leaf)?;
        let enabled = spec.enabled;
        let mut body =
            column![ui.toggle("Animate", "", enabled, Some(move |on| Message::Enabled(leaf, on)))];
        if enabled {
            let speed = match self.dragging {
                Some((dragged, speed)) if dragged == leaf => speed,
                _ => spec.speed,
            };
            body = body
                .push(ui.slide(
                    "Duration",
                    0.5..=15.0,
                    0.5,
                    speed,
                    duration(speed),
                    move |value| Message::Speed(leaf, value),
                    Message::SaveSpeed,
                ))
                .push(ui.row(
                    "Curve",
                    "",
                    ui.pick(curves.clone(), Some(spec.bezier.clone()), move |curve| {
                        Message::Curve(leaf, curve)
                    }),
                ));
            if leaf != GLOBAL {
                let pick =
                    ui.choose(&STYLES, &spec.style, move |style| Message::Style(leaf, style));
                body = body.push(ui.row("Style", "", pick));
            }
        }
        let mut dialog =
            Dialog::new(label).hint(self.describe(leaf)).body(body).flush().close("Done");
        // There is nothing to go back to when the user's own files say so.
        if self.stored.contains(leaf) {
            dialog = dialog.action(ui.button("Reset", Kind::Danger, Some(Message::Reset(leaf))));
        }
        Some(dialog)
    }

    fn dismiss(&mut self) -> Effect<Message> {
        self.editing = None;
        Effect::none()
    }

    fn summary(&self) -> String {
        match (self.options.ready(), self.options.bool("animations.enabled")) {
            (false, _) => String::new(),
            (true, true) => "On".to_owned(),
            (true, false) => "Off".to_owned(),
        }
    }
}
