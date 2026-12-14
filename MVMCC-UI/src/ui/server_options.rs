//! Options for one saved server: what counts as a mention, anti-AFK, reconnecting, and per
//! account notifications, whisper threads and tab colour.

use iced::widget::{button, column, container, row, scrollable, space, text, text_input, toggler};
use iced::{Center, Element, Fill, Right};

use crate::app::{App, Message};
use crate::store::{STAY_ACTIVE_DEFAULT_COMMAND, STAY_ACTIVE_SECS, SavedServer, Whispers};
use crate::style::{self, BOLD, SEMIBOLD};
use crate::theme;
use crate::ui::settings::setting;
use crate::ui::widgets::hrule;
use crate::whisper;

pub fn view<'a>(app: &'a App, server: &'a SavedServer) -> Element<'a, Message> {
    let header = container(
        row![
            text(format!("{} options", server.name)).font(BOLD).size(16),
            text(server.address.as_str())
                .size(12)
                .color(style::colours().faint),
            space::horizontal(),
            button(text(app.options_back_label()).size(13))
                .padding([6, 12])
                .style(style::secondary)
                .on_press(app.options_back()),
        ]
        .spacing(10)
        .align_y(Center),
    )
    .padding([12, 16]);

    let alerts = &server.alerts;
    let mut page = column![
        header,
        hrule(),
        highlight_row(alerts.highlight_name, Message::HighlightName),
        hrule(),
        keywords_row(&app.keywords_draft, Message::Keywords),
        hrule(),
        ignored_row(&app.ignored_draft),
        hrule(),
        stay_active_rows(
            server.stay_active,
            &app.stay_every_draft,
            &server.stay_active_command,
            Message::StayActive,
            Message::StayActiveEvery,
            Message::StayActiveCommand,
        ),
        hrule(),
        reconnect_row(server.auto_reconnect, Message::AutoReconnect),
        hrule(),
        setting(
            "Keep a chat log",
            "Write this server's chat to a file in the logs folder.",
            toggle(!server.no_log, Message::LogChat),
            None,
        ),
        hrule()
    ];
    // The rest is set for each account separately.
    if let Some(who) = &app.options_who {
        let key = who.key();
        page = page
            .push(notify_row(
                format!("Desktop notifications for {}", who.name()),
                server.notifies(&key),
                app.settings.mute_notifications,
                Message::Notify,
            ))
            .push(hrule())
            .push(whisper_rows(
                format!("Whisper threads for {}", who.name()),
                server.whispers_for(&key),
                Message::WhisperThreads,
                Message::WhisperIncoming,
                Message::WhisperOutgoing,
            ))
            .push(hrule());

        let chosen = server.tab_colours.get(&key).map(String::as_str);
        let none = button(text("None").size(12))
            .padding([4, 10])
            .style(style::row_button(chosen.is_none()))
            .on_press(Message::TabColour(None));
        let mut swatches = row![none].spacing(6).align_y(Center);
        for (id, colour) in theme::TAB_COLOURS {
            let square = container(space().width(16).height(16)).style(style::block(colour, 3.0));
            swatches = swatches.push(
                button(square)
                    .padding(4)
                    .style(style::row_button(chosen == Some(id)))
                    .on_press(Message::TabColour(Some(id))),
            );
        }
        let own = chosen
            .filter(|id| id.starts_with('#'))
            .and_then(theme::tab_colour);
        let mut custom = row![].spacing(6).align_y(Center);
        if let Some(colour) = own {
            custom = custom
                .push(container(space().width(16).height(16)).style(style::block(colour, 3.0)));
        }
        custom = custom.push(text("Custom").size(12));
        swatches = swatches.push(
            button(custom)
                .padding([4, 10])
                .style(style::row_button(own.is_some() || app.picker.is_some()))
                .on_press(Message::TogglePicker),
        );
        let label = column![
            text(format!("Tab colour for {}", who.name()))
                .font(SEMIBOLD)
                .size(14),
            text(
                "Tints this account's tab and marks its chat box, so you know who you're typing as."
            )
            .size(12)
            .color(style::colours().muted),
        ]
        .spacing(4)
        .width(Fill);
        page = page
            .push(container(row![label, swatches].spacing(24).align_y(Center)).padding([14, 16]));
        if let Some(picker) = &app.picker {
            page = page.push(
                container(picker.view())
                    .width(Fill)
                    .align_x(Right)
                    .padding([6, 16]),
            );
        }
        page = page.push(hrule());
    }
    // Scrolls in a short window rather than cutting off the last option.
    container(scrollable(page))
        .width(Fill)
        .height(Fill)
        .style(style::page)
        .into()
}

fn toggle<'a>(on: bool, message: impl Fn(bool) -> Message + 'a) -> Element<'a, Message> {
    toggler(on).on_toggle(message).size(20).into()
}

// The rows below are shared with the server defaults page.

pub(super) fn highlight_row<'a>(
    on: bool,
    message: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    setting(
        "Highlight my name",
        "Lines that say the name of the account you joined with stand out, and count as \
         mentions. Your own messages never do.",
        toggle(on, message),
        None,
    )
}

pub(super) fn keywords_row<'a>(
    draft: &str,
    message: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    setting(
        "Keywords",
        "More words or phrases that count as mentions, separated by commas. Whole words \
         only; capitals don't matter.",
        text_input("e.g. faux, build team", draft)
            .on_input(message)
            .padding([7, 10])
            .size(13)
            .style(style::field)
            .into(),
        None,
    )
}

