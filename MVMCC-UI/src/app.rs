//! Application state, messages, and update loop.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use iced::futures::{SinkExt, StreamExt};
use iced::widget::image;
use iced::{Element, Subscription, Task, stream};
use mvmcc_chat::{Click, spans_to_plain};
use mvmcc_core::retryable_kick;
use tokio::sync::mpsc::UnboundedSender;

use crate::chat::{self, Kind, Phase, Tab};
use crate::chatlog;
use crate::font;
use crate::input::{self, Completion, History};
use crate::lang;
use crate::link::{self, LinkCmd, LinkEvent, ServerInfo, TabEvent, TabId, Who};
use crate::logging;
use crate::logsearch;
use crate::notify;
use crate::problem;
use crate::store::{self, Account, Alerts, Settings};
use crate::theme;
use crate::ui;
use crate::ui::colour_picker::{self, Picker};
use crate::update;
use crate::whisper;

/// Skins asked for per player-list update; big servers would otherwise flood Crafatar.
const MAX_SKIN_REQUESTS: usize = 150;
/// One desktop notification per tab per this long; a burst of mentions shows the first.
const NOTIFY_GAP: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// First run, or every account signed out.
    SignIn,
    /// Shown once after the first sign-in.
    JoinPrompt,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    /// What newly added servers start with.
    ServerDefaults,
}

/// One change on the server defaults page.
#[derive(Debug, Clone)]
pub enum DefaultChange {
    HighlightName(bool),
    Keywords(String),
    Notify(bool),
    StayActive(bool),
    AutoReconnect(bool),
    WhisperThreads(bool),
    WhisperIncoming(String),
    WhisperOutgoing(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Servers,
    Settings,
    /// Chat log search.
    Logs,
    /// Options for the saved server at this index.
    ServerOptions(usize),
    Tab(TabId),
}

/// Where the font named in Settings stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontStatus {
    Ready,
    Loading(String),
    /// Why the last name didn't take; the font in use is unchanged.
    Failed(String),
}

/// Where the chosen chat language stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageStatus {
    /// The saved choice is in use (or English, which needs nothing).
    Ready,
    /// Downloading or loading this code.
    Loading(String),
    /// The last pick failed; English or the previous language is still in use.
    Failed { code: String, error: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    Idle,
    Waiting,
    Prompt { url: String, code: String },
    Failed(String),
}

pub enum Ping {
    Pending,
    Ok {
        info: ServerInfo,
        favicon: Option<image::Handle>,
    },
    Failed(String),
}

pub struct ServerForm {
    pub name: String,
    pub address: String,
    /// Index being edited; `None` means add.
    pub edit: Option<usize>,
}

pub struct App {
    link: Option<UnboundedSender<LinkCmd>>,
    /// Commands issued before the Core thread was ready.
    pending: Vec<LinkCmd>,
    pub screen: Screen,
    pub view: View,
    pub settings: Settings,
    pub accounts: Vec<Account>,
    pub active: Option<Who>,
    pub sign_in: SignIn,
    /// Offline-mode joins are a developer tool: `MVMCC_DEV_OFFLINE=1`.
    pub dev_offline: bool,
    pub offline_name: String,
    pub join_address: String,
    pub tabs: Vec<Tab>,
    next_tab: TabId,
    /// Id of the latest command-suggestion request (shared by all tabs).
    suggest_id: i32,
    pub pings: HashMap<String, Ping>,
    pub selected: Option<usize>,
    pub form: Option<ServerForm>,
    pub skins: HashMap<String, image::Handle>,
    skins_asked: HashSet<String>,
    pub menu_open: bool,
    pub players_open: bool,
    pub language: LanguageStatus,
    /// What the font box shows.
    pub font_draft: String,
    pub font_status: FontStatus,
    /// A downloaded family waiting to be loaded.
    font_arrived: Option<font::Family>,
    /// The chat log search box, and what the last search found.
    pub log_query: String,
    pub log_results: Option<logsearch::Found>,
    pub log_searching: bool,
    /// The themes on offer, as last read, and whether their list is open.
    pub themes: Vec<theme::Choice>,
    pub themes_open: bool,
    /// Why the chosen theme isn't the one showing.
    pub theme_error: Option<String>,
    /// The chat language list on the settings page is open.
    pub languages_open: bool,
    /// The keywords box on the server options page, as typed.
    pub keywords_draft: String,
    /// The tab colour picker, while it is open on the options page.
    pub picker: Option<Picker>,
    pub settings_tab: SettingsTab,
    pub default_keywords_draft: String,
    /// The account the server options page sets per-account options for.
    pub options_who: Option<Who>,
    /// The tab the options page was opened from, for its Back button.
    pub options_from: Option<TabId>,
    /// The window is in front (notifications are for when it isn't, or the tab isn't).
    focused: bool,
    /// The last notification asked for: tab, title, text. Tests read it.
    pub last_notification: Option<(TabId, String, String)>,
    /// A newer version, downloaded and checked, waiting for a restart.
    pub update: Option<update::Ready>,
    pub update_error: Option<String>,
}

/// Keys the chat box acts on (iced's text input ignores them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKey {
    Up,
    Down,
    Tab { back: bool },
}

#[derive(Debug, Clone)]
pub enum Message {
    Ready(UnboundedSender<LinkCmd>),
    Link(LinkEvent),
    // sign-in
    SignIn,
    CancelSignIn,
    OpenSignInPage,
    CopyCode,
    OfflineName(String),
    ContinueOffline,
    // onboarding
    JoinAddress(String),
    JoinNow,
    JoinLater,
    // navigation
    ShowServers,
    ShowTab(TabId),
    CloseTab(TabId),
    Reconnect(TabId),
    /// Stop the tab reconnecting by itself.
    CancelRetry(TabId),
    /// The reconnect timer: tabs whose time has come reconnect.
    RetryTick(std::time::Instant),
    TogglePlayers,
    // chat
    Draft(TabId, String),
    /// The chat log scrolled: distances from its top and bottom.
    LogScrolled(TabId, f32, f32),
    Send(TabId),
    Respawn(TabId),
    /// A clickable span in a chat line was clicked.
    ChatClick(TabId, Click),
    /// Up, Down or Tab in the chat box of the open tab.
    ChatKey(ChatKey),
    // server list
    Select(usize),
    Join(usize),
    Refresh,
    AddServer,
    FormName(String),
    FormAddress(String),
    FormSave,
    FormCancel,
    Remove(usize),
    EditServer(usize),
    // accounts
    ToggleMenu,
    CloseMenu,
    UseAccount(String),
    UseOffline,
    AddAccount,
    SignOut(String),
    // chat logs
    ShowLogs,
    LogQuery(String),
    SearchLogs,
    /// Results for the query they were searched with.
    LogResults(String, logsearch::Found),
    OpenLogFolder,
    // settings
    ShowSettings,
    ShowSettingsTab(SettingsTab),
    /// Global desktop notification switch.
    Notifications(bool),
    /// The start-up look for a newer version is done.
    UpdateFound(Result<Option<update::Ready>, String>),
    ApplyUpdate,
    DismissUpdate,
    CheckUpdates(bool),
    Default(DefaultChange),
    FontDraft(String),
    /// Use the font named in the box (empty: the default).
    ApplyFont,
    OpenFontSite,
    /// The picked family's files are loaded.
    FontReady(font::ChatFont),
    Compact(bool),
    ToggleThemes,
    CloseThemes,
    PickTheme(theme::Choice),
    OpenThemeFolder,
    /// Mark tabs of the open options page's server and account, or stop.
    TabColour(Option<&'static str>),
    /// Open or close the picker for a tab colour of the user's own.
    TogglePicker,
    Picker(colour_picker::Event),
    ToggleLanguages,
    CloseLanguages,
    PickLanguage(lang::Choice),
    RetryLanguage,
    // server options
    ShowServerOptions(usize),
    HighlightName(bool),
    Keywords(String),
    Notify(bool),
    /// Anti-AFK for the server whose options page is open.
    StayActive(bool),
    AutoReconnect(bool),
    WhisperThreads(bool),
    WhisperIncoming(String),
    WhisperOutgoing(String),
    /// Show a tab's conversation with a player, or all its chat.
    ShowThread(TabId, Option<String>),
    // window
    WindowFocused(bool),
    NotificationClicked(TabId),
}

impl App {
    pub fn boot() -> (Self, Task<Message>) {
        let settings = store::load_settings();
        let accounts = store::accounts();
        let dev_offline = std::env::var("MVMCC_DEV_OFFLINE").is_ok_and(|v| v == "1");
        let active = settings
            .active
            .as_ref()
            .and_then(|id| accounts.iter().find(|a| &a.id == id))
            .or_else(|| accounts.first())
            .cloned()
            .map(Who::Account);
        let screen = match (&active, settings.onboarded) {
            (None, _) => Screen::SignIn,
            (Some(_), false) => Screen::JoinPrompt,
            (Some(_), true) => Screen::Main,
        };
        let mut app = Self {
            link: None,
            pending: Vec::new(),
            screen,
            view: View::Servers,
            settings,
            accounts,
            active,
            sign_in: SignIn::Idle,
            dev_offline,
            offline_name: "Mvmcc".into(),
            join_address: String::new(),
            tabs: Vec::new(),
            next_tab: 1,
            suggest_id: 0,
            pings: HashMap::new(),
            selected: None,
            form: None,
            skins: HashMap::new(),
            skins_asked: HashSet::new(),
            menu_open: false,
            players_open: true,
            language: LanguageStatus::Ready,
            font_draft: String::new(),
            font_status: FontStatus::Ready,
            font_arrived: None,
            log_query: String::new(),
            log_results: None,
            log_searching: false,
            themes: Vec::new(),
            themes_open: false,
            theme_error: None,
            languages_open: false,
            keywords_draft: String::new(),
            picker: None,
            settings_tab: SettingsTab::General,
            default_keywords_draft: String::new(),
            options_who: None,
            options_from: None,
            focused: true,
            last_notification: None,
            update: None,
            update_error: None,
        };
        app.apply_theme();
        // Tests share a thread with others' fonts: start from the default.
        font::set(None);
        if let Some(name) = app.settings.font.clone() {
            app.font_draft = name.clone();
            app.font_status = FontStatus::Loading(name.clone());
            app.send(LinkCmd::Font { name });
        }
        for account in app.accounts.clone() {
            app.want_skin(&account.id);
        }
        if let Some(code) = app.settings.language.clone() {
            app.language = LanguageStatus::Loading(code.clone());
            app.send(LinkCmd::Language { code: Some(code) });
        }
        if let Some(per_tab) = std::env::var("MVMCC_DEV_FILL")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            app.dev_fill(per_tab);
        }
        app.refresh_all();
        // Not while testing or measuring (MVMCC_NO_UPDATE), nor for developer offline names.
        let look = !app.settings.no_updates
            && !app.dev_offline
            && std::env::var_os("MVMCC_NO_UPDATE").is_none();
        let task = if look {
            Task::perform(update::fetch(), Message::UpdateFound)
        } else {
            Task::none()
        };
        (app, task)
    }

