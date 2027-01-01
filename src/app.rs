//! The application shell: navigation, the receipt bar and the theme.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use iced::advanced::widget::operation::{focusable, scope};
use iced::futures::{SinkExt, Stream, StreamExt};
use iced::widget::text::Wrapping;
use iced::widget::{
    Id as WidgetId, button, column, container, operation, responsive, row, scrollable, space, stack,
};
use iced::{Center, Fill, Size, Subscription, Task, keyboard, stream, window};
use iced_runtime::{Action, task};

use crate::config::Config;
use crate::icon::Icon;
use crate::job::{self, Job, Next};
use crate::panels::{self, Effect, Id, Panels, Request, Section, Watch, home};
use crate::sys::{self, Op, Session, desktop};
use crate::theme::style::{self, Tone};
use crate::theme::{Library, Theme, library};
use crate::ui::busy::Key;
use crate::ui::{Busy, Dialog, Element, Kind, Ui, Width, dialog};

pub struct App {
    config: Config,
    library: Library,
    theme: Theme,
    desktop_dark: bool,
    panels: Panels,
    active: Id,
    back: Vec<Id>,
    forward: Vec<Id>,
    /// The panel last open in each section, so the rail returns to it.
    visited: Vec<(Section, Id)>,
    /// What happened last. More than one only while changes overlap.
    receipts: Vec<Receipt>,
    /// Counts changes, so that each result finds the one it belongs to.
    changes: u64,
    /// The changes under way in each panel.
    busy: HashMap<Id, Busy>,
    /// The package operation under way, or the last one until it is dismissed.
    job: Option<Job>,
    focused: bool,
    /// A theme is being edited, which a reload must not interrupt.
    previewing: bool,
}

const STRIP: &str = "strip";

/// What a panel shows while it changes nothing.
static IDLE: Busy = Busy::new();

/// A change, as shown at the bottom of the window.
struct Receipt {
    source: Source,
    text: String,
    state: Progress,
    undo: Option<Op>,
    panel: Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Change(u64),
    /// The package operation.
    Job,
    /// Something to tell that is not about a change of its own.
    Note,
}

enum Progress {
    Running,
    Done,
    Failed(String),
    /// Called off by the user.
    Stopped(String),
}

#[derive(Debug, Clone)]
pub enum Message {
    Panel(panels::Message),
    Open(Id),
    OpenSection(Section),
    Locate(Id, String),
    Refresh(Id),
    Applied(u64, Id, sys::Result<()>),
    /// A change is taking long.
    Lingers(u64, Id),
    /// The button behind a change has shown long enough that it was pressed.
    Released(u64, Id),
    /// The panel shows the result of a change.
    Settled(u64, Id),
    Undo(Source),
    Dismiss(Source),
    CloseDialog,
    Key(keyboard::Event),
    Focused(bool),
    ThemesChanged,
    Desktop(bool),
    Job(job::Message),
    CloseRequested(window::Id),
}

impl App {
    /// Starts on `panel`, or on the one chosen in the preferences.
    pub fn new(panel: Option<Id>) -> (Self, Task<Message>) {
        let config = Config::load();
        let library = Library::load(&library::dir());
        let active = panel.or_else(|| Id::from_key(&config.start)).unwrap_or(Id::Home);
        let theme = Theme::new(library.get_or_default(config.active_theme(true)).clone());
        let mut app = Self {
            config,
            library,
            theme,
            desktop_dark: true,
            panels: Panels::default(),
            active,
            back: Vec::new(),
            forward: Vec::new(),
            visited: Vec::new(),
            receipts: Vec::new(),
            changes: 0,
            busy: HashMap::new(),
            job: None,
            // The compositor says so once it is. A window that opens on another
            // workspace must not start polling before anyone looks at it.
            focused: false,
            previewing: false,
        };
        let first = app.prime(app.panels.load(active));
        let load = Task::batch([
            first,
            app.load_neighbours(active),
            app.preload(),
            app.reveal(active),
            Task::perform(desktop::look(), |look| Message::Desktop(look.dark)),
        ]);
        (app, load)
    }

    pub fn title(&self) -> String {
        format!("{} - Settico", self.active.title())
    }

    pub fn theme(&self) -> Theme {
        self.theme.clone()
    }

    /// Loads a panel first, then its neighbours for their sidebar summaries.
    fn load_section(&self, active: Id) -> Task<Message> {
        let load = self.panels.load(active).map(Message::Panel);
        Task::batch([load, self.load_neighbours(active)])
    }

    fn load_neighbours(&self, active: Id) -> Task<Message> {
        let neighbours = active.section().panels(&self.config).filter(|id| *id != active);
        Task::batch(neighbours.map(|id| self.panels.load(id).map(Message::Panel)))
    }

