//! Sign-in screen, device-code status widget, and first-run join prompt.

use iced::alignment::Horizontal;
use iced::widget::{button, center, column, container, row, space, text, text_input};
use iced::{Center, Element};

use crate::app::{App, Message, SignIn};
use crate::link::Who;
use crate::style::{self, BOLD, MONO, SEMIBOLD};
use crate::ui::widgets::{head, short_url};

pub fn sign_in_screen(app: &App) -> Element<'_, Message> {
    let mut card = column![
        text("MVMCC").font(BOLD).size(34),
        text("Sign in with your Minecraft account to start chatting.")
            .size(14)
            .color(style::colours().muted),
        space().height(18),
        sign_in_status(&app.sign_in, true),
    ]
    .spacing(6)
    .align_x(Center)
    .max_width(460);

    if app.dev_offline {
        card = card.push(space().height(24)).push(
            container(
                column![
                    text("Developer: offline-mode test servers")
                        .size(12)
                        .color(style::colours().warning),
                    row![
                        text_input("Name", &app.offline_name)
                            .on_input(Message::OfflineName)
                            .on_submit(Message::ContinueOffline)
                            .padding([6, 10])
                            .width(160)
                            .style(style::field),
                        button(text("Continue offline").size(13))
                            .padding([6, 12])
                            .style(style::secondary)
                            .on_press(Message::ContinueOffline),
                    ]
                    .spacing(8)
                    .align_y(Center),
                ]
                .spacing(8)
                .align_x(Center),
            )
            .padding(12)
            .style(style::notice(style::colours().warning)),
        );
    }
    container(center(card)).style(style::page).into()
}

/// The sign-in button, code and progress. `large` is the full screen; otherwise it
/// fits inside the account menu.
pub fn sign_in_status(sign_in: &SignIn, large: bool) -> Element<'_, Message> {
    let size = |big: u32, small: u32| if large { big } else { small };
    match sign_in {
        SignIn::Idle => button(text("Sign in").font(SEMIBOLD).size(size(15, 13)))
            .padding(if large { [10, 28] } else { [6, 14] })
            .style(style::primary)
            .on_press(Message::SignIn)
            .into(),
        SignIn::Waiting => text("Getting a sign-in code...")
            .size(size(14, 12))
            .color(style::colours().muted)
            .into(),
        SignIn::Prompt { url, code } => column![
            text("Open the sign-in page and enter this code:")
                .size(size(14, 12))
                .color(style::colours().muted),
            text(code.clone())
                .font(MONO)
                .size(size(30, 20))
                .color(style::colours().text),
            row![
                button(text("Open sign-in page").font(SEMIBOLD).size(size(14, 12)))
                    .padding(if large { [8, 16] } else { [5, 10] })
                    .style(style::primary)
                    .on_press(Message::OpenSignInPage),
                button(text("Copy code").size(size(14, 12)))
                    .padding(if large { [8, 14] } else { [5, 10] })
                    .style(style::secondary)
                    .on_press(Message::CopyCode),
            ]
            .spacing(8),
            text(format!(
                "{} · this window continues once you're signed in",
                short_url(url)
            ))
            .size(12)
            .color(style::colours().faint),
            button(text("Cancel").size(size(13, 12)))
                .padding([4, 10])
                .style(style::flat)
                .on_press(Message::CancelSignIn),
        ]
        .spacing(8)
        .align_x(if large {
            Horizontal::Center
        } else {
            Horizontal::Left
        })
        .into(),
        SignIn::Failed(reason) => column![
            text(format!("Sign-in didn't finish: {reason}"))
                .size(size(13, 12))
                .color(style::colours().danger),
            button(text("Try again").font(SEMIBOLD).size(size(14, 12)))
                .padding(if large { [8, 20] } else { [5, 10] })
                .style(style::primary)
                .on_press(Message::SignIn),
        ]
        .spacing(8)
        .align_x(if large {
            Horizontal::Center
        } else {
            Horizontal::Left
        })
        .into(),
    }
}

pub fn join_prompt(app: &App) -> Element<'_, Message> {
    let who = app.active.as_ref().map(Who::name).unwrap_or_default();
    let id = match &app.active {
        Some(Who::Account(a)) => a.id.as_str(),
        _ => "",
    };
    let card = column![
        head(&app.skins, id, who, 56.0),
        space().height(6),
        text(format!("Welcome, {who}")).font(BOLD).size(24),
        text("Join a server now, or later from the server list.")
            .size(14)
            .color(style::colours().muted),
        space().height(14),
        row![
            text_input("Server address, e.g. play.example.net", &app.join_address)
                .on_input(Message::JoinAddress)
                .on_submit(Message::JoinNow)
                .padding([9, 12])
                .width(300)
                .style(style::field),
            button(text("Join").font(SEMIBOLD))
                .padding([9, 20])
                .style(style::primary)
                .on_press_maybe((!app.join_address.trim().is_empty()).then_some(Message::JoinNow)),
        ]
        .spacing(8)
        .align_y(Center),
        button(text("Later").size(14))
            .padding([6, 14])
            .style(style::flat)
            .on_press(Message::JoinLater),
    ]
    .spacing(6)
    .align_x(Center);
    container(center(card)).style(style::page).into()
}
