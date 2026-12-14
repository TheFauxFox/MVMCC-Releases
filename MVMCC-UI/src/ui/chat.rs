//! Server chat view: topic bar, scrollable message log, and input / death bar.

use iced::alignment::Horizontal;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, button, column, container, mouse_area, row, scrollable, space, text, text_input,
};
use iced::{Center, Color, Element, Fill, Font, Padding};
use mvmcc_chat::{Span, spans_to_plain};

use crate::app::{App, CHAT_INPUT, FIND_INPUT, Message, Ping};
use crate::chat::{self, Kind, Line, Phase, Tab};
use crate::font;
use crate::link::TabId;
use crate::store;
use crate::style::{self, MONO, SEMIBOLD};
use crate::theme;
use crate::ui::widgets::{
    CHAT_SIZE, boss_bars, chat_text, dot, first_line, hrule, marked_chat_text, vitals_view,
};

/// The nick column fits the widest nick of the last `NICK_LINES` lines, within these
/// bounds. Longer nicks (big rank prefixes) are clipped on the left edge's side.
const NICK_MIN: f32 = 72.0;
const NICK_MAX: f32 = 260.0;
const NICK_LINES: usize = 300;
/// Rough width of one character of a 14 px semibold nick; the column errs wide.
const NICK_CHAR: f32 = 8.0;

pub fn view<'a>(app: &'a App, tab: &'a Tab) -> Element<'a, Message> {
    let mut topic = row![
        text(tab.title.as_str()).font(SEMIBOLD).size(14),
        text(tab.address.as_str())
            .size(12)
            .color(style::colours().faint),
        dot(tab.phase.colour(), 7.0),
        text(tab.phase.label())
            .size(12)
            .color(style::colours().muted),
    ]
    .spacing(10)
    .align_y(Center);
    if let Some(Ping::Ok { info, .. }) = app.pings.get(&store::server_key(&tab.address))
        && !info.motd.is_empty()
    {
        topic = topic.push(
            container(
                text(first_line(&info.motd))
                    .size(12)
                    .color(style::colours().muted)
                    .wrapping(Wrapping::None),
            )
            .clip(true)
            .width(Fill),
        );
    } else {
        topic = topic.push(space::horizontal());
    }
    if app
        .tabs
        .iter()
        .any(|t| t.id != tab.id && store::server_key(&t.address) == store::server_key(&tab.address))
    {
        topic = topic.push(
            text(format!("as {}", tab.who.name()))
                .size(12)
                .color(style::colours().faint),
        );
    }
    topic = topic.push(
        button(text(if tab.muted { "Unmute" } else { "Mute" }).size(12))
            .padding([4, 10])
            .style(style::flat)
            .on_press(Message::ToggleMute(tab.id)),
    );
    if let Some(index) = app.server_index(&tab.address) {
        topic = topic.push(
            button(text("Options").size(12))
                .padding([4, 10])
                .style(style::flat)
                .on_press(Message::ShowServerOptions(index)),
        );
    }

    let compact = app.settings.compact;
    let h12 = app.settings.clock_12h;
    let query = tab.find.as_deref().unwrap_or_default();
    // Newest first, so a search stops once it has a page.
    let mut lines: Vec<&Line> = tab.visible_lines().rev().take(tab.shown).collect();
    lines.reverse();
    let none_found = !query.is_empty() && lines.is_empty();
    let log = scrollable(
        Column::with_children({
            let (width, time) = (nick_width(tab), time_width(h12));
            lines.into_iter().flat_map(move |line| {
                let copied = app.copied == Some((tab.id, line.id));
                let divider = (tab.divider == Some(line.id)).then(new_messages);
                let row = mouse_area(line_view(
                    tab.id,
                    (width, time),
                    clock(line.at, h12),
                    compact,
                    copied,
                    query,
                    line,
                ))
                .on_right_press(Message::CopyLine(tab.id, line.id))
                .into();
                divider.into_iter().chain([row])
            })
        })
        .spacing(if compact { 0 } else { 2 })
        .padding(if compact { [3, 10] } else { [8, 14] }),
    )
    .direction(Direction::Vertical(
        Scrollbar::new().width(6).scroller_width(6),
    ))
    .style(style::scroll)
    .anchor_bottom()
    .on_scroll(move |viewport| {
        // Anchored to the bottom, the plain offset is the distance from the bottom.
        Message::LogScrolled(
            tab.id,
            viewport.absolute_offset_reversed().y,
            viewport.absolute_offset().y,
        )
    })
    .height(Fill)
    .width(Fill);

    let id = tab.id;
    let input: Element<'_, Message> = if tab.phase == Phase::Offline {
        offline_bar(tab)
    } else if tab.dead.is_some() && tab.phase == Phase::Online {
        // Dead: no chat box until we respawn, like the vanilla death screen.
        row![
            text("You died")
                .font(SEMIBOLD)
                .size(13)
                .color(style::colours().danger),
            text("Respawn to chat again")
                .size(13)
                .color(style::colours().muted),
            space::horizontal(),
            button(text("Respawn").size(13).font(SEMIBOLD))
                .padding([6, 18])
                .style(style::primary)
                .on_press(Message::Respawn(id)),
        ]
        .spacing(10)
        .padding([7, 0])
        .align_y(Center)
        .into()
    } else {
        let online = tab.phase == Phase::Online;
        let mine = app.tab_colour(&tab.address, &tab.who);
        let mut input = row![
            text(format!("{} ›", tab.who.name()))
                .font(SEMIBOLD)
                .size(13)
                .color(mine.map_or(style::colours().muted, theme::legible)),
            text_input(
                &match &tab.thread {
                    _ if !online => "Not connected".to_string(),
                    Some(name) => format!("Private message to {name}, or /command"),
                    None => "Message, or /command".to_string(),
                },
                &tab.draft,
            )
            .on_input_maybe(online.then_some(move |value| Message::Draft(id, value)))
            .id(CHAT_INPUT)
            .on_submit(Message::Send(id))
            .padding(if app.settings.compact {
                [6, 4]
            } else {
                [11, 4]
            })
            .size(14)
            .style(style::chat_input),
        ]
        .spacing(8)
        .align_y(Center);
        if !app.players_open
            && let Some(vitals) = vitals_view(tab, false)
        {
            input = input.push(vitals);
        }
        input.into()
    };

    let mut page = column![
        container(topic)
            .padding(if app.settings.compact {
                [3, 10]
            } else {
                [8, 14]
            })
            .width(Fill)
            .style(style::pane),
        hrule(),
    ];
    if let Some(bars) = boss_bars(tab) {
        page = page.push(bars).push(hrule());
    }
    if app.whisper_options(&tab.address, &tab.who).is_some() && !tab.threads.is_empty() {
        page = page.push(thread_bar(tab)).push(hrule());
    }
    if tab.find.is_some() {
        page = page.push(find_bar(tab.id, query, none_found)).push(hrule());
    }
    // The line above the chat box takes the tab's colour.
    let edge: Element<'_, Message> = match app.tab_colour(&tab.address, &tab.who) {
        Some(colour) => container(space().width(Fill).height(2))
            .style(style::block(colour, 0.0))
            .into(),
        None => hrule(),
    };
    page = page.push(log).push(edge);
    if let Some((spans, _)) = &tab.overlay {
        page = page.push(
            container(
                text(spans_to_plain(spans))
                    .size(13)
                    .color(style::colours().muted),
            )
            .padding([3, 14])
            .width(Fill)
            .style(style::pane),
        );
    }
    if let Some(hints) = completion_hints(tab) {
        page = page.push(hints);
    }
    page.push(
        container(input)
            .padding([0, 14])
            .width(Fill)
            .style(style::pane),
    )
    .into()
}