    pub fn title(&self) -> String {
        let app = format!("MVMCC v{}", crate::update::CURRENT);
        match self.view {
            View::Tab(id) => self
                .tab(id)
                .map(|tab| format!("{} - {app}", tab.title))
                .unwrap_or(app),
            _ => app,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run(core_events),
            Subscription::run(notify::clicks),
            iced::event::listen_with(chat_key),
            iced::event::listen_with(window_focus),
            iced::event::listen_raw(first_frame),
            if self.tabs.iter().any(|tab| tab.retry_at.is_some()) {
                iced::time::every(Duration::from_secs(1)).map(Message::RetryTick)
            } else {
                Subscription::none()
            },
        ])
    }

    pub fn view(&self) -> Element<'_, Message> {
        ui::view(self)
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    /// Index of the saved server at this address.
    pub fn server_index(&self, address: &str) -> Option<usize> {
        let key = store::server_key(address);
        self.settings
            .servers
            .iter()
            .position(|s| store::server_key(&s.address) == key)
    }

    /// The server whose options page is open.
    fn options_alerts(&mut self) -> Option<&mut Alerts> {
        let View::ServerOptions(index) = self.view else {
            return None;
        };
        self.settings.servers.get_mut(index).map(|s| &mut s.alerts)
    }

    /// Where the options page's Back button leads: the tab it was opened from if that is
    /// still open, else the server list.
    pub fn options_back(&self) -> Message {
        match self.options_from.filter(|id| self.tab(*id).is_some()) {
            Some(id) => Message::ShowTab(id),
            None => Message::ShowServers,
        }
    }

    pub fn options_back_label(&self) -> &'static str {
        match self.options_back() {
            Message::ShowTab(_) => "Back to chat",
            _ => "Back to servers",
        }
    }

    /// Up/Down walk the tab's sent lines; Tab completes player names in chat and asks the
    /// server for `/command` completions, then cycles through the matches.
    fn chat_key(&mut self, key: ChatKey) -> Task<Message> {
        let View::Tab(id) = self.view else {
            return Task::none();
        };
        if self.menu_open {
            return Task::none();
        }
        let Some(tab) = self.tab_mut(id) else {
            return Task::none();
        };
        match key {
            ChatKey::Up | ChatKey::Down => {
                let recalled = if key == ChatKey::Up {
                    tab.history.older(&tab.draft)
                } else {
                    tab.history.newer()
                };
                let Some(text) = recalled else {
                    return Task::none();
                };
                tab.draft = text;
                tab.completion = None;
            }
            ChatKey::Tab { back } => {
                if let Some(completion) = tab.completion.as_mut().filter(|c| c.text() == tab.draft)
                {
                    tab.draft = completion.cycle(back);
                } else if tab.draft.starts_with('/') {
                    if tab.phase != Phase::Online {
                        return Task::none();
                    }
                    self.suggest_id = self.suggest_id.wrapping_add(1);
                    let suggest_id = self.suggest_id;
                    let Some(tab) = self.tab_mut(id) else {
                        return Task::none();
                    };
                    tab.suggesting = Some((suggest_id, tab.draft.clone()));
                    let text = tab.draft.clone();
                    self.send(LinkCmd::Suggest {
                        tab: id,
                        id: suggest_id,
                        text,
                    });
                    return focus_chat_input();
                } else {
                    let names: Vec<String> = tab.players.iter().map(|p| p.name.clone()).collect();
                    tab.completion = input::complete_names(&tab.draft, &names);
                    let Some(completion) = &tab.completion else {
                        return focus_chat_input();
                    };
                    tab.draft = completion.text();
                }
            }
        }
        focus_chat_input()
    }

    /// Acts on a clicked chat span, as vanilla does: links open in the browser, commands
    /// run (or wait in the chat box while they can't be sent), suggestions fill the chat
    /// box, and copy actions go to the clipboard.
    fn chat_click(&mut self, id: TabId, click: Click) -> Task<Message> {
        log::info!("chat click: {click:?}");
        let Some(tab) = self.tab_mut(id) else {
            return Task::none();
        };
        match click {
            Click::OpenUrl(url) => open_url(&url),
            Click::CopyToClipboard(value) => return iced::clipboard::write(value),
            Click::SuggestCommand(text) => {
                tab.draft = text;
                return focus_chat_input();
            }
            Click::RunCommand(command) => {
                let command = mvmcc_core::clicked_line(&command);
                if tab.phase == Phase::Online && tab.dead.is_none() {
                    // Not `Chat`: the server wrote this line, so it must never go out
                    // signed as us. Core holds back any that would be (`CommandHeld`).
                    self.send(LinkCmd::ClickCommand { tab: id, command });
                } else {
                    tab.draft = command;
                    return focus_chat_input();
                }
            }
        }
        Task::none()
    }

    fn send(&mut self, cmd: LinkCmd) {
        match &self.link {
            Some(link) => {
                let _ = link.send(cmd);
            }
            None => self.pending.push(cmd),
        }
    }

    fn want_skin(&mut self, id: &str) {
        if id.len() == 32 && self.skins_asked.insert(id.to_string()) {
            self.send(LinkCmd::Skin { id: id.to_string() });
        }
    }

    fn save_settings(&self) {
        store::save_settings(&self.settings);
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ready(link) => {
                for cmd in self.pending.drain(..) {
                    let _ = link.send(cmd);
                }
                self.link = Some(link);
            }
            Message::Link(event) => {
                let completed = matches!(
                    event,
                    LinkEvent::Tab(_, TabEvent::Suggestions { .. } | TabEvent::CommandHeld(_))
                );
                self.on_link(event);
                if let Some(family) = self.font_arrived.take() {
                    let ready = Message::FontReady(family.chat_font());
                    // Drawn with only once every file is in.
                    let loads = family
                        .faces
                        .into_iter()
                        .map(|face| iced::font::load(face).discard());
                    return Task::batch(loads).chain(Task::done(ready));
                }
                if completed {
                    return focus_chat_input();
                }
            }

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

            Message::JoinAddress(value) => self.join_address = value,
            Message::JoinNow => {
                let address = self.join_address.trim().to_string();
                if address.is_empty() {
                    return Task::none();
                }
                self.finish_onboarding();
                let index = self.remember_server(&address, &address);
                self.join_server(index);
            }
            Message::JoinLater => {
                self.finish_onboarding();
                self.view = View::Servers;
            }

            Message::ShowServers => {
                self.view = View::Servers;
                self.refresh_all();
            }
            Message::ShowTab(id) => self.show_tab(id),
            Message::CloseTab(id) => {
                self.send(LinkCmd::Disconnect { tab: id });
                let position = self.tabs.iter().position(|tab| tab.id == id);
                self.tabs.retain(|tab| tab.id != id);
                if self.view == View::Tab(id) {
                    self.view = match position.and_then(|p| self.tabs.get(p.saturating_sub(1))) {
                        Some(tab) => View::Tab(tab.id),
                        None => View::Servers,
                    };
                }
            }
            Message::Reconnect(id) => self.connect_tab(id),
            Message::CancelRetry(id) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.retry_at = None;
                    tab.retries = 0;
                }
            }
            Message::RetryTick(now) => {
                let due: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.retry_at.is_some_and(|at| at <= now))
                    .map(|tab| tab.id)
                    .collect();
                for id in due {
                    self.connect_tab(id);
                }
            }
            Message::TogglePlayers => self.players_open = !self.players_open,

            Message::LogScrolled(id, from_top, from_bottom) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.shown =
                        chat::shown_after_scroll(tab.shown, tab.lines.len(), from_top, from_bottom);
                }
            }
            Message::Draft(id, value) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.draft = value;
                    tab.history.stop();
                    // Typing ends a completion; a reply for the old text is ignored.
                    if tab.completion.as_ref().map(Completion::text).as_ref() != Some(&tab.draft) {
                        tab.completion = None;
                    }
                }
            }
            Message::ChatKey(key) => return self.chat_key(key),
            Message::Send(id) => {
                let Some(tab) = self.tab_mut(id) else {
                    return Task::none();
                };
                let text = tab.draft.trim().to_string();
                // A dead player can't chat; the draft is kept for after the respawn.
                if text.is_empty() || tab.phase != Phase::Online || tab.dead.is_some() {
                    return Task::none();
                }
                tab.draft.clear();
                tab.history.push(&text);
                tab.completion = None;
                tab.suggesting = None;
                // In a conversation, what you type goes to that player.
                let text = match &tab.thread {
                    Some(name) if !text.starts_with('/') => format!("/msg {name} {text}"),
                    _ => text,
                };
                self.send(LinkCmd::Chat { tab: id, text });
            }
            Message::ChatClick(id, click) => return self.chat_click(id, click),
            Message::Respawn(id) => {
                if self.tabs.iter().any(|t| t.id == id && t.dead.is_some()) {
                    self.send(LinkCmd::Respawn { tab: id });
                }
            }

            Message::Select(index) => self.selected = Some(index),
            Message::Join(index) => self.join_server(index),
            Message::Refresh => self.refresh_all(),
            Message::AddServer => {
                self.form = Some(ServerForm {
                    name: String::new(),
                    address: String::new(),
                    edit: None,
                });
            }
            Message::EditServer(index) => {
                if let Some(server) = self.settings.servers.get(index) {
                    self.form = Some(ServerForm {
                        name: server.name.clone(),
                        address: server.address.clone(),
                        edit: Some(index),
                    });
                }
            }
            Message::FormName(value) => {
                if let Some(form) = &mut self.form {
                    form.name = value;
                }
            }
            Message::FormAddress(value) => {
                if let Some(form) = &mut self.form {
                    form.address = value;
                }
            }
            Message::FormSave => {
                if let Some(form) = self.form.take() {
                    let address = form.address.trim().to_string();
                    if address.is_empty() {
                        self.form = Some(form);
                        return Task::none();
                    }
                    let name = match form.name.trim() {
                        "" => address.clone(),
                        name => name.to_string(),
                    };
                    if let Some(index) = form.edit {
                        if index >= self.settings.servers.len() {
                            return Task::none();
                        }
                        let new_key = store::server_key(&address);
                        let duplicate =
                            self.settings.servers.iter().enumerate().any(|(i, s)| {
                                i != index && store::server_key(&s.address) == new_key
                            });
                        if duplicate {
                            self.form = Some(form);
                            return Task::none();
                        }
                        let old_key = store::server_key(&self.settings.servers[index].address);
                        let server = &mut self.settings.servers[index];
                        server.name = name;
                        server.address = address;
                        self.save_settings();
                        self.selected = Some(index);
                        if old_key != new_key {
                            self.pings.remove(&old_key);
                            let address = self.settings.servers[index].address.clone();
                            self.pings
                                .insert(store::server_key(&address), Ping::Pending);
                            self.send(LinkCmd::Ping { address });
                        }
                    } else {
                        let index = self.remember_server(&name, &address);
                        self.selected = Some(index);
                    }
                }
            }
            Message::FormCancel => self.form = None,
            Message::Remove(index) => {
                if index < self.settings.servers.len() {
                    self.settings.servers.remove(index);
                    self.save_settings();
                    self.selected = None;
                    if matches!(self.view, View::ServerOptions(_)) {
                        self.view = View::Servers;
                    }
                    if self.form.as_ref().is_some_and(|f| f.edit == Some(index)) {
                        self.form = None;
                    }
                }
            }

            Message::ShowLogs => {
                self.menu_open = false;
                self.view = View::Logs;
            }
            Message::LogQuery(query) => self.log_query = query,
            Message::SearchLogs => {
                let query = self.log_query.clone();
                if query.trim().is_empty() {
                    self.log_results = None;
                    self.log_searching = false;
                    return Task::none();
                }
                self.log_searching = true;
                // Reading every archive takes a while: not on the UI thread.
                return Task::perform(
                    async move {
                        let wanted = query.clone();
                        let found = tokio::task::spawn_blocking(move || {
                            logsearch::search(&logging::dir(), &wanted, logsearch::LIMIT)
                        })
                        .await
                        .unwrap_or_default();
                        (query, found)
                    },
                    |(query, found)| Message::LogResults(query, found),
                );
            }
            Message::LogResults(query, found) => {
                // An answer to an earlier query is stale.
                if query == self.log_query {
                    self.log_results = Some(found);
                    self.log_searching = false;
                }
            }
            Message::OpenLogFolder => {
                if !cfg!(test) {
                    let _ = std::process::Command::new("explorer")
                        .arg(logging::dir())
                        .spawn();
                }
            }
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
            Message::CheckUpdates(on) => {
                self.settings.no_updates = !on;
                self.save_settings();
            }
            Message::Compact(on) => {
                self.settings.compact = on;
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
            Message::ShowThread(id, name) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.open_thread(name);
                }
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
                let View::ServerOptions(index) = self.view else {
                    return Task::none();
                };
                let Some(server) = self.settings.servers.get_mut(index) else {
                    return Task::none();
                };
                server.stay_active = on;
                let key = store::server_key(&server.address);
                self.save_settings();
                let live: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|tab| {
                        tab.phase != Phase::Offline && store::server_key(&tab.address) == key
                    })
                    .map(|tab| tab.id)
                    .collect();
                for tab in live {
                    self.send(LinkCmd::StayActive { tab, on });
                }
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
            Message::WindowFocused(focused) => self.focused = focused,
            Message::NotificationClicked(id) => {
                if self.tab(id).is_none() {
                    return Task::none();
                }
                self.menu_open = false;
                self.show_tab(id);
                return iced::window::latest().then(|window| match window {
                    Some(window) => Task::batch([
                        iced::window::minimize(window, false),
                        iced::window::gain_focus(window),
                    ]),
                    None => Task::none(),
                });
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
        }
        Task::none()
    }

    fn on_link(&mut self, event: LinkEvent) {
        match event {
            LinkEvent::Tab(id, event) => self.on_tab(id, event),
            LinkEvent::SignInPrompt { url, code } => {
                if self.sign_in == SignIn::Waiting {
                    self.sign_in = SignIn::Prompt { url, code };
                }
            }
            LinkEvent::SignedIn(account) => {
                self.sign_in = SignIn::Idle;
                self.menu_open = false;
                self.accounts.retain(|a| a.id != account.id);
                self.accounts.push(account.clone());
                self.accounts.sort_by_key(|a| a.name.to_lowercase());
                self.settings.active = Some(account.id.clone());
                self.save_settings();
                self.want_skin(&account.id);
                self.active = Some(Who::Account(account));
                if self.screen == Screen::SignIn {
                    self.screen = if self.settings.onboarded {
                        Screen::Main
                    } else {
                        Screen::JoinPrompt
                    };
                }
            }
            LinkEvent::SignInFailed(reason) => {
                if self.sign_in != SignIn::Idle {
                    self.sign_in = SignIn::Failed(reason);
                }
            }
            LinkEvent::Ping { address, result } => {
                let ping = match result {
                    Ok(info) => Ping::Ok {
                        favicon: info.favicon.clone().map(image::Handle::from_bytes),
                        info,
                    },
                    Err(err) => Ping::Failed(err),
                };
                self.pings.insert(store::server_key(&address), ping);
            }
            LinkEvent::Skin { id, png } => {
                self.skins.insert(id, image::Handle::from_bytes(png));
            }
            LinkEvent::Font { name, result } => {
                // Ignore results for a font the user has since moved away from.
                if self.font_status != FontStatus::Loading(name) {
                    return;
                }
                match result {
                    Ok(family) => {
                        self.font_status = FontStatus::Ready;
                        self.font_draft = family.name.clone();
                        self.settings.font = Some(family.name.clone());
                        self.save_settings();
                        self.font_arrived = Some(family);
                    }
                    Err(error) => self.font_status = FontStatus::Failed(error),
                }
            }
            LinkEvent::Language { code, result } => {
                // Ignore results for a language the user has since moved away from.
                if code != self.settings.language {
                    return;
                }
                self.language = match (code, result) {
                    (_, Ok(())) => LanguageStatus::Ready,
                    (Some(code), Err(error)) => LanguageStatus::Failed { code, error },
                    (None, Err(_)) => LanguageStatus::Ready,
                };
            }
        }
    }

    fn pick_language(&mut self, code: Option<String>) {
        self.settings.language = code.clone();
        self.save_settings();
        self.language = match &code {
            Some(code) => LanguageStatus::Loading(code.clone()),
            None => LanguageStatus::Ready,
        };
        self.send(LinkCmd::Language { code });
    }

    fn on_tab(&mut self, id: TabId, event: TabEvent) {
        let current = self.view == View::Tab(id);
        let mut skins = Vec::new();
        // The server's reconnect option; on for a tab whose server left the list.
        let auto = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| self.server_index(&t.address))
            .is_none_or(|i| self.settings.servers[i].auto_reconnect);
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        match event {
            TabEvent::Status(status) => {
                let next = match status.as_str() {
                    "connecting" => Phase::Connecting,
                    "login" => Phase::LoggingIn,
                    "configuration" => Phase::Joining,
                    "play" => Phase::Online,
                    _ => return,
                };
                if next == Phase::Online && tab.phase != Phase::Online {
                    let note = if tab.joined_once {
                        "Switched servers".to_string()
                    } else {
                        format!("Connected to {} as {}", tab.address, tab.who.name())
                    };
                    tab.joined_once = true;
                    tab.joined_at.get_or_insert_with(Instant::now);
                    tab.push(Kind::Note(note));
                }
                if next != Phase::Online {
                    tab.dead = None;
                    tab.vitals = None;
                }
                tab.phase = next;
            }
            TabEvent::Died(message) => {
                let reason = spans_to_plain(&message);
                tab.dead = Some(message);
                tab.push(Kind::Note(if reason.is_empty() {
                    "You died".to_string()
                } else {
                    format!("You died: {reason}")
                }));
                tab.unread = !current;
            }
            TabEvent::Vitals { health, food } => tab.vitals = Some((health, food)),
            TabEvent::CommandHeld(command) => {
                // The user's own words are never replaced; the note names the command.
                if tab.draft.trim().is_empty() {
                    tab.draft = command.clone();
                }
                tab.push(Kind::Note(held_note(&command)));
            }
            TabEvent::Suggestions {
                id,
                start,
                end,
                matches,
            } => {
                // Only if the draft is still what was sent: typing since makes it stale.
                if tab
                    .suggesting
                    .take_if(|(want, text)| *want == id && *text == tab.draft)
                    .is_some()
                {
                    tab.completion = Completion::new(&tab.draft, start, end, matches);
                    if let Some(completion) = &tab.completion {
                        tab.draft = completion.text();
                    }
                }
            }
            TabEvent::Respawned => {
                if tab.dead.take().is_some() {
                    tab.push(Kind::Note("You respawned".into()));
                }
            }
            TabEvent::Chat(mut incoming) => {
                // The line as the server sent it, before it is split into columns.
                chatlog::write(
                    tab.who.name(),
                    &tab.address,
                    &spans_to_plain(&incoming.spans),
                );
                let (who, address) = (tab.who.clone(), tab.address.clone());
                let with = self
                    .whisper_options(&address, &who)
                    .and_then(|options| whisper_partner(&options, &mut incoming));
                let Some(tab) = self.tab_mut(id) else {
                    return;
                };
                // The server's spelling of a listed player's name.
                let with = with.map(|name| {
                    let listed = tab
                        .players
                        .iter()
                        .find(|p| p.name.eq_ignore_ascii_case(&name));
                    listed.map_or(name, |p| p.name.clone())
                });
                let chat_type = incoming.chat_type.clone();
                let kind = Kind::from_chat(incoming, &tab.players);
                self.chat_line(id, kind, chat_type.as_deref(), current);
                if let (Some(name), Some(tab)) = (with, self.tab_mut(id)) {
                    tab.file_whisper(&name, current);
                }
                return;
            }
            TabEvent::Players(players) => {
                skins = players
                    .iter()
                    .take(MAX_SKIN_REQUESTS)
                    .map(|p| p.id.clone())
                    .collect();
                tab.players = players;
            }
            TabEvent::Kicked { spans, key } => {
                let joining = tab.phase != Phase::Online;
                tab.go_offline(problem::kicked(spans, joining));
                tab.unread = !current;
                tab.plan_retry(auto && retryable_kick(key.as_deref()), Instant::now());
            }
            TabEvent::Failed { kind, message } => {
                // A failure after a kick (the socket closing behind it) adds nothing.
                if tab.phase != Phase::Offline {
                    let joining = tab.phase != Phase::Online;
                    let address = store::with_port(&tab.address);
                    tab.go_offline(problem::failed(kind, &message, &address, joining));
                    tab.unread = !current;
                    tab.plan_retry(auto, Instant::now());
                }
            }
        }
        for id in skins {
            self.want_skin(&id);
        }
    }

    /// Shows the chosen theme, or Dark with the reason if it can't be had.
    fn apply_theme(&mut self) {
        let dir = store::themes_dir();
        self.themes = theme::choices(&dir);
        self.themes_open = false;
        let loaded = theme::load(&dir, self.settings.theme.as_deref());
        self.theme_error = loaded.as_ref().err().cloned();
        theme::set(loaded.unwrap_or(theme::DARK));
    }

    /// Marks tabs of the open options page's server and account, without saving.
    fn set_tab_colour(&mut self, colour: Option<String>) {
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

    /// The colour marking the tabs of this account on this server.
    pub fn tab_colour(&self, address: &str, who: &Who) -> Option<iced::Color> {
        let server = &self.settings.servers[self.server_index(address)?];
        theme::tab_colour(server.tab_colours.get(&who.key())?)
    }

    /// The account's whisper options on a server, when it has threads switched on.
    pub fn whisper_options(&self, address: &str, who: &Who) -> Option<store::Whispers> {
        let server = &self.settings.servers[self.server_index(address)?];
        Some(server.whispers_for(&who.key()))
            .filter(|o| o.threads)
            .cloned()
    }

    /// Changes the whisper options on the open server options page.
    fn set_whispers(&mut self, change: impl FnOnce(&mut store::Whispers)) {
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

    fn show_tab(&mut self, id: TabId) {
        self.view = View::Tab(id);
        if let Some(tab) = self.tab_mut(id) {
            tab.unread = false;
            tab.mentioned = false;
        }
    }

    /// Adds a chat line to a tab, marking mentions of the user's name or the server's
    /// keywords, and notifies when the line mentions the user (or whispers to them) while
    /// the window or the tab isn't in front.
    fn chat_line(&mut self, id: TabId, kind: Kind, chat_type: Option<&str>, current: bool) {
        // A tab whose server was removed from the list goes by the defaults.
        let defaults = &self.settings.server_defaults;
        let (alerts, notify) = self
            .tab(id)
            .and_then(|tab| {
                let server = &self.settings.servers[self.server_index(&tab.address)?];
                Some((server.alerts.clone(), server.notifies(&tab.who.key())))
            })
            .unwrap_or_else(|| (defaults.alerts.clone(), defaults.notify));
        let notify = notify && !self.settings.mute_notifications;
        let focused = self.focused;
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        let me = tab.who.name().to_string();
        let mut words: Vec<&str> = alerts.keywords.iter().map(String::as_str).collect();
        if alerts.highlight_name {
            words.push(&me);
        }
        // Our own whispers echo back with the other player's name; they never mention us.
        let highlights = if chat_type == Some(chat::WHISPER_OUT) {
            Vec::new()
        } else {
            chat::mentions(&kind, &me, &words)
        };
        let mention = !highlights.is_empty() || chat_type == Some(chat::WHISPER_IN);
        let text = notification_text(&kind);
        tab.push_marked(kind, highlights, mention);
        if !current {
            tab.unread = true;
            tab.mentioned |= mention;
        }
        let quiet = tab.notified_at.is_some_and(|at| at.elapsed() < NOTIFY_GAP);
        if !mention || !notify || (focused && current) || quiet {
            return;
        }
        tab.notified_at = Some(std::time::Instant::now());
        let title = format!("{} on {}", me, tab.title);
        if !cfg!(test) {
            notify::show(id, &title, &text);
        }
        self.last_notification = Some((id, title, text));
    }

    fn cancel_sign_in(&mut self) {
        if self.sign_in != SignIn::Idle {
            self.sign_in = SignIn::Idle;
            self.send(LinkCmd::CancelSignIn);
        }
    }

    fn finish_onboarding(&mut self) {
        self.settings.onboarded = true;
        self.save_settings();
        self.screen = Screen::Main;
    }

    /// Adds the server to the saved list (unless it is already there) and returns its index.
    fn remember_server(&mut self, name: &str, address: &str) -> usize {
        let key = store::server_key(address);
        if let Some(index) = self
            .settings
            .servers
            .iter()
            .position(|s| store::server_key(&s.address) == key)
        {
            return index;
        }
        let server = self.settings.server_defaults.server(name, address);
        self.settings.servers.push(server);
        self.save_settings();
        self.pings.insert(key, Ping::Pending);
        self.send(LinkCmd::Ping {
            address: address.to_string(),
        });
        self.settings.servers.len() - 1
    }

    fn refresh_all(&mut self) {
        for server in self.settings.servers.clone() {
            self.pings
                .insert(store::server_key(&server.address), Ping::Pending);
            self.send(LinkCmd::Ping {
                address: server.address,
            });
        }
    }

    /// Opens (or focuses) a tab for a saved server with the active account.
    fn join_server(&mut self, index: usize) {
        let Some(server) = self.settings.servers.get(index).cloned() else {
            return;
        };
        let Some(who) = self.active.clone() else {
            self.screen = Screen::SignIn;
            return;
        };
        let key = store::server_key(&server.address);
        // One account can't be on the same server twice: the second login kicks the first.
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|tab| store::server_key(&tab.address) == key && tab.who.key() == who.key())
        {
            let (id, offline) = (tab.id, tab.phase == Phase::Offline);
            self.view = View::Tab(id);
            if offline {
                self.connect_tab(id);
            }
            return;
        }
        let id = self.add_tab(server.name, server.address, who);
        self.view = View::Tab(id);
        self.connect_tab(id);
    }

    /// Opens an offline tab (not connected) and returns its id.
    fn add_tab(&mut self, title: String, address: String, who: Who) -> TabId {
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs.push(Tab {
            id,
            title,
            address,
            who,
            phase: Phase::Offline,
            lines: Vec::new(),
            shown: chat::PAGE,
            players: Vec::new(),
            draft: String::new(),
            unread: false,
            joined_once: false,
            dead: None,
            vitals: None,
            history: History::default(),
            completion: None,
            suggesting: None,
            mentioned: false,
            ended: None,
            notified_at: None,
            retry_at: None,
            retries: 0,
            joined_at: None,
            threads: Vec::new(),
            thread: None,
            drafts: Default::default(),
        });
        id
    }

    /// `MVMCC_DEV_FILL=<n>`: three offline tabs with `n` generated lines each, for
    /// measuring the memory and start-up budgets.
    fn dev_fill(&mut self, per_tab: usize) {
        self.screen = Screen::Main;
        let who = Who::Offline(self.offline_name.clone());
        for server in ["alpha", "beta", "gamma"] {
            let id = self.add_tab(server.into(), format!("{server}.example"), who.clone());
            let tab = self.tab_mut(id).expect("tab");
            for i in 0..per_tab {
                tab.push(crate::fill::line(i));
            }
            self.view = View::Tab(id);
        }
    }

    fn connect_tab(&mut self, id: TabId) {
        let Some(tab) = self.tab_mut(id) else {
            return;
        };
        tab.phase = Phase::Connecting;
        tab.joined_once = false;
        tab.joined_at = None;
        tab.ended = None;
        tab.retry_at = None;
        tab.players.clear();
        let note = format!("Connecting to {}...", tab.address);
        tab.push(Kind::Note(note));
        let address = tab.address.clone();
        let who = tab.who.clone();
        let stay_active = self
            .server_index(&address)
            .is_some_and(|i| self.settings.servers[i].stay_active);
        self.send(LinkCmd::Connect {
            tab: id,
            address,
            who,
            stay_active,
        });
    }
}