fn ignored_row<'a>(draft: &str) -> Element<'a, Message> {
    setting(
        "Ignored players",
        "Their chat and whispers are not shown, though the chat log keeps them. Separate \
         names with commas, or right-click a name in the player list.",
        text_input("e.g. Steve, Alex", draft)
            .on_input(Message::Ignored)
            .padding([7, 10])
            .size(13)
            .style(style::field)
            .into(),
        None,
    )
}

pub(super) fn notify_row<'a>(
    title: String,
    on: bool,
    muted: bool,
    message: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    let status = muted.then(|| {
        text("All notifications are off in Settings.")
            .size(12)
            .color(style::colours().warning)
            .into()
    });
    setting(
        title,
        "Show a Windows notification for mentions and whispers to you when MVMCC isn't in \
         front or the server's tab isn't open. Click it to open the tab.",
        toggle(on, message),
        status,
    )
}

/// The anti-AFK switch, and while it is on, what it does and how often.
pub(super) fn stay_active_rows<'a>(
    on: bool,
    every_draft: &str,
    command: &str,
    toggled: impl Fn(bool) -> Message + 'a,
    every: impl Fn(String) -> Message + 'a,
    typed: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let mut rows = column![setting(
        "Stay active",
        "Try to keep the server from kicking you for being idle: after a quiet spell, MVMCC \
         runs the command below. That is all it does, so wait less than the server's idle \
         limit. Some servers forbid anti-AFK, and some AFK plugins look for movement, so check the rules first.",
        toggle(on, toggled),
        None,
    )];
    if !on {
        return rows.into();
    }
    let seconds = every_draft
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|secs| STAY_ACTIVE_SECS.contains(secs));
    let mut interval = row![
        text("Every").size(13).width(80),
        text_input("300", every_draft)
            .on_input(every)
            .padding([7, 10])
            .size(13)
            .width(80)
            .style(style::field),
        text("seconds of quiet").size(13),
    ]
    .spacing(10)
    .align_y(Center);
    if seconds.is_none() {
        interval = interval.push(warning("From 5 to 3600."));
    }
    let typed_command = command.trim();
    let mut run = row![
        text("Command").size(13).width(80),
        text_input(STAY_ACTIVE_DEFAULT_COMMAND, command)
            .on_input(typed)
            .padding([7, 10])
            .size(13)
            .width(360)
            .style(style::field),
    ]
    .spacing(10)
    .align_y(Center);
    if typed_command.len() < 2 || !typed_command.starts_with('/') {
        run = run.push(warning(
            "A command starts with /. Nothing is sent until then.",
        ));
    }
    rows = rows
        .push(container(interval).padding([4, 16]))
        .push(container(run).padding([4, 16]))
        .push(
            container(
                text(
                    "A command is sent as if you typed it, and its replies show in the chat. \
                     Pick a harmless one the server counts as activity.",
                )
                .size(12)
                .color(style::colours().faint),
            )
            .padding([6, 16]),
        );
    rows.into()
}

fn warning<'a>(message: &'a str) -> Element<'a, Message> {
    text(message)
        .size(12)
        .color(style::colours().warning)
        .into()
}

pub(super) fn reconnect_row<'a>(
    on: bool,
    message: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    setting(
        "Reconnect automatically",
        "Rejoin after a kick or a lost connection, waiting longer each time (up to a \
         minute). Never after \"logged in from another location\".",
        toggle(on, message),
        None,
    )
}

/// The whisper threads switch, and while it is on, the two format lines.
pub(super) fn whisper_rows<'a>(
    title: String,
    options: &Whispers,
    threads: impl Fn(bool) -> Message + 'a,
    incoming: impl Fn(String) -> Message + 'a,
    outgoing: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let mut rows = column![setting(
        title,
        "Give each private conversation its own view in the tab. What you type there goes \
         only to that player.",
        toggle(options.threads, threads),
        None,
    )];
    if options.threads {
        rows = rows
            .push(format_line(
                "Incoming",
                &options.incoming,
                whisper::VANILLA_INCOMING,
                incoming,
            ))
            .push(format_line(
                "Outgoing",
                &options.outgoing,
                whisper::VANILLA_OUTGOING,
                outgoing,
            ))
            .push(
                container(
                    text(
                        "Vanilla /msg is always recognised. Change these if a server's plugins \
                         word private messages differently, e.g. [{name} -> me] {message}",
                    )
                    .size(12)
                    .color(style::colours().faint),
                )
                .padding([6, 16]),
            );
    }
    rows.into()
}

/// One whisper format box, with a warning while it can't be used.
fn format_line<'a>(
    label: &'a str,
    value: &str,
    vanilla: &str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let mut line = row![
        text(label).size(13).width(80),
        text_input(vanilla, value)
            .on_input(on_input)
            .padding([7, 10])
            .size(13)
            .width(360)
            .style(style::field),
    ]
    .spacing(10)
    .align_y(Center);
    if whisper::Format::parse(value).is_none() {
        line = line.push(
            text(whisper::NEEDS)
                .size(12)
                .color(style::colours().warning),
        );
    }
    container(line).padding([4, 16]).into()
}
