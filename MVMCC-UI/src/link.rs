//! The bridge between the window and Core. A background thread owns a tokio runtime
//! that runs every connection, sign-in, server ping and skin download; the window
//! talks to it with [`LinkCmd`] and hears back through [`LinkEvent`].

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use base64::Engine;
use iced::futures::channel::mpsc;
use mvmcc_auth::{
    LiveHttp, minecraft_login, poll_device_code, refresh_microsoft, request_device_code,
};
use mvmcc_core::{
    BossBar, ChatSource, ClientSettings, ErrorKind, Event, Handle, Sidebar, Span, connect_account,
    connect_offline, query_status,
};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::chat::Incoming;
use crate::problem;
use crate::store::{self, Account};

pub type TabId = u64;

/// What Core tells servers about us: the chat language as the locale, else English.
fn client_settings(language: Option<&str>) -> ClientSettings {
    ClientSettings {
        locale: language.unwrap_or("en_us").to_string(),
        ..ClientSettings::default()
    }
}

/// Refresh the Minecraft token if it is older than this (it lasts about a day).
const REFRESH_AFTER_SECS: u64 = 12 * 60 * 60;
const PING_TIMEOUT: Duration = Duration::from_secs(6);

/// Who a connection signs in as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Account(Account),
    /// Developer-only: an unauthenticated name for offline-mode test servers.
    Offline(String),
}

impl Who {
    pub fn name(&self) -> &str {
        match self {
            Who::Account(account) => &account.name,
            Who::Offline(name) => name,
        }
    }

