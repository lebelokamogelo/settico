use iced::widget::container;
use iced::{Border, Color, border};

use super::Tone;
use crate::theme::Theme;

fn surface(color: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(color.into()),
        border: border::rounded(radius),
        ..container::Style::default()
    }
}

/// The edge of a control: a thin line in quiet themes.
pub(super) fn outline(theme: &Theme, radius: f32) -> Border {
    let width = if theme.quiet() { 1.0 } else { 0.0 };
    Border { color: theme.colors().line, width, radius: radius.into() }
}

pub fn content(theme: &Theme) -> container::Style {
    surface(theme.colors().background, 0.0)
}

pub fn rail(theme: &Theme) -> container::Style {
    surface(theme.colors().rail, 0.0)
}

pub fn sidebar(theme: &Theme) -> container::Style {
    surface(theme.colors().sidebar, 0.0)
}

pub fn card(theme: &Theme) -> container::Style {
    let (c, m) = (theme.colors(), theme.metrics());
    container::Style {
        border: Border { color: c.line, width: m.card_border, radius: m.card_radius.into() },
        ..surface(c.card, m.card_radius)
    }
}

/// Inset surface inside a panel.
pub fn well(theme: &Theme) -> container::Style {
    container::Style {
        border: outline(theme, theme.metrics().control_radius),
        ..surface(theme.colors().background, 0.0)
    }
}

/// The same without an edge, for what a file picker shows.
pub fn pit(theme: &Theme) -> container::Style {
    surface(theme.colors().background, theme.metrics().control_radius)
}

/// Inset surface directly on the page.
pub fn tray(theme: &Theme) -> container::Style {
    container::Style {
        border: outline(theme, theme.metrics().control_radius),
        ..surface(theme.colors().card, 0.0)
    }
}

pub fn divider(theme: &Theme) -> container::Style {
    surface(theme.colors().line, 0.0)
}

pub fn disc(on: bool, size: f32) -> impl Fn(&Theme) -> container::Style {
    move |theme| {
        let c = theme.colors();
        // Square themes get square discs.
        let radius = if theme.metrics().control_radius == 0.0 { 0.0 } else { size / 2.0 };
        match (theme.quiet(), on) {
            (false, _) => surface(if on { c.accent } else { c.track }, radius),
            (true, true) => surface(c.track, radius),
            (true, false) => {
                container::Style { border: outline(theme, radius), ..container::Style::default() }
            }
        }
    }
}

pub fn swatch(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |theme| {
        let radius = (theme.metrics().control_radius * 0.75).into();
        container::Style {
            border: Border { color: theme.colors().line, width: 1.0, radius },
            ..surface(color, 0.0)
        }
    }
}

pub fn badge(theme: &Theme) -> container::Style {
    let c = theme.colors();
    container::Style {
        text_color: Some(c.text_dim),
        ..surface(c.raised, theme.metrics().control_radius * 0.6)
    }
}

pub fn meter(tone: Option<Tone>) -> impl Fn(&Theme) -> container::Style {
    move |theme| surface(tone.map_or(theme.colors().track, |tone| tone.color(theme)), 4.0)
}

/// A radio indicator: a ring that thickens into a filled disc when selected.
pub fn radio(on: bool) -> impl Fn(&Theme) -> container::Style {
    move |theme| {
        let c = theme.colors();
        let square = theme.metrics().control_radius == 0.0;
        container::Style {
            border: Border {
                color: if on { c.accent } else { c.text_mute },
                width: match on {
                    true => 6.0,
                    false => 1.5,
                },
                radius: if square { 0.0 } else { 10.0 }.into(),
            },
            ..container::Style::default()
        }
    }
}

/// Dims what is behind a dialog.
pub fn scrim(_: &Theme) -> container::Style {
    surface(Color { a: 0.5, ..Color::BLACK }, 0.0)
}

/// Opaque even in translucent themes, since there is text right behind it.
pub fn dialog(theme: &Theme) -> container::Style {
    let (c, m) = (theme.colors(), theme.metrics());
    let over = |below: f32, above: f32| below + (above - below) * c.card.a;
    let color = Color::from_rgb(
        over(c.background.r, c.card.r),
        over(c.background.g, c.card.g),
        over(c.background.b, c.card.b),
    );
    container::Style {
        border: Border {
            color: c.line,
            width: m.card_border.max(1.0),
            radius: m.card_radius.into(),
        },
        ..surface(color, m.card_radius)
    }
}
