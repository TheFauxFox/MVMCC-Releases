//! Right-hand player list sidebar and vitals footer.

use std::collections::HashMap;

use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{Column, column, container, image, mouse_area, row, scrollable, text};
use iced::{Center, Element, Fill, Font, Padding};

use crate::app::Message;
use crate::chat::{Phase, Tab};
use crate::style::{self, BOLD};
use crate::ui::widgets::{head, hrule, styled_rich_text, vitals_view};
use mvmcc_core::Sidebar;

const DEFAULT_WIDTH: f32 = 210.0;
pub const MIN_WIDTH: f32 = 140.0;
pub const MAX_WIDTH: f32 = 700.0;

pub fn width(settings: &crate::store::Settings) -> f32 {
    match settings.players_width {
        0 => DEFAULT_WIDTH,
        w => f32::from(w).clamp(MIN_WIDTH, MAX_WIDTH),
    }
}

/// The scoreboard objective the server shows at the side: its title, then each line with
/// its score on the right.
fn sidebar(side: &Sidebar) -> Element<'_, Message> {
    let mut lines = Column::new().spacing(2).push(
        container(styled_rich_text(
            &side.title,
            13.0,
            style::colours().text,
            BOLD,
            Wrapping::None,
        ))
        .width(Fill)
        .center_x(Fill)
        .clip(true),
    );
    for line in &side.lines {
        let mut entry = row![
            container(styled_rich_text(
                &line.spans,
                12.0,
                style::colours().text,
                Font::DEFAULT,
                Wrapping::None,
            ))
            .width(Fill)
            .clip(true)
        ]
        .spacing(6);
        if let Some(score) = &line.score {
            entry = entry.push(
                text(score.as_str())
                    .size(12)
                    .color(style::colours().danger)
                    .wrapping(Wrapping::None),
            );
        }
        lines = lines.push(entry);
    }
    lines.into()
}

pub fn view<'a>(
    tab: Option<&'a Tab>,
    ignored: &'a [String],
    skins: &HashMap<String, image::Handle>,
    compact: bool,
    width: f32,
) -> Element<'a, Message> {
    let (head_size, gap) = if compact { (14.0, 1) } else { (18.0, 5) };
    let content: Element<_> = match tab {
        None => text("Join a server to view players")
            .size(13)
            .color(style::colours().faint)
            .into(),
        Some(tab) if tab.players.is_empty() => text(if tab.phase == Phase::Online {
            "Nobody is listed"
        } else {
            "Not connected"
        })
        .size(13)
        .color(style::colours().faint)
        .into(),
        Some(tab) => scrollable(
            Column::with_children(tab.players.iter().map(|player| {
                let hidden = ignored.iter().any(|i| i.eq_ignore_ascii_case(&player.name));
                let label: Element<_> = if hidden {
                    text(format!("{} (ignored)", player.name))
                        .size(13)
                        .color(style::colours().faint)
                        .wrapping(Wrapping::None)
                        .into()
                } else if player.spans.is_empty() {
                    text(player.name.as_str())
                        .size(13)
                        .wrapping(Wrapping::None)
                        .into()
                } else {
                    styled_rich_text(
                        &player.spans,
                        13.0,
                        style::colours().text,
                        Font::DEFAULT,
                        Wrapping::None,
                    )
                };
                mouse_area(
                    row![head(skins, &player.id, &player.name, head_size), label]
                        .spacing(8)
                        .align_y(Center),
                )
                .on_right_press(Message::ToggleIgnore(tab.id, player.name.clone()))
                .into()
            }))
            .spacing(gap)
            .padding(Padding {
                top: 0.0,
                bottom: 0.0,
                left: 0.0,
                right: 10.0,
            }),
        )
        .direction(Direction::Vertical(
            Scrollbar::new().width(4).scroller_width(4),
        ))
        .style(style::scroll)
        .height(Fill)
        .into(),
    };
    let count = tab.map(|t| t.players.len()).unwrap_or(0);
    let mut pane = column![
        row![
            text("PLAYERS")
                .size(11)
                .font(BOLD)
                .color(style::colours().muted),
            text(count.to_string())
                .size(11)
                .color(style::colours().faint),
        ]
        .spacing(6),
        content,
    ]
    .spacing(if compact { 5 } else { 10 });
    // Health and food sit at the foot of the list; with the list closed they move
    // into the chat box instead.
    if let Some(vitals) = tab.and_then(|t| vitals_view(t, true)) {
        pane = pane.push(hrule()).push(vitals);
    }
    let pane: Element<'a, Message> = match tab.and_then(|t| t.sidebar.as_ref()) {
        Some(side) => column![sidebar(side), hrule(), pane]
            .spacing(if compact { 5 } else { 10 })
            .into(),
        None => pane.into(),
    };
    container(pane)
        .padding(if compact { [6, 10] } else { [12, 12] })
        .width(width)
        .height(Fill)
        .style(style::pane)
        .into()
}