    /// Loads the first panel before there is a window, so that it opens complete
    /// instead of empty. What takes too long goes on in the background.
    fn prime(&mut self, load: Task<panels::Message>) -> Task<Message> {
        /// Short enough to pass for the time it takes to start.
        const HEAD_START: Duration = Duration::from_millis(250);

        let Some(mut actions) = task::into_stream(load) else { return Task::none() };
        let runtime = tokio::runtime::Handle::current();
        let deadline = tokio::time::Instant::now() + HEAD_START;
        let mut later = Vec::new();
        loop {
            let next =
                runtime.block_on(async { tokio::time::timeout_at(deadline, actions.next()).await });
            match next {
                Ok(Some(Action::Output(message))) => {
                    let effect = self.panels.update(message);
                    later.push(self.settle(self.active, None, effect));
                }
                // Loading a panel has no business with the window.
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    let rest = actions.filter_map(async |action| match action {
                        Action::Output(message) => Some(message),
                        _ => None,
                    });
                    later.push(Task::run(rest, Message::Panel));
                    break;
                }
            }
        }
        Task::batch(later)
    }

    /// Loads the other sections in the background, one after the other.
    ///
    /// Otherwise each would start empty when first opened and jump when its data
    /// arrives. They are spread out so that no panel waits behind all the others.
    fn preload(&self) -> Task<Message> {
        const PAUSE: Duration = Duration::from_millis(300);
        let sections = Section::ordered(&self.config).into_iter();
        let others = sections.filter(|section| *section != self.active.section());
        Task::batch(others.zip(1..).map(|(section, turn)| {
            let panels = section.panels(&self.config);
            let load = Task::batch(panels.map(|id| self.panels.load(id).map(Message::Panel)));
            Task::future(tokio::time::sleep(PAUSE * turn)).discard().chain(load)
        }))
    }

    fn open(&mut self, id: Id) -> Task<Message> {
        if self.active != id {
            self.forward.clear();
            if self.back.len() >= 64 {
                self.back.remove(0);
            }
            self.back.push(self.active);
        }
        self.show_panel(id)
    }

    fn navigate(&mut self, forward: bool) -> Task<Message> {
        let (from, to) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        let Some(id) = from.pop() else { return Task::none() };
        to.push(self.active);
        self.show_panel(id)
    }

    fn show_panel(&mut self, id: Id) -> Task<Message> {
        self.panels.home.remember(id);
        let section = id.section();
        let moved = section != self.active.section();
        self.active = id;
        self.visited.retain(|(known, _)| *known != section);
        self.visited.push((section, id));
        let load =
            if moved { self.load_section(id) } else { self.panels.load(id).map(Message::Panel) };
        Task::batch([self.reveal(id), load])
    }

    /// Scrolls the strip so that `id` is visible. Without this, a panel opened
    /// from search could be selected somewhere out of sight.
    fn reveal(&self, id: Id) -> Task<Message> {
        let panels: Vec<_> = id.section().panels(&self.config).collect();
        let last = panels.len().saturating_sub(1).max(1);
        let position = panels.iter().position(|known| *known == id).unwrap_or(0);
        let x = position as f32 / last as f32;
        operation::snap_to(STRIP, scrollable::RelativeOffset { x, y: 0.0 })
    }

    fn apply_theme(&mut self) {
        let id = self.config.active_theme(self.desktop_dark);
        self.theme = Theme::new(self.library.get_or_default(id).clone());
        self.previewing = false;
    }

    fn reload_themes(&mut self) {
        self.library = Library::load(&library::dir());
        self.apply_theme();
    }

    /// Starts a change. `key` names the control behind it.
    fn run(&mut self, panel: Id, key: Option<Key>, op: Op, undo: Option<Op>) -> Task<Message> {
        /// Long enough for most changes to be over.
        const LINGERS: Duration = Duration::from_millis(120);
        /// Long enough to notice that a button did something.
        const PRESSED: Duration = Duration::from_millis(450);

        self.changes += 1;
        let change = self.changes;
        self.busy.entry(panel).or_default().start(change, key);
        self.tell(Receipt {
            source: Source::Change(change),
            text: op.describe(),
            state: Progress::Running,
            undo,
            panel,
        });
        Task::batch([
            Task::perform(op.apply(), move |result| Message::Applied(change, panel, result)),
            Task::future(async move {
                tokio::time::sleep(LINGERS).await;
                Message::Lingers(change, panel)
            }),
            Task::future(async move {
                tokio::time::sleep(PRESSED).await;
                Message::Released(change, panel)
            }),
        ])
    }

    /// Shows a receipt in place of those that are over.
    fn tell(&mut self, receipt: Receipt) {
        self.receipts.retain(|known| {
            matches!(known.state, Progress::Running) && known.source != receipt.source
        });
        self.receipts.push(receipt);
    }

    fn settle(
        &mut self,
        panel: Id,
        key: Option<Key>,
        effect: Effect<panels::Message>,
    ) -> Task<Message> {
        let mut tasks = vec![effect.task.map(Message::Panel)];
        if let Some(change) = effect.change {
            tasks.push(self.run(panel, key, change.apply, change.undo));
        }
        match effect.request {
            None => {}
            Some(Request::Open(id)) => tasks.push(self.open(id)),
            Some(Request::Find(id, query)) => {
                tasks.push(self.open(id).chain(Task::done(Message::Locate(id, query))))
            }
            Some(Request::Configure(config)) => {
                self.config = *config;
                if let Err(error) = self.config.save() {
                    self.report(panel, error.to_string());
                }
                self.apply_theme();
            }
            Some(Request::PreviewTheme(spec)) => {
                self.theme = Theme::new(*spec);
                self.previewing = true;
            }
            Some(Request::ReloadThemes) => self.reload_themes(),
            Some(Request::Run(session)) => tasks.push(self.start(panel, session)),
            Some(Request::Report(error)) => self.report(panel, error.to_string()),
            Some(Request::Done(text)) => {
                let (source, state) = (Source::Note, Progress::Done);
                self.tell(Receipt { source, text, state, undo: None, panel });
            }
        }
        Task::batch(tasks)
    }

    /// Runs a session in place of the panel that asked for it.
    fn start(&mut self, panel: Id, session: Session) -> Task<Message> {
        if self.job.as_ref().is_some_and(Job::is_running) {
            self.report(panel, "Another package operation is still running".to_owned());
            return Task::none();
        }
        // Home has too much else on it to give up its place.
        let panel = if panel == Id::Home { Id::Updates } else { panel };
        let (job, task) = Job::start(panel, session);
        let text = job.command();
        let (source, state) = (Source::Job, Progress::Running);
        self.tell(Receipt { source, text, state, undo: None, panel });
        self.job = Some(job);
        let open = if self.active == panel { Task::none() } else { self.open(panel) };
        Task::batch([open, task.map(Message::Job)])
    }

    fn job(&mut self, message: job::Message) -> Task<Message> {
        let Some(job) = &mut self.job else { return Task::none() };
        let panel = job.panel;
        let command = job.command();
        let next = job.update(message);
        let closing = job.closing.filter(|_| matches!(next, Next::Finished | Next::Stopped(_)));
        let state = match next {
            Next::Nothing => return Task::none(),
            Next::Finished => Progress::Done,
            Next::Failed(reason) => Progress::Failed(reason),
            Next::Stopped(reason) => {
                self.job = None;
                Progress::Stopped(reason)
            }
            Next::Close => {
                self.job = None;
                return Task::none();
            }
            Next::Retry(session) => return self.start(panel, session),
            Next::Open(id) => return self.open(id),
            Next::Run(cmd) => return self.run(panel, None, cmd.into(), None),
        };
        self.conclude(Receipt { source: Source::Job, text: command, state, undo: None, panel });
        if let Some(window) = closing {
            return window::close(window);
        }
        let mut reload = vec![self.panels.load(panel)];
        if panel != Id::Updates {
            reload.push(self.panels.load(Id::Updates));
        }
        Task::batch(reload).map(Message::Panel)
    }

    /// Closes the window, after a package operation if one is running.
    fn close(&mut self, window: window::Id) -> Task<Message> {
        let Some(job) = self.job.as_mut().filter(|job| job.is_running()) else {
            return window::close(window);
        };
        let panel = job.panel;
        job.closing = Some(window);
        job.stop();
        if self.active == panel { Task::none() } else { self.open(panel) }
    }

    /// Shows how something has ended, in the place where it said it was running.
    fn conclude(&mut self, receipt: Receipt) {
        match self.receipts.iter_mut().find(|known| known.source == receipt.source) {
            Some(known) => *known = receipt,
            None => self.tell(receipt),
        }
    }

    fn report(&mut self, panel: Id, reason: String) {
        self.tell(Receipt {
            source: Source::Note,
            text: String::new(),
            state: Progress::Failed(reason),
            undo: None,
            panel,
        });
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Panel(message) => {
                let (id, key) = (message.id(), message.key());
                let open = self.has_dialog();
                let effect = self.panels.update(message);
                let opened = !open && self.has_dialog();
                if opened {
                    // An old failure is not about this dialog.
                    self.receipts.retain(|r| !matches!(r.state, Progress::Failed(_)));
                }
                let settle = self.settle(id, key, effect);
                if opened {
                    let focus =
                        task::widget(scope(WidgetId::new(dialog::ID), focusable::focus_next()));
                    Task::batch([settle, focus])
                } else {
                    settle
                }
            }
            Message::Locate(id, query) if self.active == id => {
                task::effect(Action::widget(crate::ui::locate::Find::new(query)))
            }
            Message::Locate(..) => Task::none(),
            Message::Open(id) => self.open(id),
            Message::OpenSection(section) => {
                let last = self.visited.iter().find(|(known, _)| *known == section);
                let first = section.panels(&self.config).next();
                match last.map(|(_, id)| *id).or(first) {
                    Some(id) => self.open(id),
                    None => Task::none(),
                }
            }
            Message::Refresh(id) => self.panels.refresh(id).map(Message::Panel),
            Message::Applied(change, panel, result) => {
                let key = self.busy.get(&panel).and_then(|busy| busy.key(change));
                if let Some(key) = key {
                    self.panels.applied(panel, key, result.is_ok());
                }
                let source = Source::Change(change);
                match (self.receipts.iter_mut().find(|known| known.source == source), result) {
                    (Some(receipt), Ok(())) => receipt.state = Progress::Done,
                    (Some(receipt), Err(error)) => {
                        receipt.state = Progress::Failed(error.to_string());
                    }
                    // It has been dismissed, but a failure is still news.
                    (None, Err(error)) => self.report(panel, error.to_string()),
                    (None, Ok(())) => {}
                }
                // Reload on failure too, so that a switch that did not take
                // effect goes back to where it was. The control stays busy until
                // then, or it would show the old state for a moment.
                let reload = self.panels.load(panel).map(Message::Panel);
                let reload = reload.chain(Task::done(Message::Settled(change, panel)));
                let look = Task::perform(desktop::look(), |look| Message::Desktop(look.dark));
                if self.config.follow_desktop { Task::batch([reload, look]) } else { reload }
            }
            Message::Lingers(change, panel) => {
                if let Some(busy) = self.busy.get_mut(&panel) {
                    busy.linger(change);
                }
                Task::none()
            }
            Message::Released(change, panel) => {
                if let Some(busy) = self.busy.get_mut(&panel) {
                    busy.release(change);
                }
                Task::none()
            }
            Message::Settled(change, panel) => {
                if let Some(busy) = self.busy.get_mut(&panel) {
                    busy.finish(change);
                }
                Task::none()
            }
            Message::Undo(source) => {
                let receipt = self.receipts.iter_mut().find(|receipt| receipt.source == source);
                match receipt.and_then(|receipt| Some((receipt.panel, receipt.undo.take()?))) {
                    Some((panel, undo)) => self.run(panel, None, undo, None),
                    None => Task::none(),
                }
            }
            Message::Dismiss(source) => {
                self.receipts.retain(|receipt| receipt.source != source);
                Task::none()
            }
            Message::CloseDialog => {
                if !self.has_dialog() {
                    return Task::none();
                }
                let effect = self.panels.dismiss(self.active);
                self.settle(self.active, None, effect)
            }
            Message::Job(message) => self.job(message),
            Message::CloseRequested(window) => self.close(window),
            Message::Key(event) => self.key(event),
            Message::Focused(focused) => {
                self.focused = focused;
                // Whatever changed in the meantime was not watched.
                if focused {
                    self.panels.load(self.active).map(Message::Panel)
                } else {
                    Task::none()
                }
            }
            Message::ThemesChanged => {
                if !self.previewing {
                    self.reload_themes();
                }
                Task::none()
            }
            Message::Desktop(dark) => {
                let changed = self.desktop_dark != dark;
                self.desktop_dark = dark;
                if changed && self.config.follow_desktop && !self.previewing {
                    self.apply_theme();
                }
                Task::none()
            }
        }
    }

    fn key(&mut self, event: keyboard::Event) -> Task<Message> {
        use keyboard::key::{Key, Named};

        let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
            return Task::none();
        };
        // Only the dialog takes part while one is open.
        if self.has_dialog() {
            let dialog = WidgetId::new(dialog::ID);
            return match key.as_ref() {
                Key::Named(Named::Tab) if modifiers.is_empty() => {
                    task::widget(scope(dialog, focusable::focus_next()))
                }
                Key::Named(Named::Tab) if modifiers == keyboard::Modifiers::SHIFT => {
                    task::widget(scope(dialog, focusable::focus_previous()))
                }
                _ => Task::none(),
            };
        }
        match key.as_ref() {
            Key::Named(Named::ArrowLeft) if modifiers == keyboard::Modifiers::ALT => {
                self.navigate(false)
            }
            Key::Named(Named::ArrowRight) if modifiers == keyboard::Modifiers::ALT => {
                self.navigate(true)
            }
            Key::Character("k" | "f") if modifiers.command() => {
                let open = self.open(Id::Home);
                Task::batch([open, operation::focus(home::SEARCH)])
            }
            Key::Named(Named::Tab) if modifiers.is_empty() => operation::focus_next(),
            Key::Named(Named::Tab) if modifiers == keyboard::Modifiers::SHIFT => {
                operation::focus_previous()
            }
            // Alt and a number open a section, in the order of the rail.
            Key::Character(digit) if modifiers.alt() => {
                let sections = Section::ordered(&self.config);
                let section = digit
                    .parse::<usize>()
                    .ok()
                    .and_then(|number| sections.get(number.checked_sub(1)?).copied());
                match section {
                    Some(section) => self.update(Message::OpenSection(section)),
                    None => Task::none(),
                }
            }
            _ => Task::none(),
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let events = iced::event::listen_with(|event, _, _| match event {
            iced::Event::Window(window::Event::Focused) => Some(Message::Focused(true)),
            iced::Event::Window(window::Event::Unfocused) => Some(Message::Focused(false)),
            // A field that has the focus would keep this key to itself.
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            }) => Some(Message::CloseDialog),
            _ => None,
        });
        let keys = keyboard::listen().map(Message::Key);
        let themes = Subscription::run(watch_themes);
        // A settings window is often left open behind others. It should cost
        // nothing there.
        let watch = match self.panels.watch(self.active) {
            _ if !self.focused => Subscription::none(),
            Watch::Never => Subscription::none(),
            Watch::Every(period) => {
                iced::time::every(period).with(self.active).map(|(id, _)| Message::Refresh(id))
            }
            Watch::Command(command) => Subscription::run_with(command, watch_command)
                .with(self.active)
                .map(|(id, ())| Message::Refresh(id)),
        };
        let panel = self.panels.events(self.active).map(Message::Panel);
        let close = window::close_requests().map(Message::CloseRequested);
        let tick = match &self.job {
            Some(job) if job.is_running() => {
                iced::time::every(Duration::from_secs(1)).map(|_| Message::Job(job::Message::Tick))
            }
            _ => Subscription::none(),
        };
        Subscription::batch([events, keys, themes, watch, panel, close, tick])
    }

    pub fn view(&self) -> Element<'_, Message> {
        responsive(|size| self.shell(size)).into()
    }

    /// The dialog of the open panel. A package operation takes the panel's place.
    fn dialog(&self, window: f32) -> Option<Dialog<'_, Message>> {
        if self.job.as_ref().is_some_and(|job| job.panel == self.active) {
            return None;
        }
        let ui = self.dialog_ui(window);
        self.panels.dialog(self.active, ui).map(|dialog| dialog.map(Message::Panel))
    }

    fn busy(&self) -> &Busy {
        self.busy.get(&self.active).unwrap_or(&IDLE)
    }

    fn dialog_ui(&self, window: f32) -> Ui<'_> {
        Ui {
            theme: &self.theme,
            config: &self.config,
            library: &self.library,
            busy: self.busy(),
            width: Width::of(window),
            content: dialog::content_width(window),
        }
    }

    fn has_dialog(&self) -> bool {
        self.dialog(0.0).is_some()
    }

    /// Lays the window out for its size. Public so that it can be rendered
    /// without a window.
    pub fn shell(&self, size: Size) -> Element<'_, Message> {
        let width = Width::of(size.width);
        let m = self.theme.metrics();
        let alone = self.active.section() == Section::Home;
        let rail = if width == Width::Narrow { 0.0 } else { m.rail_width };
        let sidebar = if width == Width::Wide && !alone { m.sidebar_width } else { 0.0 };
        let content = size.width - rail - sidebar - 2.0 * Ui::side_padding(m, width);
        let ui = Ui {
            theme: &self.theme,
            config: &self.config,
            library: &self.library,
            busy: self.busy(),
            width,
            content,
        };

        let here = self.job.as_ref().filter(|job| job.panel == self.active);
        let content = match here {
            Some(job) => job.view(ui).map(Message::Job),
            None => self.panels.view(self.active, ui).map(Message::Panel),
        };
        let mut page = column![content].width(Fill).height(Fill);
        let elsewhere = self.job.as_ref().filter(|job| here.is_none() && job.is_running());
        if let Some(job) = elsewhere {
            page = page.push(self.reminder(ui, job));
        }
        // The reminder says the same and more.
        let repeats = |receipt: &Receipt| {
            elsewhere.is_some()
                && receipt.source == Source::Job
                && matches!(receipt.state, Progress::Running)
        };
        for receipt in &self.receipts {
            let shown = self.config.receipt || matches!(receipt.state, Progress::Failed(_));
            if shown && !repeats(receipt) {
                page = page.push(self.receipt(ui, receipt));
            }
        }
        let page = container(page).style(style::content).width(Fill).height(Fill);

        let window: Element<'_, Message> = match width {
            Width::Wide if alone => row![self.rail(ui), page].into(),
            Width::Wide => row![self.rail(ui), self.sidebar(ui), page].into(),
            Width::Medium if alone => row![self.rail(ui), page].into(),
            Width::Medium => row![self.rail(ui), column![self.strip(ui), page]].into(),
            Width::Narrow if alone => column![page, self.rail(ui)].into(),
            Width::Narrow => column![self.strip(ui), page, self.rail(ui)].into(),
        };
        let failure = self.receipts.iter().rev().find_map(|receipt| match &receipt.state {
            Progress::Failed(reason) if receipt.panel == self.active => Some(reason.as_str()),
            _ => None,
        });
        let dialog = self.dialog(size.width).map(|dialog| {
            let ui = self.dialog_ui(size.width);
            dialog::view(ui, size, dialog, failure, Message::CloseDialog)
        });
        // Always a stack, so that the panel keeps its scroll position.
        stack![window].push(dialog).width(Fill).height(Fill).into()
    }

    /// Sections. A column on the left, or a bar at the bottom when narrow.
    fn rail<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let narrow = ui.width == Width::Narrow;
        let labels = self.theme.spec().rail_labels;
        let sections = Section::ordered(&self.config);
        // Honour a custom order that puts System anywhere else.
        let dock_system = sections.last() == Some(&Section::System);
        let mut items = sections.into_iter().map(|section| {
            let on = section == self.active.section();
            let tone = if on { Tone::Accent } else { Tone::Mute };
            let mut content = column![ui.icon(section.icon(), tone)].spacing(5).align_x(Center);
            if labels {
                content = content.push(
                    ui.strong(section.title())
                        .size(ui.metrics().text_size - 3.0)
                        .style(style::rail_label(on))
                        .wrapping(Wrapping::None),
                );
            }
            let item = button(container(content).center_x(Fill).center_y(Fill))
                .padding(0)
                .style(style::rail_item(on))
                .on_press(Message::OpenSection(section))
                .width(Fill);
            item.height(if narrow { 54.0 } else { ui.d(58.0) }).into()
        });
        if narrow {
            container(row(items).spacing(2)).padding([6, 8]).style(style::rail).width(Fill).into()
        } else {
            let bottom = dock_system.then(|| items.next_back().unwrap());
            let mut rail = column(items).spacing(4);
            if let Some(system) = bottom {
                rail = rail.push(space().height(Fill)).push(system);
            }
            container(rail)
                .padding([14, 10])
                .style(style::rail)
                .width(ui.metrics().rail_width)
                .height(Fill)
                .into()
        }
    }

    /// Panels of the section with their current state.
    fn sidebar<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let section = self.active.section();
        let items = section.panels(&self.config).map(|id| {
            let on = id == self.active;
            let tone = if on { Tone::Accent } else { Tone::Mute };
            let mut labels = column![ui.strong(id.title()).wrapping(Wrapping::None)].spacing(1);
            let job = self.job.as_ref().filter(|job| job.panel == id);
            let summary = job.map_or_else(|| self.panels.summary(id), Job::summary);
            if !summary.is_empty() {
                let tone = if on { Tone::Dim } else { Tone::Mute };
                labels =
                    labels.push(ui.small(summary).style(style::ink(tone)).wrapping(Wrapping::None));
            }
            let labels = container(labels).width(Fill).clip(true);
            button(row![ui.icon(id.icon(), tone), labels].spacing(14).align_y(Center))
                .padding([ui.d(10.0), 12.0])
                .width(Fill)
                .style(style::nav(on))
                .on_press(Message::Open(id))
                .into()
        });
        let heading = container(ui.heading(section.title())).padding(iced::Padding {
            top: 0.0,
            right: 12.0,
            bottom: 14.0,
            left: 12.0,
        });
        let content = column![heading, column(items).spacing(2)].padding([22, 14]);
        container(scrollable(content).height(Fill))
            .style(style::sidebar)
            .width(ui.metrics().sidebar_width)
            .height(Fill)
            .into()
    }

    /// The sidebar for windows without room for one: a row that scrolls.
    fn strip<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let items = self.active.section().panels(&self.config).map(|id| {
            let on = id == self.active;
            let tone = if on { Tone::Accent } else { Tone::Mute };
            let label = ui.strong(id.title()).wrapping(Wrapping::None);
            button(row![ui.icon(id.icon(), tone), label].spacing(10).align_y(Center))
                .padding([ui.d(11.0), 14.0])
                .style(style::nav(on))
                .on_press(Message::Open(id))
                .into()
        });
        let bar = scrollable::Scrollbar::new().width(0).scroller_width(0);
        let strip = scrollable(row(items).spacing(4).padding([10, 14]))
            .id(STRIP)
            .direction(scrollable::Direction::Horizontal(bar))
            .width(Fill);
        container(strip).style(style::sidebar).width(Fill).into()
    }

    /// Keeps a package operation in sight while another panel is open.
    fn reminder<'a>(&'a self, ui: Ui<'a>, job: &'a Job) -> Element<'a, Message> {
        let mark = match job.asks() {
            true => ui.sized_icon(Icon::Package, Tone::Warning, 18.0),
            false => ui.spinner(Tone::Accent, 18.0),
        };
        let content = row![
            mark,
            ui.strong(job.summary()).width(Fill),
            ui.button("Show", Kind::Link, Some(Message::Open(job.panel))),
        ]
        .spacing(14)
        .align_y(Center);
        let side = Ui::side_padding(ui.metrics(), ui.width);
        let bar = container(content).padding([ui.d(4.0), side]).width(Fill).align_y(Center);
        column![ui.divider(), bar].into()
    }

    fn receipt<'a>(&'a self, ui: Ui<'a>, receipt: &'a Receipt) -> Element<'a, Message> {
        let (label, text, tone) = match &receipt.state {
            Progress::Running => ("Running", receipt.text.as_str(), Tone::Dim),
            Progress::Done => ("Last change", receipt.text.as_str(), Tone::Live),
            Progress::Failed(reason) => ("Not changed", reason.as_str(), Tone::Critical),
            Progress::Stopped(reason) => ("Not changed", reason.as_str(), Tone::Dim),
        };
        // A command can be cut short, its start says enough. The end of an error
        // is often the part that matters, so errors get all the lines they need.
        let wrapping = match &receipt.state {
            Progress::Failed(_) => Wrapping::WordOrGlyph,
            _ => Wrapping::None,
        };
        let text = container(ui.mono(text).style(style::ink(tone)).wrapping(wrapping))
            .width(Fill)
            .clip(true);
        let running = matches!(receipt.state, Progress::Running);
        let spinner = running.then(|| ui.spinner(Tone::Accent, 14.0));
        let mut content = row![].push(spinner).spacing(14).align_y(Center);
        if ui.width != Width::Narrow {
            content = content.push(ui.small(label));
        }
        content = content.push(text);
        if receipt.undo.is_some() && matches!(receipt.state, Progress::Done) {
            content =
                content.push(ui.button("Undo", Kind::Link, Some(Message::Undo(receipt.source))));
        }
        content = content.push(
            button(ui.sized_icon(Icon::Close, Tone::Mute, 16.0))
                .padding(8)
                .style(style::ghost)
                .on_press(Message::Dismiss(receipt.source)),
        );
        let side = Ui::side_padding(ui.metrics(), ui.width);
        let bar = container(content).padding([ui.d(8.0), side]).width(Fill).align_y(Center);
        column![ui.divider(), bar].into()
    }
}

