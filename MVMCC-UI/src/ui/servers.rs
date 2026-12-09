//! Saved server list, add/edit form, and ping status rows.

use iced::alignment::Horizontal;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, button, center, column, container, image, mouse_area, row, scrollable, space, text,
    text_input,
};
use iced::{Center, Element, Fill, Padding};

use crate::app::{App, Message, Ping};
use crate::store::{self, SavedServer};
use crate::style::{self, BOLD, SEMIBOLD};
use crate::ui::widgets::{hrule, letter_block, ping_colour};

pub fn view(app: &App) -> Element<'_, Message> {
    let selected = app.selected.filter(|i| *i < app.settings.servers.len());
    let mut toolbar = row![
        text("Servers").font(BOLD).size(16),
        space::horizontal(),
        button(text("Add server").size(13))
            .padding([6, 12])
            .style(style::secondary)
            .on_press(Message::AddServer),
        button(text("Refresh").size(13))
            .padding([6, 12])
            .style(style::secondary)
            .on_press(Message::Refresh),
    ]
    .spacing(8)
    .align_y(Center);
    if let Some(index) = selected {
        toolbar = toolbar.push(
            button(text("Remove").size(13))
                .padding([6, 12])
                .style(style::secondary)
                .on_press(Message::Remove(index)),
        );
        toolbar = toolbar.push(
            button(text("Edit").size(13))
                .padding([6, 12])
                .style(style::secondary)
                .on_press(Message::EditServer(index)),
        );
        toolbar = toolbar.push(
            button(text("Options").size(13))
                .padding([6, 12])
                .style(style::secondary)
                .on_press(Message::ShowServerOptions(index)),
        );
    }
    toolbar = toolbar.push(
        button(text("Join").size(13).font(SEMIBOLD))
            .padding([6, 18])
            .style(style::primary)
            .on_press_maybe(selected.map(Message::Join)),
    );

    let mut page = column![container(toolbar).padding([12, 16])];

    if let Some(form) = &app.form {
        page = page.push(
            container(
                row![
                    text_input("Name (optional)", &form.name)
                        .on_input(Message::FormName)
                        .on_submit(Message::FormSave)
                        .padding([7, 10])
                        .width(200)
                        .style(style::field),
                    text_input("Address, e.g. play.example.net", &form.address)
                        .on_input(Message::FormAddress)
                        .on_submit(Message::FormSave)
                        .padding([7, 10])
                        .width(Fill)
                        .style(style::field),
                    button(text("Save").size(13).font(SEMIBOLD))
                        .padding([7, 14])
                        .style(style::primary)
                        .on_press_maybe(
                            (!form.address.trim().is_empty()).then_some(Message::FormSave)
                        ),
                    button(text("Cancel").size(13))
                        .padding([7, 12])
                        .style(style::flat)
                        .on_press(Message::FormCancel),
                ]
                .spacing(8)
                .align_y(Center),
            )
            .padding(Padding {
                top: 0.0,
                bottom: 12.0,
                left: 16.0,
                right: 16.0,
            }),
        );
    }
    page = page.push(hrule());

    let list: Element<_> = if app.settings.servers.is_empty() {
        center(
            column![
                text("No saved servers")
                    .size(16)
                    .font(SEMIBOLD)
                    .color(style::colours().muted),
                text("Add one to see who's online before you join.")
                    .size(13)
                    .color(style::colours().faint),
            ]
            .spacing(4)
            .align_x(Center),
        )
        .into()
    } else {
        scrollable(Column::with_children(
            app.settings
                .servers
                .iter()
                .enumerate()
                .map(|(index, server)| server_row(app, index, server, selected == Some(index))),
        ))
        .direction(Direction::Vertical(
            Scrollbar::new().width(6).scroller_width(6),
        ))
        .style(style::scroll)
        .height(Fill)
        .into()
    };
    let hint = container(
        text("Double-click a server to join it.")
            .size(12)
            .color(style::colours().faint),
    )
    .padding([8, 16]);
    container(page.push(list).push(hrule()).push(hint))
        .width(Fill)
        .height(Fill)
        .style(style::page)
        .into()
}

fn server_row<'a>(
    app: &'a App,
    index: usize,
    server: &'a SavedServer,
    selected: bool,
) -> Element<'a, Message> {
    let ping = app.pings.get(&store::server_key(&server.address));
    let icon: Element<_> = match ping {
        Some(Ping::Ok {
            favicon: Some(handle),
            ..
        }) => image(handle.clone())
            .width(48)
            .height(48)
            .filter_method(image::FilterMethod::Nearest)
            .into(),
        _ => letter_block(&server.name, 48.0),
    };
    let (detail, stats): (Element<_>, Element<_>) = match ping {
        None | Some(Ping::Pending) => (
            text("Pinging...")
                .size(12)
                .color(style::colours().faint)
                .into(),
            space().into(),
        ),
        Some(Ping::Failed(reason)) => (
            text(format!("Can't reach server ({reason})"))
                .size(12)
                .color(style::colours().danger)
                .into(),
            space().into(),
        ),
        Some(Ping::Ok { info, .. }) => (
            match &info.incompatible {
                Some(reason) => text(format!("Can't join: {reason}"))
                    .size(12)
                    .color(style::colours().danger)
                    .wrapping(Wrapping::None),
                None => text(info.motd.replace('\n', "  ·  "))
                    .size(12)
                    .color(style::colours().muted)
                    .wrapping(Wrapping::None),
            }
            .into(),
            column![
                text(format!("{}/{}", info.online, info.max))
                    .size(13)
                    .font(SEMIBOLD),
                row![
                    text(info.version.as_str())
                        .size(11)
                        .color(if info.incompatible.is_some() {
                            style::colours().danger
                        } else {
                            style::colours().faint
                        })
                        .wrapping(Wrapping::None),
                    text(format!("{} ms", info.ping_ms))
                        .size(11)
                        .color(ping_colour(info.ping_ms)),
                ]
                .spacing(8),
            ]
            .spacing(2)
            .align_x(Horizontal::Right)
            .into(),
        ),
    };
    let content = row![
        icon,
        column![
            row![
                text(server.name.as_str()).font(SEMIBOLD).size(14),
                text(server.address.as_str())
                    .size(12)
                    .color(style::colours().faint),
            ]
            .spacing(8)
            .align_y(Center),
            container(detail).clip(true).width(Fill),
        ]
        .spacing(4)
        .width(Fill),
        stats,
    ]
    .spacing(14)
    .align_y(Center);
    mouse_area(
        container(content)
            .padding([10, 16])
            .width(Fill)
            .style(move |theme| {
                if selected {
                    style::block(style::colours().selected, 0.0)(theme)
                } else {
                    container::Style::default()
                }
            }),
    )
    .on_press(Message::Select(index))
    .on_double_click(Message::Join(index))
    .into()
}