/// The box that narrows the log to the lines containing what is typed.
fn new_messages<'a>() -> Element<'a, Message> {
    row![
        container(space().width(Fill).height(1)).style(style::rule),
        text("New messages")
            .size(11)
            .color(style::colours().mention),
        container(space().width(Fill).height(1)).style(style::rule),
    ]
    .spacing(8)
    .align_y(Center)
    .into()
}

fn find_bar<'a>(id: TabId, query: &str, none_found: bool) -> Element<'a, Message> {
    let mut bar = row![
        text_input("Find in this chat", query)
            .id(FIND_INPUT)
            .on_input(move |value| Message::Find(id, value))
            .padding([5, 8])
            .size(13)
            .width(320)
            .style(style::field),
    ]
    .spacing(10)
    .align_y(Center);
    if none_found {
        bar = bar.push(
            text("No lines match")
                .size(12)
                .color(style::colours().muted),
        );
    }
    bar = bar.push(space::horizontal()).push(
        button(text("Close (Esc)").size(12))
            .padding([4, 10])
            .style(style::flat)
            .on_press(Message::CloseFind(id)),
    );
    container(bar)
        .padding([4, 14])
        .width(Fill)
        .style(style::pane)
        .into()
}

/// All chat, then one button per private conversation, with a dot for unread ones.
fn thread_bar(tab: &Tab) -> Element<'_, Message> {
    let view = |label: &'_ str, name: Option<&str>, unread: bool| {
        let mut content = row![text(label.to_string()).size(12)]
            .spacing(6)
            .align_y(Center);
        if unread {
            content = content.push(dot(style::colours().mention, 6.0));
        }
        button(content)
            .padding([4, 10])
            .style(style::row_button(tab.thread.as_deref() == name))
            .on_press(Message::ShowThread(tab.id, name.map(str::to_string)))
    };
    let mut bar = row![view("All chat", None, false)].spacing(4);
    for thread in &tab.threads {
        bar = bar.push(view(&thread.name, Some(&thread.name), thread.unread));
    }
    container(scrollable(bar).direction(Direction::Horizontal(
        Scrollbar::new().width(3).scroller_width(3),
    )))
    .padding([4, 14])
    .width(Fill)
    .style(style::pane)
    .into()
}

