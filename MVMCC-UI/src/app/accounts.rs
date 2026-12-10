//! Signing in, offline names and the account menu.

use super::*;

impl App {
    pub(super) fn update_accounts(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SignIn | Message::AddAccount => {
                self.sign_in = SignIn::Waiting;
                self.send(LinkCmd::SignIn);
            }
            Message::CancelSignIn => {
                self.sign_in = SignIn::Idle;
                self.send(LinkCmd::CancelSignIn);
            }
            Message::OpenSignInPage => {
                if let SignIn::Prompt { url, .. } = &self.sign_in {
                    open_url(url);
                }
            }
            Message::CopyCode => {
                if let SignIn::Prompt { code, .. } = &self.sign_in {
                    return iced::clipboard::write(code.clone());
                }
            }
            Message::OfflineName(name) => self.offline_name = name,
            Message::ContinueOffline | Message::UseOffline => {
                let name = self.offline_name.trim().to_string();
                if !self.dev_offline || name.is_empty() {
                    return Task::none();
                }
                self.menu_open = false;
                self.cancel_sign_in();
                self.active = Some(Who::Offline(name));
                if self.screen == Screen::SignIn {
                    self.screen = if self.settings.onboarded {
                        Screen::Main
                    } else {
                        Screen::JoinPrompt
                    };
                }
            }
            Message::ToggleMenu => self.menu_open = !self.menu_open,
            Message::CloseMenu => self.menu_open = false,
            Message::UseAccount(id) => {
                self.menu_open = false;
                if let Some(account) = self.accounts.iter().find(|a| a.id == id).cloned() {
                    self.cancel_sign_in();
                    self.settings.active = Some(account.id.clone());
                    self.save_settings();
                    self.active = Some(Who::Account(account));
                }
            }
            Message::SignOut(id) => {
                self.menu_open = false;
                store::remove_account(&id);
                self.accounts.retain(|a| a.id != id);
                if matches!(&self.active, Some(Who::Account(a)) if a.id == id) {
                    self.active = self.accounts.first().cloned().map(Who::Account);
                    self.settings.active = self.accounts.first().map(|a| a.id.clone());
                    self.save_settings();
                }
                // Tabs opened with that account keep running until they are closed.
                if self.active.is_none() {
                    self.screen = Screen::SignIn;
                    self.sign_in = SignIn::Idle;
                }
            }
            _ => unreachable!("App::update routes only this group's messages here"),
        }
        Task::none()
    }

    pub(super) fn cancel_sign_in(&mut self) {
        if self.sign_in != SignIn::Idle {
            self.sign_in = SignIn::Idle;
            self.send(LinkCmd::CancelSignIn);
        }
    }
}
