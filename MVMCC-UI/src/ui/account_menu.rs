//! Account switcher dropdown menu.

use iced::widget::{Column, button, container, row, text};
use iced::{Center, Element, Fill};

use crate::app::{App, Message, SignIn};
use crate::link::Who;
use crate::style::{self, BOLD};
use crate::ui::auth::sign_in_status;
use crate::ui::widgets::head;

pub fn view(app: &App) -> Element<'_, Message> {
    let active_key = app.active.as_ref().map(Who::key);
    let mut items = Column::new().spacing(2).width(280);
    items = items.push(
        container(
            text("ACCOUNTS")
                .size(11)
                .font(BOLD)
                .color(style::colours().muted),
        )
        .padding([6, 10]),
    );
    for account in &app.accounts {
        let current = active_key.as_deref() == Some(account.id.as_str());
        items = items.push(
            row![
                button(
                    row![
                        head(&app.skins, &account.id, &account.name, 22.0),
                        text(account.name.as_str()).size(14).width(Fill),
                        text(if current { "✓" } else { "" })
                            .size(13)
                            .color(style::colours().accent),
                    ]
                    .spacing(10)
                    .align_y(Center),
                )
                .padding([6, 10])
                .width(Fill)
                .style(style::row_button(current))
                .on_press(Message::UseAccount(account.id.clone())),
                button(container(text("Sign out").size(11)).center_y(Fill))
                    .padding([0, 10])
                    .height(Fill)
                    .style(style::menu_action)
                    .on_press(Message::SignOut(account.id.clone())),
            ]
            .spacing(2)
            .height(34)
            .align_y(Center),
        );
    }
    if app.dev_offline {
        let current = matches!(app.active, Some(Who::Offline(_)));
        items = items.push(
            button(
                text(format!("Offline: {} (dev)", app.offline_name))
                    .size(13)
                    .color(style::colours().warning),
            )
            .padding([6, 10])
            .width(Fill)
            .style(style::row_button(current))
            .on_press(Message::UseOffline),
        );
    }
    if app.sign_in == SignIn::Idle {
        items = items.push(
            button(text("+  Add account").size(13))
                .padding([8, 10])
                .width(Fill)
                .style(style::menu_action)
                .on_press(Message::AddAccount),
        );
    } else {
        items = items.push(container(sign_in_status(&app.sign_in, false)).padding([8, 10]));
    }
    items = items.push(
        button(text("Chat logs").size(13))
            .padding([8, 10])
            .width(Fill)
            .style(style::menu_action)
            .on_press(Message::ShowLogs),
    );
    items = items.push(
        button(text("Settings").size(13))
            .padding([8, 10])
            .width(Fill)
            .style(style::menu_action)
            .on_press(Message::ShowSettings),
    );
    items = items.push(
        container(
            text("New tabs use the selected account.")
                .size(11)
                .color(style::colours().faint),
        )
        .padding([4, 10]),
    );
    container(items.padding(4)).style(style::menu).into()
}
