//! Release builds are a GUI program: no console window opens behind the app. Debug builds keep
//! one, so a developer sees what is printed.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod autostart;
mod chat;
mod chatlog;
mod fill;
mod font;
mod http;
mod import;
mod input;
mod instance;
mod lang;
mod link;
mod logging;
mod logsearch;
mod notify;
mod problem;
mod store;
mod style;
mod theme;
mod tray;
mod ui;
mod update;
mod vault;
mod whisper;

use app::App;

/// When the process started, for the first-frame log line (the start-up budget).
pub static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() -> iced::Result {
    STARTED.get_or_init(std::time::Instant::now);
    let restarted = std::env::args().any(|arg| arg == instance::RESTARTED);
    match instance::claim(&store::data_dir().to_string_lossy(), restarted) {
        instance::Claim::First(listener) => instance::serve(listener),
        instance::Claim::Forwarded => return Ok(()),
        instance::Claim::Alone => {}
    }
    logging::init();
    update::clean_up();
    iced::application(App::boot, App::update, App::view)
        .title(App::title)
        .theme(|_: &App| style::theme())
        .scale_factor(|app: &App| app.settings.scale())
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: iced::Size::new(1100.0, 700.0),
            exit_on_close_request: false,
            ..iced::window::Settings::default()
        })
        .run()
}
