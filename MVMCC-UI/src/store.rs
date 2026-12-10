//! Files MVMCC keeps between runs: signed-in accounts, saved servers, skin cache.
//!
//! Everything lives in one data folder:
//! - Windows: `%APPDATA%\MVMCC`
//! - elsewhere: `$XDG_DATA_HOME/mvmcc` or `~/.local/share/mvmcc`
//!
//! `MVMCC_HOME` overrides it (tests, screenshots, portable installs).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use serde::{Deserialize, Serialize};

use crate::vault;
use crate::whisper;

/// Where the user's own theme files go.
pub fn themes_dir() -> PathBuf {
    data_dir().join("themes")
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MVMCC_HOME") {
        return PathBuf::from(dir);
    }
    if cfg!(windows)
        && let Some(appdata) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(appdata).join("MVMCC");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("mvmcc");
    }
    let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(".local/share/mvmcc")
}

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn accounts_dir() -> PathBuf {
    data_dir().join("accounts")
}

fn skins_dir() -> PathBuf {
    data_dir().join("skins")
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- accounts

/// A signed-in account, as the UI sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// UUID as 32 lowercase hex digits (no dashes).
    pub id: String,
    pub name: String,
}

pub fn account_path(id: &str) -> PathBuf {
    accounts_dir().join(format!("{id}.json"))
}

/// Saves an account: the JSON `mvmcc_auth::session_from_json` reads, plus
/// `refresh_token` and `refreshed_at` for token refresh. The file is sealed; see
/// [`seal_account`].
pub fn save_account(account: &serde_json::Value) -> Result<Account, String> {
    let (id, name) = account_identity(account)?;
    let mut value = account.clone();
    value["refreshed_at"] = unix_now().into();
    let key = vault::key().map_err(|err| format!("could not store the sign-in securely: {err}"))?;
    write_json(&account_path(&id), &seal_account(&key, &value)?)?;
    Ok(Account { id, name })
}

/// The account's full JSON, decrypted.
pub fn read_account(id: &str) -> Result<serde_json::Value, String> {
    let text = fs::read_to_string(account_path(id)).map_err(|err| err.to_string())?;
    let file: serde_json::Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    unseal_account(&vault::key()?, &file)
}

fn account_identity(account: &serde_json::Value) -> Result<(String, String), String> {
    let id = account["id"]
        .as_str()
        .ok_or("account has no id")?
        .replace('-', "")
        .to_lowercase();
    let name = account["name"]
        .as_str()
        .ok_or("account has no name")?
        .to_string();
    Ok((id, name))
}

/// The on-disk form: `id` and `name` stay readable so the account list never needs
/// the key; everything else (tokens, private key) is in `sealed`, bound to the id.
fn seal_account(
    key: &vault::Key,
    account: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let (id, name) = account_identity(account)?;
    let plaintext = serde_json::to_vec(account).map_err(|err| err.to_string())?;
    let sealed = vault::seal(key, &plaintext, id.as_bytes());
    Ok(serde_json::json!({
        "id": id,
        "name": name,
        "sealed": BASE64.encode(sealed),
    }))
}

fn unseal_account(key: &vault::Key, file: &serde_json::Value) -> Result<serde_json::Value, String> {
    let (id, _) = account_identity(file)?;
    let sealed = file["sealed"]
        .as_str()
        .and_then(|text| BASE64.decode(text).ok())
        .ok_or("the saved sign-in is damaged")?;
    let plaintext = vault::open(key, &sealed, id.as_bytes())?;
    serde_json::from_slice(&plaintext).map_err(|err| err.to_string())
}

pub fn remove_account(id: &str) {
    let _ = fs::remove_file(account_path(id));
}

