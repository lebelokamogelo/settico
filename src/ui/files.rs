//! Chooses a file without leaving the window.
//!
//! A file dialog of the desktop is a window of its own, which a tiling
//! compositor puts beside this one. This browser opens inside a [`Dialog`].

use std::fmt::Debug;
use std::path::{Path, PathBuf};

use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, image, operation, row, scrollable};
use iced::{Center, ContentFit, Fill, Task};

use super::{Dialog, Element, Kind, Ui, Width};
use crate::icon::Icon;
use crate::sys::desktop::{self, Thumbnail};
use crate::sys::files::{self, Entry, Place};
use crate::sys::{self, Result, packages};
use crate::theme::style::{self, Tone};

const LIST: &str = "files";
const LIST_HEIGHT: f32 = 360.0;
/// Rows beyond this are reached by searching.
const LIMIT: usize = 200;

#[derive(Debug)]
pub struct Picker {
    accept: fn(&Path) -> bool,
    /// What is looked for, such as "images".
    wanted: &'static str,
    places: Vec<Place>,
    /// The folder on show, and the one being read to replace it.
    dir: PathBuf,
    next: PathBuf,
    /// `None` until the first folder has been read.
    entries: Option<Vec<Entry>>,
    query: String,
    hidden: bool,
    selected: Option<PathBuf>,
    preview: Option<image::Handle>,
    problem: Option<String>,
}

#[derive(Debug, Clone)]
pub enum PickMessage {
    Open(PathBuf),
    Read(PathBuf, Result<Vec<Entry>>),
    Select(PathBuf),
    Preview(PathBuf, Option<Thumbnail>),
    Query(String),
    /// Enter was pressed in the search field.
    Submit,
    Hidden(bool),
}