/// The chat box, so a suggested command can focus it.
pub const CHAT_INPUT: &str = "chat-input";

fn focus_chat_input() -> Task<Message> {
    use iced::widget::operation;
    Task::batch([
        operation::focus(CHAT_INPUT),
        operation::move_cursor_to_end(CHAT_INPUT),
    ])
}

/// Why a clicked command didn't run, and how to send it anyway.
fn held_note(command: &str) -> String {
    format!(
        "Not run: {command} would go out signed as you, but the server wrote it. \
         Check it, then press Enter in the chat box to send it yourself."
    )
}

fn is_web_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && url.len() > "https://".len()
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

/// Opens a web link in the default browser. Links can come from servers, so only
/// http(s) URLs without whitespace or control characters are opened, and on Windows the
/// URL goes to the URL handler directly rather than through `cmd`, whose `&`, `|` and `^`
/// would otherwise run commands.
pub fn open_url(url: &str) {
    if !is_web_url(url) {
        log::warn!("not opening {url:?}: not an http(s) link");
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Who a line is a private message with, if it is one. Text matching the server's
/// format lines is marked as a whisper too, so it is styled and notified like one.
fn whisper_partner(options: &store::Whispers, line: &mut chat::Incoming) -> Option<String> {
    match line.chat_type.as_deref() {
        Some(chat::WHISPER_IN) => line.sender.as_ref().map(|s| s.name.clone()),
        Some(chat::WHISPER_OUT) => {
            let target = line.target.as_deref()?;
            whisper::player_name(target).map(str::to_string)
        }
        // Server text only: a player can't fake a whisper by typing one.
        _ if !line.from_player => {
            let plain = mvmcc_chat::spans_to_plain(&line.spans);
            let (direction, name) = whisper::detect(options, &plain)?;
            line.chat_type = Some(match direction {
                whisper::Direction::Incoming => chat::WHISPER_IN.into(),
                whisper::Direction::Outgoing => chat::WHISPER_OUT.into(),
            });
            Some(name.to_string())
        }
        _ => None,
    }
}

fn chat_key(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    use iced::keyboard::{self, Key, key::Named};
    let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    let key = match key {
        Key::Named(Named::ArrowUp) => ChatKey::Up,
        Key::Named(Named::ArrowDown) => ChatKey::Down,
        Key::Named(Named::Tab) => ChatKey::Tab {
            back: modifiers.shift(),
        },
        _ => return None,
    };
    Some(Message::ChatKey(key))
}

fn window_focus(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Window(iced::window::Event::Focused) => Some(Message::WindowFocused(true)),
        iced::Event::Window(iced::window::Event::Unfocused) => Some(Message::WindowFocused(false)),
        _ => None,
    }
}

/// Logs how long the first frame took from process start (the start-up budget).
fn first_frame(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if let iced::Event::Window(iced::window::Event::RedrawRequested(_)) = event
        && !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed)
        && let Some(started) = crate::STARTED.get()
    {
        log::info!("first frame after {} ms", started.elapsed().as_millis());
    }
    None
}

