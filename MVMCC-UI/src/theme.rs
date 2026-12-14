//! Colour themes: three built in, and the user's own as JSON files in
//! `<data folder>/themes/`, which change only what they list:
//!
//! ```json
//! { "base": "dark", "accent": "#e0a040", "background": "#101014" }
//! ```

use std::cell::Cell;
use std::fs;
use std::path::Path;

use iced::{Color, color};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colours {
    pub bg: Color,
    pub pane: Color,
    pub bar: Color,
    pub hover: Color,
    pub selected: Color,
    pub rule: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    /// Mentions: the tab dot, highlighted words, and a faint wash over the line.
    pub mention: Color,
    pub nicks: [Color; 12],
}

pub const DARK: Colours = Colours {
    bg: color!(0x16171b),
    pane: color!(0x1b1c21),
    bar: color!(0x111215),
    hover: color!(0x24262d),
    selected: color!(0x2b2d36),
    rule: color!(0x2a2c34),
    text: color!(0xdfe1e6),
    muted: color!(0x8b8f9c),
    faint: color!(0x5f6370),
    accent: color!(0x8b7cf6),
    accent_hover: color!(0x9d90f8),
    success: color!(0x4cc38a),
    warning: color!(0xe0b04f),
    danger: color!(0xe86767),
    mention: color!(0xf0a040),
    nicks: [
        color!(0x8fa8ff),
        color!(0x6fd3b8),
        color!(0xf2a65e),
        color!(0xe58ad1),
        color!(0xa6d96a),
        color!(0x6cc4f0),
        color!(0xf27f7f),
        color!(0xc9a6ff),
        color!(0xe8d46a),
        color!(0x7fdcdc),
        color!(0xf59bb5),
        color!(0xb3c4d9),
    ],
};

pub const BLACK: Colours = Colours {
    bg: color!(0x000000),
    pane: color!(0x0a0a0c),
    bar: color!(0x000000),
    hover: color!(0x17181d),
    selected: color!(0x22242b),
    rule: color!(0x1f2128),
    ..DARK
};

pub const LIGHT: Colours = Colours {
    bg: color!(0xf6f7f9),
    pane: color!(0xeceef2),
    bar: color!(0xe2e5ea),
    hover: color!(0xdce0e8),
    selected: color!(0xcdd2de),
    rule: color!(0xcfd3db),
    text: color!(0x1f2128),
    muted: color!(0x585c6b),
    faint: color!(0x868a98),
    accent: color!(0x6a55e0),
    accent_hover: color!(0x5843cc),
    success: color!(0x1b7f53),
    warning: color!(0x8f6200),
    danger: color!(0xc03636),
    mention: color!(0xc46a00),
    nicks: [
        color!(0x3b5bdb),
        color!(0x0b7d65),
        color!(0xa65800),
        color!(0xa83293),
        color!(0x45800f),
        color!(0x11699a),
        color!(0xb83434),
        color!(0x743fc2),
        color!(0x7d6900),
        color!(0x0b737a),
        color!(0xb52f62),
        color!(0x465974),
    ],
};

const BUILT_IN: [(&str, &str, Colours); 3] = [
    ("dark", "Dark", DARK),
    ("black", "Black", BLACK),
    ("light", "Light", LIGHT),
];

/// Colours that mark a tab, readable on every built-in theme.
pub const TAB_COLOURS: [(&str, Color); 6] = [
    ("red", color!(0xe0474c)),
    ("orange", color!(0xe8862a)),
    ("yellow", color!(0xc9a613)),
    ("green", color!(0x2f9e5f)),
    ("blue", color!(0x3b82e6)),
    ("pink", color!(0xd6409f)),
];

/// A saved tab colour: one of the names above, or a `#rrggbb` of the user's own.
pub fn tab_colour(id: &str) -> Option<Color> {
    TAB_COLOURS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|c| c.1)
        .or_else(|| hex(id).ok())
}

thread_local! {
    // Set and read on the UI thread, which does all the drawing.
    static CURRENT: Cell<Colours> = const { Cell::new(DARK) };
}

pub fn current() -> Colours {
    CURRENT.get()
}

pub fn set(colours: Colours) {
    CURRENT.set(colours);
}

/// A theme the picker offers. `id` is what settings keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

/// The built-in themes, then the files in `dir` by name.
pub fn choices(dir: &Path) -> Vec<Choice> {
    let mut files: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".json").map(str::to_string)
        })
        .collect();
    files.sort();
    BUILT_IN
        .iter()
        .map(|(id, name, _)| Choice {
            id: (*id).into(),
            name: (*name).into(),
        })
        .chain(files.into_iter().map(|stem| Choice {
            id: format!("file:{stem}"),
            name: stem,
        }))
        .collect()
}

