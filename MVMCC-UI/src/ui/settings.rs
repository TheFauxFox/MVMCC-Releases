//! Settings page: one row per setting, name and description on the left, control on the right.

use iced::widget::text::Wrapping;
use iced::widget::{
    Column, button, column, container, rich_text, row, scrollable, space, span, text, text_input,
    toggler,
};
use iced::{Center, Element, Fill, Length, Right};

use crate::app::{App, DefaultChange, FontStatus, LanguageStatus, Message, SettingsTab};
use crate::lang;
use crate::style::{self, BOLD, SEMIBOLD};
use crate::ui::dropdown::dropdown;
use crate::ui::server_options::{
    highlight_row, keywords_row, notify_row, reconnect_row, stay_active_rows, whisper_rows,
};
use crate::ui::widgets::hrule;

pub fn view(app: &App) -> Element<'_, Message> {
    let tab = |label: &'static str, tab: SettingsTab| {
        button(text(label).size(13))
            .padding([6, 12])
            .style(style::row_button(app.settings_tab == tab))
            .on_press(Message::ShowSettingsTab(tab))
    };
    let header = container(
        row![
            text("Settings").font(BOLD).size(16),
            space().width(14),
            tab("General", SettingsTab::General),
            tab("Server defaults", SettingsTab::ServerDefaults),
        ]
        .spacing(4)
        .align_y(Center),
    )
    .padding([8, 16]);

    let body: Element<'_, Message> = match app.settings_tab {
        SettingsTab::General => column![
            theme_row(app),
            hrule(),
            language(app),
            hrule(),
            font_row(app),
            hrule(),
            compact(app),
            hrule(),
            notifications(app),
            hrule(),
            updates(app),
            hrule(),
        ]
        .into(),
        SettingsTab::ServerDefaults => scrollable(defaults(app)).into(),
    };
    container(column![header, hrule(), body])
        .width(Fill)
        .height(Fill)
        .style(style::page)
        .into()
}

fn font_row(app: &App) -> Element<'_, Message> {
    let link = |text: &'static str| span(text).link(()).color(style::colours().accent);
    let about = rich_text![
        span(
            "Chat text in any Google font: type its name and press Enter, or leave it empty \
              for the default. Browse "
        ),
        link("fonts.google.com"),
    ]
    .size(12)
    .color(style::colours().muted)
    .on_link_click(|()| Message::OpenFontSite);
    let input = text_input("Default", &app.font_draft)
        .on_input(Message::FontDraft)
        .on_submit(Message::ApplyFont)
        .padding([7, 10])
        .size(13)
        .style(style::field);
    let say = |message: String, colour| -> Element<'_, Message> {
        text(message).size(12).color(colour).into()
    };
    let status = match &app.font_status {
        FontStatus::Ready => None,
        FontStatus::Loading(name) => {
            Some(say(format!("Getting {name}..."), style::colours().muted))
        }
        FontStatus::Failed(error) => Some(say(error.clone(), style::colours().danger)),
    };
    described("Font", about.into(), input.into(), status)
}

fn compact(app: &App) -> Element<'_, Message> {
    setting(
        "Compact mode",
        "Tighter spacing in the tab bar, chat and player list, so more fits on screen.",
        toggler(app.settings.compact)
            .on_toggle(Message::Compact)
            .size(20)
            .into(),
        None,
    )
}

fn updates(app: &App) -> Element<'_, Message> {
    let status = app.update_error.as_ref().map(|error| {
        text(format!("The last check failed: {error}"))
            .size(12)
            .color(style::colours().danger)
            .into()
    });
    let about = text(format!(
        "Look for a newer version at start and download it in the background. Nothing is installed until you press Restart to update. This is version {}.",
        crate::update::CURRENT
    ))
    .size(12)
    .color(style::colours().muted);
    described(
        "Updates",
        about.into(),
        toggler(!app.settings.no_updates)
            .on_toggle(Message::CheckUpdates)
            .size(20)
            .into(),
        status,
    )
}