/// All signed-in accounts, sorted by name.
pub fn accounts() -> Vec<Account> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(accounts_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if value.get("sealed").is_none() {
                continue;
            }
            if let (Some(id), Some(name)) = (value["id"].as_str(), value["name"].as_str()) {
                out.push(Account {
                    id: id.replace('-', "").to_lowercase(),
                    name: name.to_string(),
                });
            }
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedServer {
    pub name: String,
    pub address: String,
    /// What counts as a mention on this server.
    #[serde(default)]
    pub alerts: Alerts,
    /// Players whose chat and whispers are not shown.
    #[serde(default)]
    pub ignored: Vec<String>,
    /// Anti-AFK: keep the session looking active so the server's idle kick doesn't fire.
    #[serde(default)]
    pub stay_active: bool,
    /// Seconds of quiet before it acts; 0 is the default (see `stay_active_secs`).
    #[serde(default)]
    pub stay_active_secs: u32,
    /// The command it runs. Servers saved before there was one get the default.
    #[serde(default = "stay_active_command")]
    pub stay_active_command: String,
    /// Rejoin by itself after the connection ends. On unless switched off.
    #[serde(default = "on")]
    pub auto_reconnect: bool,
    /// Whisper threads, per account (`Who::key`): an admin and a player account on one
    /// server may see private messages worded differently.
    #[serde(default)]
    pub whispers: BTreeMap<String, Whispers>,
    /// Colour marking a tab, per account (`theme::TAB_COLOURS` names).
    #[serde(default)]
    pub tab_colours: BTreeMap<String, String>,
    /// Desktop notifications per account. An account not listed gets `notify_default`.
    #[serde(default)]
    pub notify: BTreeMap<String, bool>,
    /// What the server defaults said about these when the server was added.
    #[serde(default)]
    pub notify_default: bool,
    #[serde(default)]
    pub whisper_default: Whispers,
}

impl SavedServer {
    /// Whether this account gets desktop notifications from this server.
    pub fn notifies(&self, account: &str) -> bool {
        self.notify
            .get(account)
            .copied()
            .unwrap_or(self.notify_default)
    }

    /// Whether this player's chat and whispers are hidden.
    pub fn ignores(&self, name: &str) -> bool {
        self.ignored.iter().any(|i| i.eq_ignore_ascii_case(name))
    }

    /// The command to run and how often, when that is switched on. Text that isn't a
    /// command is never sent: it would be chat.
    pub fn stay_active_run(&self) -> Option<(&str, Duration)> {
        let command = self.stay_active_command.trim();
        (self.stay_active && command.len() > 1 && command.starts_with('/'))
            .then(|| (command, stay_active_every(self.stay_active_secs)))
    }

    /// This account's private-message options here.
    pub fn whispers_for(&self, account: &str) -> &Whispers {
        self.whispers.get(account).unwrap_or(&self.whisper_default)
    }
}

/// Stay active's interval: how long a server's setting may be, and its default. A server
/// whose idle limit is shorter than the default needs a shorter setting.
pub const STAY_ACTIVE_SECS: std::ops::RangeInclusive<u32> = 5..=3600;
pub const STAY_ACTIVE_DEFAULT_SECS: u32 = 300;
/// A command every server has, that any player may run and that changes nothing.
pub const STAY_ACTIVE_DEFAULT_COMMAND: &str = "/list";

fn stay_active_command() -> String {
    STAY_ACTIVE_DEFAULT_COMMAND.into()
}

/// A saved number of seconds as the interval used.
pub fn stay_active_secs(saved: u32) -> u32 {
    match saved {
        0 => STAY_ACTIVE_DEFAULT_SECS,
        secs => secs.clamp(*STAY_ACTIVE_SECS.start(), *STAY_ACTIVE_SECS.end()),
    }
}

fn stay_active_every(saved: u32) -> Duration {
    Duration::from_secs(stay_active_secs(saved).into())
}

/// The options a newly added server starts with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ServerDefaults {
    pub alerts: Alerts,
    /// Desktop notifications. Off: they are opt-in.
    pub notify: bool,
    pub stay_active: bool,
    pub stay_active_secs: u32,
    pub stay_active_command: String,
    pub auto_reconnect: bool,
    pub whispers: Whispers,
}

impl Default for ServerDefaults {
    fn default() -> Self {
        Self {
            alerts: Alerts::default(),
            notify: false,
            stay_active: false,
            stay_active_secs: 0,
            stay_active_command: stay_active_command(),
            auto_reconnect: true,
            whispers: Whispers::default(),
        }
    }
}

impl ServerDefaults {
    pub fn server(&self, name: &str, address: &str) -> SavedServer {
        SavedServer {
            name: name.to_string(),
            address: address.to_string(),
            alerts: self.alerts.clone(),
            stay_active: self.stay_active,
            stay_active_secs: self.stay_active_secs,
            stay_active_command: self.stay_active_command.clone(),
            auto_reconnect: self.auto_reconnect,
            notify_default: self.notify,
            whisper_default: self.whispers.clone(),
            ..SavedServer::default()
        }
    }
}

