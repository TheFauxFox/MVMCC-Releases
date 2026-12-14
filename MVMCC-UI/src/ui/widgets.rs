//! Reusable UI widgets and formatting helpers.

use std::collections::HashMap;
use std::ops::Range;

use iced::alignment::Horizontal;
use iced::font::{Style as FontStyle, Weight};
use iced::widget::text::Wrapping;
use iced::widget::{Column, center, column, container, image, rich_text, row, space, span, text};
use iced::{Center, Color, Element, Fill, Font, Length};
use mvmcc_chat::{Click, Span};

use crate::app::Message;
use crate::chat::{Phase, Tab};
use crate::font;
use crate::link::TabId;
use crate::style::{self, BOLD};
use crate::theme;
use crate::ui::span_tips::SpanTips;

const METER_WIDTH: f32 = 64.0;
/// Text size of chat lines.
pub const CHAT_SIZE: f32 = 14.0;

fn rgb_color(rgb: u32) -> Color {
    Color::from_rgb8(
        ((rgb >> 16) & 0xFF) as u8,
        ((rgb >> 8) & 0xFF) as u8,
        (rgb & 0xFF) as u8,
    )
}

fn span_font(base: Font, bold: bool, italic: bool) -> Font {
    Font {
        weight: if bold { Weight::Bold } else { base.weight },
        style: if italic {
            FontStyle::Italic
        } else {
            base.style
        },
        ..base
    }
}

pub fn styled_rich_text<'a>(
    spans: &'a [Span],
    size: f32,
    default_color: Color,
    base_font: Font,
    wrapping: Wrapping,
) -> Element<'a, Message> {
    let items: Vec<iced::widget::text::Span<'a, ()>> = spans
        .iter()
        .map(|s| {
            span(s.text.as_str())
                .color(
                    s.color
                        .map(|c| theme::readable(rgb_color(c)))
                        .unwrap_or(default_color),
                )
                .font(span_font(base_font, s.bold, s.italic))
                .underline(s.underlined)
                .strikethrough(s.strikethrough)
        })
        .collect();
    rich_text(items).size(size).wrapping(wrapping).into()
}

/// A chat line's text: server colours and styles, clickable spans (`click_event`) as
/// links, and a tooltip on spans that carry a `hover_event`. `suffix` is plain text the
/// client adds after the server's spans (" joined", " left").
pub fn chat_text<'a>(
    spans: &'a [Span],
    suffix: Option<&'static str>,
    tab: TabId,
    default_color: Color,
    base_font: Font,
    wrapping: Wrapping,
) -> Element<'a, Message> {
    rich_chat_text(spans, &[], suffix, tab, default_color, base_font, wrapping)
}

/// A chat line's body with its mentions highlighted: `highlights` are byte ranges in the
/// spans' joined text.
pub fn marked_chat_text<'a>(
    spans: &'a [Span],
    highlights: &[Range<usize>],
    tab: TabId,
    default_color: Color,
    wrapping: Wrapping,
) -> Element<'a, Message> {
    rich_chat_text(
        spans,
        highlights,
        None,
        tab,
        default_color,
        Font::DEFAULT,
        wrapping,
    )
}

/// Pieces of `spans` cut where a highlight starts or ends: (text, its span, highlighted).
fn cut_at_highlights<'a>(
    spans: &'a [Span],
    highlights: &[Range<usize>],
) -> Vec<(&'a str, &'a Span, bool)> {
    let mut pieces = Vec::with_capacity(spans.len());
    let mut offset = 0;
    for s in spans {
        let end = offset + s.text.len();
        let mut cuts: Vec<usize> = highlights
            .iter()
            .flat_map(|r| [r.start, r.end])
            .filter(|at| *at > offset && *at < end && s.text.is_char_boundary(at - offset))
            .map(|at| at - offset)
            .collect();
        cuts.push(s.text.len());
        cuts.sort_unstable();
        cuts.dedup();
        let mut from = 0;
        for to in cuts {
            if to > from {
                let at = offset + from;
                let marked = highlights.iter().any(|r| r.start <= at && at < r.end);
                pieces.push((&s.text[from..to], s, marked));
            }
            from = to;
        }
        offset = end;
    }
    pieces
}