fn notifications(app: &App) -> Element<'_, Message> {
    setting(
        "Desktop notifications",
        "Switch off to silence every server. Which servers notify you is set on each one's \
         Options page.",
        toggler(!app.settings.mute_notifications)
            .on_toggle(Message::Notifications)
            .size(20)
            .into(),
        None,
    )
}

fn defaults(app: &App) -> Element<'_, Message> {
    let defaults = &app.settings.server_defaults;
    let intro = container(
        text("Servers you add from now on start with these. Saved servers keep their own options.")
            .size(12)
            .color(style::colours().muted),
    )
    .padding([10, 16]);
    column![
        intro,
        hrule(),
        highlight_row(defaults.alerts.highlight_name, |on| Message::Default(
            DefaultChange::HighlightName(on)
        )),
        hrule(),
        keywords_row(&app.default_keywords_draft, |text| Message::Default(
            DefaultChange::Keywords(text)
        )),
        hrule(),
        stay_active_rows(
            defaults.stay_active,
            &app.default_stay_every_draft,
            &defaults.stay_active_command,
            |on| Message::Default(DefaultChange::StayActive(on)),
            |text| Message::Default(DefaultChange::StayActiveEvery(text)),
            |text| Message::Default(DefaultChange::StayActiveCommand(text)),
        ),
        hrule(),
        reconnect_row(defaults.auto_reconnect, |on| Message::Default(
            DefaultChange::AutoReconnect(on)
        )),
        hrule(),
        notify_row(
            "Desktop notifications".into(),
            defaults.notify,
            app.settings.mute_notifications,
            |on| Message::Default(DefaultChange::Notify(on)),
        ),
        hrule(),
        whisper_rows(
            "Whisper threads".into(),
            &defaults.whispers,
            |on| Message::Default(DefaultChange::WhisperThreads(on)),
            |line| Message::Default(DefaultChange::WhisperIncoming(line)),
            |line| Message::Default(DefaultChange::WhisperOutgoing(line)),
        ),
        hrule(),
    ]
    .into()
}

fn language(app: &App) -> Element<'_, Message> {
    let current = lang::choice(app.settings.language.as_deref());

    let status: Option<Element<'_, Message>> = match &app.language {
        LanguageStatus::Ready => None,
        LanguageStatus::Loading(code) => Some(
            text(format!("Getting {}...", lang::choice(Some(code)).name))
                .size(12)
                .color(style::colours().muted)
                .into(),
        ),
        LanguageStatus::Failed { code, error } => Some(
            row![
                text(format!(
                    "Couldn't get {}: {error}",
                    lang::choice(Some(code)).name
                ))
                .size(12)
                .color(style::colours().danger),
                button(text("Retry").size(12))
                    .padding([4, 10])
                    .style(style::secondary)
                    .on_press(Message::RetryLanguage),
            ]
            .spacing(10)
            .align_y(Center)
            .into(),
        ),
    };

    let open = app.languages_open;
    let control = dropdown(
        language_button(&current, open),
        open.then(|| language_list(&current)),
        Message::CloseLanguages,
    );
    setting(
        "Chat language",
        "Uses vanilla translations",
        control.into(),
        status,
    )
}