/// The colours of theme `id` (`None` is Dark), or why they can't be had.
pub fn load(dir: &Path, id: Option<&str>) -> Result<Colours, String> {
    let id = id.unwrap_or("dark");
    if let Some(stem) = id.strip_prefix("file:") {
        let file = format!("{stem}.json");
        let text = fs::read_to_string(dir.join(&file)).map_err(|_| format!("{file} is gone"))?;
        return parse(&text).map_err(|err| format!("{file}: {err}"));
    }
    built_in(id).ok_or_else(|| format!("no theme called {id}"))
}

fn built_in(id: &str) -> Option<Colours> {
    BUILT_IN.iter().find(|(name, ..)| *name == id).map(|b| b.2)
}

/// A theme file. Unknown keys are refused, so a misspelt one doesn't pass silently.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ThemeFile {
    base: Option<String>,
    background: Option<String>,
    pane: Option<String>,
    bar: Option<String>,
    hover: Option<String>,
    selected: Option<String>,
    rule: Option<String>,
    text: Option<String>,
    muted: Option<String>,
    faint: Option<String>,
    accent: Option<String>,
    accent_hover: Option<String>,
    success: Option<String>,
    warning: Option<String>,
    danger: Option<String>,
    mention: Option<String>,
    nicks: Option<Vec<String>>,
}

fn parse(text: &str) -> Result<Colours, String> {
    let file: ThemeFile = serde_json::from_str(text).map_err(|err| {
        // An unknown key's message goes on to list every key there is: too long to show.
        let full = err.to_string();
        match full.split_once(", expected one of ") {
            Some((short, _)) => format!("{short} on line {}", err.line()),
            None => full,
        }
    })?;
    let base = file.base.as_deref().unwrap_or("dark");
    let mut colours = built_in(base).ok_or_else(|| format!("no built-in theme \"{base}\""))?;
    let accent_given = file.accent.is_some();
    for (value, slot) in [
        (&file.background, &mut colours.bg),
        (&file.pane, &mut colours.pane),
        (&file.bar, &mut colours.bar),
        (&file.hover, &mut colours.hover),
        (&file.selected, &mut colours.selected),
        (&file.rule, &mut colours.rule),
        (&file.text, &mut colours.text),
        (&file.muted, &mut colours.muted),
        (&file.faint, &mut colours.faint),
        (&file.accent, &mut colours.accent),
        (&file.success, &mut colours.success),
        (&file.warning, &mut colours.warning),
        (&file.danger, &mut colours.danger),
        (&file.mention, &mut colours.mention),
    ] {
        if let Some(value) = value {
            *slot = hex(value)?;
        }
    }
    colours.accent_hover = match &file.accent_hover {
        Some(value) => hex(value)?,
        // Follow a new accent rather than keeping the base's hover colour.
        None if accent_given => mix(colours.accent, Color::WHITE, 0.15),
        None => colours.accent_hover,
    };
    if let Some(nicks) = &file.nicks {
        let nicks = nicks
            .iter()
            .map(|n| hex(n))
            .collect::<Result<Vec<_>, _>>()?;
        if nicks.is_empty() {
            return Err("\"nicks\" is empty".into());
        }
        // Fewer than twelve repeat.
        colours.nicks = std::array::from_fn(|i| nicks[i % nicks.len()]);
    }
    Ok(colours)
}

pub fn hex(value: &str) -> Result<Color, String> {
    value
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .map(|n| Color::from_rgb8((n >> 16) as u8, (n >> 8) as u8, n as u8))
        .ok_or_else(|| format!("\"{value}\" is not a colour like #8b7cf6"))
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a,
    }
}

/// Makes `dir`, and if it holds no theme yet, an `example.json` listing every colour.
pub fn write_example(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    if choices(dir).len() > BUILT_IN.len() {
        return;
    }
    let show = |c: Color| {
        let [r, g, b, _] = c.into_rgba8();
        Some(format!("#{r:02x}{g:02x}{b:02x}"))
    };
    let d = DARK;
    let example = ThemeFile {
        base: Some("dark".into()),
        background: show(d.bg),
        pane: show(d.pane),
        bar: show(d.bar),
        hover: show(d.hover),
        selected: show(d.selected),
        rule: show(d.rule),
        text: show(d.text),
        muted: show(d.muted),
        faint: show(d.faint),
        accent: show(d.accent),
        accent_hover: show(d.accent_hover),
        success: show(d.success),
        warning: show(d.warning),
        danger: show(d.danger),
        mention: show(d.mention),
        nicks: Some(d.nicks.iter().filter_map(|c| show(*c)).collect()),
    };
    if let Ok(text) = serde_json::to_string_pretty(&example) {
        let _ = fs::write(dir.join("example.json"), text + "\n");
    }
}

