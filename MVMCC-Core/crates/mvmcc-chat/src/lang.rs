//! Text for translation keys.
//!
//! English is baked in per protocol from `protocol-data/<protocol>/en_us.json`, which
//! datagen extracts from the server jar. A frontend can add one more locale with
//! [`set_locale`]; keys it lacks fall back to English.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

/// A language file: translation key → format string.
pub type LangTable = HashMap<String, String>;

static LOCALE: RwLock<Option<Arc<LangTable>>> = RwLock::new(None);

/// Uses `table` in front of English for every component formatted from now on.
/// `None` goes back to English only.
pub fn set_locale(table: Option<LangTable>) {
    let mut locale = LOCALE.write().unwrap_or_else(|poison| poison.into_inner());
    *locale = table.map(Arc::new);
}

/// Parses a Minecraft language file (`{ "key": "text", ... }`).
pub fn parse_lang(json: &str) -> Result<LangTable, String> {
    serde_json::from_str(json).map_err(|err| format!("bad language file: {err}"))
}

thread_local! {
    static VERSION_ENGLISH: Cell<Option<&'static LangTable>> = const { Cell::new(None) };
}

/// Formats the components parsed inside `parse` with another version's English, for
/// servers older than the built-in one: their keys can take different arguments. The
/// picked locale (made for the newest version) is used only where it takes as many.
pub fn with_english<R>(english: &'static LangTable, parse: impl FnOnce() -> R) -> R {
    struct Restore(Option<&'static LangTable>);
    impl Drop for Restore {
        fn drop(&mut self) {
            VERSION_ENGLISH.set(self.0);
        }
    }
    let _restore = Restore(VERSION_ENGLISH.replace(Some(english)));
    parse()
}

/// How many arguments a format string takes.
fn arguments(pattern: &str) -> usize {
    let (mut next, mut highest) = (0, 0);
    let mut rest = pattern;
    while let Some(at) = rest.find('%') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('%') {
            rest = after;
            continue;
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 && rest[digits..].starts_with("$s") {
            highest = highest.max(rest[..digits].parse().unwrap_or(0));
        } else if rest.starts_with('s') {
            next += 1;
        }
    }
    next.max(highest)
}

pub(crate) fn lookup(key: &str) -> Option<String> {
    let locale = LOCALE
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    let picked = locale.as_deref().and_then(|table| table.get(key));
    if let Some(older) = VERSION_ENGLISH.get().and_then(|table| table.get(key)) {
        return Some(
            picked
                .filter(|text| arguments(text) == arguments(older))
                .unwrap_or(older)
                .clone(),
        );
    }
    if let Some(text) = picked {
        return Some(text.clone());
    }
    english().get(key).cloned()
}

/// English for the newest supported protocol. Older ones pass their own to
/// [`with_english`].
fn english() -> &'static LangTable {
    static ENGLISH: OnceLock<LangTable> = OnceLock::new();
    ENGLISH.get_or_init(|| {
        mvmcc_data::PROTOCOLS
            .iter()
            .copied()
            .max()
            .and_then(mvmcc_data::protocol)
            .and_then(|p| parse_lang(p.en_us).ok())
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_comes_from_protocol_data() {
        assert_eq!(
            lookup("multiplayer.disconnect.outdated_client").as_deref(),
            Some("Incompatible client! Please use %s")
        );
        assert!(english().len() > 8000);
        assert_eq!(lookup("not.a.real.key"), None);
    }

    #[test]
    fn locale_wins_and_missing_keys_fall_back_to_english() {
        // Only this test sets a locale, and it uses a key no other test reads.
        let mut table = LangTable::new();
        table.insert("mvmcc.test.only".into(), "Nur ein Test".into());
        set_locale(Some(table));
        assert_eq!(lookup("mvmcc.test.only").as_deref(), Some("Nur ein Test"));
        assert_eq!(
            lookup("multiplayer.disconnect.outdated_client").as_deref(),
            Some("Incompatible client! Please use %s")
        );
        set_locale(None);
        assert_eq!(lookup("mvmcc.test.only"), None);
    }

    #[test]
    fn an_older_versions_english_comes_first_inside_its_scope() {
        static OLD: OnceLock<LangTable> = OnceLock::new();
        let old =
            OLD.get_or_init(|| LangTable::from([("chat.type.text".into(), "old %s: %s".into())]));
        assert_eq!(
            with_english(old, || lookup("chat.type.text")).as_deref(),
            Some("old %s: %s")
        );
        // Keys it lacks still resolve, and nothing leaks out of the scope.
        assert!(with_english(old, || lookup("multiplayer.disconnect.outdated_client")).is_some());
        assert_eq!(lookup("chat.type.text").as_deref(), Some("<%s> %s"));
    }

    #[test]
    fn arguments_are_counted_in_either_style() {
        assert_eq!(arguments("<%s> %s"), 2);
        assert_eq!(arguments("%2$s then %1$s"), 2);
        assert_eq!(arguments("100%% sure, %s"), 1);
        assert_eq!(arguments("none"), 0);
    }

    #[test]
    fn parse_lang_reads_a_language_file() {
        let table = parse_lang(r#"{"language.name":"Deutsch"}"#).unwrap();
        assert_eq!(table["language.name"], "Deutsch");
        assert!(parse_lang("[]").is_err());
    }
}
