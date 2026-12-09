//! Chat log search.

use iced::widget::{Column, button, column, container, row, scrollable, space, text, text_input};
use iced::{Center, Element, Fill};

use crate::app::{App, Message};
use crate::style::{self, BOLD};
use crate::ui::widgets::hrule;

pub fn view(app: &App) -> Element<'_, Message> {
    let header = container(
        row![
            text("Chat logs").font(BOLD).size(16),
            space::horizontal(),
            button(text("Open folder").size(12))
                .padding([6, 10])
                .style(style::secondary)
                .on_press(Message::OpenLogFolder),
        ]
        .align_y(Center),
    )
    .padding([12, 16]);

    let search = container(
        row![
            text_input("Search chat, a player or a server", &app.log_query)
                .on_input(Message::LogQuery)
                .on_submit(Message::SearchLogs)
                .padding([7, 10])
                .size(13)
                .style(style::field),
            button(text("Search").size(13))
                .padding([7, 14])
                .style(style::secondary)
                .on_press(Message::SearchLogs),
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding([10, 16]);

    let status = match &app.log_results {
        _ if app.log_searching => "Searching...".to_string(),
        None => "Everything said in your tabs is saved here as plain text.".to_string(),
        Some(found) if found.total == 0 => "No matches.".to_string(),
        Some(found) if found.total > found.hits.len() => {
            format!("Newest {} of {} matches", found.hits.len(), found.total)
        }
        Some(found) if found.total == 1 => "1 match".to_string(),
        Some(found) => format!("{} matches", found.total),
    };

    let hits = app
        .log_results
        .iter()
        .flat_map(|found| &found.hits)
        .map(|hit| {
            row![
                text(format!("{} {}", hit.date, hit.time))
                    .size(12)
                    .color(style::colours().faint)
                    .width(130),
                text(hit.text.as_str()).size(13).width(Fill),
            ]
            .spacing(10)
            .into()
        });

    let page = column![
        header,
        hrule(),
        search,
        container(text(status).size(12).color(style::colours().muted)).padding([0, 16]),
        scrollable(Column::with_children(hits).spacing(4).padding([10, 16]))
            .style(style::scroll)
            .width(Fill)
            .height(Fill),
    ];
    container(page)
        .width(Fill)
        .height(Fill)
        .style(style::page)
        .into()
}