/// In place of the chat box while offline: why the tab disconnected, and Reconnect.
fn offline_bar(tab: &Tab) -> Element<'_, Message> {
    let reason = tab
        .ended
        .as_ref()
        .map_or("Not connected", |problem| problem.title.as_str());
    let mut bar = row![
        dot(style::colours().danger, 7.0),
        text(reason)
            .font(SEMIBOLD)
            .size(13)
            .color(style::colours().text)
            .wrapping(Wrapping::None),
        space::horizontal(),
    ]
    .spacing(10)
    .padding([7, 0])
    .align_y(Center);
    let label = if let Some(at) = tab.retry_at {
        let secs = at
            .saturating_duration_since(std::time::Instant::now())
            .as_secs_f32()
            .ceil();
        bar = bar
            .push(
                text(format!("Reconnecting in {secs} s"))
                    .size(13)
                    .color(style::colours().muted),
            )
            .push(
                button(text("Cancel").size(13))
                    .padding([6, 14])
                    .style(style::secondary)
                    .on_press(Message::CancelRetry(tab.id)),
            );
        "Reconnect now"
    } else {
        "Reconnect"
    };
    bar.push(
        button(text(label).size(13).font(SEMIBOLD))
            .padding([6, 18])
            .style(style::primary)
            .on_press(Message::Reconnect(tab.id)),
    )
    .into()
}

/// Matches of a Tab completion with more than one, the current one highlighted. Shows at
/// most `MAX_HINTS` around the current match.
fn completion_hints(tab: &Tab) -> Option<Element<'_, Message>> {
    const MAX_HINTS: usize = 12;
    let completion = tab
        .completion
        .as_ref()
        .filter(|c| c.matches.len() > 1 && c.text() == tab.draft)?;
    let total = completion.matches.len();
    let first = completion
        .index
        .saturating_sub(MAX_HINTS / 2)
        .min(total.saturating_sub(MAX_HINTS));
    let mut hints = row![].spacing(14).align_y(Center);
    for (i, name) in completion
        .matches
        .iter()
        .enumerate()
        .skip(first)
        .take(MAX_HINTS)
    {
        let current = i == completion.index;
        hints = hints.push(
            text(name.as_str())
                .size(12)
                .font(if current { SEMIBOLD } else { Font::DEFAULT })
                .color(if current {
                    style::colours().accent_hover
                } else {
                    style::colours().muted
                })
                .wrapping(Wrapping::None),
        );
    }
    hints = hints.push(space::horizontal()).push(
        text(format!("{}/{total}  Tab / Shift+Tab", completion.index + 1))
            .size(11)
            .color(style::colours().faint)
            .wrapping(Wrapping::None),
    );
    Some(
        container(hints)
            .padding([5, 14])
            .width(Fill)
            .clip(true)
            .style(style::pane)
            .into(),
    )
}