    pub fn key(&self) -> String {
        match self {
            Who::Account(account) => account.id.clone(),
            Who::Offline(name) => format!("offline:{}", name.to_lowercase()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum LinkCmd {
    Connect {
        tab: TabId,
        address: String,
        who: Who,
    },
    Chat {
        tab: TabId,
        text: String,
    },
    /// A command from a chat line's click: never signed (Core holds back any that would be).
    ClickCommand {
        tab: TabId,
        command: String,
    },
    Respawn {
        tab: TabId,
    },
    /// Ask the server to complete `text` (a `/command`).
    Suggest {
        tab: TabId,
        id: i32,
        text: String,
    },
    Disconnect {
        tab: TabId,
    },
    SignIn,
    CancelSignIn,
    Ping {
        address: String,
    },
    Skin {
        id: String,
    },
    /// Use this locale for chat text from now on (`None` = built-in English).
    Language {
        code: Option<String>,
    },
    /// Get this Google Fonts family.
    Font {
        name: String,
    },
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub motd: String,
    pub version: String,
    pub online: i64,
    pub max: i64,
    pub ping_ms: i64,
    pub favicon: Option<Vec<u8>>,
    /// Why Core can't join this server (its protocol is unsupported), if so.
    pub incompatible: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ListedPlayer {
    pub id: String,
    pub name: String,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone)]
pub enum TabEvent {
    Status(String),
    Chat(Incoming),
    /// The action bar; empty clears it.
    Overlay(Vec<Span>),
    /// The boss bars showing; empty when none.
    BossBars(Vec<BossBar>),
    /// The scoreboard objective in the sidebar slot, if any.
    Sidebar(Option<Sidebar>),
    /// Listed tab-list players, sorted by name.
    Players(Vec<ListedPlayer>),
    /// We died; the death screen's text (may be empty).
    Died(Vec<Span>),
    Respawned,
    /// Health and food, each out of 20.
    Vitals {
        health: f32,
        food: i32,
    },
    /// The server disconnected us; its reason as sent, and the reason's translation key
    /// when it's a standard one (a shutdown is worth reconnecting after).
    Kicked {
        spans: Vec<Span>,
        key: Option<String>,
    },
    /// Connecting failed or the connection broke: what kind of problem, and Core's text.
    Failed {
        kind: ErrorKind,
        message: String,
    },
    /// The server's completions: `matches` replace `start..end` of the request text.
    Suggestions {
        id: i32,
        start: usize,
        end: usize,
        matches: Vec<String>,
    },
    /// A clicked command Core didn't send because it would have been signed as us.
    CommandHeld(String),
}

#[derive(Debug, Clone)]
pub enum LinkEvent {
    Tab(TabId, TabEvent),
    SignInPrompt {
        url: String,
        code: String,
    },
    SignedIn(Account),
    SignInFailed(String),
    Ping {
        address: String,
        result: Result<ServerInfo, String>,
    },
    Skin {
        id: String,
        png: Vec<u8>,
    },
    /// The outcome of the latest `LinkCmd::Language`.
    Language {
        code: Option<String>,
        result: Result<(), String>,
    },
    /// The outcome of a `LinkCmd::Font`.
    Font {
        name: String,
        result: Result<crate::font::Family, String>,
    },
}

/// How many tab events may be on their way to the window at once. A server that floods
/// chat then slows its own connection instead of growing memory.
const IN_FLIGHT: usize = 1024;

/// One permit per tab event not yet taken by the window; it adds one back after each.
pub type Credit = Arc<Semaphore>;

pub fn start() -> (
    UnboundedSender<LinkCmd>,
    mpsc::UnboundedReceiver<LinkEvent>,
    Credit,
) {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded();
    let credit: Credit = Arc::new(Semaphore::new(IN_FLIGHT));
    let driver_credit = credit.clone();
    thread::Builder::new()
        .name("mvmcc-core".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("core runtime");
            runtime.block_on(drive(cmd_rx, event_tx, driver_credit));
        })
        .expect("core thread");
    (cmd_tx, event_rx, credit)
}

/// Sends a tab event, waiting while `IN_FLIGHT` are already unread.
async fn send_tab(out: &Out, credit: &Credit, tab: TabId, event: TabEvent) {
    if let Ok(permit) = credit.acquire().await {
        permit.forget();
    }
    let _ = out.unbounded_send(LinkEvent::Tab(tab, event));
}

type Out = mpsc::UnboundedSender<LinkEvent>;

/// Messages from connection tasks back to the driver, on one channel so a session's
/// handle always arrives before its events.
enum Merged {
    Ready(TabId, u64, Handle),
    Event(TabId, u64, Option<Event>),
    Failed(TabId, u64, ErrorKind, String),
}

async fn drive(mut cmds: UnboundedReceiver<LinkCmd>, out: Out, credit: Credit) {
    let mut sessions: HashMap<TabId, (u64, Handle)> = HashMap::new();
    // The newest connection attempt per tab. Anything older is stale and dropped.
    let mut attempt: HashMap<TabId, u64> = HashMap::new();
    let mut next_attempt = 0u64;
    let (merged_tx, mut merged) = tokio::sync::mpsc::channel::<Merged>(IN_FLIGHT);
    let sign_in = Arc::new(AtomicU64::new(0));
    let language = Arc::new(AtomicU64::new(0));
    // The chat language doubles as the locale servers see, so plugins that translate
    // per player answer in it too.
    let mut settings = client_settings(None);
    let http = match crate::http::client(Duration::from_secs(10)) {
        Ok(client) => Some(client),
        Err(err) => {
            log::warn!("http client: {err}");
            None
        }
    };

    loop {
        tokio::select! {
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    LinkCmd::Connect { tab, address, who } => {
                        log::info!("tab {tab}: connecting to {address} as {}", who.name());
                        if let Some((_, old)) = sessions.remove(&tab) {
                            let _ = old.disconnect().await;
                        }
                        next_attempt += 1;
                        let this = next_attempt;
                        attempt.insert(tab, this);
                        // Connecting can be slow (token refresh, slow servers), so it runs
                        // in its own task and never blocks other tabs.
                        let merged_tx = merged_tx.clone();
                        let settings = settings.clone();
                        tokio::spawn(async move {
                            match open(&address, &who).await {
                                Ok((handle, mut events)) => {
                                    // Queued before login finishes, so the first
                                    // client_information already carries it.
                                    let _ = handle.set_client_settings(settings).await;
                                    if merged_tx.send(Merged::Ready(tab, this, handle)).await.is_err() {
                                        return;
                                    }
                                    while let Some(event) = events.recv().await {
                                        if merged_tx.send(Merged::Event(tab, this, Some(event))).await.is_err() {
                                            return;
                                        }
                                    }
                                    let _ = merged_tx.send(Merged::Event(tab, this, None)).await;
                                }
                                Err((kind, err)) => {
                                    let _ = merged_tx.send(Merged::Failed(tab, this, kind, err)).await;
                                }
                            }
                        });
                    }
                    LinkCmd::Chat { tab, text } => {
                        if let Some((_, handle)) = sessions.get(&tab) {
                            let _ = handle.send_chat(text).await;
                        }
                    }
                    LinkCmd::ClickCommand { tab, command } => {
                        if let Some((_, handle)) = sessions.get(&tab) {
                            let _ = handle.run_clicked_command(command).await;
                        }
                    }
                    LinkCmd::Suggest { tab, id, text } => {
                        if let Some((_, handle)) = sessions.get(&tab) {
                            let _ = handle.suggest(id, text).await;
                        }
                    }
                    LinkCmd::Respawn { tab } => {
                        if let Some((_, handle)) = sessions.get(&tab) {
                            let _ = handle.respawn().await;
                        }
                    }
                    LinkCmd::Disconnect { tab } => {
                        log::info!("tab {tab}: disconnecting");
                        attempt.remove(&tab);
                        if let Some((_, handle)) = sessions.remove(&tab) {
                            let _ = handle.disconnect().await;
                        }
                    }
                    LinkCmd::SignIn => {
                        let generation = sign_in.fetch_add(1, Ordering::Relaxed) + 1;
                        let out = out.clone();
                        let watch = sign_in.clone();
                        tokio::spawn(async move {
                            match microsoft_sign_in(&out, generation, &watch).await {
                                Ok(Some(account)) => {
                                    log::info!("signed in as {}", account.name);
                                    let _ = out.unbounded_send(LinkEvent::SignedIn(account));
                                }
                                Ok(None) => {}
                                Err(err) if watch.load(Ordering::Relaxed) == generation => {
                                    log::warn!("sign-in failed: {err}");
                                    let _ = out.unbounded_send(LinkEvent::SignInFailed(err));
                                }
                                Err(_) => {}
                            }
                        });
                    }
                    LinkCmd::CancelSignIn => {
                        sign_in.fetch_add(1, Ordering::Relaxed);
                    }
                    LinkCmd::Ping { address } => {
                        let out = out.clone();
                        tokio::spawn(async move {
                            let result = ping(&address).await;
                            match &result {
                                Ok(info) => log::debug!("ping {address}: {} ms", info.ping_ms),
                                Err(err) => log::debug!("ping {address}: {err}"),
                            }
                            let _ = out.unbounded_send(LinkEvent::Ping { address, result });
                        });
                    }
                    LinkCmd::Skin { id } => {
                        let out = out.clone();
                        let http = http.clone();
                        tokio::spawn(async move {
                            if let Some(png) = skin(http.as_ref(), &id).await {
                                let _ = out.unbounded_send(LinkEvent::Skin { id, png });
                            }
                        });
                    }
                    LinkCmd::Font { name } => {
                        let out = out.clone();
                        let http = http.clone();
                        tokio::spawn(async move {
                            let result = match &http {
                                Some(http) => {
                                    crate::font::load(http, crate::font::GOOGLE, &name).await
                                }
                                None => Err("No network client.".into()),
                            };
                            if let Err(err) = &result {
                                log::warn!("font {name:?}: {err}");
                            }
                            let _ = out.unbounded_send(LinkEvent::Font { name, result });
                        });
                    }
                    LinkCmd::Language { code } => {
                        settings = client_settings(code.as_deref());
                        for (_, handle) in sessions.values() {
                            let _ = handle.set_client_settings(settings.clone()).await;
                        }
                        let generation = language.fetch_add(1, Ordering::Relaxed) + 1;
                        let out = out.clone();
                        let http = http.clone();
                        let watch = language.clone();
                        tokio::spawn(async move {
                            let result = use_language(http.as_ref(), code.as_deref()).await;
                            // A later pick supersedes this one, even if this download
                            // finishes last.
                            if watch.load(Ordering::Relaxed) != generation {
                                return;
                            }
                            match &result {
                                Ok(table) => mvmcc_core::set_locale(table.clone()),
                                Err(err) => log::warn!("language {code:?}: {err}"),
                            }
                            let result = result.map(|_| ());
                            let _ = out.unbounded_send(LinkEvent::Language { code, result });
                        });
                    }
                }
            }
            Some(message) = merged.recv() => {
                match message {
                    Merged::Ready(tab, this, handle) => {
                        if attempt.get(&tab) == Some(&this) {
                            sessions.insert(tab, (this, handle));
                        } else {
                            // The tab was closed or reconnected while this was connecting.
                            let _ = handle.disconnect().await;
                        }
                    }
                    Merged::Failed(tab, this, kind, message) => {
                        if attempt.get(&tab) == Some(&this) {
                            attempt.remove(&tab);
                            log::warn!("tab {tab}: could not connect ({kind:?}): {message}");
                            let _ = out.unbounded_send(LinkEvent::Tab(
                                tab,
                                TabEvent::Failed { kind, message },
                            ));
                        }
                    }
                    Merged::Event(tab, this, event) => {
                        if sessions.get(&tab).map(|(a, _)| *a) != Some(this) {
                            continue;
                        }
                        let event = match event {
                            Some(Event::Status { text, .. }) => TabEvent::Status(text),
                            Some(Event::Chat {
                                spans,
                                source,
                                sender,
                                content,
                                chat_type,
                                target,
                                ..
                            }) => TabEvent::Chat(
                                Incoming {
                                    spans,
                                    from_player: source == ChatSource::Player,
                                    sender,
                                    content,
                                    chat_type,
                                    target,
                                }
                                .capped()
                                .linked(),
                            ),
                            Some(Event::Overlay { spans, .. }) => TabEvent::Overlay(spans),
                            Some(Event::BossBars { bars, .. }) => TabEvent::BossBars(bars),
                            Some(Event::Sidebar { sidebar, .. }) => TabEvent::Sidebar(sidebar),
                            Some(Event::Players { players, .. }) => TabEvent::Players(
                                players
                                    .into_iter()
                                    .map(|p| ListedPlayer {
                                        id: store::hex(&p.id),
                                        name: p.name,
                                        spans: p.spans,
                                    })
                                    .collect(),
                            ),
                            Some(Event::Died { message, .. }) => TabEvent::Died(message),
                            Some(Event::Respawned { .. }) => TabEvent::Respawned,
                            Some(Event::CommandHeld { command, .. }) => {
                                TabEvent::CommandHeld(command)
                            }
                            Some(Event::Suggestions {
                                id,
                                start,
                                end,
                                matches,
                                ..
                            }) => TabEvent::Suggestions {
                                id,
                                start,
                                end,
                                matches,
                            },
                            Some(Event::Vitals { health, food, .. }) => {
                                TabEvent::Vitals { health, food }
                            }
                            Some(Event::Kicked {
                                reason, spans, key, ..
                            }) => {
                                log::warn!("tab {tab}: kicked: {reason}");
                                sessions.remove(&tab);
                                TabEvent::Kicked { spans, key }
                            }
                            Some(Event::Error { kind, message, .. }) => {
                                log::warn!("tab {tab}: connection ended ({kind:?}): {message}");
                                sessions.remove(&tab);
                                TabEvent::Failed { kind, message }
                            }
                            None => {
                                log::warn!("tab {tab}: connection closed");
                                sessions.remove(&tab);
                                TabEvent::Failed {
                                    kind: ErrorKind::Closed,
                                    message: "connection closed".into(),
                                }
                            }
                        };
                        send_tab(&out, &credit, tab, event).await;
                    }
                }
            }
        }
    }
}

async fn open(
    address: &str,
    who: &Who,
) -> Result<(Handle, tokio::sync::mpsc::Receiver<Event>), (ErrorKind, String)> {
    let address = store::with_port(address);
    let core = |err: mvmcc_core::SessionError| (err.kind(), err.to_string());
    match who {
        Who::Offline(name) => connect_offline(&address, name).await.map_err(core),
        Who::Account(account) => {
            let saved = fresh_account(account)
                .await
                .map_err(|err| (ErrorKind::Auth, err))?;
            let session = mvmcc_auth::session_from_json(&saved).map_err(|err| {
                (
                    ErrorKind::Auth,
                    format!("could not read the saved sign-in ({err})"),
                )
            })?;
            connect_account(&address, session).await.map_err(core)
        }
    }
}

/// Refreshes the account's tokens if they are old, and returns its decrypted JSON.
async fn fresh_account(account: &Account) -> Result<Value, String> {
    let saved = store::read_account(&account.id).map_err(|err| {
        log::warn!(
            "could not read the saved sign-in for {}: {err}",
            account.name
        );
        format!(
            "{} is not signed in on this computer. Sign in again from the account menu",
            account.name
        )
    })?;
    let age = store::unix_now().saturating_sub(saved["refreshed_at"].as_u64().unwrap_or(0));
    if age < REFRESH_AFTER_SECS {
        return Ok(saved);
    }
    let refresh_token = saved["refresh_token"]
        .as_str()
        .ok_or("this sign-in has expired; sign in again")?;
    let mut http = LiveHttp::new().map_err(|err| err.to_string())?;
    let microsoft = refresh_microsoft(&mut http, refresh_token)
        .await
        .map_err(|err| format!("could not refresh the sign-in ({err}); sign in again"))?;
    let session = minecraft_login(&mut http, &microsoft.access_token)
        .await
        .map_err(|err| format!("could not refresh the sign-in ({err}); sign in again"))?;
    let refreshed = account_json(&session, &microsoft.refresh_token);
    store::save_account(&refreshed)?;
    Ok(refreshed)
}

fn account_json(session: &mvmcc_auth::MinecraftLogin, refresh_token: &str) -> Value {
    json!({
        "name": session.name,
        "id": session.profile_id,
        "access_token": session.access_token,
        "refresh_token": refresh_token,
        "public_key": session.public_key,
        "private_key": session.private_key,
        "public_key_signature": session.public_key_signature,
        "public_key_signature_v2": session.public_key_signature_v2,
        "expires_at": session.expires_at,
    })
}

async fn microsoft_sign_in(
    out: &Out,
    generation: u64,
    watch: &AtomicU64,
) -> Result<Option<Account>, String> {
    let current = || watch.load(Ordering::Relaxed) == generation;
    let mut http = LiveHttp::new().map_err(|err| err.to_string())?;
    let device = request_device_code(&mut http)
        .await
        .map_err(|err| err.to_string())?;
    if !current() {
        return Ok(None);
    }
    let url = format!("{}?otc={}", device.verification_uri, device.user_code);
    let _ = out.unbounded_send(LinkEvent::SignInPrompt {
        url,
        code: device.user_code.clone(),
    });
    let microsoft = poll_device_code(&mut http, &device)
        .await
        .map_err(|err| err.to_string())?;
    if !current() {
        return Ok(None);
    }
    let session = minecraft_login(&mut http, &microsoft.access_token)
        .await
        .map_err(|err| err.to_string())?;
    if !current() {
        return Ok(None);
    }
    store::save_account(&account_json(&session, &microsoft.refresh_token)).map(Some)
}

/// The table to install: `None` for built-in English, or the cached/downloaded locale.
async fn use_language(
    http: Option<&reqwest::Client>,
    code: Option<&str>,
) -> Result<Option<mvmcc_core::LangTable>, String> {
    let Some(code) = code else {
        return Ok(None);
    };
    let http = http.ok_or("no network client")?;
    crate::lang::load(http, code).await.map(Some)
}

async fn ping(address: &str) -> Result<ServerInfo, String> {
    let address = store::with_port(address);
    let status = tokio::time::timeout(PING_TIMEOUT, query_status(&address))
        .await
        .map_err(|_| problem::ping_failure(ErrorKind::TimedOut, ""))?
        .map_err(|err| problem::ping_failure(err.kind(), &err.to_string()))?;
    let mut info = parse_status(&status.json)?;
    info.ping_ms = i64::try_from(status.latency_ms).unwrap_or(i64::MAX);
    Ok(info)
}

pub fn parse_status(text: &str) -> Result<ServerInfo, String> {
    let value: Value = serde_json::from_str(text).map_err(|_| "bad status reply".to_string())?;
    let motd = match &value["description"] {
        Value::Null => String::new(),
        description => mvmcc_chat::plain_json(&description.to_string()).unwrap_or_default(),
    };
    let favicon = value["favicon"]
        .as_str()
        .and_then(|data| data.split_once("base64,").map(|(_, b64)| b64))
        .and_then(|b64| {
            base64::engine::general_purpose::STANDARD
                .decode(b64.replace(['\n', '\r'], ""))
                .ok()
        })
        .filter(|png| is_64_png(png));
    Ok(ServerInfo {
        motd: strip_legacy(&motd).trim().to_string(),
        version: value["version"]["name"].as_str().unwrap_or("").to_string(),
        online: value["players"]["online"].as_i64().unwrap_or(0),
        max: value["players"]["max"].as_i64().unwrap_or(0),
        ping_ms: 0,
        favicon,
        incompatible: mvmcc_core::server_version(text)
            .and_then(|version| mvmcc_core::check_version(&version).err()),
    })
}

/// Whether `bytes` start as a 64x64 PNG, the only favicon vanilla accepts. Anything else
/// is never handed to the image decoder.
fn is_64_png(bytes: &[u8]) -> bool {
    bytes.len() >= 24
        && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        && &bytes[12..16] == b"IHDR"
        && bytes[16..20] == 64u32.to_be_bytes()
        && bytes[20..24] == 64u32.to_be_bytes()
}

/// Removes `§x` formatting codes.
pub fn strip_legacy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

/// Head image services, tried in order. Crafatar first (as asked), then mirrors that
/// serve the same 64×64 face-with-hat render by UUID.
fn skin_urls(id: &str) -> [String; 3] {
    let dashed = dashed(id);
    [
        format!("https://crafatar.com/avatars/{dashed}?size=64&overlay"),
        format!("https://mc-heads.net/avatar/{id}/64"),
        format!("https://minotar.net/helm/{id}/64.png"),
    ]
}

const PNG_MAGIC: &[u8] = &[0x89, b'P', b'N', b'G'];
/// A 64×64 head render is a few KB, and Mojang caps the skin itself at 16 KB; double that
/// is room enough, and stops a head service from filling memory or the cache.
const MAX_SKIN_BYTES: usize = 32 * 1024;

async fn skin(http: Option<&reqwest::Client>, id: &str) -> Option<Vec<u8>> {
    if let Some(png) = store::cached_skin(id) {
        return Some(png);
    }
    let Some(http) = http else {
        log::warn!("skins: no HTTP client (TLS setup failed)");
        return None;
    };
    for url in skin_urls(id) {
        match fetch_png(http, &url).await {
            Ok(png) => {
                store::cache_skin(id, &png);
                return Some(png);
            }
            Err(err) => log::warn!("skins: {url}: {err}"),
        }
    }
    None
}

async fn fetch_png(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let response = http.get(url).send().await.map_err(|err| err.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let bytes = crate::http::read_capped(response, MAX_SKIN_BYTES)
        .await
        .map_err(|err| err.to_string())?;
    // Error pages sometimes come back as 200 with HTML; only accept real PNGs.
    if !bytes.starts_with(PNG_MAGIC) {
        return Err(format!("not a PNG ({} bytes)", bytes.len()));
    }
    Ok(bytes.to_vec())
}

fn dashed(id: &str) -> String {
    if id.len() != 32 {
        return id.to_string();
    }
    format!(
        "{}-{}-{}-{}-{}",
        &id[0..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chat_language_is_a_locale_core_accepts() {
        assert_eq!(client_settings(None).locale, "en_us");
        assert!(client_settings(None).check().is_ok());
        for (code, _) in mvmcc_core::languages() {
            let settings = client_settings(Some(code));
            assert_eq!(settings.locale, *code);
            assert!(settings.check().is_ok(), "{code}: {:?}", settings.check());
        }
    }

    #[test]
    fn parses_a_status_reply() {
        let info = parse_status(
            r#"{"version":{"name":"Paper 26.3","protocol":777},"players":{"online":3,"max":20},
                "description":{"text":"§aHello ","extra":[{"text":"world"}]},
                "favicon":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAEAAAABA"}"#,
        )
        .unwrap();
        assert_eq!(info.version, "Paper 26.3");
        assert_eq!(info.incompatible, None);
        assert_eq!((info.online, info.max), (3, 20));
        assert_eq!(info.motd, "Hello world");
        assert_eq!(info.favicon.as_deref(), Some(&png_header(64, 64)[..]));
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend(13u32.to_be_bytes());
        bytes.extend(b"IHDR");
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    #[test]
    fn only_a_64_by_64_png_is_kept_as_a_favicon() {
        use base64::Engine;
        let favicon = |bytes: &[u8]| {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            parse_status(&format!(r#"{{"favicon":"data:image/png;base64,{data}"}}"#))
                .unwrap()
                .favicon
        };
        assert!(favicon(&png_header(64, 64)).is_some());
        assert!(favicon(&png_header(65, 64)).is_none());
        assert!(favicon(&png_header(4096, 4096)).is_none());
        assert!(favicon(b"GIF89a\x40\x00\x40\x00 not a png at all").is_none());
        assert!(favicon(&png_header(64, 64)[..20]).is_none());
        assert!(favicon(b"").is_none());
    }

    #[test]
    fn newer_server_is_marked_incompatible() {
        let info =
            parse_status(r#"{"version":{"name":"Paper 99.1","protocol":9999},"description":""}"#)
                .unwrap();
        // Core's newest release, so supporting another one changes nothing here.
        let newest = mvmcc_core::language_version();
        assert_eq!(
            info.incompatible,
            Some(format!(
                "server is Paper 99.1, newest supported is {newest}"
            ))
        );
    }

    #[test]
    fn plain_string_description() {
        let info = parse_status(r#"{"description":"A Minecraft Server"}"#).unwrap();
        assert_eq!(info.motd, "A Minecraft Server");
    }

    #[test]
    fn skin_urls_try_crafatar_first() {
        let urls = skin_urls("a521fdba1d6c3812b36441fd7df928ca");
        assert_eq!(
            urls[0],
            "https://crafatar.com/avatars/a521fdba-1d6c-3812-b364-41fd7df928ca?size=64&overlay"
        );
        assert!(urls[1].starts_with("https://mc-heads.net/avatar/a521fdba"));
        assert!(urls[2].starts_with("https://minotar.net/helm/a521fdba"));
    }

    #[test]
    fn dashes_a_uuid() {
        assert_eq!(
            dashed("a521fdba1d6c3812b36441fd7df928ca"),
            "a521fdba-1d6c-3812-b364-41fd7df928ca"
        );
        assert_eq!(store::hex(&[0xab; 16]).len(), 32);
    }

    #[tokio::test]
    async fn a_flood_of_tab_events_waits_for_the_window() {
        let (out, mut events) = mpsc::unbounded();
        let credit: Credit = Arc::new(Semaphore::new(2));
        let send = |n: u64| send_tab(&out, &credit, n, TabEvent::Respawned);
        send(1).await;
        send(2).await;
        let third = tokio::time::timeout(Duration::from_millis(100), send(3)).await;
        assert!(third.is_err(), "the third must wait");
        credit.add_permits(1);
        send(3).await;
        let mut seen = 0;
        while events.try_recv().is_ok() {
            seen += 1;
        }
        assert_eq!(seen, 3);
    }
}
