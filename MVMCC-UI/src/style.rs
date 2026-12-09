//! Widget styles, in the current theme's colours (`crate::theme`). Flat panes and 1px rules, in the spirit of an IRC client:
//! no drop shadows, small radii only on controls.

use iced::font::Weight;
use iced::theme::Palette;
use iced::widget::{button, container, scrollable, text_input};
use iced::{Background, Border, Color, Font, Shadow, Theme};

pub const BOLD: Font = Font {
    weight: Weight::Bold,
    ..Font::DEFAULT
};
pub const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};
pub const MONO: Font = Font::MONOSPACE;

pub use crate::theme::current as colours;

/// Mentioned words, and the faint wash over a line that mentions you.
pub fn mention_word() -> Color {
    Color {
        a: 0.30,
        ..colours().mention
    }
}

pub fn mention_line() -> Color {
    Color {
        a: 0.07,
        ..colours().mention
    }
}

pub fn theme() -> Theme {
    Theme::custom(
        "MVMCC",
        Palette {
            background: colours().bg,
            text: colours().text,
            primary: colours().accent,
            success: colours().success,
            warning: colours().warning,
            danger: colours().danger,
        },
    )
}

/// Nick colours, picked by name so a player keeps theirs.
pub fn nick_colour(name: &str) -> Color {
    let hash = name.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16_777_619)
    });
    let nicks = colours().nicks;
    nicks[hash as usize % nicks.len()]
}

fn edge(colour: Color, width: f32, radius: f32) -> Border {
    Border {
        color: colour,
        width,
        radius: radius.into(),
    }
}

fn fill(colour: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(colour)),
        text_color: Some(colours().text),
        ..container::Style::default()
    }
}

pub fn bar(_: &Theme) -> container::Style {
    fill(colours().bar)
}

pub fn pane(_: &Theme) -> container::Style {
    fill(colours().pane)
}

pub fn page(_: &Theme) -> container::Style {
    fill(colours().bg)
}

/// A 1px divider line (used as a container with a fixed width or height).
pub fn rule(_: &Theme) -> container::Style {
    fill(colours().rule)
}

/// The account menu that drops below the name.
pub fn menu(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(colours().pane)),
        border: edge(colours().rule, 1.0, 4.0),
        text_color: Some(colours().text),
        ..container::Style::default()
    }
}

/// The dimmed backdrop behind the account menu.
pub fn scrim(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color {
            a: 0.35,
            ..Color::BLACK
        })),
        ..container::Style::default()
    }
}

pub fn notice(tint: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(Color { a: 0.10, ..tint })),
        border: edge(Color { a: 0.35, ..tint }, 1.0, 4.0),
        text_color: Some(colours().text),
        ..container::Style::default()
    }
}

/// A filled square or circle, for dots and placeholder heads.
pub fn block(colour: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(colour)),
        border: edge(Color::TRANSPARENT, 0.0, radius),
        ..container::Style::default()
    }
}

fn button_style(background: Option<Color>, text: Color, border: Border) -> button::Style {
    button::Style {
        background: background.map(Background::Color),
        text_color: text,
        border,
        shadow: Shadow::default(),
        snap: true,
    }
}

fn lit(status: button::Status) -> bool {
    matches!(status, button::Status::Hovered | button::Status::Pressed)
}

pub fn primary(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Disabled => button_style(
            Some(Color {
                a: 0.3,
                ..colours().accent
            }),
            Color {
                a: 0.6,
                ..Color::WHITE
            },
            edge(Color::TRANSPARENT, 0.0, 4.0),
        ),
        _ => button_style(
            Some(if lit(status) {
                colours().accent_hover
            } else {
                colours().accent
            }),
            Color::WHITE,
            edge(Color::TRANSPARENT, 0.0, 4.0),
        ),
    }
}

/// Plain bordered button.
pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Disabled => {
            button_style(None, colours().faint, edge(colours().rule, 1.0, 4.0))
        }
        _ => button_style(
            Some(if lit(status) {
                colours().hover
            } else {
                colours().pane
            }),
            colours().text,
            edge(
                if lit(status) {
                    colours().faint
                } else {
                    colours().rule
                },
                1.0,
                4.0,
            ),
        ),
    }
}

/// Text-only button that lights up on hover.
pub fn flat(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Disabled => button_style(None, colours().faint, Border::default()),
        _ => button_style(
            lit(status).then_some(colours().hover),
            if lit(status) {
                colours().text
            } else {
                colours().muted
            },
            edge(Color::TRANSPARENT, 0.0, 3.0),
        ),
    }
}

/// A tab in the top bar. The active tab is filled like the page under it.
pub fn tab(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    tinted_tab(active, None)
}

/// A server tab, washed with its account's colour if it has one: stronger when it is
/// the one open.
pub fn tinted_tab(
    active: bool,
    tint: Option<Color>,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = if let Some(tint) = tint {
            let (base, strength) = if active {
                (colours().bg, 0.38)
            } else if lit(status) {
                (colours().hover, 0.28)
            } else {
                (colours().bar, 0.18)
            };
            Some(crate::theme::mix(base, tint, strength))
        } else if active {
            Some(colours().bg)
        } else if lit(status) {
            Some(colours().hover)
        } else {
            None
        };
        button_style(
            background,
            if active || lit(status) {
                colours().text
            } else {
                colours().muted
            },
            Border::default(),
        )
    }
}

/// The × inside a server tab: inherits the tab background, turns red on hover.
pub fn tab_close(_: &Theme, status: button::Status) -> button::Style {
    button_style(
        None,
        if lit(status) {
            colours().danger
        } else {
            colours().muted
        },
        edge(Color::TRANSPARENT, 0.0, 3.0),
    )
}

/// Always-visible square action in the account menu (Sign out, Add account).
pub fn menu_action(_: &Theme, status: button::Status) -> button::Style {
    button_style(
        Some(if lit(status) {
            colours().selected
        } else {
            colours().hover
        }),
        if lit(status) {
            colours().text
        } else {
            colours().muted
        },
        Border::default(),
    )
}

/// A whole row in a list (server list, account menu).
pub fn row_button(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = if selected {
            Some(colours().selected)
        } else if lit(status) {
            Some(colours().hover)
        } else {
            None
        };
        button_style(background, colours().text, Border::default())
    }
}

pub fn field(_: &Theme, status: text_input::Status) -> text_input::Style {
    let line = match status {
        text_input::Status::Focused { .. } => colours().accent,
        text_input::Status::Hovered => colours().faint,
        _ => colours().rule,
    };
    text_input::Style {
        background: Background::Color(colours().bar),
        border: edge(line, 1.0, 4.0),
        icon: colours().muted,
        placeholder: colours().faint,
        value: colours().text,
        selection: Color {
            a: 0.4,
            ..colours().accent
        },
    }
}

/// The chat input: no box, it sits in its own bar.
pub fn chat_input(_: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        icon: colours().muted,
        placeholder: colours().faint,
        value: if status == text_input::Status::Disabled {
            colours().muted
        } else {
            colours().text
        },
        selection: Color {
            a: 0.4,
            ..colours().accent
        },
    }
}

pub fn scroll(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    for rail in [&mut style.vertical_rail, &mut style.horizontal_rail] {
        rail.background = None;
        rail.border = Border::default();
        rail.scroller.border = edge(Color::TRANSPARENT, 0.0, 2.0);
        rail.scroller.background = Background::Color(colours().rule);
    }
    style
}