fn rich_chat_text<'a>(
    spans: &'a [Span],
    highlights: &[Range<usize>],
    suffix: Option<&'static str>,
    tab: TabId,
    default_color: Color,
    base_font: Font,
    wrapping: Wrapping,
) -> Element<'a, Message> {
    let pieces = cut_at_highlights(spans, highlights);
    let mut items: Vec<iced::widget::text::Span<'a, Click>> = pieces
        .iter()
        .map(|(piece, s, marked)| {
            span(*piece)
                .color(
                    s.color
                        .map(|c| theme::readable(rgb_color(c)))
                        .unwrap_or(default_color),
                )
                .font(font::chat(span_font(base_font, s.bold, s.italic)))
                .underline(s.underlined)
                .strikethrough(s.strikethrough)
                .link_maybe(s.click.clone())
                .background_maybe(marked.then_some(style::mention_word()))
        })
        .collect();
    if let Some(suffix) = suffix {
        items.push(
            span(suffix)
                .color(default_color)
                .font(font::chat(base_font)),
        );
    }

    // One tooltip per run of spans that share a hover.
    let mut owner = Vec::with_capacity(items.len());
    let mut hovers: Vec<&'a [Span]> = Vec::new();
    for (_, s, _) in &pieces {
        owner.push(s.hover.as_deref().map(|hover| {
            match hovers.last() {
                Some(last) if *last == hover => {}
                _ => hovers.push(hover),
            }
            hovers.len() - 1
        }));
    }
    owner.resize(items.len(), None);

    let text = rich_text(items.clone())
        .size(CHAT_SIZE)
        .wrapping(wrapping)
        .on_link_click(move |click| Message::ChatClick(tab, click));
    if hovers.is_empty() {
        return text.into();
    }
    let tips = hovers
        .into_iter()
        .map(|hover| {
            container(styled_rich_text(
                hover,
                13.0,
                style::colours().text,
                Font::DEFAULT,
                Wrapping::WordOrGlyph,
            ))
            .max_width(420)
            .padding([6, 9])
            .style(style::menu)
            .into()
        })
        .collect();
    SpanTips::new(text, items, CHAT_SIZE, wrapping, owner, tips).into()
}

pub fn head<'a>(
    skins: &HashMap<String, image::Handle>,
    id: &str,
    name: &str,
    size: f32,
) -> Element<'a, Message> {
    match skins.get(id) {
        Some(handle) => image(handle.clone())
            .width(size)
            .height(size)
            .filter_method(image::FilterMethod::Nearest)
            .into(),
        None => letter_block(name, size),
    }
}

/// A coloured square with the first letter, used until a skin or favicon loads.
pub fn letter_block<'a>(name: &str, size: f32) -> Element<'a, Message> {
    let letter = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    center(
        text(letter)
            .font(BOLD)
            .size((size * 0.5).max(9.0))
            .color(style::colours().bg),
    )
    .width(size)
    .height(size)
    .style(style::block(style::nick_colour(name), 2.0))
    .into()
}

pub fn dot<'a>(colour: Color, size: f32) -> Element<'a, Message> {
    container(space().width(size).height(size))
        .style(style::block(colour, size))
        .into()
}

/// How full a 20-point meter is, from 0 to 1.
fn meter_fill(value: f32) -> f32 {
    (value / 20.0).clamp(0.0, 1.0)
}

/// A labelled bar with the number beside it. Health shows whole points, rounded up the
/// way the hearts are.
fn meter<'a>(label: &'a str, value: f32, colour: Color, stretch: bool) -> Element<'a, Message> {
    let track = if stretch {
        let filled = (meter_fill(value) * 1000.0).round() as u16;
        let mut bar = row![].height(6);
        if filled > 0 {
            bar = bar.push(
                container(space().height(6))
                    .width(Length::FillPortion(filled))
                    .style(style::block(colour, 3.0)),
            );
        }
        if filled < 1000 {
            bar = bar.push(space().width(Length::FillPortion(1000 - filled)));
        }
        container(bar)
            .width(Fill)
            .style(style::block(style::colours().rule, 3.0))
    } else {
        let fill = container(space().width(METER_WIDTH * meter_fill(value)).height(6))
            .style(style::block(colour, 3.0));
        container(fill)
            .width(METER_WIDTH)
            .height(6)
            .style(style::block(style::colours().rule, 3.0))
    };
    row![
        text(label)
            .size(11)
            .font(BOLD)
            .color(style::colours().muted)
            .width(44)
            .wrapping(Wrapping::None),
        track,
        text(format!("{}", value.ceil() as i32))
            .size(12)
            .width(22)
            .align_x(Horizontal::Right)
            .wrapping(Wrapping::None),
    ]
    .spacing(8)
    .align_y(Center)
    .into()
}

