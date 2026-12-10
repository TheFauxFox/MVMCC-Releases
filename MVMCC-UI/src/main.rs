//! Release builds are a GUI program: no console window opens behind the app. Debug builds keep
//! one, so a developer sees what is printed.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod chat;
mod chatlog;
mod fill;
mod font;
mod http;
mod input;
mod lang;
mod link;
mod logging;
mod logsearch;
mod notify;
mod problem;
mod store;
mod style;
mod theme;
mod ui;
mod update;
mod vault;
mod whisper;

use app::App;

/// When the process started, for the first-frame log line (the start-up budget).
pub static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() -> iced::Result {
    STARTED.get_or_init(std::time::Instant::now);
    logging::init();
    update::clean_up();
    iced::application(App::boot, App::update, App::view)
        .title(App::title)
        .theme(|_: &App| style::theme())
        .subscription(App::subscription)
        .window_size((1100.0, 700.0))
        .run()
}