/// How bright a colour looks (WCAG relative luminance).
fn luminance(c: Color) -> f32 {
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Servers pick chat colours for a dark background. On a light one, darkens those that
/// would be hard to read, keeping their hue; dark themes get them exactly as sent.
pub fn readable(colour: Color) -> Color {
    const ENOUGH: f32 = 3.0;
    let bg = current().bg;
    if luminance(bg) < 0.35 {
        return colour;
    }
    // Each step is a shade darker, and the number of steps is fixed so no pair of
    // colours can hang the app.
    std::iter::successors(Some(colour), |c| Some(mix(*c, Color::BLACK, 0.12)))
        .take(24)
        .find(|c| contrast(*c, bg) >= ENOUGH)
        .unwrap_or(Color::BLACK)
}

/// A colour the user picked, nudged towards the theme's text colour if writing in it
/// would be hard to read.
pub fn legible(colour: Color) -> Color {
    let theme = current();
    std::iter::successors(Some(colour), |c| Some(mix(*c, theme.text, 0.12)))
        .take(24)
        .find(|c| contrast(*c, theme.bg) >= 3.0)
        .unwrap_or(theme.text)
}

/// The colour of a boss bar, as the server names it. Servers choose these, as they do
/// text colours, so they don't follow the theme.
pub fn boss_colour(colour: mvmcc_core::BossColor) -> Color {
    use mvmcc_core::BossColor::*;
    match colour {
        Pink => color!(0xe0529c),
        Blue => color!(0x4a8be0),
        Red => color!(0xd8423a),
        Green => color!(0x48b848),
        Yellow => color!(0xe6c93c),
        Purple => color!(0x8e57d6),
        White => color!(0xeeeeee),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mvmcc-theme-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_file_changes_only_what_it_lists() {
        let theme = parse(r##"{"base":"light","accent":"#102030","nicks":["#ff0000"]}"##).unwrap();
        assert_eq!(theme.accent, Color::from_rgb8(0x10, 0x20, 0x30));
        assert_ne!(theme.accent_hover, LIGHT.accent_hover);
        assert_eq!(theme.nicks, [Color::from_rgb8(0xff, 0, 0); 12]);
        assert_eq!(theme.bg, LIGHT.bg);
        assert_eq!(parse("{}").unwrap(), DARK);
    }

    #[test]
    fn mistakes_in_a_file_are_named() {
        for (file, wants) in [
            (r#"{"acent":"x"}"#, "acent"),
            (r#"{"accent":"purple"}"#, "purple"),
            (r#"{"base":"neon"}"#, "neon"),
            (r#"{"nicks":[]}"#, "nicks"),
            ("{", "EOF"),
        ] {
            let err = parse(file).unwrap_err();
            assert!(err.contains(wants), "{file}: {err}");
        }
    }

    #[test]
    fn the_example_file_is_listed_and_reads_back_as_dark() {
        let dir = temp("example");
        write_example(&dir);
        let names: Vec<String> = choices(&dir).into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["Dark", "Black", "Light", "example"]);
        let theme = load(&dir, Some("file:example")).unwrap();
        assert_eq!(theme.bg.into_rgba8(), DARK.bg.into_rgba8());
        assert_eq!(theme.nicks[11].into_rgba8(), DARK.nicks[11].into_rgba8());
        assert!(
            load(&dir, Some("file:gone"))
                .unwrap_err()
                .contains("gone.json")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picked_colour_stays_legible_as_text() {
        let navy = hex("#05051e").unwrap();
        for theme in [DARK, BLACK, LIGHT] {
            set(theme);
            assert!(contrast(legible(navy), theme.bg) >= 3.0);
            assert!(contrast(legible(theme.bg), theme.bg) >= 3.0);
        }
        set(DARK);
        let red = TAB_COLOURS[0].1;
        assert_eq!(legible(red), red);
        assert_eq!(tab_colour("#05051e"), Some(navy));
        assert_eq!(tab_colour("mauve"), None);
    }

    #[test]
    fn server_colours_are_darkened_only_where_they_would_vanish() {
        // Minecraft yellow, white and dark blue.
        let yellow = Color::from_rgb8(0xff, 0xff, 0x55);
        let blue = Color::from_rgb8(0, 0, 0xaa);
        set(DARK);
        assert_eq!(readable(yellow), yellow);
        assert_eq!(readable(blue), blue);
        set(LIGHT);
        for hard in [yellow, Color::WHITE] {
            assert!(contrast(readable(hard), LIGHT.bg) >= 3.0);
        }
        let darker = readable(yellow);
        assert!(darker.r > darker.b && darker.g > darker.b, "still yellow");
        assert_eq!(readable(blue), blue);
        set(DARK);
    }
}