/// A chat line as one line of plain text, for a notification.
fn notification_text(kind: &Kind) -> String {
    match kind {
        Kind::Player { name, body, .. } => {
            format!("{} {}", spans_to_plain(name), spans_to_plain(body))
        }
        Kind::Joined(spans) | Kind::Left(spans) | Kind::Whisper(spans) | Kind::Server(spans) => {
            spans_to_plain(spans)
        }
        Kind::Note(text) => text.clone(),
        Kind::Problem(problem) => problem.title.clone(),
    }
}

fn core_events() -> impl iced::futures::Stream<Item = Message> {
    stream::channel(256, async |mut output| {
        let (cmds, mut events) = link::start();
        let _ = output.send(Message::Ready(cmds)).await;
        while let Some(event) = events.next().await {
            if output.send(Message::Link(event)).await.is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one expected range reads clearer as [a..b]
mod tests {
    use super::*;
    use crate::link::ListedPlayer;

    #[test]
    fn picking_a_theme_shows_it_and_a_broken_one_falls_back_to_dark() {
        let (mut app, _) = app_with_tab();
        let dir = store::themes_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("broken.json"), r#"{"acent":"x"}"#).unwrap();
        let pick = |app: &mut App, id: &str| {
            let choice = theme::Choice {
                id: id.into(),
                name: id.into(),
            };
            let _ = app.update(Message::PickTheme(choice));
        };
        pick(&mut app, "light");
        assert_eq!(theme::current(), theme::LIGHT);
        assert_eq!(app.theme_error, None);
        pick(&mut app, "file:broken");
        assert_eq!(theme::current(), theme::DARK);
        assert!(app.theme_error.as_deref().unwrap().contains("broken.json"));
        // The choice is kept, so fixing the file and reopening Settings shows it.
        std::fs::write(dir.join("broken.json"), r#"{"base":"black"}"#).unwrap();
        let _ = app.update(Message::ShowSettings);
        assert_eq!(theme::current(), theme::BLACK);
        assert_eq!(app.theme_error, None);
        std::fs::remove_file(dir.join("broken.json")).unwrap();
    }

    #[test]
    fn a_tab_colour_marks_only_that_account_on_that_server() {
        let (mut app, _) = app_with_tab();
        let _ = app.update(Message::ShowServerOptions(0));
        let _ = app.update(Message::TabColour(Some("red")));
        let me = Who::Offline("Tester".into());
        let other = Who::Offline("Admin".into());
        let red = theme::tab_colour("red");
        assert!(red.is_some());
        assert_eq!(app.tab_colour("127.0.0.1:25565", &me), red);
        assert_eq!(app.tab_colour("127.0.0.1:25565", &other), None);
        assert_eq!(app.tab_colour("127.0.0.2:25565", &me), None);
        let _ = app.update(Message::TabColour(None));
        assert_eq!(app.tab_colour("127.0.0.1:25565", &me), None);

        // One of the user's own, through the picker.
        use colour_picker::{Area, Event};
        let _ = app.update(Message::TogglePicker);
        let corner = iced::Point::new(1000.0, 0.0);
        for event in [
            Event::Move(Area::Square, corner),
            Event::Press(Area::Square),
            Event::Release,
        ] {
            let _ = app.update(Message::Picker(event));
        }
        let saved = app.settings.servers[0].tab_colours[&me.key()].clone();
        assert!(saved.starts_with('#'), "{saved}");
        assert_eq!(
            app.tab_colour("127.0.0.1:25565", &me),
            theme::tab_colour(&saved)
        );
        assert_eq!(app.tab_colour("127.0.0.1:25565", &other), None);
        // A swatch closes the picker, and so does opening the page again.
        let _ = app.update(Message::TabColour(Some("blue")));
        assert!(app.picker.is_none());
        let _ = app.update(Message::TogglePicker);
        let _ = app.update(Message::ShowServerOptions(0));
        assert!(app.picker.is_none());
    }

    #[test]
    fn back_from_options_returns_to_where_they_were_opened() {
        let (mut app, id) = app_with_tab();
        let back = |app: &mut App| {
            let message = app.options_back();
            let _ = app.update(message);
            app.view
        };
        let _ = app.update(Message::ShowTab(id));
        let _ = app.update(Message::ShowServerOptions(0));
        assert_eq!(back(&mut app), View::Tab(id));

        let _ = app.update(Message::ShowServers);
        let _ = app.update(Message::ShowServerOptions(0));
        assert_eq!(back(&mut app), View::Servers);

        // The tab was closed while its options were open.
        let _ = app.update(Message::ShowTab(id));
        let _ = app.update(Message::ShowServerOptions(0));
        let _ = app.update(Message::CloseTab(id));
        assert_eq!(app.options_back_label(), "Back to servers");
        assert_eq!(back(&mut app), View::Servers);
    }

    #[test]
    fn a_font_is_used_only_once_it_arrives() {
        let (mut app, _) = app_with_tab();
        let family = |name: &str| font::Family {
            name: name.into(),
            faces: Vec::new(),
            bold: true,
            italic: false,
            bold_italic: false,
        };
        let arrives = |app: &mut App, asked: &str, result: Result<font::Family, String>| {
            let name = asked.to_string();
            let _ = app.update(Message::Link(LinkEvent::Font { name, result }));
        };
        let apply = |app: &mut App, typed: &str| {
            let _ = app.update(Message::FontDraft(typed.into()));
            let _ = app.update(Message::ApplyFont);
        };
        app.pending.clear();
        apply(&mut app, " Fira  Code ");
        assert!(
            app.pending
                .iter()
                .any(|cmd| matches!(cmd, LinkCmd::Font { name } if name == "Fira Code"))
        );
        arrives(&mut app, "Fira Code", Ok(family("Fira Code")));
        assert_eq!(app.settings.font.as_deref(), Some("Fira Code"));
        // The files load, then it is drawn with.
        assert_eq!(font::current(), None);
        let _ = app.update(Message::FontReady(family("Fira Code").chat_font()));
        assert_eq!(font::current().map(|f| f.name), Some("Fira Code"));

        // A name that fails leaves the font in use alone, and isn't saved.
        apply(&mut app, "Nope");
        arrives(&mut app, "Nope", Err("no such font".into()));
        assert_eq!(app.font_status, FontStatus::Failed("no such font".into()));
        assert_eq!(app.settings.font.as_deref(), Some("Fira Code"));
        assert_eq!(font::current().map(|f| f.name), Some("Fira Code"));

        // An empty box is the default again, and a late download doesn't undo it.
        apply(&mut app, "VT323");
        apply(&mut app, "");
        arrives(&mut app, "VT323", Ok(family("VT323")));
        let _ = app.update(Message::FontReady(family("VT323").chat_font()));
        assert_eq!(app.settings.font, None);
        assert_eq!(font::current(), None);
    }

    /// An app on the main screen with one online tab, its data folder in a temp dir.
    fn app_with_tab() -> (App, TabId) {
        let home = std::env::temp_dir().join(format!("mvmcc-app-test-{}", std::process::id()));
        // SAFETY: only this test module sets MVMCC_HOME, always to the same value.
        unsafe { std::env::set_var("MVMCC_HOME", &home) };
        let (mut app, _) = App::boot();
        // Tests run in parallel and share the data folder: start from no saved servers,
        // so options another test saved (notifications off, ...) never leak in.
        app.settings.servers.clear();
        app.screen = Screen::Main;
        app.active = Some(Who::Offline("Tester".into()));
        // Settings that other tests change are put back too.
        app.settings.server_defaults = Default::default();
        app.settings.mute_notifications = false;
        app.settings.font = None;
        app.settings.compact = false;
        app.font_status = FontStatus::Ready;
        app.settings.servers.push(
            app.settings
                .server_defaults
                .server("Local", "127.0.0.1:25565"),
        );
        app.join_server(app.settings.servers.len() - 1);
        let id = app.tabs.last().unwrap().id;
        let tab = app.tab_mut(id).unwrap();
        tab.phase = Phase::Online;
        tab.players = ["Steve", "stevie", "Alex"]
            .iter()
            .map(|name| ListedPlayer {
                id: String::new(),
                name: (*name).into(),
                spans: Vec::new(),
            })
            .collect();
        app.pending.clear();
        (app, id)
    }

    fn type_text(app: &mut App, id: TabId, text: &str) {
        let _ = app.update(Message::Draft(id, text.into()));
    }

    fn key(app: &mut App, key: ChatKey) -> String {
        let _ = app.update(Message::ChatKey(key));
        let View::Tab(id) = app.view else {
            panic!("not on a tab")
        };
        app.tab(id).unwrap().draft.clone()
    }

    const TAB: ChatKey = ChatKey::Tab { back: false };

    /// Scrolls the open tab's log up by `lines` wheel lines and applies what it reports.
    fn scroll_up(app: &mut App, lines: f32) {
        use iced::mouse::{Event as Mouse, ScrollDelta};
        use iced::{Event, Point, Settings};
        let messages: Vec<Message> = {
            let mut sim =
                iced_test::Simulator::with_size(Settings::default(), (900.0, 600.0), app.view());
            let log = Point::new(300.0, 300.0);
            sim.point_at(log);
            sim.simulate([Event::Mouse(Mouse::CursorMoved { position: log })]);
            sim.simulate([Event::Mouse(Mouse::WheelScrolled {
                delta: ScrollDelta::Lines { x: 0.0, y: lines },
            })]);
            sim.into_messages().collect()
        };
        for message in messages {
            let _ = app.update(message);
        }
    }

    #[test]
    fn scrolling_to_the_top_of_the_log_draws_older_lines() {
        let (mut app, id) = app_with_tab();
        for i in 0..10_000 {
            app.tab_mut(id).unwrap().push(crate::fill::line(i));
        }
        assert_eq!(app.tab(id).unwrap().shown, chat::PAGE);
        // A page is a few thousand pixels; a long fling reaches its top.
        scroll_up(&mut app, 10_000.0);
        assert_eq!(app.tab(id).unwrap().shown, 2 * chat::PAGE);
        // Back down at the newest line: one page again.
        scroll_up(&mut app, -100_000.0);
        assert_eq!(app.tab(id).unwrap().shown, chat::PAGE);
    }

    /// Messages from clicking at `click` (a point) or on `text`, on the current view.
    fn click_on(app: &App, click: Result<iced::Point, &str>) -> Vec<Message> {
        use iced::mouse::{Button, Event as Mouse};
        use iced::{Event, Settings};
        let mut sim =
            iced_test::Simulator::with_size(Settings::default(), (900.0, 600.0), app.view());
        match click {
            Ok(point) => {
                sim.point_at(point);
                sim.simulate([
                    Event::Mouse(Mouse::CursorMoved { position: point }),
                    Event::Mouse(Mouse::ButtonPressed(Button::Left)),
                    Event::Mouse(Mouse::ButtonReleased(Button::Left)),
                ]);
            }
            Err(text) => {
                sim.click(text).expect("text on screen");
            }
        }
        sim.into_messages().collect()
    }

    #[test]
    fn the_language_list_floats_takes_clicks_and_closes_outside() {
        let (mut app, _) = app_with_tab();
        let _ = app.update(Message::ShowSettings);
        let _ = app.update(Message::ToggleLanguages);
        // A language in the floating list is clickable.
        let picked = click_on(&app, Err("Afrikaans (Suid-Afrika)"));
        assert!(
            picked
                .iter()
                .any(|m| matches!(m, Message::PickLanguage(c) if c.code == Some("af_za"))),
            "{picked:?}"
        );
        // A click on the page elsewhere closes it.
        let outside = click_on(&app, Ok(iced::Point::new(60.0, 500.0)));
        assert!(
            outside.iter().any(|m| matches!(m, Message::CloseLanguages)),
            "{outside:?}"
        );
    }

    #[test]
    fn the_language_list_closes_on_a_pick_or_leaving_settings() {
        let (mut app, _) = app_with_tab();
        let _ = app.update(Message::ShowSettings);
        let _ = app.update(Message::ToggleLanguages);
        assert!(app.languages_open);
        let _ = app.update(Message::PickLanguage(lang::ENGLISH));
        assert!(!app.languages_open);
        let _ = app.update(Message::ToggleLanguages);
        let _ = app.update(Message::ShowSettings);
        assert!(!app.languages_open);
    }

    #[test]
    fn up_and_down_recall_sent_lines() {
        let (mut app, id) = app_with_tab();
        for line in ["hello", "/gamemode creative"] {
            type_text(&mut app, id, line);
            let _ = app.update(Message::Send(id));
        }
        type_text(&mut app, id, "half typed");
        assert_eq!(key(&mut app, ChatKey::Up), "/gamemode creative");
        assert_eq!(key(&mut app, ChatKey::Up), "hello");
        assert_eq!(key(&mut app, ChatKey::Up), "hello");
        assert_eq!(key(&mut app, ChatKey::Down), "/gamemode creative");
        assert_eq!(key(&mut app, ChatKey::Down), "half typed");
        // Keys do nothing away from a chat tab.
        let _ = app.update(Message::ShowServers);
        let _ = app.update(Message::ChatKey(ChatKey::Up));
        assert_eq!(app.tab(id).unwrap().draft, "half typed");
    }

    #[test]
    fn tab_completes_player_names_in_chat() {
        let (mut app, id) = app_with_tab();
        type_text(&mut app, id, "hi ste");
        assert_eq!(key(&mut app, TAB), "hi Steve");
        assert_eq!(key(&mut app, TAB), "hi stevie");
        assert_eq!(key(&mut app, ChatKey::Tab { back: true }), "hi Steve");
        // Typing ends the completion; Tab starts a new one from the new word.
        type_text(&mut app, id, "hi Steve and al");
        assert_eq!(key(&mut app, TAB), "hi Steve and Alex");
        assert!(
            app.pending.is_empty(),
            "chat completion never asks the server"
        );
    }

    #[test]
    fn tab_asks_the_server_for_commands_and_ignores_stale_replies() {
        let (mut app, id) = app_with_tab();
        type_text(&mut app, id, "/gamem");
        assert_eq!(key(&mut app, TAB), "/gamem", "waits for the server");
        let Some(LinkCmd::Suggest {
            id: asked, text, ..
        }) = app.pending.pop()
        else {
            panic!("no suggestion request: {:?}", app.pending)
        };
        assert_eq!(text, "/gamem");
        let reply = |app: &mut App, want: i32, start, end, matches: &[&str]| {
            let _ = app.update(Message::Link(LinkEvent::Tab(
                id,
                TabEvent::Suggestions {
                    id: want,
                    start,
                    end,
                    matches: matches.iter().map(|m| (*m).into()).collect(),
                },
            )));
            app.tab(id).unwrap().draft.clone()
        };
        assert_eq!(
            reply(&mut app, asked, 1, 6, &["gamemode", "gamerule"]),
            "/gamemode"
        );
        assert_eq!(
            key(&mut app, TAB),
            "/gamerule",
            "cycles without asking again"
        );
        assert!(app.pending.is_empty());

        // A reply that arrives after more typing is dropped.
        type_text(&mut app, id, "/gi");
        key(&mut app, TAB);
        let Some(LinkCmd::Suggest { id: asked, .. }) = app.pending.pop() else {
            panic!("no second request")
        };
        type_text(&mut app, id, "/giv");
        assert_eq!(reply(&mut app, asked, 1, 3, &["give"]), "/giv");
    }

    fn chat(app: &mut App, id: TabId, sender: &str, body: &str, chat_type: Option<&str>) {
        let line = format!("<{sender}> {body}");
        let incoming = chat::Incoming {
            spans: vec![mvmcc_chat::Span {
                text: line.clone(),
                ..Default::default()
            }],
            target: None,
            from_player: true,
            sender: Some(mvmcc_core::ChatSender {
                name: sender.into(),
                display: sender.into(),
            }),
            content: Some(line.len() - body.len()..line.len()),
            chat_type: chat_type.map(str::to_string),
        };
        let _ = app.update(Message::Link(LinkEvent::Tab(id, TabEvent::Chat(incoming))));
    }

    #[test]
    fn mentions_follow_the_servers_options() {
        let (mut app, id) = app_with_tab();
        let last = |app: &App| app.tab(id).unwrap().lines.last().unwrap().mention;
        chat(&mut app, id, "Steve", "hi tester", None);
        assert!(last(&app), "the account's name is a mention by default");
        assert_eq!(
            app.tab(id).unwrap().lines.last().unwrap().highlights,
            [3..9]
        );
        chat(&mut app, id, "Tester", "hi Tester", None);
        assert!(!last(&app), "our own line");

        let index = app.server_index("127.0.0.1").unwrap();
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::HighlightName(false));
        let _ = app.update(Message::Keywords("build team, ".into()));
        assert_eq!(
            app.keywords_draft, "build team, ",
            "the box keeps what was typed"
        );
        assert_eq!(app.settings.servers[index].alerts.keywords, ["build team"]);
        chat(&mut app, id, "Steve", "hi tester", None);
        assert!(!last(&app));
        chat(&mut app, id, "Steve", "Build Team meeting", None);
        assert!(last(&app));
        // A whisper to us is a mention even without a keyword; ours to others never is.
        chat(&mut app, id, "Steve", "psst", Some(chat::WHISPER_IN));
        assert!(last(&app));
        chat(
            &mut app,
            id,
            "Steve",
            "build team?",
            Some(chat::WHISPER_OUT),
        );
        assert!(!last(&app));
    }

    #[test]
    fn notifications_only_when_the_tab_is_not_in_front() {
        let (mut app, id) = app_with_tab();
        chat(&mut app, id, "Steve", "hi tester", None);
        assert!(
            app.last_notification.is_none(),
            "window and tab are in front"
        );

        let _ = app.update(Message::WindowFocused(false));
        chat(&mut app, id, "Steve", "hi tester", None);
        assert!(app.last_notification.is_none(), "opt-in");
        let index = app.server_index("127.0.0.1").unwrap();
        let _ = app.update(Message::ShowTab(id));
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::Notify(true));
        let _ = app.update(Message::ShowTab(id));
        app.tab_mut(id).unwrap().notified_at = None;
        chat(&mut app, id, "Steve", "hi tester", None);
        let (tab, title, text) = app.last_notification.take().expect("notified");
        assert_eq!(tab, id);
        assert_eq!(title, "Tester on Local");
        assert_eq!(text, "<Steve> hi tester");
        chat(&mut app, id, "Steve", "tester again", None);
        assert!(app.last_notification.is_none(), "one per burst");

        // Another view in front: the tab's dot turns to a mention until it is opened.
        let _ = app.update(Message::WindowFocused(true));
        let _ = app.update(Message::ShowServers);
        app.tab_mut(id).unwrap().notified_at = None;
        chat(&mut app, id, "Steve", "tester?", None);
        assert!(app.last_notification.is_some());
        assert!(app.tab(id).unwrap().mentioned);
        let _ = app.update(Message::NotificationClicked(id));
        assert_eq!(app.view, View::Tab(id));
        assert!(!app.tab(id).unwrap().mentioned);

        // The global switch silences it, and gives it back.
        let notified = |app: &mut App| {
            app.last_notification = None;
            app.tab_mut(id).unwrap().notified_at = None;
            chat(app, id, "Steve", "tester!", None);
            assert!(app.tab(id).unwrap().lines.last().unwrap().mention);
            app.last_notification.is_some()
        };
        let _ = app.update(Message::ShowServers);
        let _ = app.update(Message::Notifications(false));
        assert!(!notified(&mut app));
        let _ = app.update(Message::Notifications(true));
        assert!(notified(&mut app));

        // Switched off for this account on this server: the highlight stays.
        let _ = app.update(Message::ShowTab(id));
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::Notify(false));
        assert!(!notified(&mut app));
        // It was this account's setting only.
        let server = &app.settings.servers[index];
        let me = Who::Offline("Tester".into()).key();
        assert_eq!(server.notify.get(&me), Some(&false));
        assert_eq!(server.notify.len(), 1);
    }

    #[test]
    fn new_servers_start_with_the_server_defaults() {
        let (mut app, _) = app_with_tab();
        let _ = app.update(Message::ShowSettings);
        let _ = app.update(Message::ShowSettingsTab(SettingsTab::ServerDefaults));
        for change in [
            DefaultChange::HighlightName(false),
            DefaultChange::Keywords("raid, ".into()),
            DefaultChange::Notify(true),
            DefaultChange::StayActive(true),
            DefaultChange::AutoReconnect(false),
            DefaultChange::WhisperThreads(true),
        ] {
            let _ = app.update(Message::Default(change));
        }
        assert_eq!(app.default_keywords_draft, "raid, ");
        let index = app.remember_server("New", "new.example");
        let new = &app.settings.servers[index];
        assert!(!new.alerts.highlight_name);
        assert_eq!(new.alerts.keywords, ["raid"]);
        assert!(new.notifies("anyone") && new.stay_active && !new.auto_reconnect);
        assert!(new.whispers_for("anyone").threads);
        // The one saved before keeps its own.
        let old = &app.settings.servers[0];
        assert!(old.alerts.highlight_name && old.auto_reconnect && !old.stay_active);
        assert!(!old.notifies("anyone") && !old.whispers_for("anyone").threads);
    }

    /// A tab that has joined (got to play) and is online.
    fn joined_tab() -> (App, TabId) {
        let (mut app, id) = app_with_tab();
        app.tab_mut(id).unwrap().phase = Phase::Joining;
        let _ = app.update(Message::Link(LinkEvent::Tab(
            id,
            TabEvent::Status("play".into()),
        )));
        app.pending.clear();
        (app, id)
    }

    fn tab_event(app: &mut App, id: TabId, event: TabEvent) {
        let _ = app.update(Message::Link(LinkEvent::Tab(id, event)));
    }

    fn failed(kind: mvmcc_core::ErrorKind) -> TabEvent {
        TabEvent::Failed {
            kind,
            message: "gone".into(),
        }
    }

    fn connects(app: &App) -> usize {
        app.pending
            .iter()
            .filter(|cmd| matches!(cmd, LinkCmd::Connect { .. }))
            .count()
    }

    #[test]
    fn a_dropped_connection_reconnects_on_a_growing_backoff() {
        use mvmcc_core::ErrorKind;
        let (mut app, id) = joined_tab();
        let start = Instant::now();
        tab_event(&mut app, id, failed(ErrorKind::Closed));
        let first = app.tab(id).unwrap().retry_at.expect("retry planned");
        let wait = first - start;
        // Retry 1: 2 s ±20 %.
        assert!(
            (Duration::from_millis(1_500)..=Duration::from_millis(2_500)).contains(&wait),
            "{wait:?}"
        );
        // Not yet due: nothing happens.
        let _ = app.update(Message::RetryTick(first - Duration::from_millis(100)));
        assert_eq!(connects(&app), 0);
        // Due: it connects.
        let _ = app.update(Message::RetryTick(first));
        assert_eq!(connects(&app), 1);
        assert_eq!(app.tab(id).unwrap().phase, Phase::Connecting);
        assert!(app.tab(id).unwrap().retry_at.is_none());
        // Still down (refused while joining): it keeps trying, waiting longer.
        let again = Instant::now();
        tab_event(&mut app, id, failed(ErrorKind::Refused));
        let second = app.tab(id).unwrap().retry_at.expect("second retry") - again;
        assert!(
            (Duration::from_millis(3_000)..=Duration::from_millis(5_000)).contains(&second),
            "{second:?}"
        );
        // Back in play but dropped at once: the delay keeps growing.
        let rejoin = |app: &mut App| {
            let _ = app.update(Message::RetryTick(
                Instant::now() + Duration::from_secs(120),
            ));
            app.tab_mut(id).unwrap().phase = Phase::Joining;
            tab_event(app, id, TabEvent::Status("play".into()));
        };
        rejoin(&mut app);
        tab_event(&mut app, id, failed(ErrorKind::Closed));
        assert_eq!(app.tab(id).unwrap().retries, 3);
        // A session that held starts it over.
        rejoin(&mut app);
        app.tab_mut(id).unwrap().joined_at = Instant::now().checked_sub(mvmcc_core::STABLE_AFTER);
        tab_event(&mut app, id, failed(ErrorKind::Closed));
        assert_eq!(app.tab(id).unwrap().retries, 1);
    }

    #[test]
    fn any_end_but_a_login_elsewhere_reconnects() {
        use mvmcc_core::ErrorKind;
        let kick = |key: Option<&str>| TabEvent::Kicked {
            spans: Vec::new(),
            key: key.map(str::to_string),
        };
        let retries = |event: TabEvent| {
            let (mut app, id) = joined_tab();
            tab_event(&mut app, id, event);
            app.tab(id).unwrap().retry_at.is_some()
        };
        assert!(retries(kick(Some("multiplayer.disconnect.banned"))));
        assert!(retries(kick(None)));
        assert!(retries(failed(ErrorKind::TimedOut)));
        assert!(retries(failed(ErrorKind::Auth)));
        assert!(retries(failed(ErrorKind::UnknownHost)));
        assert!(!retries(kick(Some(mvmcc_core::DUPLICATE_LOGIN_KEY))));

        // A server that was never reached isn't retried.
        let (mut app, id) = app_with_tab();
        let _ = app.update(Message::Reconnect(id));
        tab_event(&mut app, id, failed(ErrorKind::Refused));
        assert!(app.tab(id).unwrap().retry_at.is_none());
    }

    #[test]
    fn auto_reconnect_follows_the_servers_option() {
        let (mut app, id) = joined_tab();
        let index = app.server_index("127.0.0.1:25565").unwrap();
        assert!(app.settings.servers[index].auto_reconnect);
        // Switched off during a countdown: it stops.
        tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::AutoReconnect(false));
        assert!(app.tab(id).unwrap().retry_at.is_none());
        // And the next drop isn't retried.
        let _ = app.update(Message::Reconnect(id));
        tab_event(&mut app, id, TabEvent::Status("play".into()));
        tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
        assert!(app.tab(id).unwrap().retry_at.is_none());
    }

    #[test]
    fn stay_active_follows_the_servers_option() {
        let (mut app, id) = joined_tab();
        let index = app.server_index("127.0.0.1:25565").unwrap();
        let _ = app.update(Message::ShowServerOptions(index));
        // Switched on: the live tab's session is told at once.
        let _ = app.update(Message::StayActive(true));
        assert!(app.settings.servers[index].stay_active);
        assert!(
            app.pending
                .iter()
                .any(|cmd| matches!(cmd, LinkCmd::StayActive { tab, on: true } if *tab == id))
        );
        // A new connection to that server starts with it on.
        app.pending.clear();
        let _ = app.update(Message::Reconnect(id));
        assert!(app.pending.iter().any(|cmd| matches!(
            cmd,
            LinkCmd::Connect {
                stay_active: true,
                ..
            }
        )));
        // Off again.
        let _ = app.update(Message::ShowServerOptions(index));
        app.pending.clear();
        app.tab_mut(id).unwrap().phase = Phase::Online;
        let _ = app.update(Message::StayActive(false));
        assert!(
            app.pending
                .iter()
                .any(|cmd| matches!(cmd, LinkCmd::StayActive { on: false, .. }))
        );
    }

    #[test]
    fn a_tabs_chat_and_client_lines_are_logged() {
        use crate::chat::Incoming;
        let (mut app, id) = joined_tab();
        chatlog::LOGGED.with_borrow_mut(Vec::clear);
        let spans = vec![mvmcc_chat::Span {
            text: "<Steve> hello".into(),
            ..Default::default()
        }];
        tab_event(
            &mut app,
            id,
            TabEvent::Chat(Incoming {
                spans,
                from_player: true,
                ..Default::default()
            }),
        );
        tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
        let logged = chatlog::LOGGED.with_borrow(Clone::clone);
        assert_eq!(logged.len(), 2, "{logged:?}");
        assert_eq!(logged[0], "[Tester@127.0.0.1:25565] <Steve> hello");
        assert!(
            logged[1].starts_with("[Tester@127.0.0.1:25565] "),
            "{logged:?}"
        );
    }

    #[test]
    fn only_the_latest_log_search_is_shown() {
        let (mut app, _) = app_with_tab();
        let _ = app.update(Message::ShowLogs);
        assert_eq!(app.view, View::Logs);
        let _ = app.update(Message::LogQuery("old".into()));
        let _ = app.update(Message::SearchLogs);
        let _ = app.update(Message::LogQuery("new".into()));
        let _ = app.update(Message::LogResults("old".into(), Default::default()));
        assert!(app.log_results.is_none());
        let _ = app.update(Message::LogResults("new".into(), Default::default()));
        assert!(app.log_results.is_some() && !app.log_searching);
    }

    /// A chat line as Core delivers it: a vanilla whisper has a chat type.
    fn whisper_line(app: &mut App, id: TabId, text: &str, chat_type: Option<&str>, other: &str) {
        let incoming = chat::Incoming {
            spans: vec![mvmcc_chat::Span {
                text: text.into(),
                ..Default::default()
            }],
            from_player: chat_type.is_some(),
            sender: (chat_type == Some(chat::WHISPER_IN)).then(|| mvmcc_core::ChatSender {
                name: other.into(),
                display: other.into(),
            }),
            target: (chat_type == Some(chat::WHISPER_OUT)).then(|| other.to_string()),
            chat_type: chat_type.map(str::to_string),
            ..Default::default()
        };
        tab_event(app, id, TabEvent::Chat(incoming));
    }

    fn visible(app: &App, id: TabId) -> usize {
        app.tab(id).unwrap().visible_lines().count()
    }

    fn sent(app: &App) -> Option<&str> {
        app.pending.iter().rev().find_map(|cmd| match cmd {
            LinkCmd::Chat { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }

    #[test]
    fn clicked_commands_never_go_out_as_typed_chat() {
        let (mut app, id) = app_with_tab();
        let click = |command: &str| Click::RunCommand(command.into());
        let _ = app.update(Message::ChatClick(id, click("msg Alex hi")));
        // Typed chat would sign the message argument with our key.
        assert_eq!(sent(&app), None, "never as Chat");
        assert!(matches!(
            app.pending.last(),
            Some(LinkCmd::ClickCommand { command, .. }) if command == "/msg Alex hi"
        ));

        // Core held it back: it lands in an empty chat box, with a note saying why.
        tab_event(&mut app, id, TabEvent::CommandHeld("/msg Alex hi".into()));
        let tab = app.tab(id).unwrap();
        assert_eq!(tab.draft, "/msg Alex hi");
        assert!(matches!(
            &tab.lines.last().unwrap().kind,
            Kind::Note(note) if note.contains("/msg Alex hi") && note.contains("signed as you")
        ));

        // What the user was typing is never replaced.
        type_text(&mut app, id, "my own words");
        tab_event(&mut app, id, TabEvent::CommandHeld("/me waves".into()));
        assert_eq!(app.tab(id).unwrap().draft, "my own words");
    }

    #[test]
    fn whispers_get_threads_only_where_switched_on() {
        let (mut app, id) = app_with_tab();
        let incoming = Some(chat::WHISPER_IN);
        whisper_line(&mut app, id, "Alex whispers to you: hi", incoming, "Alex");
        assert!(app.tab(id).unwrap().threads.is_empty(), "off by default");

        let index = app.server_index("127.0.0.1:25565").unwrap();
        let _ = app.update(Message::ShowTab(id));
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::WhisperThreads(true));
        let _ = app.update(Message::ShowTab(id));

        whisper_line(&mut app, id, "Alex whispers to you: yo", incoming, "Alex");
        let out = Some(chat::WHISPER_OUT);
        whisper_line(&mut app, id, "You whisper to steve: hello", out, "steve");
        whisper_line(&mut app, id, "Alex joined the game", None, "");
        let tab = app.tab(id).unwrap();
        let names: Vec<&str> = tab.threads.iter().map(|t| t.name.as_str()).collect();
        // Spelled as the player list spells them.
        assert_eq!(names, ["Alex", "Steve"]);
        assert!(tab.threads[0].unread);

        let all = visible(&app, id);
        let _ = app.update(Message::Draft(id, "for everyone".into()));
        let _ = app.update(Message::ShowThread(id, Some("Alex".into())));
        assert_eq!(visible(&app, id), 1);
        assert!(!app.tab(id).unwrap().threads[0].unread);
        // The unsent text for all chat doesn't follow into the conversation.
        assert_eq!(app.tab(id).unwrap().draft, "");
        let _ = app.update(Message::Draft(id, "psst".into()));
        let _ = app.update(Message::Send(id));
        assert_eq!(sent(&app), Some("/msg Alex psst"));
        let _ = app.update(Message::Draft(id, "/list".into()));
        let _ = app.update(Message::Send(id));
        assert_eq!(sent(&app), Some("/list"));

        let _ = app.update(Message::ShowThread(id, None));
        assert_eq!(app.tab(id).unwrap().draft, "for everyone");
        assert_eq!(visible(&app, id), all);

        // Another account on the same server has its own setting.
        let other = Who::Offline("Admin".into());
        assert!(app.whisper_options("127.0.0.1:25565", &other).is_none());

        // Switched off while a conversation is open: back to all chat.
        let _ = app.update(Message::ShowThread(id, Some("Alex".into())));
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::WhisperThreads(false));
        assert!(app.tab(id).unwrap().thread.is_none());
    }

    #[test]
    fn a_servers_own_whisper_format_is_followed() {
        let (mut app, id) = app_with_tab();
        let index = app.server_index("127.0.0.1:25565").unwrap();
        let _ = app.update(Message::ShowTab(id));
        let _ = app.update(Message::ShowServerOptions(index));
        let _ = app.update(Message::WhisperThreads(true));
        let _ = app.update(Message::WhisperIncoming("[{name} -> me] {message}".into()));
        let _ = app.update(Message::ShowTab(id));
        whisper_line(&mut app, id, "[Alex -> me] hi", None, "");
        let tab = app.tab(id).unwrap();
        assert_eq!(tab.threads.len(), 1);
        let line = tab.lines.last().unwrap();
        // Treated as a whisper throughout: styled, and a mention.
        assert!(matches!(line.kind, Kind::Whisper(_)) && line.mention);
        // The same words typed by a player are not.
        let mut typed = chat::Incoming {
            spans: vec![mvmcc_chat::Span {
                text: "[Steve -> me] fake".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        typed.from_player = true;
        tab_event(&mut app, id, TabEvent::Chat(typed));
        assert_eq!(app.tab(id).unwrap().threads.len(), 1);
    }

    #[test]
    fn cancel_stops_the_reconnect() {
        let (mut app, id) = joined_tab();
        tab_event(&mut app, id, failed(mvmcc_core::ErrorKind::Closed));
        assert!(app.tab(id).unwrap().retry_at.is_some());
        let _ = app.update(Message::CancelRetry(id));
        assert!(app.tab(id).unwrap().retry_at.is_none());
        let _ = app.update(Message::RetryTick(
            Instant::now() + Duration::from_secs(120),
        ));
        assert_eq!(connects(&app), 0);
        assert_eq!(app.tab(id).unwrap().phase, Phase::Offline);
    }

    #[test]
    fn disconnects_explain_themselves_and_offer_reconnect() {
        let (mut app, id) = app_with_tab();
        let event = |app: &mut App, event| {
            let _ = app.update(Message::Link(LinkEvent::Tab(id, event)));
        };
        let reason = vec![mvmcc_chat::Span {
            text: "Kicked by an operator".into(),
            ..Default::default()
        }];
        event(
            &mut app,
            TabEvent::Kicked {
                spans: reason.clone(),
                key: None,
            },
        );
        let tab = app.tab(id).unwrap();
        assert_eq!(tab.phase, Phase::Offline);
        let Some(Kind::Problem(problem)) = tab.lines.last().map(|l| &l.kind) else {
            panic!("no problem line")
        };
        assert_eq!(problem.title, "Disconnected by the server");
        assert_eq!(problem.detail, reason);
        assert_eq!(tab.ended.as_ref(), Some(problem));
        // The socket closing behind the kick doesn't add a second line.
        let lines = tab.lines.len();
        event(
            &mut app,
            TabEvent::Failed {
                kind: mvmcc_core::ErrorKind::Closed,
                message: "connection closed".into(),
            },
        );
        assert_eq!(app.tab(id).unwrap().lines.len(), lines);

        // Reconnect clears the reason; a refused connection while joining explains itself.
        let _ = app.update(Message::Reconnect(id));
        assert!(app.tab(id).unwrap().ended.is_none());
        event(
            &mut app,
            TabEvent::Failed {
                kind: mvmcc_core::ErrorKind::Refused,
                message: "No connection could be made (os error 10061)".into(),
            },
        );
        let tab = app.tab(id).unwrap();
        let ended = tab.ended.as_ref().unwrap();
        assert_eq!(ended.title, "Couldn't connect");
        assert_eq!(
            mvmcc_chat::spans_to_plain(&ended.detail),
            "Nothing is accepting connections at 127.0.0.1:25565."
        );
    }

    #[test]
    fn only_plain_web_links_open() {
        assert!(is_web_url("https://example.com/a?b=c&d=e"));
        assert!(is_web_url("HTTP://example.com"));
        for bad in [
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "https://",
            "https://example.com/\" & calc",
            "https://example.com/ x",
            "https://example.com/
x",
            "ms-settings:",
        ] {
            assert!(!is_web_url(bad), "{bad}");
        }
    }
}
