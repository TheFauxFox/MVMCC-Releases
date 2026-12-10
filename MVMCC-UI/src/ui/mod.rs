//! Top-level UI layout and view dispatch.

mod account_menu;
mod auth;
mod chat;
pub mod colour_picker;
mod dropdown;
mod logs;
mod players;
mod server_options;
mod servers;
mod settings;
mod span_tips;
mod top_bar;
mod widgets;

use iced::widget::{button, center, column, container, mouse_area, row, space, stack, text};
use iced::{Element, Fill};

use crate::app::{App, Message, Screen, View};
use crate::chat::Tab;
use crate::style;
use widgets::{hrule, vrule};

pub fn view(app: &App) -> Element<'_, Message> {
    match app.screen {
        Screen::SignIn => auth::sign_in_screen(app),
        Screen::JoinPrompt => auth::join_prompt(app),
        Screen::Main => {
            let mut main = column![top_bar::view(app), hrule()];
            if let Some(ready) = &app.update {
                main = main.push(update_bar(ready)).push(hrule());
            }
            let main = main.push(body(app));
            if app.menu_open {
                stack![
                    main,
                    mouse_area(
                        container(space())
                            .width(Fill)
                            .height(Fill)
                            .style(style::scrim)
                    )
                    .on_press(Message::CloseMenu),
                    container(account_menu::view(app)).padding([top_bar::height(app), 8]),
                ]
                .into()
            } else {
                main.into()
            }
        }
    }
}

/// Shown above everything while a downloaded update waits for a restart.
fn update_bar(ready: &crate::update::Ready) -> Element<'_, Message> {
    container(
        row![
            text(format!("Version {} is ready.", ready.version))
                .size(13)
                .font(style::SEMIBOLD),
            text("Restarting closes your server tabs.")
                .size(13)
                .color(style::colours().muted),
            space::horizontal(),
            button(text("Later").size(13))
                .padding([5, 14])
                .style(style::secondary)
                .on_press(Message::DismissUpdate),
            button(text("Restart to update").size(13).font(style::SEMIBOLD))
                .padding([5, 16])
                .style(style::primary)
                .on_press(Message::ApplyUpdate),
        ]
        .spacing(12)
        .align_y(iced::Center),
    )
    .padding([6, 12])
    .style(style::notice(style::colours().accent))
    .into()
}

fn body(app: &App) -> Element<'_, Message> {
    match app.view {
        View::Servers => servers::view(app),
        View::Settings => settings::view(app),
        View::Logs => logs::view(app),
        View::ServerOptions(index) => match app.settings.servers.get(index) {
            Some(server) => server_options::view(app, server),
            None => servers::view(app),
        },
        View::Tab(id) => match app.tab(id) {
            Some(tab) => with_players(app, chat::view(app, tab), Some(tab)),
            None => center(text("This tab was closed.")).into(),
        },
    }
}

fn with_players<'a>(
    app: &'a App,
    main: Element<'a, Message>,
    tab: Option<&'a Tab>,
) -> Element<'a, Message> {
    let main = container(main).width(Fill).height(Fill).style(style::page);
    if !app.players_open {
        return main.into();
    }
    let ignored = tab
        .and_then(|tab| app.server_index(&tab.address))
        .map_or(&[][..], |i| &app.settings.servers[i].ignored);
    row![
        main,
        vrule(),
        players::view(tab, ignored, &app.skins, app.settings.compact)
    ]
    .into()
}