impl Picker {
    pub fn new(
        accept: fn(&Path) -> bool,
        wanted: &'static str,
        start: PathBuf,
    ) -> (Self, Task<PickMessage>) {
        let mut picker = Self {
            accept,
            wanted,
            places: files::places(),
            dir: start.clone(),
            next: PathBuf::new(),
            entries: None,
            query: String::new(),
            hidden: false,
            selected: None,
            preview: None,
            problem: None,
        };
        let read = picker.open(start);
        (picker, read)
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    fn open(&mut self, dir: PathBuf) -> Task<PickMessage> {
        self.next.clone_from(&dir);
        self.problem = None;
        Task::perform(files::list(dir.clone()), move |list| PickMessage::Read(dir.clone(), list))
    }

    fn select(&mut self, path: PathBuf) -> Task<PickMessage> {
        self.preview = None;
        self.problem = None;
        self.selected = Some(path.clone());
        if !desktop::is_image(&path) {
            return Task::none();
        }
        Task::perform(
            async move {
                let source = path.clone();
                let preview = tokio::task::spawn_blocking(move || desktop::thumbnail(&source));
                (path, preview.await.ok().flatten())
            },
            |(path, preview)| PickMessage::Preview(path, preview),
        )
    }

    /// The entries that fit the search, and the type that is looked for.
    fn visible(&self) -> impl Iterator<Item = &Entry> {
        // A path that is being typed is not a search.
        let query = if is_path(&self.query) { String::new() } else { self.query.to_lowercase() };
        self.entries.iter().flatten().filter(move |entry| {
            (self.hidden || !entry.hidden())
                && (entry.folder || (self.accept)(&entry.path))
                && entry.name.to_lowercase().contains(query.trim())
        })
    }

    fn submit(&mut self) -> Task<PickMessage> {
        if is_path(&self.query) {
            let path = files::expand(&self.query);
            if path.is_dir() {
                return self.open(path);
            }
            if path.is_file() {
                // Typed in full, so it is meant, whatever its name ends in.
                let folder = path.parent().unwrap_or(Path::new("/")).to_owned();
                return Task::batch([self.open(folder), self.select(path)]);
            }
            self.problem = Some(format!("{} does not exist", path.display()));
            return Task::none();
        }
        let found: Vec<Entry> = self.visible().take(2).cloned().collect();
        match found.as_slice() {
            [only] if only.folder => self.open(only.path.clone()),
            [only] => self.select(only.path.clone()),
            _ => Task::none(),
        }
    }

    pub fn update(&mut self, message: PickMessage) -> Task<PickMessage> {
        match message {
            PickMessage::Open(dir) => {
                self.selected = None;
                self.preview = None;
                self.open(dir)
            }
            // The answer for a folder that has been left again is late.
            PickMessage::Read(dir, _) if dir != self.next => Task::none(),
            PickMessage::Read(dir, Ok(entries)) => {
                self.dir = dir;
                self.entries = Some(entries);
                self.query.clear();
                operation::snap_to(LIST, scrollable::RelativeOffset::START)
            }
            PickMessage::Read(_, Err(error)) => {
                // The folder on show stays, so there is a way on from here.
                self.problem = Some(error.to_string());
                self.entries.get_or_insert_default();
                Task::none()
            }
            PickMessage::Select(path) => self.select(path),
            PickMessage::Preview(path, preview) => {
                if self.selected.as_ref() == Some(&path) {
                    self.preview =
                        preview.map(|p| image::Handle::from_rgba(p.width, p.height, p.pixels));
                }
                Task::none()
            }
            PickMessage::Query(query) => {
                self.query = query;
                self.problem = None;
                Task::none()
            }
            PickMessage::Submit => self.submit(),
            PickMessage::Hidden(on) => {
                self.hidden = on;
                Task::none()
            }
        }
    }

    /// The dialog around the browser. `confirm` is sent once a file is chosen.
    pub fn dialog<'a, M: Clone + Debug + 'a>(
        &'a self,
        ui: Ui<'a>,
        title: &str,
        label: &'a str,
        wrap: fn(PickMessage) -> M,
        confirm: Option<M>,
    ) -> Dialog<'a, M> {
        let hint = match self.selected.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Click a file to choose it".to_owned(),
        };
        let confirm = confirm.filter(|_| self.selected.is_some());
        Dialog::new(title)
            .hint(hint)
            .wide()
            .body(self.view(ui, wrap, confirm.clone()))
            .action(ui.button(label, Kind::Primary, confirm))
    }

    /// Whether Enter in the search field means the file that is chosen already.
    fn answered(&self) -> bool {
        let Some(selected) = &self.selected else { return false };
        if is_path(&self.query) {
            return files::expand(&self.query) == *selected;
        }
        let name = selected.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        name.contains(self.query.trim().to_lowercase().as_str())
    }

    fn view<'a, M: Clone + Debug + 'a>(
        &'a self,
        ui: Ui<'a>,
        wrap: fn(PickMessage) -> M,
        confirm: Option<M>,
    ) -> Element<'a, M> {
        let submit = match confirm {
            // Once is enough while it is still being worked on.
            Some(confirm) if self.answered() => Some(confirm).filter(|c| !ui.is_busy(c)),
            _ => Some(wrap(PickMessage::Submit)),
        };
        let search = ui
            .field("Filter this folder, or type a path", &self.query, move |query| {
                wrap(PickMessage::Query(query))
            })
            .padding(iced::Padding::new(ui.d(9.0)).left(36).right(12))
            .on_submit_maybe(submit);
        let icon = container(ui.sized_icon(Icon::Search, Tone::Mute, 16.0))
            .padding(iced::Padding::ZERO.left(12))
            .center_y(Fill);
        let search = container(iced::widget::stack![search, icon]).width(Fill).max_width(340);
        let hidden = row![
            ui.switch(self.hidden, Some(move |on| wrap(PickMessage::Hidden(on)))),
            ui.text("Hidden files").wrapping(Wrapping::None)
        ]
        .spacing(10)
        .align_y(Center);
        let tools: Element<'a, M> = if ui.width == Width::Narrow {
            column![search, hidden].spacing(10).into()
        } else {
            row![container(search).width(Fill), hidden].spacing(12).align_y(Center).into()
        };
        let mut main = column![self.path(ui).map(wrap), tools].spacing(10).width(Fill);
        if let Some(problem) = &self.problem {
            main = main.push(ui.small(problem.as_str()).style(style::ink(Tone::Critical)));
        }
        if let Some(preview) = &self.preview {
            let radius = ui.metrics().control_radius;
            let preview = image(preview.clone())
                .height(120)
                .content_fit(ContentFit::Contain)
                .border_radius(radius);
            main = main.push(container(preview).center_x(Fill));
        }
        main = main.push(self.list(ui).map(wrap));
        let places = self.places.iter().map(|place| {
            let on = place.path == self.dir;
            let tone = if on { Tone::Text } else { Tone::Dim };
            let icon = match place.label.as_str() {
                "Home" => Icon::Home,
                "Computer" => Icon::Disk,
                _ => Icon::Folder,
            };
            let label = ui.text(place.label.as_str()).style(style::ink(tone));
            let label = label.wrapping(Wrapping::None);
            button(row![ui.sized_icon(icon, tone, 16.0), label].spacing(10).align_y(Center))
                .padding([ui.d(8.0), 10.0])
                .clip(true)
                .style(style::entry(on))
                .on_press(wrap(PickMessage::Open(place.path.clone())))
        });
        if ui.width == Width::Narrow {
            let places = places.map(Element::from).collect();
            return column![ui.actions(places), main].spacing(10).into();
        }
        let places = column(places.map(|place| place.width(Fill).into())).spacing(2).width(148);
        row![places, main].spacing(16).into()
    }

    /// The folder on show. Every folder above it is a step away.
    fn path<'a>(&self, ui: Ui<'a>) -> Element<'a, PickMessage> {
        let up = self.dir.parent().map(|path| PickMessage::Open(path.to_owned()));
        let tone = if up.is_some() { Tone::Dim } else { Tone::Mute };
        let up = button(ui.sized_icon(Icon::ArrowUp, tone, 16.0))
            .padding(8)
            .style(style::ghost)
            .on_press_maybe(up);

        let mut folders: Vec<&Path> = self.dir.ancestors().collect();
        folders.reverse();
        let skipped = folders.len().saturating_sub(if ui.width == Width::Narrow { 2 } else { 5 });
        let mute = |text: &'static str| ui.mono(text).style(style::ink(Tone::Mute));
        let mut line = row![].align_y(Center);
        for (index, path) in folders.iter().enumerate() {
            if index > 0 && index <= skipped {
                if index == skipped {
                    line = line.push(mute("…"));
                }
                continue;
            }
            if index > 1 {
                line = line.push(mute("/"));
            }
            let name = path.file_name().map_or("/".into(), |name| name.to_string_lossy());
            let on = index + 1 == folders.len();
            let label = ui.mono(name.into_owned()).wrapping(Wrapping::None);
            let label = label.style(style::ink(if on { Tone::Text } else { Tone::Dim }));
            line = line.push(
                button(label)
                    .padding([3, 6])
                    .style(style::entry(false))
                    .on_press(PickMessage::Open(path.to_path_buf())),
            );
        }
        let path = container(line).padding([ui.d(5.0), 6.0]).clip(true).style(style::pit);
        row![up, path].spacing(8).align_y(Center).into()
    }

    fn list<'a>(&'a self, ui: Ui<'a>) -> Element<'a, PickMessage> {
        let mut rows = column![].width(Fill);
        let mut count = 0;
        for entry in self.visible() {
            count += 1;
            if count <= LIMIT {
                rows = rows.push(self.entry(ui, entry));
            }
        }
        if count > LIMIT {
            let more = format!("And {} more. Search to find them.", count - LIMIT);
            rows = rows.push(container(ui.small(more)).padding(10));
        }
        let content: Element<'a, PickMessage> = if count == 0 {
            let content = match &self.entries {
                None => ui.waiting("Reading"),
                Some(_) if self.query.trim().is_empty() => {
                    ui.dim(format!("No {} here", self.wanted)).into()
                }
                Some(_) => ui.dim("Nothing matches").into(),
            };
            container(content).center(Fill).into()
        } else {
            scrollable(container(rows).padding(iced::Padding::new(4.0).right(14.0)))
                .id(LIST)
                .height(Fill)
                .width(Fill)
                .into()
        };
        container(content).height(LIST_HEIGHT).width(Fill).style(style::pit).into()
    }

    fn entry<'a>(&self, ui: Ui<'a>, entry: &'a Entry) -> Element<'a, PickMessage> {
        let on = self.selected.as_ref() == Some(&entry.path);
        let (icon, tone, message) = if entry.folder {
            (Icon::Folder, Tone::Mute, PickMessage::Open(entry.path.clone()))
        } else if desktop::is_image(&entry.path) {
            (Icon::Image, Tone::Mute, PickMessage::Select(entry.path.clone()))
        } else {
            (Icon::File, Tone::Mute, PickMessage::Select(entry.path.clone()))
        };
        let name = ui.text(entry.name.as_str()).wrapping(Wrapping::None);
        let mut line =
            row![ui.sized_icon(icon, tone, 16.0), container(name).width(Fill).clip(true),]
                .spacing(12)
                .align_y(Center);
        if ui.width != Width::Narrow {
            let size = if entry.folder { String::new() } else { sys::bytes(entry.size) };
            let modified = entry.modified.map(packages::ago).unwrap_or_default();
            for (about, width) in [(size, 80), (modified, 110)] {
                let about = ui.small(about).wrapping(Wrapping::None);
                line = line.push(container(about).width(width).align_right(width));
            }
        }
        button(line)
            .padding([ui.d(8.0), 10.0])
            .width(Fill)
            .style(style::entry(on))
            .on_press(message)
            .into()
    }
}

