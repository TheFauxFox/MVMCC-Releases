//! Tray icon: a click or "Open" brings the window back, "Quit" exits.

use iced::futures::{SinkExt, Stream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    Quit,
}

static SENDER: std::sync::Mutex<Option<UnboundedSender<Action>>> = std::sync::Mutex::new(None);

fn send(action: Action) {
    if let Ok(sender) = SENDER.lock()
        && let Some(sender) = sender.as_ref()
    {
        let _ = sender.send(action);
    }
}

/// A message for each tray click or menu choice.
pub fn actions() -> impl Stream<Item = Action> {
    iced::stream::channel(8, async |mut output| {
        let (sender, mut receiver) = unbounded_channel();
        if let Ok(mut slot) = SENDER.lock() {
            *slot = Some(sender);
        }
        while let Some(action) = receiver.recv().await {
            if output.send(action).await.is_err() {
                break;
            }
        }
    })
}

#[cfg(windows)]
mod imp {
    use super::{Action, send};
    use std::cell::RefCell;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    thread_local! {
        // The icon must live on the thread that pumps the window's messages.
        static ICON: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    /// A 32x32 accent-coloured rounded square, so no image file is shipped.
    fn picture() -> Result<Icon, String> {
        const N: u32 = 32;
        let mut rgba = Vec::with_capacity((N * N * 4) as usize);
        for y in 0..N {
            for x in 0..N {
                let (dx, dy) = (x.min(N - 1 - x), y.min(N - 1 - y));
                let corner = dx < 5 && dy < 5 && (5 - dx).pow(2) + (5 - dy).pow(2) > 25;
                rgba.extend_from_slice(if corner {
                    &[0, 0, 0, 0]
                } else {
                    &[224, 160, 64, 255]
                });
            }
        }
        Icon::from_rgba(rgba, N, N).map_err(|err| err.to_string())
    }

    pub fn set(on: bool) -> Result<(), String> {
        if !on {
            ICON.with(|icon| icon.borrow_mut().take());
            return Ok(());
        }
        if active() {
            return Ok(());
        }
        let open = MenuItem::with_id("open", "Open MVMCC", true, None);
        let quit = MenuItem::with_id("quit", "Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &quit])
            .map_err(|err| err.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_icon(picture()?)
            .with_tooltip("MVMCC")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|err| err.to_string())?;
        TrayIconEvent::set_event_handler(Some(|event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                send(Action::Open);
            }
        }));
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(|event: MenuEvent| {
            match event.id.0.as_str() {
                "open" => send(Action::Open),
                "quit" => send(Action::Quit),
                _ => {}
            }
        })));
        ICON.with(|slot| *slot.borrow_mut() = Some(icon));
        Ok(())
    }

    pub fn active() -> bool {
        ICON.with(|icon| icon.borrow().is_some())
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn set(_on: bool) -> Result<(), String> {
        Err("the tray icon is only built for Windows".into())
    }

    pub fn active() -> bool {
        false
    }
}

pub use imp::{active, set};
