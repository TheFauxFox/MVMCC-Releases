//! Top navigation bar: active account switcher, server tabs, and players toggle.

use iced::widget::text::Wrapping;
use iced::widget::{Row, button, container, row, space, text};
use iced::{Center, Element, Fill, Padding};

use crate::app::{App, Message, View};
use crate::link::Who;
use crate::style::{self, SEMIBOLD};
use crate::ui::widgets::{dot, head, vrule};

pub fn height(app: &App) -> u16 {
    if app.settings.compact { 34 } else { 46 }
}

pub fn view(app: &App) -> Element<'_, Message> {
    // Pushes labels to the middle of the bar.
    let top = if app.settings.compact { 7.0 } else { 13.0 };
    let (id, name) = match &app.active {
        Some(Who::Account(a)) => (a.id.as_str(), a.name.as_str()),
        Some(Who::Offline(name)) => ("", name.as_str()),
        None => ("", ""),
    };
    let me = button(
        row![
            head(
                &app.skins,
                id,
                name,
                if app.settings.compact { 18.0 } else { 22.0 }
            ),
            text(name).font(SEMIBOLD).size(14),
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding(Padding {
        top,
        left: 12.0,
        right: 12.0,
        bottom: 0.0,
    })
    .height(Fill)
    .style(style::tab(app.menu_open))
    .on_press(Message::ToggleMenu);

    let mut tabs = Row::new().height(Fill).align_y(Center);
    tabs = tabs.push(
        button(text("Servers").size(13).font(SEMIBOLD))
            .padding(Padding {
                top,
                left: 16.0,
                right: 16.0,
                bottom: 0.0,
            })
            .height(Fill)
            .style(style::tab(app.view == View::Servers))
            .on_press(Message::ShowServers),
    );
    tabs = tabs.push(vrule());
    for tab in &app.tabs {
        let active = app.view == View::Tab(tab.id);
        let mut label = row![
            dot(tab.phase.colour(), 7.0),
            text(tab.title.as_str()).size(13).wrapping(Wrapping::None),
        ]
        .spacing(7)
        .align_y(Center);
        if tab.mentioned && !active {
            label = label.push(dot(style::colours().mention, 7.0));
        } else if tab.unread && !active {
            label = label.push(dot(style::colours().accent, 6.0));
        }
        // One button per tab so hovering anywhere on it (× included) lights it as one piece.
        let close = button(text("×").size(14))
            .padding([0, 4])
            .style(style::tab_close)
            .on_press(Message::CloseTab(tab.id));
        tabs = tabs.push(
            button(row![label, close].spacing(6).align_y(Center))
                .padding(Padding {
                    top,
                    bottom: 0.0,
                    left: 14.0,
                    right: 8.0,
                })
                .height(Fill)
                .style(style::tinted_tab(
                    active,
                    app.tab_colour(&tab.address, &tab.who),
                ))
                .on_press(Message::ShowTab(tab.id)),
        );
        tabs = tabs.push(vrule());
    }

    let mut bar = row![me, vrule(), tabs, space::horizontal()]
        .height(Fill)
        .align_y(Center);
    if matches!(app.view, View::Tab(_)) {
        bar = bar.push(
            button(
                text(if app.players_open {
                    "Hide players"
                } else {
                    "Show players"
                })
                .size(12),
            )
            .padding([6, 10])
            .style(style::flat)
            .on_press(Message::TogglePlayers),
        );
    }
    container(bar.padding(Padding {
        right: 6.0,
        ..Padding::ZERO
    }))
    .height(u32::from(height(app)))
    .width(Fill)
    .style(style::bar)
    .into()
}
