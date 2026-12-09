//! Desktop notifications for mentions: Windows toasts that open the tab when clicked.

use std::sync::OnceLock;

use iced::futures::{SinkExt, Stream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::app::Message;
use crate::link::TabId;

/// The identity toasts are shown under; registered for the current user so Windows
/// names them "MVMCC" rather than the program that happened to start us.
#[cfg(windows)]
const APP_ID: &str = "MVMCC.Chat";

/// Longest notification text; Windows cuts toasts short anyway.
const MAX_BODY: usize = 200;

/// Where clicks on a toast go: the subscription from [`clicks`].
static CLICKS: OnceLock<UnboundedSender<TabId>> = OnceLock::new();

/// Shows a notification for `tab` in the background. Failures are logged, never shown:
/// a missing toast must not get in the way of chat.
pub fn show(tab: TabId, title: &str, body: &str) {
    let title = title.to_string();
    let body = shorten(body, MAX_BODY);
    std::thread::spawn(move || {
        if let Err(err) = toast(tab, &title, &body) {
            log::warn!("notification failed: {err}");
        }
    });
}

/// Tabs whose notification was clicked.
pub fn clicks() -> impl Stream<Item = Message> {
    iced::stream::channel(16, async |mut output| {
        let (sender, mut receiver) = unbounded_channel();
        if CLICKS.set(sender).is_err() {
            return;
        }
        while let Some(tab) = receiver.recv().await {
            if output
                .send(Message::NotificationClicked(tab))
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

#[cfg(windows)]
fn toast(tab: TabId, title: &str, body: &str) -> Result<(), String> {
    use tauri_winrt_notification::{Sound, Toast};
    register()?;
    Toast::new(APP_ID)
        .title(title)
        .text1(body)
        .sound(Some(Sound::Default))
        .on_activated(move |_| {
            if let Some(clicks) = CLICKS.get() {
                let _ = clicks.send(tab);
            }
            Ok(())
        })
        .show()
        .map_err(|err| err.to_string())
}

#[cfg(not(windows))]
fn toast(_tab: TabId, _title: &str, _body: &str) -> Result<(), String> {
    Err("desktop notifications are only built for Windows".into())
}

/// Registers [`APP_ID`] under HKCU so toasts from an unpackaged exe show with our name.
#[cfg(windows)]
fn register() -> Result<(), String> {
    static DONE: OnceLock<Result<(), String>> = OnceLock::new();
    DONE.get_or_init(|| {
        let key = windows_registry::CURRENT_USER
            .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))
            .map_err(|err| err.to_string())?;
        key.set_string("DisplayName", "MVMCC")
            .map_err(|err| err.to_string())
    })
    .clone()
}

/// At most `max` characters, with an ellipsis when cut.
fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_on_a_character() {
        assert_eq!(shorten("hello", 10), "hello");
        assert_eq!(shorten("héllo wörld", 6), "héllo…");
    }

    /// Shows a real toast: `cargo test real_toast -- --ignored`.
    #[test]
    #[ignore = "shows a desktop notification"]
    fn real_toast() {
        toast(
            1,
            "Mvmcc on Local test",
            "<Steve> hi Mvmcc, build team at 5",
        )
        .unwrap();
    }
}