fn theme_row(app: &App) -> Element<'_, Message> {
    let chosen = app.settings.theme.as_deref().unwrap_or("dark");
    let name = app
        .themes
        .iter()
        .find(|c| c.id == chosen)
        .map_or("Dark", |c| c.name.as_str());
    let open = app.themes_open;
    let button_label: iced::widget::Row<'_, Message> = row![
        container(text(name).size(13).wrapping(Wrapping::None))
            .width(Fill)
            .clip(true),
        text(if open { "▴" } else { "▾" })
            .size(13)
            .color(style::colours().muted),
    ]
    .spacing(8)
    .align_y(Center);
    let closed = button(button_label)
        .padding([6, 10])
        .width(PICKER_WIDTH)
        .style(style::secondary)
        .on_press(Message::ToggleThemes);
    let list = open.then(|| {
        let items = app.themes.iter().map(|choice| {
            button(text(choice.name.as_str()).size(13))
                .padding([5, 10])
                .width(Fill)
                .style(style::row_button(choice.id == chosen))
                .on_press(Message::PickTheme(choice.clone()))
                .into()
        });
        container(
            scrollable(Column::with_children(items).padding([4, 0]))
                .style(style::scroll)
                .height(Length::Shrink),
        )
        .width(PICKER_WIDTH)
        .max_height(LIST_HEIGHT)
        .style(style::menu)
        .into()
    });
    let folder = button(text("Open themes folder").size(12))
        .padding([4, 10])
        .style(style::flat)
        .on_press(Message::OpenThemeFolder);
    let mut status = column![folder].spacing(4).align_x(Right);
    if let Some(error) = &app.theme_error {
        status = status.push(
            text(format!("Showing Dark. {error}"))
                .size(12)
                .color(style::colours().danger),
        );
    }
    setting(
        "Theme",
        "Your own go in the themes folder as .json files",
        dropdown(closed, list, Message::CloseThemes).into(),
        Some(status.into()),
    )
}

// The language control is built from plain buttons and text rather than iced's
// pick_list: pick_list draws vertically centred cached text, which the tiny-skia
// renderer repaints half a line too low, so changing or scrolling the selection left
// pieces of the old names on screen. The list floats over the page (`dropdown`), so
// opening it moves nothing.

/// The closed control: the current language on one line, clipped to the box.
fn language_button(current: &lang::Choice, open: bool) -> Element<'static, Message> {
    let label = row![
        container(text(current.name).size(13).wrapping(Wrapping::None))
            .width(Fill)
            .clip(true),
        text(if open { "▴" } else { "▾" })
            .size(13)
            .color(style::colours().muted),
    ]
    .spacing(8)
    .align_y(Center);
    button(label)
        .padding([6, 10])
        .width(PICKER_WIDTH)
        .style(style::secondary)
        .on_press(Message::ToggleLanguages)
        .into()
}

/// The open list: every language, the current one highlighted.
fn language_list(current: &lang::Choice) -> Element<'static, Message> {
    let items = lang::choices().into_iter().map(|choice| {
        let selected = choice.code == current.code;
        button(text(choice.name).size(13))
            .padding([5, 10])
            .width(Fill)
            .style(style::row_button(selected))
            .on_press(Message::PickLanguage(choice))
            .into()
    });
    container(
        scrollable(Column::with_children(items).padding([4, 0]))
            .style(style::scroll)
            .height(LIST_HEIGHT),
    )
    .width(PICKER_WIDTH)
    .style(style::menu)
    .into()
}

const PICKER_WIDTH: f32 = 260.0;
const LIST_HEIGHT: f32 = 300.0;

/// One settings row: name with description underneath on the left, the control on the
/// right, and an optional status line under the control.
pub(super) fn setting<'a>(
    name: impl text::IntoFragment<'a>,
    description: &'a str,
    control: Element<'a, Message>,
    status: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let description = text(description).size(12).color(style::colours().muted);
    described(name, description.into(), control, status)
}

/// A settings row whose description is more than plain text.
fn described<'a>(
    name: impl text::IntoFragment<'a>,
    description: Element<'a, Message>,
    control: Element<'a, Message>,
    status: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let left = column![
        text(name).font(SEMIBOLD).size(14),
        // Capped so the description stays readable on a wide window.
        container(description).max_width(640),
    ]
    .spacing(4)
    .width(Fill);

    // Fixed width so a long status message wraps instead of squeezing the description.
    let mut right = column![control].spacing(6).width(260).align_x(Right);
    if let Some(status) = status {
        right = right.push(status);
    }

    container(row![left, right].spacing(24).align_y(Center))
        .padding([14, 16])
        .width(Fill)
        .into()
}