/// One account's private-message options on a server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Whispers {
    /// Give each conversation its own view in the tab.
    pub threads: bool,
    /// How an incoming and an outgoing private message read (see `crate::whisper`).
    pub incoming: String,
    pub outgoing: String,
}

impl Default for Whispers {
    fn default() -> Self {
        Self {
            threads: false,
            incoming: whisper::VANILLA_INCOMING.into(),
            outgoing: whisper::VANILLA_OUTGOING.into(),
        }
    }
}

fn on() -> bool {
    true
}

/// What counts as a mention.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Alerts {
    /// Lines that say the name of the account the tab joined with are mentions.
    pub highlight_name: bool,
    /// More words or phrases that count as mentions (whole words, any case).
    pub keywords: Vec<String>,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            highlight_name: true,
            keywords: Vec::new(),
        }
    }
}

/// Keywords as typed in the options box: comma-separated, trimmed, no empties or repeats.
pub fn parse_keywords(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        if !out.iter().any(|w| w.eq_ignore_ascii_case(word)) {
            out.push(word.to_string());
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    /// Account to use for new connections (UUID hex).
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub servers: Vec<SavedServer>,
    /// The first-run "join a server?" step has been shown.
    #[serde(default)]
    pub onboarded: bool,
    /// Chat language (`de_de`, ...). `None` is the built-in English.
    #[serde(default)]
    pub language: Option<String>,
    /// `crate::theme::Choice::id`; `None` is Dark.
    #[serde(default)]
    pub theme: Option<String>,
    /// Silences every desktop notification, whatever the servers say.
    #[serde(default)]
    pub mute_notifications: bool,
    /// Google Fonts family for chat text; `None` is the default font.
    #[serde(default)]
    pub font: Option<String>,
    /// Tighter spacing, to fit more on screen.
    #[serde(default)]
    pub compact: bool,
    /// Don't look for new versions at start.
    #[serde(default)]
    pub no_updates: bool,
    #[serde(default)]
    pub server_defaults: ServerDefaults,
}

pub fn load_settings() -> Settings {
    fs::read_to_string(settings_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) {
    if let Ok(value) = serde_json::to_value(settings) {
        let _ = write_json(&settings_path(), &value);
    }
}

// ---------------------------------------------------------------- skins

const SKIN_TTL: Duration = Duration::from_secs(24 * 60 * 60);

fn skin_path(id: &str) -> PathBuf {
    skins_dir().join(format!("{id}.png"))
}

/// A cached head that is less than a day old.
pub fn cached_skin(id: &str) -> Option<Vec<u8>> {
    let path = skin_path(id);
    let fresh = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < SKIN_TTL);
    if !fresh {
        return None;
    }
    // Older builds could cache an error page; only trust real PNGs.
    fs::read(path)
        .ok()
        .filter(|bytes| bytes.starts_with(&[0x89, b'P', b'N', b'G']))
}

pub fn cache_skin(id: &str, bytes: &[u8]) {
    let path = skin_path(id);
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(path, bytes);
}

// ---------------------------------------------------------------- helpers

fn write_json(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|err| err.to_string())?;
    // Write then rename, so a crash never leaves a half-written account file.
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{text}\n")).map_err(|err| err.to_string())?;
    fs::rename(&tmp, path).map_err(|err| err.to_string())
}

/// Normalised `host:port` used to tell whether two addresses are the same server.
pub fn server_key(address: &str) -> String {
    let address = address.trim().to_lowercase();
    if address
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
    {
        address
    } else {
        format!("{address}:25565")
    }
}