/// Column width for this tab's nicks, from the longest of its recent player lines.
fn nick_width(tab: &Tab) -> f32 {
    let longest = tab
        .lines
        .iter()
        .rev()
        .take(NICK_LINES)
        .filter_map(|line| match &line.kind {
            Kind::Player { name, .. } => Some(name.iter().map(|s| s.text.chars().count()).sum()),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    (longest as f32 * nick_char() + 4.0).clamp(NICK_MIN, NICK_MAX)
}

/// Room for one character of a nick: measured for a picked font, which may be far
/// wider than the default.
fn nick_char() -> f32 {
    const SAMPLE: &str = "Steve_Alex_2024xyz";
    match font::current() {
        Some(_) => font::width(SAMPLE, CHAT_SIZE, font::chat(SEMIBOLD)) / SAMPLE.len() as f32,
        None => NICK_CHAR,
    }
}

fn clock(at: chrono::NaiveTime, h12: bool) -> String {
    at.format(if h12 { "%I:%M %p" } else { "%H:%M" })
        .to_string()
}

/// Room for the time at the start of a line.
fn time_width(h12: bool) -> f32 {
    let (default, sample) = if h12 {
        (66.0, "00:00 PM")
    } else {
        (46.0, "00:00")
    };
    match font::current() {
        Some(_) => f32::max(
            default,
            font::width(sample, 12.0, font::chat(Font::DEFAULT)) + 6.0,
        ),
        None => default,
    }
}

fn line_view<'a>(
    tab: TabId,
    (nick_width, time_width): (f32, f32),
    clock: String,
    compact: bool,
    copied: bool,
    find: &str,
    line: &'a Line,
) -> Element<'a, Message> {
    // Mentions, and while finding, the matches.
    let marks = |spans: &[Span]| {
        let mut marks = line.highlights.clone();
        marks.extend(chat::find_ranges(&spans_to_plain(spans), find));
        marks
    };
    let (nick_el, body_el): (Element<'_, Message>, Element<'_, Message>) = match &line.kind {
        Kind::Player {
            plain_name: _,
            name,
            body,
        } => {
            // Names keep only the colours the server sent: no client-picked nick colours.
            (
                chat_text(
                    name,
                    None,
                    tab,
                    style::colours().text,
                    SEMIBOLD,
                    Wrapping::None,
                ),
                marked_chat_text(
                    body,
                    &marks(body),
                    tab,
                    style::colours().text,
                    Wrapping::Glyph,
                ),
            )
        }
        Kind::Joined(name) => (
            text("-->")
                .font(font::chat(Font::DEFAULT))
                .size(14)
                .color(style::colours().success)
                .wrapping(Wrapping::None)
                .into(),
            chat_text(
                name,
                Some(" joined"),
                tab,
                style::colours().muted,
                Font::DEFAULT,
                Wrapping::Glyph,
            ),
        ),
        Kind::Left(name) => (
            text("<--")
                .font(font::chat(Font::DEFAULT))
                .size(14)
                .color(style::colours().faint)
                .wrapping(Wrapping::None)
                .into(),
            chat_text(
                name,
                Some(" left"),
                tab,
                style::colours().muted,
                Font::DEFAULT,
                Wrapping::Glyph,
            ),
        ),
        Kind::Whisper(spans) => (
            text("*")
                .font(font::chat(Font::DEFAULT))
                .size(14)
                .color(style::colours().accent)
                .wrapping(Wrapping::None)
                .into(),
            marked_chat_text(
                spans,
                &marks(spans),
                tab,
                style::colours().accent_hover,
                Wrapping::Glyph,
            ),
        ),
        Kind::Server(spans) => (
            text("--")
                .font(font::chat(Font::DEFAULT))
                .size(14)
                .color(style::colours().faint)
                .wrapping(Wrapping::None)
                .into(),
            marked_chat_text(
                spans,
                &marks(spans),
                tab,
                style::colours().text,
                Wrapping::Glyph,
            ),
        ),
        Kind::Note(msg) => (
            text("--")
                .font(font::chat(Font::DEFAULT))
                .size(14)
                .color(style::colours().faint)
                .wrapping(Wrapping::None)
                .into(),
            text(msg.as_str())
                .font(font::chat(Font::DEFAULT))
                .size(14)
                .color(style::colours().faint)
                .wrapping(Wrapping::Glyph)
                .into(),
        ),
        Kind::Problem(problem) => {
            let mut body = column![
                text(problem.title.as_str())
                    .font(font::chat(SEMIBOLD))
                    .size(14)
                    .color(style::colours().danger),
                chat_text(
                    &problem.detail,
                    None,
                    tab,
                    style::colours().text,
                    Font::DEFAULT,
                    Wrapping::WordOrGlyph,
                ),
            ]
            .spacing(2);
            if let Some(hint) = &problem.hint {
                body = body.push(
                    text(hint.as_str())
                        .font(font::chat(Font::DEFAULT))
                        .size(13)
                        .color(style::colours().muted),
                );
            }
            (
                text("!!")
                    .font(font::chat(Font::DEFAULT))
                    .size(14)
                    .color(style::colours().danger)
                    .wrapping(Wrapping::None)
                    .into(),
                container(body)
                    .padding(Padding {
                        top: 4.0,
                        bottom: 4.0,
                        ..Padding::ZERO
                    })
                    .into(),
            )
        }
    };
    let time_font = match font::current() {
        Some(_) => font::chat(Font::DEFAULT),
        None => MONO,
    };
    let row = row![
        container(
            text(clock)
                .font(time_font)
                .size(12)
                .color(style::colours().faint)
                .wrapping(Wrapping::None)
        )
        .width(time_width)
        .padding(Padding {
            top: 2.0,
            ..Padding::ZERO
        }),
        container(nick_el)
            .width(nick_width)
            .align_x(Horizontal::Right)
            .clip(true),
        container(body_el).width(Fill),
    ]
    .spacing(if compact { 8 } else { 10 });
    if copied {
        let tint = Color {
            a: 0.22,
            ..style::colours().accent
        };
        container(row)
            .width(Fill)
            .style(style::block(tint, 0.0))
            .into()
    } else if line.mention {
        container(row)
            .width(Fill)
            .style(style::block(style::mention_line(), 0.0))
            .into()
    } else {
        row.into()
    }
}