/// Signals whenever a theme file is added, edited or removed.
///
/// Modification times are compared on a timer. That works the same for editors
/// that write in place and those that replace the file, and for themes behind
/// symlinks, all of which need special care with inotify.
fn watch_themes() -> impl Stream<Item = Message> {
    type Stamp = Vec<(PathBuf, Option<std::time::SystemTime>)>;

    fn stamp() -> Stamp {
        let mut stamp: Stamp = library::files(&library::dir())
            .into_iter()
            .map(|path| {
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                (path, modified)
            })
            .collect();
        stamp.sort();
        stamp
    }

    stream::channel(1, async |mut output| {
        let mut known = stamp();
        loop {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let current = stamp();
            if current != known {
                known = current;
                let _ = output.send(Message::ThemesChanged).await;
            }
        }
    })
}

/// Runs a monitoring command and signals when it reports something.
///
/// These tools print bursts of lines for a single event, so a signal is held
/// back until the burst is over.
fn watch_command(command: &&'static [&'static str]) -> impl Stream<Item = ()> + use<> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let command = *command;
    stream::channel(1, async move |mut output| {
        let [program, args @ ..] = command else { return };
        let child = tokio::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let Ok(mut child) = child else { return };
        let Some(stdout) = child.stdout.take() else { return };
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(_)) = lines.next_line().await {
            let quiet = Duration::from_millis(250);
            while let Ok(Ok(Some(_))) = tokio::time::timeout(quiet, lines.next_line()).await {}
            let _ = output.send(()).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_test::Simulator;

    const SIZES: [(&str, Size); 3] = [
        ("wide", Size::new(1516.0, 800.0)),
        ("half", Size::new(752.0, 800.0)),
        ("narrow", Size::new(400.0, 800.0)),
    ];

    fn app() -> App {
        let library = Library::load(std::path::Path::new(""));
        App {
            config: Config::default(),
            theme: Theme::new(library.get_or_default(library::DEFAULT).clone()),
            library,
            desktop_dark: true,
            panels: Panels::default(),
            active: Id::Home,
            back: Vec::new(),
            forward: Vec::new(),
            visited: Vec::new(),
            receipts: Vec::new(),
            changes: 0,
            busy: HashMap::new(),
            job: None,
            focused: true,
            previewing: false,
        }
    }

    /// Runs a task to completion and feeds its messages back, as the runtime would.
    async fn drive(app: &mut App, task: Task<Message>) {
        let mut pending = vec![task];
        while let Some(task) = pending.pop() {
            let Some(mut actions) = task::into_stream(task) else { continue };
            while let Some(action) = actions.next().await {
                if let Action::Output(message) = action {
                    pending.push(app.update(message));
                }
            }
        }
    }

    fn simulate(app: &App, size: Size) -> Simulator<'_, Message, Theme> {
        let settings = iced::Settings {
            default_font: app.theme.font(iced::font::Weight::Normal),
            ..iced::Settings::default()
        };
        Simulator::with_size(settings, size, app.shell(size))
    }

    #[tokio::test]
    async fn navigating_back_and_forward_preserves_the_branch() {
        let mut app = app();
        let _ = app.open(Id::Network);
        let _ = app.open(Id::Displays);
        let _ = app.navigate(false);
        assert_eq!(app.active, Id::Network);
        let _ = app.navigate(true);
        assert_eq!(app.active, Id::Displays);
        let _ = app.navigate(false);
        let _ = app.open(Id::Power);
        let _ = app.navigate(true);
        assert_eq!(app.active, Id::Power);
    }

    #[test]
    fn every_panel_renders_at_every_size_before_it_has_loaded() {
        let mut app = app();
        for id in Id::ALL {
            app.active = *id;
            for (_, size) in SIZES {
                simulate(&app, size).snapshot(&app.theme).unwrap();
            }
        }
    }

    #[test]
    fn navigation_remembers_the_panel_of_each_section() {
        let mut app = app();
        let _ = app.update(Message::Open(Id::Sound));
        let _ = app.update(Message::Open(Id::Firewall));
        let _ = app.update(Message::OpenSection(Section::Devices));
        assert_eq!(app.active, Id::Sound);
        let _ = app.update(Message::OpenSection(Section::Desktop));
        assert_eq!(app.active, Section::Desktop.panels(&app.config).next().unwrap());
    }

    #[test]
    fn switching_the_kind_of_services_does_not_move_the_switch() {
        use panels::services::Message as Services;

        let place = |app: &App, size: Size| {
            let mut ui = simulate(app, size);
            ["System", "Yours", "Running"].map(|label| ui.find(label).unwrap().bounds())
        };
        for (_, size) in SIZES {
            let mut app = app();
            app.active = Id::Services;
            let known = Services::Loaded(sys::services::Scope::System, Ok(Vec::new()));
            let _ = app.update(Message::Panel(panels::Message::Services(known)));
            let before = place(&app, size);
            // The other list has not been read yet, which is the worst case.
            let switch = Services::Scope(sys::services::Scope::User);
            let _ = app.update(Message::Panel(panels::Message::Services(switch)));
            assert_eq!(before, place(&app, size));
        }
    }

    #[test]
    fn the_first_panel_is_complete_when_the_window_opens() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _context = runtime.enter();
        let mut app = app();
        app.active = Id::Mirrors;
        assert!(simulate(&app, SIZES[1].1).find("Reading from the system").is_ok());
        let _ = app.prime(app.panels.load(Id::Mirrors));
        assert!(simulate(&app, SIZES[1].1).find("Reading from the system").is_err());
    }

    #[test]
    fn a_slow_tool_does_not_keep_the_window_from_opening() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _context = runtime.enter();
        let mut app = app();
        app.active = Id::Updates;
        let slow = Task::future(async {
            tokio::time::sleep(Duration::from_millis(900)).await;
            panels::Message::Updates(panels::updates::Message::Loaded(Ok(Vec::new()), 0))
        });
        let started = std::time::Instant::now();
        let rest = app.prime(slow);
        assert!(started.elapsed() < Duration::from_millis(700));
        assert!(simulate(&app, SIZES[1].1).find("No updates in the last check").is_err());
        // It is not lost, only late.
        runtime.block_on(drive(&mut app, rest));
        assert!(simulate(&app, SIZES[1].1).find("No updates in the last check").is_ok());
    }

    #[test]
    fn undo_is_offered_once() {
        let mut app = app();
        let write = |value: &str| Op::from(sys::Cmd::new("true").arg(value));
        let _ = app.run(Id::Power, None, write("new"), Some(write("old")));
        let _ = app.update(Message::Applied(1, Id::Power, Ok(())));
        let _ = app.update(Message::Undo(Source::Change(1)));
        let [receipt] = app.receipts.as_slice() else { panic!("one change, one receipt") };
        assert_eq!(receipt.text, "true old");
        assert!(receipt.undo.is_none());
    }

    #[test]
    fn failures_are_shown_with_their_reason() {
        let mut app = app();
        let _ = app.run(Id::Power, None, sys::Cmd::new("false").into(), None);
        let _ = app.update(Message::Applied(1, Id::Power, Err(sys::Error::new("No permission"))));
        let mut ui = simulate(&app, SIZES[0].1);
        assert!(ui.find("No permission").is_ok());
    }

    #[test]
    fn overlapping_changes_keep_their_own_outcome() {
        let mut app = app();
        let change = |name: &str| Op::from(sys::Cmd::new("true").arg(name));
        let _ = app.run(Id::Power, None, change("first"), None);
        let _ = app.run(Id::Power, None, change("second"), Some(change("back")));
        let _ = app.update(Message::Applied(1, Id::Power, Err(sys::Error::new("No permission"))));
        let state = |app: &App, index: usize| match &app.receipts[index].state {
            Progress::Running => "running",
            Progress::Failed(_) => "failed",
            _ => "done",
        };
        assert_eq!((state(&app, 0), state(&app, 1)), ("failed", "running"));
        let _ = app.update(Message::Applied(2, Id::Power, Ok(())));
        assert_eq!((state(&app, 0), state(&app, 1)), ("failed", "done"));
        assert!(app.receipts[1].undo.is_some());
        // The next change takes the place of both.
        let _ = app.run(Id::Power, None, change("third"), None);
        assert_eq!(app.receipts.len(), 1);
        // A failure is told even if nobody follows the change any more.
        let _ = app.update(Message::Dismiss(Source::Change(3)));
        let _ = app.update(Message::Applied(3, Id::Power, Err(sys::Error::new("Too late"))));
        assert!(simulate(&app, SIZES[0].1).find("Too late").is_ok());
    }

    #[test]
    fn a_control_waits_until_its_change_shows() {
        let (_, id, messages) = dialogs().into_iter().find(|(n, ..)| *n == "service").unwrap();
        let mut app = with_dialog(id, messages);
        let press = |app: &App| -> Option<Message> {
            let mut ui = simulate(app, SIZES[0].1);
            let _ = ui.click("Restart").unwrap();
            ui.into_messages().next()
        };
        let restart = press(&app).expect("the button works");
        let _ = app.update(restart);
        assert!(press(&app).is_none(), "a second press must not start it again");
        assert!(!app.busy().lingers());
        let _ = app.update(Message::Lingers(1, id));
        assert!(app.busy().lingers() && press(&app).is_none());
        let _ = app.update(Message::Applied(1, id, Err(sys::Error::new("Timed out"))));
        assert!(press(&app).is_none(), "the panel still shows what was before");
        let _ = app.update(Message::Settled(1, id));
        assert!(app.busy().is_empty());
        assert!(press(&app).is_none(), "the press itself shows for a moment");
        let _ = app.update(Message::Released(1, id));
        assert!(press(&app).is_some(), "it can be tried again");
    }

    #[test]
    fn connecting_keeps_its_dialog_until_it_has_worked() {
        let (_, id, messages) = dialogs().into_iter().find(|(n, ..)| *n == "wifi-saved").unwrap();
        let mut app = with_dialog(id, messages);
        let up = panels::network::Message::Up("Home".into());
        let up = Message::Panel(panels::Message::Network(up));
        let _ = app.update(up.clone());
        assert!(app.has_dialog());
        let _ = app.update(Message::Applied(1, id, Err(sys::Error::new("Out of range"))));
        assert!(app.has_dialog());
        assert!(simulate(&app, SIZES[0].1).find("Out of range").is_ok());
        let _ = app.update(up);
        let _ = app.update(Message::Applied(2, id, Ok(())));
        assert!(!app.has_dialog());
    }

    #[test]
    fn a_change_in_one_panel_does_not_hold_up_another() {
        let mut app = app();
        let _ = app.run(Id::Power, None, sys::Cmd::new("true").into(), None);
        app.active = Id::Power;
        assert!(!app.busy().is_empty());
        app.active = Id::Sound;
        assert!(app.busy().is_empty());
    }

    #[test]
    fn system_docks_only_when_last_on_the_vertical_rail() {
        let mut app = app();
        app.active = Id::Sound;
        let position = |app: &App, size| simulate(app, size).find("System").unwrap().bounds().y;
        for (_, size) in &SIZES[..2] {
            assert!(position(&app, *size) > size.height - 80.0);
        }
        app.config.sections = vec!["system".to_owned()];
        assert!(position(&app, SIZES[0].1) < 80.0);
    }

    #[test]
    fn checking_for_updates_says_so() {
        use panels::updates::Message as Updates;

        let mut app = app();
        app.active = Id::Updates;
        let send = |app: &mut App, message| {
            let _ = app.update(Message::Panel(panels::Message::Updates(message)));
        };
        send(&mut app, Updates::Loaded(Err(sys::Error::new("offline")), 0));
        let mut ui = simulate(&app, SIZES[0].1);
        assert!(ui.find("Could not verify available updates. offline").is_ok());
        assert!(ui.find("No updates in the last check").is_err());
        drop(ui);
        send(&mut app, Updates::Loaded(Ok(Vec::new()), 0));
        send(&mut app, Updates::Check);
        for (_, size) in SIZES {
            assert!(simulate(&app, size).find("Checking for updates").is_ok());
            assert!(simulate(&app, size).find("No updates in the last check").is_err());
        }
        send(&mut app, Updates::Checked(Ok(Vec::new())));
        assert!(simulate(&app, SIZES[0].1).find("No updates in the last check").is_ok());
    }

    /// Recordings of pacman, cut where the program waited or was busy.
    fn stages() -> Vec<(&'static str, Job)> {
        let upgrade = include_bytes!("sys/fixtures/upgrade.raw").as_slice();
        let until = |mark: &str, share: f32| {
            let start = upgrade.windows(mark.len()).position(|w| w == mark.as_bytes()).unwrap();
            let start = start + mark.len();
            start + ((upgrade.len() - start) as f32 * share) as usize
        };
        let job = |output: &[u8]| Job::recorded(Id::Updates, sys::packages::upgrade(), output);
        let exit = |mut job: Job, code: i32| {
            let event = sys::session::Event::Exited(Some(code));
            let _ = job.update(job::Message::Event(event));
            job
        };
        let question = b":: Synchronizing package databases...\r\n:: Replace \
            pipewire-media-session with extra/wireplumber? [Y/n] ";
        let provider = include_bytes!("sys/fixtures/provider.raw");
        let choice = provider.windows(3).position(|w| w == b"1):").unwrap() + 3;
        vec![
            ("password", job(b"")),
            ("preparing", job(b":: Synchronizing package databases...\r\n")),
            ("question", job(question)),
            ("choice", job(&provider[..choice])),
            ("review", job(&upgrade[..until("Proceed with installation? [Y/n] ", 0.0)])),
            ("downloading", job(&upgrade[..until("Retrieving packages...", 0.45)])),
            ("checking", job(&upgrade[..until("checking package integrity", 0.0)])),
            ("installing", job(&upgrade[..until("(3/4) upgrading bat", 0.0)])),
            ("finishing", job(upgrade)),
            ("done", exit(job(upgrade), 0)),
            ("failed", exit(job(include_bytes!("sys/fixtures/unreachable.raw")), 1)),
        ]
    }

    #[test]
    fn every_stage_of_a_job_renders_at_every_size() {
        let mut app = app();
        app.active = Id::Updates;
        for (_, job) in stages() {
            app.job = Some(job);
            for (_, size) in SIZES {
                simulate(&app, size).snapshot(&app.theme).unwrap();
            }
        }
    }

    #[test]
    fn a_job_takes_the_place_of_its_panel_only() {
        let mut app = app();
        app.job = stages().into_iter().find(|(name, _)| *name == "review").map(|(_, job)| job);
        app.active = Id::Updates;
        assert!(simulate(&app, SIZES[1].1).find("Yes, install").is_ok());
        app.active = Id::Mirrors;
        let mut ui = simulate(&app, SIZES[1].1);
        assert!(ui.find("Yes, install").is_err());
        assert!(ui.find("Waiting for you").is_ok());
    }

    #[tokio::test]
    async fn sessions_run_in_the_window() {
        let script = "printf 'Packages (1) tree-2.2-1\\n\\n:: Processing package changes...\\n\
            (1/1) installing tree [##] 100%%\\n'";
        let session = |script: &str| {
            Session::new(sys::Cmd::new("sh").args(["-c", script]), "Testing", "Tested")
        };
        let mut app = app();
        let task = app.start(Id::Home, session(script));
        // Home gives way to the panel that packages belong to.
        assert_eq!(app.active, Id::Updates);
        assert!(app.job.as_ref().unwrap().is_running());
        let _ = app.start(Id::Firewall, session("true"));
        let receipt = app.receipts.last().unwrap();
        assert!(matches!(&receipt.state, Progress::Failed(text) if text.contains("still running")));

        drive(&mut app, task).await;
        assert!(!app.job.as_ref().unwrap().is_running());
        assert!(app.receipts.iter().any(|receipt| {
            receipt.source == Source::Job && matches!(receipt.state, Progress::Done)
        }));
        assert!(simulate(&app, SIZES[1].1).find("tree installed").is_ok());
        let _ = app.update(Message::Job(job::Message::Close));
        assert!(app.job.is_none());

        let task = app.start(Id::Firewall, session("echo 'error: target not found: nope'; exit 1"));
        drive(&mut app, task).await;
        assert!(simulate(&app, SIZES[1].1).find("nope was not found").is_ok());
    }

    #[tokio::test]
    async fn closing_the_window_waits_for_packages() {
        let mut app = app();
        let window = window::Id::unique();
        let installing = b":: Processing package changes...\r\n(1/2) upgrading bat [#] 100%\r\n";
        app.job = Some(Job::recorded(Id::Updates, sys::packages::upgrade(), installing));
        let _ = app.update(Message::CloseRequested(window));
        assert_eq!(app.active, Id::Updates);
        assert!(app.job.as_ref().unwrap().is_running());
        assert!(simulate(&app, SIZES[1].1).find("The window closes when this is done").is_ok());
        let exit = job::Message::Event(sys::session::Event::Exited(Some(0)));
        let mut actions = task::into_stream(app.update(Message::Job(exit))).unwrap();
        let closed = matches!(
            actions.next().await,
            Some(Action::Window(iced_test::runtime::window::Action::Close(id))) if id == window
        );
        assert!(closed);
    }

    /// Opens no panel on an empty page once the background loading is through.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a running desktop"]
    async fn preloading_fills_every_panel() {
        let mut app = app();
        let load = Task::batch([app.load_section(Id::Home), app.preload()]);
        drive(&mut app, load).await;
        for id in Id::ALL {
            app.active = *id;
            let loading = simulate(&app, SIZES[0].1).find("Reading from the system").is_ok();
            assert!(!loading, "{} is still empty", id.key());
        }
    }

    /// Every dialog: a name, its panel, and the messages that open it.
    fn dialogs() -> Vec<(&'static str, Id, Vec<panels::Message>)> {
        use crate::sys::files::{self, Entry};
        use crate::sys::hypr::{Animated, Animation};
        use crate::sys::network::{AccessPoint, Connection, Network, Security};
        use crate::ui::files::PickMessage;
        use panels::Message as P;
        use panels::{accounts, apps, bluetooth, displays, firewall, keyboard, language, network};
        use panels::{animations, wallpaper};
        use panels::{services, shortcuts, theme, time, vpn, windows};
        use std::collections::HashMap;

        let point = |ssid: &str, security| AccessPoint {
            ssid: ssid.into(),
            signal: 70,
            security,
            active: false,
            five_ghz: true,
        };
        let connection = |name: &str, kind: &str| Connection {
            uuid: name.into(),
            name: name.into(),
            kind: kind.into(),
            autoconnect: true,
            active: false,
        };
        let known = Network {
            wifi_present: true,
            wifi_enabled: true,
            access_points: vec![
                point("Cafe", Security::Psk),
                point("Office", Security::Enterprise),
                point("Library", Security::Open),
                point("Home", Security::Psk),
            ],
            connections: vec![connection("Home", "802-11-wireless"), connection("Work VPN", "vpn")],
            ..Network::default()
        };
        let wifi = |message| {
            let loaded = network::Message::Loaded(Box::new(Ok(known.clone())));
            vec![P::Network(loaded), P::Network(message)]
        };
        let select = |ssid: &str| wifi(network::Message::Select(ssid.into()));
        let tunnel = |message| {
            let login = crate::sys::vpn::Login { username: "ada".into(), needs_password: true };
            let logins = HashMap::from([("Work VPN".to_owned(), login)]);
            let loaded = vpn::Message::Loaded(Box::new(Ok(known.clone())), logins);
            vec![P::Vpn(loaded), P::Vpn(message)]
        };
        let service = crate::sys::services::Service {
            unit: "sshd.service".into(),
            description: "OpenSSH Daemon".into(),
            active: true,
            failed: false,
            state: "enabled".into(),
        };
        let listed = services::Message::Loaded(sys::services::Scope::System, Ok(vec![service]));
        let spec = Library::load(std::path::Path::new("")).get_or_default("").clone();
        let ask = |a: &str| (a.to_owned(), a.to_owned());
        let (device, name) = ask("Headphones");
        let monitor = serde_json::from_value(serde_json::json!({
            "name": "eDP-1", "make": "AU", "model": "0x3DA3", "width": 1920, "height": 1080,
            "refreshRate": 60.038, "x": 0, "y": 0, "scale": 1.25, "transform": 0,
            "disabled": false, "mirrorOf": "none", "availableModes": ["1920x1080@60.04Hz"]
        }))
        .unwrap();
        // A folder with more in it than the list has room for.
        let folder = |dir: PathBuf, names: &[&str]| {
            let entry = |name: &str, folder| Entry {
                name: name.into(),
                path: dir.join(name),
                folder,
                size: 48_213,
                modified: Some(std::time::SystemTime::UNIX_EPOCH),
            };
            let mut entries: Vec<_> =
                ["Archive", "Projects", "Work"].map(|name| entry(name, true)).into();
            entries.extend(names.iter().map(|name| entry(name, false)));
            entries.extend((1..12).map(|n| entry(&format!("copy-{n}-{}", names[0]), false)));
            PickMessage::Read(dir.clone(), Ok(entries))
        };
        let office = files::downloads().join("office-with-a-rather-long-name.ovpn");
        let animated = |leaf: &str| Animated {
            leaf: leaf.into(),
            overridden: true,
            spec: Animation {
                enabled: true,
                speed: 3.0,
                bezier: "quick".into(),
                style: "slide".into(),
            },
        };
        let animations =
            Ok((vec![animated("global"), animated("workspaces")], vec!["quick".to_owned()]));
        let paper = sys::desktop::Wallpaper { path: "/a.png".into(), fit: "cover".into() };
        vec![
            (
                "animation",
                Id::Animations,
                vec![
                    P::Animations(animations::Message::Loaded(animations)),
                    P::Animations(animations::Message::Edit("workspaces")),
                ],
            ),
            (
                "wallpaper",
                Id::Wallpaper,
                vec![
                    P::Wallpaper(wallpaper::Message::Loaded(paper, Vec::new())),
                    P::Wallpaper(wallpaper::Message::Browse),
                    P::Wallpaper(wallpaper::Message::Pick(folder(
                        files::pictures(),
                        &["Mountains.png", "Sea.jpg"],
                    ))),
                ],
            ),
            ("wifi-password", Id::Network, select("Cafe")),
            ("wifi-enterprise", Id::Network, select("Office")),
            ("wifi-open", Id::Network, select("Library")),
            ("wifi-saved", Id::Network, select("Home")),
            (
                "wifi-forget",
                Id::Network,
                wifi(network::Message::AskForget("a".into(), "Home".into())),
            ),
            ("vpn-login", Id::Vpn, tunnel(vpn::Message::Set("Work VPN".into(), true))),
            ("vpn-import", Id::Vpn, {
                let listing = folder(
                    files::downloads(),
                    &["home.conf", "office-with-a-rather-long-name.ovpn"],
                );
                let mut messages = tunnel(vpn::Message::Adding);
                messages.push(P::Vpn(vpn::Message::Pick(listing)));
                messages.push(P::Vpn(vpn::Message::Pick(PickMessage::Select(office))));
                messages
            }),
            ("vpn-remove", Id::Vpn, tunnel(vpn::Message::AskRemove("a".into(), "Work VPN".into()))),
            (
                "bluetooth",
                Id::Bluetooth,
                vec![P::Bluetooth(bluetooth::Message::AskRemove(device, name))],
            ),
            ("layout", Id::Keyboard, vec![P::Keyboard(keyboard::Message::Adding)]),
            ("language", Id::Language, vec![P::Language(language::Message::Adding)]),
            (
                "app",
                Id::Apps,
                vec![
                    P::Apps(apps::Message::Loaded(Default::default())),
                    P::Apps(apps::Message::Adding),
                ],
            ),
            (
                "border",
                Id::Windows,
                vec![P::Windows(windows::Message::Edit(("general.col.active_border", 0)))],
            ),
            (
                "service",
                Id::Services,
                vec![
                    P::Services(listed),
                    P::Services(services::Message::Select("sshd.service".into())),
                ],
            ),
            ("rule", Id::Firewall, vec![P::Firewall(firewall::Message::Adding)]),
            ("shortcut", Id::Shortcuts, vec![P::Shortcuts(shortcuts::Message::Adding)]),
            ("account", Id::Accounts, vec![P::Accounts(accounts::Message::Adding)]),
            ("time", Id::Time, vec![P::Time(time::Message::Setting)]),
            (
                "display",
                Id::Displays,
                vec![
                    P::Displays(displays::Message::Loaded(Ok(vec![monitor]), None)),
                    P::Displays(displays::Message::Transform(crate::sys::monitor::TRANSFORMS[1])),
                ],
            ),
            (
                "colour",
                Id::Theme,
                vec![
                    P::Theme(theme::Message::Edit(Box::new(spec))),
                    P::Theme(theme::Message::Role(1)),
                ],
            ),
            (
                "theme-import",
                Id::Theme,
                vec![
                    P::Theme(theme::Message::Importing),
                    P::Theme(theme::Message::Pick(folder(files::downloads(), &["nord.toml"]))),
                ],
            ),
            (
                "theme-delete",
                Id::Theme,
                vec![P::Theme(theme::Message::AskDelete("Mine".into(), PathBuf::new()))],
            ),
        ]
    }

    /// The tasks are dropped, so nothing reaches the system.
    fn with_dialog(id: Id, messages: Vec<panels::Message>) -> App {
        let mut app = app();
        app.active = id;
        for message in messages {
            let _ = app.update(Message::Panel(message));
        }
        app
    }

    #[test]
    fn every_dialog_renders_at_every_size_and_closes() {
        std::thread::scope(|threads| {
            for (name, id, messages) in dialogs() {
                threads.spawn(move || {
                    let mut app = with_dialog(id, messages);
                    assert!(app.has_dialog(), "{name} did not open");
                    for (_, size) in SIZES {
                        simulate(&app, size).snapshot(&app.theme).unwrap();
                    }
                    let _ = app.update(Message::CloseDialog);
                    assert!(!app.has_dialog(), "{name} did not close");
                });
            }
        });
    }

    #[test]
    fn a_click_beside_a_dialog_closes_it_and_reaches_nothing_else() {
        let find = |wanted: &str| dialogs().into_iter().find(|(name, ..)| *name == wanted).unwrap();
        for (name, expected) in [("wifi-password", 1), ("display", 0)] {
            let (_, id, messages) = find(name);
            let app = with_dialog(id, messages);
            let mut ui = simulate(&app, SIZES[0].1);
            // On the rail, where a section would open.
            ui.point_at(iced::Point::new(30.0, 120.0));
            let _ = ui.simulate(iced_test::simulator::click());
            let sent: Vec<_> = ui.into_messages().collect();
            assert_eq!(sent.len(), expected, "{name}: {sent:?}");
            assert!(sent.iter().all(|message| matches!(message, Message::CloseDialog)));
        }
    }

    #[tokio::test]
    async fn the_keyboard_stays_inside_a_dialog() {
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::operation::{Operation, Outcome, black_box};
        use iced_test::runtime::user_interface::{Cache, UserInterface};

        let (_, id, messages) =
            dialogs().into_iter().find(|(name, ..)| *name == "wifi-enterprise").unwrap();
        let mut app = with_dialog(id, messages);
        // Services has a search field behind its dialog as well.
        let (_, id, messages) = dialogs().into_iter().find(|(n, ..)| *n == "service").unwrap();
        let behind = with_dialog(id, messages);

        let size = SIZES[0].1;
        let backend = Some("tiny-skia");
        let mut renderer =
            <iced::Renderer as Headless>::new(iced::Font::DEFAULT, 14.into(), backend)
                .await
                .unwrap();
        let count = |app: &App, renderer: &mut iced::Renderer, steps: usize| {
            let mut ui = UserInterface::build(app.shell(size), size, Cache::new(), renderer);
            let mut run = |mut operation: Box<dyn Operation<focusable::Count>>| loop {
                ui.operate(renderer, &mut black_box(operation.as_mut()));
                match operation.finish() {
                    Outcome::Chain(next) => operation = next,
                    Outcome::Some(count) => break Some(count),
                    Outcome::None => break None,
                }
            };
            for _ in 0..steps {
                run(Box::new(scope(WidgetId::new(dialog::ID), focusable::focus_next())));
            }
            let inside = run(Box::new(scope(WidgetId::new(dialog::ID), focusable::count())));
            let all = run(Box::new(focusable::count()));
            (inside.unwrap(), all.unwrap())
        };
        for (steps, focused) in [(1, 0), (2, 1)] {
            let (inside, _) = count(&app, &mut renderer, steps);
            assert_eq!((inside.total, inside.focused), (2, Some(focused)));
        }
        let (inside, all) = count(&behind, &mut renderer, 1);
        assert_eq!((inside.total, all.total, all.focused), (0, 1, None));

        // Shortcuts that lead elsewhere rest meanwhile.
        let _ = app.update(Message::Key(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("k".into()),
            modified_key: keyboard::Key::Character("k".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyK),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::COMMAND,
            text: None,
            repeat: false,
        }));
        assert_eq!(app.active, Id::Network);
    }

    #[test]
    fn a_click_inside_a_dialog_does_not_close_it() {
        let (_, id, messages) =
            dialogs().into_iter().find(|(name, ..)| *name == "vpn-remove").unwrap();
        let app = with_dialog(id, messages);
        let sent = |label: &str| -> Vec<Message> {
            let mut ui = simulate(&app, SIZES[0].1);
            let _ = ui.click(label).unwrap();
            ui.into_messages().collect()
        };
        assert!(sent("To use it again, you need the file from your provider.").is_empty());
        let remove = sent("Remove");
        assert!(
            matches!(
                remove.as_slice(),
                [Message::Panel(panels::Message::Vpn(panels::vpn::Message::Remove(_)))]
            ),
            "{remove:?}"
        );
        assert!(matches!(sent("Cancel").as_slice(), [Message::CloseDialog]));
    }

    /// The buttons have to stay in reach in the smallest window, even below a
    /// long error.
    #[test]
    fn dialogs_fit_the_smallest_window() {
        let size = Size::new(340.0, 420.0);
        let window = iced::Rectangle::with_size(size);
        for (name, id, messages) in dialogs() {
            let mut app = with_dialog(id, messages);
            let label = match name {
                "border" | "colour" | "animation" => "Done",
                "service" | "wifi-saved" => "Close",
                "display" => "Go back",
                "layout" | "language" | "app" => continue,
                _ => "Cancel",
            };
            for reason in ["", "nmcli: the connection could not be made. ".repeat(12).as_str()] {
                if !reason.is_empty() {
                    app.report(id, reason.to_owned());
                }
                let bounds = simulate(&app, size).find(label).unwrap().bounds();
                assert!(bounds.is_within(&window), "{name}: {label} is at {bounds:?}");
            }
        }
    }

    #[test]
    fn a_failure_shows_in_the_dialog_that_caused_it() {
        let (_, id, messages) = dialogs().into_iter().find(|(n, ..)| *n == "vpn-import").unwrap();
        let mut app = app();
        app.active = id;
        app.report(id, "Something older".into());
        for message in messages {
            let _ = app.update(Message::Panel(message));
        }
        assert!(simulate(&app, SIZES[0].1).find("Something older").is_err());
        app.report(id, "No such file".into());
        assert!(app.has_dialog());
        assert!(simulate(&app, SIZES[0].1).find("No such file").is_ok());
    }

    /// Renders every dialog.
    ///
    ///     SHOTS=target/shots cargo test dialog_shots -- --ignored
    #[test]
    #[ignore = "writes images"]
    fn dialog_shots() {
        let dir = PathBuf::from(std::env::var("SHOTS").unwrap_or("target/shots".into()));
        std::fs::create_dir_all(&dir).unwrap();
        for (dialog, id, messages) in dialogs() {
            let mut app = with_dialog(id, messages);
            if let Ok(theme) = std::env::var("THEME") {
                app.theme = Theme::new(app.library.get(&theme).unwrap().clone());
            }
            let smallest = ("smallest", Size::new(340.0, 420.0));
            for (name, size) in SIZES.into_iter().chain([smallest]) {
                for renderer in ["tiny-skia", "wgpu"] {
                    let file = format!("dialog-{dialog}-{name}-{renderer}.png");
                    let _ = std::fs::remove_file(dir.join(file));
                }
                let snapshot = simulate(&app, size).snapshot(&app.theme).unwrap();
                snapshot.matches_image(dir.join(format!("dialog-{dialog}-{name}"))).unwrap();
            }
        }
    }

    /// Renders panels as they look on this computer. Reads it, and changes nothing.
    ///
    ///     SHOTS=target/shots PANELS=home,power cargo test panel_shots -- --ignored
    #[test]
    #[ignore = "writes images"]
    fn panel_shots() {
        let dir = PathBuf::from(std::env::var("SHOTS").unwrap_or("target/shots".into()));
        std::fs::create_dir_all(&dir).unwrap();
        let wanted = std::env::var("PANELS").ok();
        let wanted =
            |id: &Id| wanted.as_ref().is_none_or(|w| w.split(',').any(|key| key == id.key()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _context = runtime.enter();
        let mut app = app();
        if let Ok(theme) = std::env::var("THEME") {
            app.theme = Theme::new(app.library.get(&theme).unwrap().clone());
        }
        let save = |app: &App, shot: &str| {
            for (name, size) in SIZES {
                for renderer in ["tiny-skia", "wgpu"] {
                    let _ = std::fs::remove_file(dir.join(format!("{shot}-{name}-{renderer}.png")));
                }
                let snapshot = simulate(app, size).snapshot(&app.theme).unwrap();
                snapshot.matches_image(dir.join(format!("{shot}-{name}"))).unwrap();
            }
        };
        let finish = |app: &mut App, task| {
            runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(8), drive(app, task)).await;
            });
        };
        for id in [Id::Displays, Id::Storage, Id::Sound, Id::Theme, Id::Network] {
            app.panels.home.remember(id);
        }
        for id in Id::ALL.iter().copied().filter(wanted) {
            app.active = id;
            let load = app.load_section(id);
            finish(&mut app, load);
            // Graphs need some readings.
            if matches!(id, Id::Home | Id::Scheduler) {
                for _ in 0..40 {
                    let read = app.update(Message::Refresh(id));
                    finish(&mut app, read);
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            save(&app, id.key());
            if id == Id::Theme {
                let spec = Box::new(app.theme.spec().clone());
                let edit = panels::Message::Theme(panels::theme::Message::Edit(spec));
                let _ = app.update(Message::Panel(edit));
                save(&app, "theme-editor");
            }
        }
    }

    /// Renders panels while they are at work.
    ///
    ///     SHOTS=target/shots cargo test busy_shots -- --ignored
    #[test]
    #[ignore = "writes images"]
    fn busy_shots() {
        use panels::Message as P;
        use panels::{network, services, updates};

        let dir = PathBuf::from(std::env::var("SHOTS").unwrap_or("target/shots".into()));
        std::fs::create_dir_all(&dir).unwrap();
        let find =
            |wanted: &str| dialogs().into_iter().find(|(name, ..)| *name == wanted).unwrap().2;
        let unit = || "sshd.service".to_owned();
        let mut wifi = find("wifi-saved");
        wifi.push(P::Network(network::Message::Up("Home".into())));
        let mut scan = find("wifi-saved");
        scan.truncate(1);
        scan.push(P::Network(network::Message::Scan));
        let mut airplane = scan.clone();
        airplane.push(P::Network(network::Message::Wifi(false)));
        let mut service = find("service");
        service.push(P::Services(services::Message::Active(unit(), false)));
        service.push(P::Services(services::Message::Enabled(unit(), false)));
        let updates = vec![
            P::Updates(updates::Message::Loaded(Ok(Vec::new()), 0)),
            P::Updates(updates::Message::Check),
        ];
        for (shot, id, messages) in [
            ("loading", Id::Sound, Vec::new()),
            ("updates", Id::Updates, updates),
            ("scan", Id::Network, scan),
            ("switch", Id::Network, airplane),
            ("connect", Id::Network, wifi),
            ("service", Id::Services, service),
        ] {
            let mut app = with_dialog(id, messages);
            for change in 1..=app.changes {
                let _ = app.update(Message::Lingers(change, id));
            }
            for (name, size) in SIZES {
                for renderer in ["tiny-skia", "wgpu"] {
                    let _ = std::fs::remove_file(
                        dir.join(format!("busy-{shot}-{name}-{renderer}.png")),
                    );
                }
                let snapshot = simulate(&app, size).snapshot(&app.theme).unwrap();
                snapshot.matches_image(dir.join(format!("busy-{shot}-{name}"))).unwrap();
            }
        }
    }

    /// Renders the steps of a package operation from recordings.
    ///
    ///     SHOTS=target/shots cargo test job_shots -- --ignored
    #[test]
    #[ignore = "writes images"]
    fn job_shots() {
        let dir = PathBuf::from(std::env::var("SHOTS").unwrap_or("target/shots".into()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = app();
        app.active = Id::Updates;
        for (stage, job) in stages() {
            app.tell(Receipt {
                source: Source::Job,
                text: job.command(),
                state: Progress::Running,
                undo: None,
                panel: Id::Updates,
            });
            app.job = Some(job);
            for (name, size) in SIZES {
                // An image that exists is compared with and not replaced.
                for renderer in ["tiny-skia", "wgpu"] {
                    let file = format!("job-{stage}-{name}-{renderer}.png");
                    let _ = std::fs::remove_file(dir.join(file));
                }
                let snapshot = simulate(&app, size).snapshot(&app.theme).unwrap();
                snapshot.matches_image(dir.join(format!("job-{stage}-{name}"))).unwrap();
            }
        }
    }

    /// Renders panels with data from the running system. Reads only.
    ///
    ///     SHOTS=target/shots cargo test screenshots -- --ignored
    ///
    /// `PANELS` limits the panels, `THEME` picks the theme and `SIZES` the window
    /// sizes; lists are separated by commas. `EDIT` opens the theme editor.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a running desktop"]
    async fn screenshots() {
        let list = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|text| text.split(',').map(str::to_owned).collect::<Vec<_>>())
        };
        let dir = PathBuf::from(std::env::var("SHOTS").unwrap_or("target/shots".into()));
        let (panels, sizes) = (list("PANELS"), list("SIZES"));
        std::fs::create_dir_all(&dir).unwrap();

        for id in Id::ALL {
            if panels.as_ref().is_some_and(|keys| !keys.iter().any(|key| key == id.key())) {
                continue;
            }
            let mut app = app();
            if let Ok(theme) = std::env::var("THEME") {
                app.theme = Theme::new(app.library.get(&theme).unwrap().clone());
            }
            app.active = *id;
            let load = app.load_section(*id);
            drive(&mut app, load).await;
            if let Watch::Every(_) = app.panels.watch(*id) {
                for _ in 0..if *id == Id::Home { 40 } else { 2 } {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let refresh = app.panels.refresh(*id).map(Message::Panel);
                    drive(&mut app, refresh).await;
                }
            }
            if *id == Id::Theme && std::env::var_os("EDIT").is_some() {
                let mut spec = app.theme.spec().clone();
                spec.name = format!("My {}", spec.name);
                let edit = panels::theme::Message::Edit(Box::new(spec));
                let task = app.update(Message::Panel(panels::Message::Theme(edit)));
                drive(&mut app, task).await;
            }
            for (name, size) in SIZES {
                if sizes.as_ref().is_some_and(|keys| !keys.iter().any(|key| key == name)) {
                    continue;
                }
                let snapshot = simulate(&app, size).snapshot(&app.theme).unwrap();
                let path = dir.join(format!("{}-{name}", id.key()));
                let file = dir.join(format!("{}-{name}-tiny-skia.png", id.key()));
                let _ = std::fs::remove_file(file);
                snapshot.matches_image(path).unwrap();
            }
        }
    }
}