/// Health and food for a connected tab, stacked (in the player list) or in one line
/// (in the chat box).
pub fn vitals_view(tab: &Tab, stacked: bool) -> Option<Element<'_, Message>> {
    let (health, food) = tab.vitals.filter(|_| tab.phase == Phase::Online)?;
    let health = meter("HEALTH", health, style::colours().danger, stacked);
    let food = meter("FOOD", food as f32, style::colours().warning, stacked);
    Some(if stacked {
        column![health, food].spacing(6).into()
    } else {
        row![health, food].spacing(16).align_y(Center).into()
    })
}

/// The server's boss bars: a title over a bar filled to its health, centred above the chat.
pub fn boss_bars(tab: &Tab) -> Option<Element<'_, Message>> {
    if tab.bars.is_empty() {
        return None;
    }
    let bars = Column::with_children(tab.bars.iter().map(|bar| {
        let filled = (bar.health.clamp(0.0, 1.0) * 1000.0).round() as u16;
        let mut track = row![].height(6);
        if filled > 0 {
            track = track.push(
                container(space().height(6))
                    .width(Length::FillPortion(filled))
                    .style(style::block(theme::boss_colour(bar.color), 3.0)),
            );
        }
        if filled < 1000 {
            track = track.push(space().width(Length::FillPortion(1000 - filled)));
        }
        column![
            container(styled_rich_text(
                &bar.title,
                12.0,
                style::colours().text,
                Font::DEFAULT,
                Wrapping::None,
            ))
            .clip(true),
            container(track)
                .width(Fill)
                .style(style::block(style::colours().rule, 3.0)),
        ]
        .spacing(3)
        .width(360)
        .into()
    }))
    .spacing(6)
    .align_x(Center);
    Some(
        container(bars)
            .padding([6, 14])
            .width(Fill)
            .center_x(Fill)
            .style(style::pane)
            .into(),
    )
}

pub fn hrule<'a>() -> Element<'a, Message> {
    container(space().width(Fill).height(1))
        .style(style::rule)
        .into()
}

pub fn vrule<'a>() -> Element<'a, Message> {
    container(space().width(1).height(Fill))
        .height(Length::Fill)
        .style(style::rule)
        .into()
}

pub fn ping_colour(ms: i64) -> Color {
    match ms {
        ..=80 => style::colours().success,
        81..=200 => style::colours().warning,
        _ => style::colours().danger,
    }
}

pub fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim()
}

