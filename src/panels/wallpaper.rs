use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use iced::futures::{StreamExt, stream};
use iced::widget::{button, column, container, image, row, space};
use iced::{Center, ContentFit, Fill, Task};

use super::{Effect, Panel, Request};
use crate::icon::Icon;
use crate::sys::desktop::{self, Thumbnail, Wallpaper};
use crate::sys::{files, op};
use crate::theme::{Tone, style};
use crate::ui::busy::Wait;
use crate::ui::files::{PickMessage, Picker};
use crate::ui::{Dialog, Element, Kind, Ui};

/// Width of the selection ring around a preview.
const RING: f32 = 3.0;
const MIN_WIDTH: f32 = 188.0;
const GAP: f32 = 14.0;

#[derive(Default)]
pub struct State {
    current: Option<Wallpaper>,
    images: Vec<PathBuf>,
    previews: HashMap<PathBuf, image::Handle>,
    /// Images whose preview is on its way.
    decoding: HashSet<PathBuf>,
    /// Chooses an image from anywhere else.
    picker: Option<Picker>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Loaded(Wallpaper, Vec<PathBuf>),
    Preview(PathBuf, Option<Thumbnail>),
    Use(PathBuf),
    Fit(&'static str),
    Browse,
    Pick(PickMessage),
    UsePicked,
}

const FITS: [(&str, &str); 4] = [
    ("cover", "Fill the screen"),
    ("contain", "Show all of it"),
    ("tile", "Repeat"),
    ("fill", "Stretch"),
];

impl State {
    fn set(&self, edit: impl FnOnce(&mut Wallpaper)) -> Effect<Message> {
        let Some(before) = &self.current else { return Effect::none() };
        let mut after = before.clone();
        edit(&mut after);
        Effect::change(desktop::set_wallpaper(before, &after))
    }

    fn choose(&self, path: &Path) -> Effect<Message> {
        match desktop::usable_wallpaper(path) {
            Ok(()) => self.set(|paper| paper.path = path.display().to_string()),
            Err(error) => Effect::request(Request::Report(error)),
        }
    }

    fn card<'a>(
        &'a self,
        ui: Ui<'a>,
        path: &'a PathBuf,
        width: f32,
        selected: bool,
    ) -> Element<'a, Message> {
        // Previews are cut to 16:9 already, so the box only has to match.
        let height = (width - 2.0 * RING) * 9.0 / 16.0;
        let preview: Element<'a, Message> = match self.previews.get(path) {
            Some(handle) => image(handle.clone())
                .width(Fill)
                .height(height)
                .content_fit(ContentFit::Fill)
                .border_radius(ui.metrics().control_radius)
                .into(),
            None => {
                container(ui.icon(Icon::Image, Tone::Mute)).center_x(Fill).center_y(height).into()
            }
        };
        let message = Message::Use(path.clone());
        let wait = ui.busy.wait(&message);
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let label = row![
            ui.small(name).width(Fill).wrapping(iced::widget::text::Wrapping::None),
            match wait {
                Some(Wait::Long) => ui.spinner(Tone::Accent, 16.0),
                _ if selected => ui.sized_icon(Icon::Check, Tone::Accent, 16.0),
                _ => space().into(),
            },
        ]
        .align_y(Center)
        .padding([8, 10]);
        button(column![preview, label])
            .padding(RING)
            .width(Fill)
            .style(style::thumbnail(selected))
            .on_press_maybe(wait.is_none().then_some(message))
            .into()
    }
}

/// Decodes previews a few at a time, on threads that may block.
///
/// A photo takes a hundred megabytes or more while it is being decoded, so a
/// whole folder at once could use up the memory.
fn previews(paths: Vec<PathBuf>) -> Task<Message> {
    const AT_ONCE: usize = 4;
    let decode = |path: PathBuf| async move {
        let source = path.clone();
        let preview = tokio::task::spawn_blocking(move || desktop::thumbnail(&source));
        (path, preview.await.ok().flatten())
    };
    let decoded = stream::iter(paths).map(decode).buffered(AT_ONCE);
    Task::run(decoded, |(path, preview)| Message::Preview(path, preview))
}

impl Panel for State {
    type Message = Message;

    fn load(&self) -> Task<Message> {
        Task::perform(
            async { (desktop::wallpaper().await, desktop::wallpapers()) },
            |(current, images)| Message::Loaded(current, images),
        )
    }

