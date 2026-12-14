//! Application state, messages, and update loop.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use iced::futures::{SinkExt, StreamExt};
use iced::widget::image;
use iced::{Element, Subscription, Task, stream};
use mvmcc_chat::{Click, spans_to_plain};
use mvmcc_core::{barred_kick, retryable_kick};
use tokio::sync::mpsc::UnboundedSender;

use crate::chat::{self, Kind, Phase, Tab};
use crate::chatlog;
use crate::font;
use crate::input::{self, Completion, History};
use crate::instance;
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

mod accounts;
mod options;
mod servers;
mod tabs;
#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one expected range reads clearer as [a..b]
mod tests;

use tabs::focus_chat_input;
#[cfg(test)]
use tabs::is_web_url;
pub use tabs::open_url;

/// Skins asked for per player-list update; big servers would otherwise flood Crafatar.
const MAX_SKIN_REQUESTS: usize = 150;
/// Lines a tab may send in `SPAM_WINDOW`; more wait their turn (servers kick for spam).
const SPAM_BURST: usize = 5;
const SPAM_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
/// One desktop notification per tab per this long; a burst of mentions shows the first.
const NOTIFY_GAP: std::time::Duration = std::time::Duration::from_secs(3);
/// How long a copied chat line stays marked.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(700);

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
    /// The seconds box.
    StayActiveEvery(String),
    StayActiveCommand(String),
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
    pub group: String,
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
    /// The chat line just copied, marked for a moment.
    pub copied: Option<(TabId, u64)>,
    pub players_open: bool,
    /// Splitter drag: the pane width and cursor x at the first move, once there is one.
    pub split_drag: Option<Option<(f32, f32)>>,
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
    /// The ignored players box on the same page.
    pub ignored_draft: String,
    /// The stay-active seconds boxes: the options page's and the server defaults'.
    pub stay_every_draft: String,
    pub default_stay_every_draft: String,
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
    /// Set at start when settings.json was unreadable; shown until dismissed.
    pub settings_note: Option<String>,
    /// A clicked link waiting for the user to confirm where it goes.
    pub link_confirm: Option<String>,
}

