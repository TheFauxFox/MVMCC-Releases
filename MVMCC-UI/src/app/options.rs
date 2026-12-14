//! Settings and the per-server options page.

use super::tabs::open_url;
use super::*;

impl App {
    pub(super) fn update_options(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ShowSettings => {
                self.menu_open = false;
                self.view = View::Settings;
                self.settings_tab = SettingsTab::General;
                self.languages_open = false;
                // Read again, so an edited or new theme file shows up.
                self.apply_theme();
            }
            Message::ShowSettingsTab(tab) => {
                self.settings_tab = tab;
                self.languages_open = false;
                self.themes_open = false;
                self.default_keywords_draft =
                    self.settings.server_defaults.alerts.keywords.join(", ");
                self.default_stay_every_draft =
                    store::stay_active_secs(self.settings.server_defaults.stay_active_secs)
                        .to_string();
            }
            Message::Notifications(on) => {
                self.settings.mute_notifications = !on;
                self.save_settings();
            }
            Message::Default(change) => {
                let defaults = &mut self.settings.server_defaults;
                match change {
                    DefaultChange::HighlightName(on) => defaults.alerts.highlight_name = on,
                    DefaultChange::Keywords(text) => {
                        defaults.alerts.keywords = store::parse_keywords(&text);
                        self.default_keywords_draft = text;
                    }
                    DefaultChange::Notify(on) => defaults.notify = on,
                    DefaultChange::StayActive(on) => defaults.stay_active = on,
                    DefaultChange::StayActiveEvery(text) => {
                        if let Ok(secs) = text.trim().parse() {
                            defaults.stay_active_secs = secs;
                        }
                        self.default_stay_every_draft = text;
                    }
                    DefaultChange::StayActiveCommand(command) => {
                        defaults.stay_active_command = command;
                    }
                    DefaultChange::AutoReconnect(on) => defaults.auto_reconnect = on,
                    DefaultChange::WhisperThreads(on) => defaults.whispers.threads = on,
                    DefaultChange::WhisperIncoming(line) => defaults.whispers.incoming = line,
                    DefaultChange::WhisperOutgoing(line) => defaults.whispers.outgoing = line,
                }
                self.save_settings();
            }
            Message::FontDraft(text) => self.font_draft = text,
            Message::ApplyFont => {
                if self.font_draft.trim().is_empty() {
                    self.font_status = FontStatus::Ready;
                    self.settings.font = None;
                    font::set(None);
                    self.save_settings();
                } else if let Some(name) = font::clean(&self.font_draft) {
                    self.font_status = FontStatus::Loading(name.clone());
                    self.send(LinkCmd::Font { name });
                } else {
                    self.font_status =
                        FontStatus::Failed("Font names are letters, numbers and spaces.".into());
                }
            }
            Message::OpenFontSite => open_url(font::SITE),
            Message::FontReady(chat) => {
                // Unless the default was asked for while the files loaded.
                if self.settings.font.as_deref() == Some(chat.name) {
                    font::set(Some(chat));
                }
            }
            Message::UpdateFound(found) => match found {
                Ok(ready) => self.update = ready,
                Err(error) => {
                    log::warn!("update check failed: {error}");
                    self.update_error = Some(error);
                }
            },
            Message::ApplyUpdate => {
                if let Some(ready) = self.update.clone() {
                    match update::apply(&ready) {
                        Ok(()) => return iced::exit(),
                        Err(error) => {
                            log::warn!("update not installed: {error}");
                            self.update_error = Some(error);
                        }
                    }
                }
            }
            Message::DismissUpdate => self.update = None,
            Message::DismissSettingsNote => self.settings_note = None,
            Message::ConfirmLink(open) => {
                if let Some(url) = self.link_confirm.take()
                    && open
                {
                    open_url(&url);
                }
            }
            Message::CheckUpdates(on) => {
                self.settings.no_updates = !on;
                self.save_settings();
            }
            Message::Compact(on) => {
                self.settings.compact = on;
                self.save_settings();
            }
            Message::Clock12h(on) => {
                self.settings.clock_12h = on;
                self.save_settings();
            }
            Message::ImportServers => {
                let path = crate::import::servers_dat();
                let found = std::fs::read(&path)
                    .map_err(|err| format!("{}: {err}", path.display()))
                    .and_then(|bytes| crate::import::parse_servers_dat(&bytes));
                self.settings_note = Some(match found {
                    Ok(entries) => {
                        let before = self.settings.servers.len();
                        for (name, address) in &entries {
                            self.remember_server(name, address);
                        }
                        format!(
                            "Added {} of {} servers from the Minecraft launcher.",
                            self.settings.servers.len() - before,
                            entries.len()
                        )
                    }
                    Err(err) => format!("Servers could not be imported ({err})."),
                });
            }
            Message::StartWithWindows(on) => match crate::autostart::set(on) {
                Ok(()) => {
                    self.settings.start_with_windows = on;
                    self.save_settings();
                }
                Err(err) => {
                    self.settings_note =
                        Some(format!("Could not change start with Windows ({err})."));
                }
            },
            Message::TrayIcon(on) => match crate::tray::set(on) {
                Ok(()) => {
                    self.settings.tray_icon = on;
                    self.save_settings();
                }
                Err(err) => {
                    self.settings_note = Some(format!("Could not change the tray icon ({err})."));
                }
            },
            Message::Tray(crate::tray::Action::Open) => return super::tabs::raise_window(),
            Message::Tray(crate::tray::Action::Quit) => return iced::exit(),
            Message::CloseRequested => {
                if !self.settings.tray_icon || !crate::tray::active() {
                    return iced::exit();
                }
                return iced::window::latest()
                    .and_then(|window| iced::window::set_mode(window, iced::window::Mode::Hidden));
            }
            Message::Reopen(on) => {
                self.settings.no_reopen = !on;
                self.save_settings();
            }
            Message::ExportSettings => {
                let path = store::export_path();
                self.settings_note = Some(match store::export_settings(&self.settings, &path) {
                    Ok(()) => format!("Settings saved to {}.", path.display()),
                    Err(err) => format!("Settings could not be exported ({err})."),
                });
            }
            Message::ImportSettings => {
                let path = store::export_path();
                match store::import_settings(&path, &self.settings) {
                    Ok(settings) => {
                        self.settings = settings;
                        self.save_settings();
                        self.apply_log_settings();
                        self.selected = None;
                        self.refresh_all();
                        self.settings_note =
                            Some(format!("Settings imported from {}.", path.display()));
                    }
                    Err(err) => {
                        self.settings_note =
                            Some(format!("Settings could not be imported ({err})."));
                    }
                }
            }
            Message::LogKeep(days) => {
                self.settings.log_keep_days = days;
                self.save_settings();
                crate::chatlog::prune(&crate::logging::dir(), days);
            }
            Message::LogChat(on) => {
                let View::ServerOptions(index) = self.view else {
                    return Task::none();
                };
                if let Some(server) = self.settings.servers.get_mut(index) {
                    server.no_log = !on;
                }
                self.save_settings();
                self.apply_log_settings();
            }
            Message::UiScale(pct) => {
                self.settings.ui_scale = pct;
                self.save_settings();
            }
            Message::ToggleThemes => {
                self.themes_open = !self.themes_open;
                self.languages_open = false;
            }
            Message::CloseThemes => self.themes_open = false,
            Message::PickTheme(choice) => {
                self.settings.theme = Some(choice.id);
                self.save_settings();
                self.apply_theme();
            }
            Message::OpenThemeFolder => {
                let dir = store::themes_dir();
                theme::write_example(&dir);
                self.themes = theme::choices(&dir);
                if !cfg!(test) {
                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                }
            }
            Message::TabColour(colour) => {
                self.picker = None;
                self.set_tab_colour(colour.map(str::to_string));
                self.save_settings();
            }
            Message::TogglePicker => {
                self.picker = match (&self.picker, &self.options_who, self.view) {
                    (None, Some(who), View::ServerOptions(index)) => {
                        self.settings.servers.get(index).map(|server| {
                            let current = server.tab_colours.get(&who.key());
                            let colour = current.and_then(|id| theme::tab_colour(id));
                            Picker::new(colour.unwrap_or(theme::current().accent))
                        })
                    }
                    _ => None,
                };
            }
            Message::Picker(event) => {
                let Some(picker) = &mut self.picker else {
                    return Task::none();
                };
                let (colour, settled) = picker.update(event);
                // The tab follows a drag; the file is written once it ends.
                if let Some(colour) = colour {
                    self.set_tab_colour(Some(colour));
                }
                if settled {
                    self.save_settings();
                }
            }
            Message::ToggleLanguages => self.languages_open = !self.languages_open,
            Message::CloseLanguages => self.languages_open = false,
            Message::PickLanguage(choice) => {
                self.languages_open = false;
                self.pick_language(choice.code.map(str::to_string));
            }
            Message::RetryLanguage => {
                self.pick_language(self.settings.language.clone());
            }
            Message::ShowServerOptions(index) => {
                if let Some(server) = self.settings.servers.get(index) {
                    // From a tab: that tab's account. From the list: the selected one.
                    self.options_from = match self.view {
                        View::Tab(id) => Some(id),
                        _ => None,
                    };
                    self.options_who = match self.options_from {
                        Some(id) => self.tab(id).map(|tab| tab.who.clone()),
                        None => self.active.clone(),
                    };
                    self.keywords_draft = server.alerts.keywords.join(", ");
                    self.ignored_draft = server.ignored.join(", ");
                    self.stay_every_draft =
                        store::stay_active_secs(server.stay_active_secs).to_string();
                    self.picker = None;
                    self.view = View::ServerOptions(index);
                }
            }
            Message::HighlightName(on) => {
                if let Some(alerts) = self.options_alerts() {
                    alerts.highlight_name = on;
                    self.save_settings();
                }
            }
            Message::Ignored(text) => {
                // Names as typed in one box, like keywords.
                let names = store::parse_keywords(&text);
                self.ignored_draft = text;
                let View::ServerOptions(index) = self.view else {
                    return Task::none();
                };
                if let Some(server) = self.settings.servers.get_mut(index)
                    && server.ignored != names
                {
                    server.ignored = names;
                    // An id is kept only while the name it was ignored under is listed.
                    let kept = server.ignored.clone();
                    server
                        .ignored_ids
                        .retain(|(_, name)| kept.iter().any(|n| n.eq_ignore_ascii_case(name)));
                    self.save_settings();
                }
            }
            Message::Keywords(text) => {
                let keywords = store::parse_keywords(&text);
                self.keywords_draft = text;
                if let Some(alerts) = self.options_alerts()
                    && alerts.keywords != keywords
                {
                    alerts.keywords = keywords;
                    self.save_settings();
                }
            }
            Message::WhisperThreads(on) => {
                self.set_whispers(|options| options.threads = on);
            }
            Message::WhisperIncoming(line) => {
                self.set_whispers(|options| options.incoming = line);
            }
            Message::WhisperOutgoing(line) => {
                self.set_whispers(|options| options.outgoing = line);
            }
            Message::AutoReconnect(on) => {
                let View::ServerOptions(index) = self.view else {
                    return Task::none();
                };
                let Some(server) = self.settings.servers.get_mut(index) else {
                    return Task::none();
                };
                server.auto_reconnect = on;
                let key = store::server_key(&server.address);
                self.save_settings();
                // Switching it off also stops a countdown already running.
                if !on {
                    for tab in &mut self.tabs {
                        if store::server_key(&tab.address) == key {
                            tab.retry_at = None;
                            tab.retries = 0;
                        }
                    }
                }
            }
            Message::StayActive(on) => {
                self.change_stay_active(|server| server.stay_active = on);
            }
            Message::StayActiveEvery(text) => {
                if let Ok(secs) = text.trim().parse() {
                    self.change_stay_active(|server| server.stay_active_secs = secs);
                }
                self.stay_every_draft = text;
            }
            Message::StayActiveCommand(command) => {
                self.change_stay_active(|server| server.stay_active_command = command);
            }
            Message::Notify(on) => {
                let View::ServerOptions(index) = self.view else {
                    return Task::none();
                };
                let Some(who) = &self.options_who else {
                    return Task::none();
                };
                if let Some(server) = self.settings.servers.get_mut(index) {
                    server.notify.insert(who.key(), on);
                    self.save_settings();
                }
            }
            _ => unreachable!("App::update routes only this group's messages here"),
        }
        Task::none()
    }

    /// Changes the stay-active settings of the server whose options page is open. Its tabs'
    /// wait starts over, so a half-typed command isn't run.
    fn change_stay_active(&mut self, change: impl FnOnce(&mut store::SavedServer)) {
        let View::ServerOptions(index) = self.view else {
            return;
        };
        let Some(server) = self.settings.servers.get_mut(index) else {
            return;
        };
        change(server);
        let key = store::server_key(&server.address);
        self.save_settings();
        for tab in &mut self.tabs {
            if store::server_key(&tab.address) == key {
                tab.active_at = None;
            }
        }
    }

    pub(super) fn pick_language(&mut self, code: Option<String>) {
        self.settings.language = code.clone();
        self.save_settings();
        self.language = match &code {
            Some(code) => LanguageStatus::Loading(code.clone()),
            None => LanguageStatus::Ready,
        };
        self.send(LinkCmd::Language { code });
    }

    /// Shows the chosen theme, or Dark with the reason if it can't be had.
    pub(super) fn apply_theme(&mut self) {
        let dir = store::themes_dir();
        self.themes = theme::choices(&dir);
        self.themes_open = false;
        let loaded = theme::load(&dir, self.settings.theme.as_deref());
        self.theme_error = loaded.as_ref().err().cloned();
        theme::set(loaded.unwrap_or(theme::DARK));
    }

    /// Marks tabs of the open options page's server and account, without saving.
    pub(super) fn set_tab_colour(&mut self, colour: Option<String>) {
        let View::ServerOptions(index) = self.view else {
            return;
        };
        let Some(who) = &self.options_who else {
            return;
        };
        if let Some(server) = self.settings.servers.get_mut(index) {
            match colour {
                Some(colour) => server.tab_colours.insert(who.key(), colour),
                None => server.tab_colours.remove(&who.key()),
            };
        }
    }

    /// Changes the whisper options on the open server options page.
    pub(super) fn set_whispers(&mut self, change: impl FnOnce(&mut store::Whispers)) {
        let View::ServerOptions(index) = self.view else {
            return;
        };
        let Some(who) = self.options_who.clone() else {
            return;
        };
        let Some(server) = self.settings.servers.get_mut(index) else {
            return;
        };
        let options = server
            .whispers
            .entry(who.key())
            .or_insert_with(|| server.whisper_default.clone());
        change(options);
        let off = !options.threads;
        let key = store::server_key(&server.address);
        self.save_settings();
        // Switched off, a tab can't be left showing a conversation.
        if off {
            for tab in &mut self.tabs {
                if store::server_key(&tab.address) == key && tab.who.key() == who.key() {
                    tab.open_thread(None);
                }
            }
        }
    }

    /// The server whose options page is open.
    pub(super) fn options_alerts(&mut self) -> Option<&mut Alerts> {
        let View::ServerOptions(index) = self.view else {
            return None;
        };
        self.settings.servers.get_mut(index).map(|s| &mut s.alerts)
    }
}