    fn update(&mut self, message: Message) -> Effect<Message> {
        match message {
            Message::Loaded(current, mut images) => {
                // One from elsewhere is shown too, or none would be selected.
                let used = PathBuf::from(&current.path);
                if !images.contains(&used) && desktop::is_image(&used) && used.is_file() {
                    images.insert(0, used);
                }
                self.current = Some(current);
                let missing: Vec<_> = images
                    .iter()
                    .filter(|path| !self.previews.contains_key(*path))
                    .filter(|path| !self.decoding.contains(*path))
                    .cloned()
                    .collect();
                self.decoding.extend(missing.iter().cloned());
                self.images = images;
                if missing.is_empty() { Effect::none() } else { Effect::task(previews(missing)) }
            }
            Message::Preview(path, Some(preview)) => {
                self.decoding.remove(&path);
                let handle =
                    image::Handle::from_rgba(preview.width, preview.height, preview.pixels);
                self.previews.insert(path, handle);
                Effect::none()
            }
            Message::Preview(path, None) => {
                self.decoding.remove(&path);
                Effect::none()
            }
            Message::Use(path) => self.choose(&path),
            Message::Fit(fit) => self.set(|paper| fit.clone_into(&mut paper.fit)),
            Message::Browse => {
                let (picker, read) = Picker::new(desktop::is_image, "images", files::pictures());
                self.picker = Some(picker);
                Effect::task(read.map(Message::Pick))
            }
            Message::Pick(message) => match &mut self.picker {
                Some(picker) => Effect::task(picker.update(message).map(Message::Pick)),
                None => Effect::none(),
            },
            Message::UsePicked => {
                let Some(path) = self.picker.as_ref().and_then(Picker::selected) else {
                    return Effect::none();
                };
                let path = path.to_owned();
                // The dialog stays open when the file will not do.
                if desktop::usable_wallpaper(&path).is_ok() {
                    self.picker = None;
                }
                self.choose(&path)
            }
        }
    }

    fn view<'a>(&'a self, ui: Ui<'a>) -> Element<'a, Message> {
        let Some(current) = &self.current else {
            return ui.panel("Wallpaper", "", None, vec![ui.loading()]);
        };
        let fit = ui.choose(&FITS, &current.fit, Message::Fit);
        let width = ui.column_width(MIN_WIDTH, GAP, self.images.len());
        let cards = self
            .images
            .iter()
            .map(|path| self.card(ui, path, width, path.as_os_str() == current.path.as_str()))
            .collect();
        let browse = ui.button("Choose an image", Kind::Primary, Some(Message::Browse));
        let mut body = vec![ui.group("", vec![ui.row("Placement", "", fit)])];
        if self.images.is_empty() {
            body.push(ui.empty(
                Icon::Image,
                "No images found",
                "Put some in ~/Pictures/Wallpapers and they will show up here.",
                None,
            ));
        } else {
            body.push(ui.grid(MIN_WIDTH, ui.content, GAP, cards));
        }
        let shown = op::tilde(Path::new(&current.path));
        ui.panel("Wallpaper", shown, Some(browse), body)
    }

    fn dialog<'a>(&'a self, ui: Ui<'a>) -> Option<Dialog<'a, Message>> {
        let picker = self.picker.as_ref()?;
        // A path can be typed for any file, but only an image can be shown.
        let ready = picker.selected().is_some_and(desktop::is_image).then_some(Message::UsePicked);
        Some(picker.dialog(ui, "Choose an image", "Use", Message::Pick, ready))
    }

    fn dismiss(&mut self) -> Effect<Message> {
        self.picker = None;
        Effect::none()
    }

    fn summary(&self) -> String {
        let Some(current) = &self.current else { return String::new() };
        let stem = Path::new(&current.path).file_stem().unwrap_or_default();
        stem.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reload_does_not_decode_the_same_previews_again() {
        let mut state = State::default();
        let images = vec![PathBuf::from("/a.png"), PathBuf::from("/b.png")];
        let paper = Wallpaper { path: String::new(), fit: "cover".into() };
        let load = || Message::Loaded(paper.clone(), images.clone());
        assert_eq!(state.update(load()).task.units(), 1);
        assert_eq!(state.update(load()).task.units(), 0);
        let _ = state.update(Message::Preview("/a.png".into(), None));
        assert_eq!(state.decoding.len(), 1);
    }
}