pub fn short_url(url: &str) -> String {
    let bare = url.split('?').next().unwrap_or(url);
    bare.trim_start_matches("https://").to_string()
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one expected range reads clearer as [a..b]
mod tests {
    use super::*;

    #[test]
    fn highlights_cut_spans_without_losing_styles() {
        let spans = vec![
            Span {
                text: "hey Fa".into(),
                ..Default::default()
            },
            Span {
                text: "ux!".into(),
                bold: true,
                ..Default::default()
            },
        ];
        let pieces: Vec<(&str, bool, bool)> = cut_at_highlights(&spans, &[4..8])
            .into_iter()
            .map(|(text, s, marked)| (text, s.bold, marked))
            .collect();
        assert_eq!(
            pieces,
            [
                ("hey ", false, false),
                ("Fa", false, true),
                ("ux", true, true),
                ("!", true, false)
            ]
        );
        assert_eq!(cut_at_highlights(&spans, &[]).len(), 2);
    }

    mod chat_text {
        use iced::mouse::{Button, Event as Mouse};
        use iced::{Event, Point, Settings};
        use iced_test::Simulator;
        use mvmcc_chat::{Click, styled_json};

        use super::super::*;

        const LINE: &str = r#"["Go to ",{"text":"[spawn]","color":"gold","underlined":true,
            "click_event":{"action":"suggest_command","command":"/spawn"},
            "hover_event":{"action":"show_text","value":"Suggests /spawn"}},
            " or ",{"text":"[site]","click_event":{"action":"open_url","url":"https://example.com"}},
            " ",{"text":"[copy]","click_event":{"action":"copy_to_clipboard","value":"copied!"}}]"#;

        fn simulator(spans: &[Span]) -> Simulator<'_, Message> {
            let line = chat_text(
                spans,
                None,
                7,
                style::colours().text,
                Font::DEFAULT,
                Wrapping::Glyph,
            );
            Simulator::with_size(Settings::default(), (600.0, 200.0), line)
        }

        fn move_to(sim: &mut Simulator<'_, Message>, x: f32) {
            let position = Point::new(x, 8.0);
            sim.point_at(position);
            sim.simulate([Event::Mouse(Mouse::CursorMoved { position })]);
        }

        /// Click at each x across the line; returns the x and action of every click.
        fn sweep(spans: &[Span]) -> Vec<(f32, Click)> {
            let mut hits = Vec::new();
            for step in 0..200 {
                let x = 0.5 + step as f32 * 2.0;
                let mut sim = simulator(spans);
                move_to(&mut sim, x);
                sim.simulate([
                    Event::Mouse(Mouse::ButtonPressed(Button::Left)),
                    Event::Mouse(Mouse::ButtonReleased(Button::Left)),
                ]);
                for message in sim.into_messages() {
                    match message {
                        Message::ChatClick(7, click) => hits.push((x, click)),
                        other => panic!("unexpected {other:?}"),
                    }
                }
            }
            hits
        }

        #[test]
        fn clicking_a_span_sends_its_action_and_plain_text_sends_nothing() {
            let spans = styled_json(LINE).unwrap();
            let hits = sweep(&spans);
            assert!(
                hits.iter().all(|(x, _)| *x > 20.0),
                "\"Go to \" clicked: {hits:?}"
            );
            let mut seen: Vec<Click> = Vec::new();
            for (_, click) in hits {
                if seen.last() != Some(&click) {
                    seen.push(click);
                }
            }
            assert_eq!(
                seen,
                [
                    Click::SuggestCommand("/spawn".into()),
                    Click::OpenUrl("https://example.com".into()),
                    Click::CopyToClipboard("copied!".into()),
                ]
            );
        }

        #[test]
        fn hovering_a_span_draws_its_tooltip_and_nothing_else_does() {
            let spans = styled_json(LINE).unwrap();
            let spawn_x = sweep(&spans)
                .into_iter()
                .find(|(_, c)| matches!(c, Click::SuggestCommand(_)))
                .map(|(x, _)| x)
                .unwrap();
            let site_x = sweep(&spans)
                .into_iter()
                .find(|(_, c)| matches!(c, Click::OpenUrl(_)))
                .map(|(x, _)| x)
                .unwrap();
            let dir = std::env::temp_dir().join(format!("mvmcc-span-tips-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let shot = |x: f32, name: &str| {
                let mut sim = simulator(&spans);
                move_to(&mut sim, x);
                let snap = sim.snapshot(&iced::Theme::Dark).unwrap();
                let path = dir.join(name);
                let _ = std::fs::remove_file(&path);
                assert!(snap.matches_image(&path).unwrap()); // writes it
                (snap, path)
            };
            let (_, idle) = shot(2.0, "idle.png");
            let (over_site, _) = shot(site_x, "site.png");
            let (over_spawn, _) = shot(spawn_x, "spawn.png");
            // No hover on plain text or on [site] (a link without a hover_event): the only
            // change over [site] is the link underline, so the frame differs from idle but
            // there is no tooltip box; over [spawn] the tooltip is drawn.
            assert!(!over_spawn.matches_image(&idle).unwrap());
            assert!(!over_site.matches_image(dir.join("spawn.png")).unwrap());
            if std::env::var_os("MVMCC_KEEP_SNAPSHOTS").is_some() {
                eprintln!("snapshots in {}", dir.display());
            } else {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }

    #[test]
    fn short_url_drops_scheme_and_query() {
        assert_eq!(
            short_url("https://www.microsoft.com/link?otc=ABCD"),
            "www.microsoft.com/link"
        );
    }

    #[test]
    fn meters_fill_in_proportion_and_never_overflow() {
        assert_eq!(meter_fill(20.0), 1.0);
        assert_eq!(meter_fill(10.0), 0.5);
        assert_eq!(meter_fill(0.0), 0.0);
        // Absorption or a health boost can push the value past 20.
        assert_eq!(meter_fill(34.0), 1.0);
        assert_eq!(meter_fill(-1.0), 0.0);
    }

    #[test]
    fn ping_colours_step_up() {
        assert_eq!(ping_colour(20), style::colours().success);
        assert_eq!(ping_colour(150), style::colours().warning);
        assert_eq!(ping_colour(400), style::colours().danger);
    }
}