/// `host:port` with the default port added, as Core expects.
pub fn with_port(address: &str) -> String {
    let address = address.trim();
    if address
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
    {
        address.to_string()
    } else {
        format!("{address}:25565")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_key_adds_default_port_and_lowercases() {
        assert_eq!(server_key("Play.Example.net"), "play.example.net:25565");
        assert_eq!(
            server_key("play.example.net:25570"),
            "play.example.net:25570"
        );
        assert_eq!(with_port(" 127.0.0.1 "), "127.0.0.1:25565");
    }

    fn sample_account() -> serde_json::Value {
        serde_json::json!({
            "name": "Mvmcc",
            "id": "a521fdba-1d6c-3812-b364-41fd7df928ca",
            "access_token": "access-secret",
            "refresh_token": "refresh-secret",
            "private_key": "-----BEGIN PRIVATE KEY-----key-secret",
            "public_key_signature_v2": "AQID",
            "expires_at": "2030-01-01T00:00:00Z",
            "refreshed_at": 5,
        })
    }

    #[test]
    fn sealed_account_round_trips_and_hides_secrets() {
        let key = vault::Key::generate();
        let account = sample_account();
        let file = seal_account(&key, &account).unwrap();
        let text = serde_json::to_string(&file).unwrap();
        for secret in ["access-secret", "refresh-secret", "key-secret"] {
            assert!(!text.contains(secret), "{secret} leaked into {text}");
        }
        assert_eq!(file["id"], "a521fdba1d6c3812b36441fd7df928ca");
        assert_eq!(file["name"], "Mvmcc");
        assert_eq!(unseal_account(&key, &file).unwrap(), account);
        // What link.rs hands to Core must still parse.
        assert!(mvmcc_auth::session_from_json(&unseal_account(&key, &file).unwrap()).is_ok());
    }

    #[test]
    fn sealed_account_is_bound_to_its_id_and_key() {
        let key = vault::Key::generate();
        let mut file = seal_account(&key, &sample_account()).unwrap();
        assert!(unseal_account(&vault::Key::generate(), &file).is_err());
        file["id"] = "00000000000000000000000000000000".into();
        assert!(unseal_account(&key, &file).is_err());
    }

    #[test]
    fn settings_round_trip() {
        let settings = Settings {
            theme: Some("file:mine".into()),
            mute_notifications: true,
            font: Some("Fira Code".into()),
            compact: true,
            no_updates: true,
            server_defaults: ServerDefaults {
                notify: true,
                ..ServerDefaults::default()
            },
            active: Some("abc".into()),
            servers: vec![SavedServer {
                name: "Local".into(),
                address: "127.0.0.1".into(),
                alerts: Alerts {
                    highlight_name: false,
                    keywords: vec!["faux".into()],
                },
                ignored: vec!["Griefer".into()],
                stay_active: true,
                stay_active_secs: 45,
                stay_active_command: "/ping".into(),
                auto_reconnect: false,
                whispers: BTreeMap::from([(
                    "offline:me".into(),
                    Whispers {
                        threads: true,
                        ..Whispers::default()
                    },
                )]),
                tab_colours: BTreeMap::from([("offline:me".into(), "red".into())]),
                notify: BTreeMap::from([("offline:me".into(), true)]),
                notify_default: true,
                whisper_default: Whispers::default(),
            }],
            onboarded: true,
            language: Some("de_de".into()),
        };
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.language.as_deref(), Some("de_de"));
        assert_eq!(back.servers, settings.servers);
        assert_eq!(back.server_defaults, settings.server_defaults);
        assert!(back.mute_notifications && back.compact && back.no_updates);
        assert_eq!(back.font.as_deref(), Some("Fira Code"));
        assert!(back.onboarded);
        let empty: Settings = serde_json::from_str("{}").unwrap();
        assert!(empty.servers.is_empty());
    }

    #[test]
    fn servers_saved_before_alerts_get_the_defaults() {
        let old: Settings =
            serde_json::from_str(r#"{"servers":[{"name":"A","address":"a.net"}]}"#).unwrap();
        assert_eq!(old.servers[0].alerts, Alerts::default());
        assert!(old.servers[0].alerts.highlight_name);
        // Notifications are opt-in, also for servers saved when they were on by default.
        let older = r#"{"servers":[{"name":"A","address":"a.net","alerts":{"notify":true}}]}"#;
        let older: Settings = serde_json::from_str(older).unwrap();
        assert!(!older.servers[0].notifies("anyone"));
        assert!(!old.mute_notifications && !old.server_defaults.notify);
        assert!(old.server_defaults.auto_reconnect);
    }

    #[test]
    fn keywords_are_split_on_commas() {
        assert_eq!(
            parse_keywords(" faux, Fox ,, fox,  build team "),
            ["faux", "Fox", "build team"]
        );
        assert!(parse_keywords(" , ").is_empty());
    }

    #[test]
    fn a_server_saved_without_a_stay_active_command_gets_the_default() {
        let old = r#"{"name":"A","address":"a","stay_active":true}"#;
        let server: SavedServer = serde_json::from_str(old).unwrap();
        let run = server
            .stay_active_run()
            .map(|(command, every)| (command, every.as_secs()));
        assert_eq!(run, Some(("/list", 300)));
    }
}