/// Keyboard shortcuts that work anywhere in the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Ctrl+Tab and Ctrl+Shift+Tab.
    NextTab,
    PreviousTab,
    /// Ctrl+1 to Ctrl+9: the tab at this index.
    Tab(usize),
    /// Ctrl+W.
    CloseTab,
    /// Ctrl+F.
    Find,
    Escape,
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
    /// The stay-active timer: tabs quiet for long enough run their command.
    StayActiveTick(std::time::Instant),
    /// The reconnect timer: tabs whose time has come reconnect.
    RetryTick(std::time::Instant),
    /// Hides an action bar the server stopped refreshing.
    OverlayTick(std::time::Instant),
    OutboxTick(std::time::Instant),
    TogglePlayers,
    SplitPress,
    SplitMove(f32),
    SplitEnd,
    // chat
    Draft(TabId, String),
    /// The chat log scrolled: distances from its top and bottom.
    LogScrolled(TabId, f32, f32),
    Send(TabId),
    Respawn(TabId),
    /// A clickable span in a chat line was clicked.
    ChatClick(TabId, Click),
    /// A chat line was right-clicked.
    CopyLine(TabId, u64),
    /// The mark on a copied line has been up long enough.
    CopyDone(TabId, u64),
    /// A name in the player list was right-clicked: ignore them, or stop.
    ToggleIgnore(TabId, String),
    ToggleMute(TabId),
    Shortcut(Shortcut),
    /// The find box of a tab.
    Find(TabId, String),
    CloseFind(TabId),
    /// Up, Down or Tab in the chat box of the open tab.
    ChatKey(ChatKey),
    // server list
    Select(usize),
    Join(usize),
    Refresh,
    AddServer,
    FormName(String),
    FormGroup(String),
    MoveServer(usize, bool),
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
    DismissSettingsNote,
    /// Open the link shown in the confirmation bar, or drop it.
    ConfirmLink(bool),
    CheckUpdates(bool),
    Default(DefaultChange),
    FontDraft(String),
    /// Use the font named in the box (empty: the default).
    ApplyFont,
    OpenFontSite,
    /// The picked family's files are loaded.
    FontReady(font::ChatFont),
    Compact(bool),
    Clock12h(bool),
    ExportSettings,
    StartWithWindows(bool),
    TrayIcon(bool),
    Tray(crate::tray::Action),
    CloseRequested,
    Reopen(bool),
    RaiseWindow,
    ImportServers,
    ImportSettings,
    LogKeep(u16),
    LogChat(bool),
    UiScale(u16),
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
    /// The ignored players box.
    Ignored(String),
    Notify(bool),
    /// Stay active, for the server whose options page is open.
    StayActive(bool),
    /// Its seconds box and command box.
    StayActiveEvery(String),
    StayActiveCommand(String),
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
    /// Tells the chat logger which servers are off.
    pub(super) fn apply_log_settings(&self) {
        crate::chatlog::set_off(
            self.settings
                .servers
                .iter()
                .filter(|s| s.no_log)
                .map(|s| s.address.as_str()),
        );
    }

    pub fn boot() -> (Self, Task<Message>) {
        let (settings, settings_note) = store::load_settings();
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
            copied: None,
            players_open: true,
            split_drag: None,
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
            ignored_draft: String::new(),
            stay_every_draft: String::new(),
            default_stay_every_draft: String::new(),
            picker: None,
            settings_tab: SettingsTab::General,
            default_keywords_draft: String::new(),
            options_who: None,
            options_from: None,
            focused: true,
            last_notification: None,
            update: None,
            update_error: None,
            settings_note,
            link_confirm: None,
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
        app.reopen_tabs();
        app.apply_log_settings();
        if !cfg!(test) && app.settings.tray_icon {
            let _ = crate::tray::set(true);
        }
        if !cfg!(test) {
            crate::chatlog::prune(&crate::logging::dir(), app.settings.log_keep_days);
        }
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
            Subscription::run(instance::requests),
            Subscription::run(crate::tray::actions).map(Message::Tray),
            iced::window::close_requests().map(|_| Message::CloseRequested),
            iced::event::listen_with(chat_key),
            iced::event::listen_with(shortcut_key),
            iced::event::listen_with(window_focus),
            if self.split_drag.is_some() {
                iced::event::listen_with(split_drag)
            } else {
                Subscription::none()
            },
            iced::event::listen_raw(first_frame),
            if self.tabs.iter().any(|tab| self.stay_command(tab).is_some()) {
                iced::time::every(Duration::from_secs(1)).map(Message::StayActiveTick)
            } else {
                Subscription::none()
            },
            if self.tabs.iter().any(|tab| tab.overlay.is_some()) {
                iced::time::every(Duration::from_secs(1)).map(Message::OverlayTick)
            } else {
                Subscription::none()
            },
            if self.tabs.iter().any(|tab| !tab.outbox.is_empty()) {
                iced::time::every(Duration::from_secs(1)).map(Message::OutboxTick)
            } else {
                Subscription::none()
            },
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

    fn send(&mut self, cmd: LinkCmd) {
        match &self.link {
            Some(link) => {
                let _ = link.send(cmd);
            }
            None => self.pending.push(cmd),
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

            Message::ShowServers => {
                self.view = View::Servers;
                self.refresh_all();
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
            message @ (Message::SignIn
            | Message::AddAccount
            | Message::CancelSignIn
            | Message::OpenSignInPage
            | Message::CopyCode
            | Message::OfflineName(..)
            | Message::ContinueOffline
            | Message::UseOffline
            | Message::ToggleMenu
            | Message::CloseMenu
            | Message::UseAccount(..)
            | Message::SignOut(..)) => {
                return self.update_accounts(message);
            }
            message @ (Message::JoinAddress(..)
            | Message::JoinNow
            | Message::JoinLater
            | Message::Select(..)
            | Message::Join(..)
            | Message::Refresh
            | Message::AddServer
            | Message::EditServer(..)
            | Message::FormName(..)
            | Message::FormGroup(..)
            | Message::MoveServer(..)
            | Message::FormAddress(..)
            | Message::FormSave
            | Message::FormCancel
            | Message::Remove(..)) => {
                return self.update_servers(message);
            }
            message @ (Message::ShowTab(..)
            | Message::CloseTab(..)
            | Message::Reconnect(..)
            | Message::CancelRetry(..)
            | Message::RetryTick(..)
            | Message::OverlayTick(..)
            | Message::OutboxTick(..)
            | Message::StayActiveTick(..)
            | Message::TogglePlayers
            | Message::SplitPress
            | Message::SplitMove(..)
            | Message::SplitEnd
            | Message::LogScrolled(..)
            | Message::Draft(..)
            | Message::ChatKey(..)
            | Message::Send(..)
            | Message::ChatClick(..)
            | Message::Respawn(..)
            | Message::ShowThread(..)
            | Message::CopyLine(..)
            | Message::CopyDone(..)
            | Message::ToggleIgnore(..)
            | Message::ToggleMute(..)
            | Message::Shortcut(..)
            | Message::Find(..)
            | Message::CloseFind(..)
            | Message::WindowFocused(..)
            | Message::NotificationClicked(..)) => {
                return self.update_tabs(message);
            }
            message @ (Message::ShowSettings
            | Message::ShowSettingsTab(..)
            | Message::Notifications(..)
            | Message::Default(..)
            | Message::FontDraft(..)
            | Message::ApplyFont
            | Message::OpenFontSite
            | Message::FontReady(..)
            | Message::UpdateFound(..)
            | Message::ApplyUpdate
            | Message::DismissUpdate
            | Message::DismissSettingsNote
            | Message::ConfirmLink(..)
            | Message::CheckUpdates(..)
            | Message::Compact(..)
            | Message::Clock12h(..)
            | Message::ExportSettings
            | Message::StartWithWindows(..)
            | Message::TrayIcon(..)
            | Message::Tray(..)
            | Message::CloseRequested
            | Message::Reopen(..)
            | Message::RaiseWindow
            | Message::ImportServers
            | Message::ImportSettings
            | Message::LogKeep(..)
            | Message::LogChat(..)
            | Message::UiScale(..)
            | Message::ToggleThemes
            | Message::CloseThemes
            | Message::PickTheme(..)
            | Message::OpenThemeFolder
            | Message::TabColour(..)
            | Message::TogglePicker
            | Message::Picker(..)
            | Message::ToggleLanguages
            | Message::CloseLanguages
            | Message::PickLanguage(..)
            | Message::RetryLanguage
            | Message::ShowServerOptions(..)
            | Message::HighlightName(..)
            | Message::Keywords(..)
            | Message::Ignored(..)
            | Message::WhisperThreads(..)
            | Message::WhisperIncoming(..)
            | Message::WhisperOutgoing(..)
            | Message::AutoReconnect(..)
            | Message::StayActive(..)
            | Message::StayActiveEvery(..)
            | Message::StayActiveCommand(..)
            | Message::Notify(..)) => {
                return self.update_options(message);
            }
        }
        Task::none()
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
}

/// The chat box, so a suggested command can focus it.
pub const CHAT_INPUT: &str = "chat-input";
/// The find box above the chat log.
pub const FIND_INPUT: &str = "find-input";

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

fn shortcut_key(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    use iced::keyboard::{self, Key, key::Named};
    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        physical_key,
        modifiers,
        ..
    }) = event
    else {
        return None;
    };
    if key == Key::Named(Named::Escape) {
        return Some(Message::Shortcut(Shortcut::Escape));
    }
    // AltGr reads as Ctrl+Alt on Windows: that is typing, not a shortcut.
    if !modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    let shortcut = if key == Key::Named(Named::Tab) {
        if modifiers.shift() {
            Shortcut::PreviousTab
        } else {
            Shortcut::NextTab
        }
    } else {
        match key.to_latin(physical_key)? {
            'f' => Shortcut::Find,
            'w' => Shortcut::CloseTab,
            digit @ '1'..='9' => Shortcut::Tab(digit as usize - '1' as usize),
            _ => return None,
        }
    };
    Some(Message::Shortcut(shortcut))
}

fn split_drag(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::SplitMove(position.x))
        }
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::SplitEnd)
        }
        _ => None,
    }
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

fn core_events() -> impl iced::futures::Stream<Item = Message> {
    stream::channel(256, async |mut output| {
        let (cmds, mut events, credit) = link::start();
        let _ = output.send(Message::Ready(cmds)).await;
        while let Some(event) = events.next().await {
            let tab_event = matches!(event, LinkEvent::Tab(..));
            if output.send(Message::Link(event)).await.is_err() {
                break;
            }
            if tab_event {
                credit.add_permits(1);
            }
        }
    })
}
