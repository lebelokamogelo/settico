//! A question or a form on top of the panel that asked for it.
//!
//! Panels describe what a dialog says. The application draws the frame, dims
//! what is behind it and closes it, so all of them behave the same.

use std::fmt::Debug;

use iced::widget::{button, center, column, container, mouse_area, opaque, row, scrollable};
use iced::{Center, Fill, Size};

use super::{Element, Kind, Ui};
use crate::icon::Icon;
use crate::theme::style::{self, Tone};

/// Limits keyboard focus to the open dialog.
pub const ID: &str = "dialog";

const WIDTH: f32 = 480.0;
const WIDE: f32 = 860.0;
/// Space kept free between a dialog and the edges of the window.
const MARGIN: f32 = 16.0;
const SIDE: f32 = 18.0;

pub struct Dialog<'a, M> {
    title: String,
    hint: String,
    body: Option<Element<'a, M>>,
    actions: Vec<Element<'a, M>>,
    close: Option<&'static str>,
    flush: bool,
    firm: bool,
    wide: bool,
}

impl<'a, M: Clone + Debug + 'a> Dialog<'a, M> {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            hint: String::new(),
            body: None,
            actions: Vec::new(),
            close: None,
            flush: false,
            firm: false,
            wide: false,
        }
    }

    /// Asks before something that cannot be undone.
    pub fn confirm(
        ui: Ui<'a>,
        title: impl Into<String>,
        hint: impl Into<String>,
        label: &'a str,
        message: M,
    ) -> Self {
        Self::new(title).hint(hint).action(ui.button(label, Kind::Danger, Some(message)))
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn body(mut self, body: impl Into<Element<'a, M>>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// For content that brings its own padding, such as lists.
    pub fn flush(mut self) -> Self {
        self.flush = true;
        self
    }

    pub fn action(mut self, action: Element<'a, M>) -> Self {
        self.actions.push(action);
        self
    }

    /// Names the button that closes the dialog. It says "Cancel" otherwise, and
    /// is left out when there is nothing to cancel.
    pub fn close(mut self, label: &'static str) -> Self {
        self.close = Some(label);
        self
    }

    /// Keeps a stray click beside the dialog from answering it.
    pub fn firm(mut self) -> Self {
        self.firm = true;
        self
    }

    /// For content that needs the room, such as a list of files. The hint goes
    /// beside the buttons, which also close it.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    pub fn map<N: 'a>(self, f: impl Fn(M) -> N + Clone + 'a) -> Dialog<'a, N> {
        Dialog {
            title: self.title,
            hint: self.hint,
            body: self.body.map(|body| body.map(f.clone())),
            actions: self.actions.into_iter().map(|action| action.map(f.clone())).collect(),
            close: self.close,
            flush: self.flush,
            firm: self.firm,
            wide: self.wide,
        }
    }
}

/// Room for the content of a dialog in a window of this width.
pub fn content_width(window: f32) -> f32 {
    (window - 2.0 * MARGIN).min(WIDTH) - 2.0 * SIDE
}

/// Draws the dialog and dims everything behind it. `failure` is the reason the
/// last attempt did not work.
pub fn view<'a, M: Clone + Debug + 'a>(
    ui: Ui<'a>,
    window: Size,
    dialog: Dialog<'a, M>,
    failure: Option<&'a str>,
    on_close: M,
) -> Element<'a, M> {
    let mut heading = column![ui.heading(dialog.title)].spacing(4).width(Fill);
    let mut note = None;
    if dialog.wide {
        note = Some(ui.small(dialog.hint));
    } else if !dialog.hint.is_empty() {
        heading = heading.push(ui.dim(dialog.hint));
    }
    let mut header = row![heading].spacing(12);
    if !dialog.firm && !dialog.wide {
        header = header.push(
            button(ui.sized_icon(Icon::Close, Tone::Mute, 16.0))
                .padding(8)
                .style(style::ghost)
                .on_press(on_close.clone()),
        );
    }
    let mut content = column![container(header).padding([0.0, SIDE])].spacing(16);
    if let Some(body) = dialog.body {
        let side = if dialog.flush { 0.0 } else { SIDE };
        // Leaves room for the heading and the buttons in a low window.
        let height = (window.height - 2.0 * MARGIN - 190.0).max(120.0);
        let bar = scrollable::Scrollbar::new().width(6).scroller_width(6).margin(3);
        let body = scrollable(container(body).padding([0.0, side]))
            .width(Fill)
            .direction(scrollable::Direction::Vertical(bar));
        content = content.push(container(body).max_height(height));
    }
    if let Some(reason) = failure {
        let reason = ui.text(reason).style(style::ink(Tone::Critical));
        content = content.push(container(reason).padding([0.0, SIDE]));
    }
    if !dialog.actions.is_empty() || dialog.close.is_some() {
        let label = dialog.close.unwrap_or("Cancel");
        let kind = if dialog.wide { Kind::Quiet } else { Kind::Secondary };
        let mut controls = vec![ui.button(label, kind, Some(on_close.clone()))];
        controls.extend(dialog.actions);
        let note = container(row![].push(note)).width(Fill).clip(true);
        let footer = row![note, ui.actions(controls)].spacing(12).align_y(Center);
        content = content.push(container(footer).padding([0.0, SIDE]));
    }
    let frame = container(content)
        .id(ID)
        .padding([SIDE, 0.0])
        .width(Fill)
        .max_width(if dialog.wide { WIDE } else { WIDTH })
        .style(style::dialog);
    let beside = mouse_area(center(opaque(frame)).padding(MARGIN).style(style::scrim));
    let beside = if dialog.firm { beside } else { beside.on_press(on_close) };
    opaque(beside)
}
