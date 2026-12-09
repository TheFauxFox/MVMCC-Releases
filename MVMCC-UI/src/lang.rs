//! Language files the user picks in Settings.
//!
//! English is built into Core. Any other locale is downloaded from Mojang the first
//! time it is picked, checked against the asset index's SHA-1, and cached in
//! `<data>/lang/<version>/<code>.json`. Nothing is downloaded unless a language is
//! picked.

use std::fs;
use std::path::PathBuf;

use mvmcc_core::LangTable;
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::store;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const OBJECTS: &str = "https://resources.download.minecraft.net";

/// One entry in the language picker. `code: None` is the built-in English.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub code: Option<&'static str>,
    pub name: &'static str,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

pub const ENGLISH: Choice = Choice {
    code: None,
    name: "English (built in)",
};

/// English first, then every locale Core knows about, by code.
pub fn choices() -> Vec<Choice> {
    std::iter::once(ENGLISH)
        .chain(mvmcc_core::languages().iter().map(|(code, name)| Choice {
            code: Some(code),
            name,
        }))
        .collect()
}

/// The picker entry for a saved code; unknown codes fall back to English.
pub fn choice(code: Option<&str>) -> Choice {
    code.and_then(|code| {
        mvmcc_core::languages()
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(code, name)| Choice {
                code: Some(code),
                name,
            })
    })
    .unwrap_or(ENGLISH)
}

fn cache_path(version: &str, code: &str) -> PathBuf {
    store::data_dir()
        .join("lang")
        .join(version)
        .join(format!("{code}.json"))
}

/// The locale's table, from the cache or downloaded into it.
pub async fn load(http: &reqwest::Client, code: &str) -> Result<LangTable, String> {
    if !mvmcc_core::languages().iter().any(|(c, _)| *c == code) {
        return Err(format!("unknown language {code}"));
    }
    let version = mvmcc_core::language_version();
    let path = cache_path(version, code);
    if let Ok(text) = fs::read_to_string(&path) {
        match mvmcc_core::parse_lang(&text) {
            Ok(table) => return Ok(table),
            Err(err) => log::warn!(
                "cached {} is unreadable, downloading again: {err}",
                path.display()
            ),
        }
    }
    let text = download(http, version, code).await?;
    let table = mvmcc_core::parse_lang(&text)?;
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(err) = fs::write(&path, &text) {
        log::warn!("could not cache {}: {err}", path.display());
    }
    log::info!("downloaded language {code} for {version}");
    Ok(table)
}

async fn download(http: &reqwest::Client, version: &str, code: &str) -> Result<String, String> {
    let manifest = get_json(http, MANIFEST).await?;
    let meta_url = manifest["versions"]
        .as_array()
        .and_then(|versions| versions.iter().find(|v| v["id"] == version))
        .and_then(|v| v["url"].as_str())
        .ok_or_else(|| format!("Mojang does not list version {version}"))?;
    let meta = get_json(http, meta_url).await?;
    let index_url = meta["assetIndex"]["url"]
        .as_str()
        .ok_or("version has no asset index")?;
    let index = get_json(http, index_url).await?;
    let hash = index["objects"][format!("minecraft/lang/{code}.json")]["hash"]
        .as_str()
        .ok_or_else(|| format!("{version} has no {code} language file"))?;
    let bytes = get(
        http,
        &format!("{OBJECTS}/{}/{hash}", &hash[..2.min(hash.len())]),
    )
    .await?;
    let actual = hex(&Sha1::digest(&bytes));
    if actual != hash {
        return Err(format!("language file failed its checksum ({actual})"));
    }
    String::from_utf8(bytes).map_err(|_| "language file is not UTF-8".to_string())
}

async fn get_json(http: &reqwest::Client, url: &str) -> Result<Value, String> {
    let bytes = get(http, url).await?;
    serde_json::from_slice(&bytes).map_err(|err| format!("{url}: {err}"))
}

async fn get(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| format!("could not reach Mojang ({err})"))?;
    if !response.status().is_success() {
        return Err(format!("{url}: HTTP {}", response.status()));
    }
    response
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|err| format!("download interrupted ({err})"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_comes_first_then_baked_in_locales() {
        let list = choices();
        assert_eq!(list[0], ENGLISH);
        assert!(list.len() > 100);
        assert!(list.iter().any(|c| c.code == Some("de_de")));
    }

    #[test]
    fn saved_codes_map_back_to_choices() {
        assert_eq!(choice(Some("de_de")).code, Some("de_de"));
        assert_eq!(choice(Some("xx_nope")), ENGLISH);
        assert_eq!(choice(None), ENGLISH);
    }

    #[test]
    fn sha1_hex_matches_known_digest() {
        assert_eq!(
            hex(&Sha1::digest(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }
}