fn is_path(text: &str) -> bool {
    text.trim_start().starts_with(['/', '~'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, folder: bool) -> Entry {
        let path = Path::new("/data").join(name);
        Entry { name: name.to_owned(), path, folder, size: 1, modified: None }
    }

    fn picker() -> Picker {
        let accept = |path: &Path| path.extension().is_some_and(|e| e == "conf");
        let (mut picker, _) = Picker::new(accept, "files", "/data".into());
        let entries = vec![
            entry(".secret", true),
            entry("work", true),
            entry("home.conf", false),
            entry("notes.txt", false),
        ];
        let _ = picker.update(PickMessage::Read("/data".into(), Ok(entries)));
        picker
    }

    fn names(picker: &Picker) -> Vec<&str> {
        picker.visible().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn shows_folders_and_what_is_looked_for() {
        let mut picker = picker();
        assert_eq!(names(&picker), ["work", "home.conf"]);
        let _ = picker.update(PickMessage::Hidden(true));
        assert_eq!(names(&picker), [".secret", "work", "home.conf"]);
        let _ = picker.update(PickMessage::Query("HOME".into()));
        assert_eq!(names(&picker), ["home.conf"]);
        let _ = picker.update(PickMessage::Submit);
        assert_eq!(picker.selected(), Some(Path::new("/data/home.conf")));
        // Enter again takes it, unless something else is searched for by then.
        assert!(picker.answered());
        let _ = picker.update(PickMessage::Query("work".into()));
        assert!(!picker.answered());
    }

    #[test]
    fn a_folder_that_cannot_be_read_leaves_the_old_one() {
        let mut picker = picker();
        let _ = picker.update(PickMessage::Open("/data/work".into()));
        let failed = Err(sys::Error::new("No permission"));
        let _ = picker.update(PickMessage::Read("/data/work".into(), failed));
        assert_eq!(picker.dir, Path::new("/data"));
        assert_eq!(names(&picker), ["work", "home.conf"]);
        assert_eq!(picker.problem.as_deref(), Some("No permission"));
    }

    #[test]
    fn a_late_answer_does_not_replace_the_folder() {
        let mut picker = picker();
        let _ = picker.update(PickMessage::Open("/data/work".into()));
        let _ = picker.update(PickMessage::Open("/etc".into()));
        let _ = picker.update(PickMessage::Read("/data/work".into(), Ok(Vec::new())));
        assert_eq!(picker.dir, Path::new("/data"));
        let _ = picker.update(PickMessage::Read("/etc".into(), Ok(Vec::new())));
        assert_eq!(picker.dir, Path::new("/etc"));
    }

    #[test]
    fn a_typed_path_selects_any_file() {
        let mut picker = picker();
        let _ = picker.update(PickMessage::Query("/etc/hostname-that-is-not-there".into()));
        let _ = picker.update(PickMessage::Submit);
        assert!(picker.problem.as_deref().unwrap().contains("does not exist"));
        let _ = picker.update(PickMessage::Query("/etc/passwd".into()));
        assert!(picker.problem.is_none());
        let _ = picker.update(PickMessage::Submit);
        assert_eq!(picker.selected(), Some(Path::new("/etc/passwd")));
    }
}
