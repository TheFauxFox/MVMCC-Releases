//! Updates from GitHub Releases.
//!
//! At start (unless switched off in Settings) the newest release of the releases repo is
//! looked up. If it is newer than this build, its exe is downloaded in the background,
//! checked against the SHA-256 published beside it, and kept in `<data>/update/`.
//! Nothing is installed until the user presses "Restart to update": the running exe is
//! renamed aside (Windows allows that), the new one takes its name and is started. The
//! old file is deleted at the next start, retrying until the old process has exited.
//!
//! The checksum guards against a damaged or cut-off download. It comes from the same
//! release as the exe, so it is not a signature. The signature is: an ed25519 signature
//! of the exe made on the owner's machine (`scripts/sign.mjs`), checked against
//! `PUBLIC_KEY` before a download is kept and again before it is installed.

use std::fs;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store::{self, hex};

/// Where releases are published. In debug builds `MVMCC_UPDATE_API` replaces it, for
/// tests; a release build always asks GitHub, so no environment variable can point it at
/// another server.
const API: &str = "https://api.github.com/repos/TheFauxFox/MVMCC-Releases";
const EXE: &str = "mvmcc-ui-windows-x64.exe";
/// Far above any build; stops a wrong URL from filling the disk.
const MAX_BYTES: usize = 200 * 1024 * 1024;

/// The release signing key's public half, from `node scripts/sign.mjs keygen`.
const PUBLIC_KEY: [u8; 32] = [
    12, 232, 169, 169, 182, 22, 215, 89, 94, 221, 5, 32, 221, 70, 89, 211, 57, 153, 131, 166, 14,
    48, 143, 50, 248, 58, 230, 53, 146, 60, 238, 67,
];

/// This build's version, as `Cargo.toml` says.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A downloaded, verified build waiting for a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub version: String,
    pub path: PathBuf,
}

/// Looks for a newer release and downloads it. `Ok(None)` when this build is current.
pub async fn fetch() -> Result<Option<Ready>, String> {
    let http =
        crate::http::client(std::time::Duration::from_secs(120)).map_err(|err| err.to_string())?;
    let api = if cfg!(debug_assertions) {
        std::env::var("MVMCC_UPDATE_API").unwrap_or_else(|_| API.to_string())
    } else {
        API.to_string()
    };
    fetch_from(&http, &api, CURRENT, &dir(), &PUBLIC_KEY).await
}

fn dir() -> PathBuf {
    store::data_dir().join("update")
}

async fn fetch_from(
    http: &reqwest::Client,
    api: &str,
    current: &str,
    into: &Path,
    key: &[u8; 32],
) -> Result<Option<Ready>, String> {
    let release: Value =
        serde_json::from_slice(&get(http, &format!("{api}/releases/latest")).await?)
            .map_err(|err| format!("release list: {err}"))?;
    let tag = release["tag_name"].as_str().ok_or("release has no tag")?;
    let version = tag.trim_start_matches('v');
    if !newer(version, current) {
        return Ok(None);
    }
    let asset = |name: &str| {
        release["assets"]
            .as_array()
            .and_then(|assets| assets.iter().find(|a| a["name"] == name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(str::to_string)
            .ok_or_else(|| format!("release {tag} has no {name}"))
    };
    let sum = String::from_utf8(get(http, &asset(&format!("{EXE}.sha256"))?).await?)
        .map_err(|_| "checksum file is not text".to_string())?;
    let wanted = checksum(&sum).ok_or("checksum file has no SHA-256")?;
    let signature = String::from_utf8(get(http, &asset(&format!("{EXE}.sig"))?).await?)
        .map_err(|_| "signature file is not text".to_string())?;
    let path = into.join(format!("mvmcc-ui-{version}.exe"));
    // Left by an earlier run that was closed before restarting.
    if fs::read(&path).is_ok_and(|bytes| {
        hex(&Sha256::digest(&bytes)) == wanted && verify(key, &bytes, &signature).is_ok()
    }) {
        return Ok(Some(Ready {
            version: version.into(),
            path,
        }));
    }
    let bytes = get(http, &asset(EXE)?).await?;
    let actual = hex(&Sha256::digest(&bytes));
    if actual != wanted {
        return Err(format!("{EXE} failed its checksum ({actual})"));
    }
    verify(key, &bytes, &signature).map_err(|err| format!("{EXE}: {err}"))?;
    fs::create_dir_all(into).map_err(|err| format!("{}: {err}", into.display()))?;
    fs::write(&path, &bytes).map_err(|err| format!("{}: {err}", path.display()))?;
    fs::write(sig_path(&path), signature.trim())
        .map_err(|err| format!("{}: {err}", path.display()))?;
    log::info!("update {version} downloaded to {}", path.display());
    Ok(Some(Ready {
        version: version.into(),
        path,
    }))
}

/// Swaps the running exe for `ready`'s and starts it. The caller then exits.
pub fn apply(ready: &Ready) -> Result<(), String> {
    verify_file(&PUBLIC_KEY, &ready.path)?;
    let current = std::env::current_exe().map_err(|err| err.to_string())?;
    install(&current, &ready.path)?;
    std::process::Command::new(&current)
        .arg(crate::instance::RESTARTED)
        .spawn()
        .map_err(|err| format!("could not start the new version: {err}"))?;
    Ok(())
}

fn sig_path(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".sig");
    PathBuf::from(name)
}

/// Checks the file against the signature saved beside it.
fn verify_file(key: &[u8; 32], exe: &Path) -> Result<(), String> {
    let bytes = fs::read(exe).map_err(|err| format!("{}: {err}", exe.display()))?;
    let signature = fs::read_to_string(sig_path(exe))
        .map_err(|err| format!("{}: {err}", sig_path(exe).display()))?;
    verify(key, &bytes, &signature)
}

/// Checks `signature` (128 hex digits) over `bytes` against the release key.
fn verify(key: &[u8; 32], bytes: &[u8], signature: &str) -> Result<(), String> {
    let text = signature.trim();
    if text.len() != 128 || !text.is_ascii() {
        return Err("signature is not 64 bytes of hex".into());
    }
    let mut raw = [0u8; 64];
    for (i, byte) in raw.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
            .map_err(|_| "signature is not hex".to_string())?;
    }
    let key = VerifyingKey::from_bytes(key).map_err(|_| "no valid release key built in")?;
    key.verify_strict(bytes, &Signature::from_bytes(&raw))
        .map_err(|_| "failed its signature check".to_string())
}

/// The running exe moves aside and `new` is copied into its place; any failure puts it back.
fn install(current: &Path, new: &Path) -> Result<(), String> {
    let old = aside(current);
    let _ = fs::remove_file(&old);
    fs::rename(current, &old)
        .map_err(|err| format!("could not move the running exe aside: {err}"))?;
    if let Err(err) = fs::copy(new, current) {
        let _ = fs::remove_file(current);
        let _ = fs::rename(&old, current);
        return Err(format!("could not put the new version in place: {err}"));
    }
    let _ = fs::remove_file(new);
    Ok(())
}

fn aside(current: &Path) -> PathBuf {
    let mut name = current.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

/// Deletes what the last update left behind. Called at start.
///
/// The new version starts while the old one is still shutting down, and Windows won't delete
/// an exe that is running, so the first try usually fails. A short-lived thread keeps trying
/// until the old process has let go; nothing runs when there is no leftover.
pub fn clean_up() {
    let Ok(current) = std::env::current_exe() else {
        return;
    };
    let old = aside(&current);
    if !old.exists() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("update-clean-up".into())
        .spawn(move || remove_when_free(&old, 60, std::time::Duration::from_millis(250)));
}

/// Deletes `path`, trying again every `delay` up to `tries` times while it is in use.
fn remove_when_free(path: &Path, tries: u32, delay: std::time::Duration) -> bool {
    for attempt in 0..tries {
        match fs::remove_file(path) {
            Ok(()) => return true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) if attempt + 1 < tries => std::thread::sleep(delay),
            Err(_) => {}
        }
    }
    false
}

/// Whether `candidate` is a higher `major.minor.patch` than `current`. Anything that isn't
/// plain numbers (a pre-release tag) never counts as newer.
fn newer(candidate: &str, current: &str) -> bool {
    let parts = |v: &str| -> Option<Vec<u64>> { v.split('.').map(|p| p.parse().ok()).collect() };
    match (parts(candidate), parts(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The hex digest from `sha256sum`'s `<hex>  <name>` or a bare digest.
fn checksum(text: &str) -> Option<String> {
    let word = text.split_whitespace().next()?.to_ascii_lowercase();
    (word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit())).then_some(word)
}

async fn get(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|err| format!("could not reach the release server ({err})"))?;
    if !response.status().is_success() {
        return Err(format!("{url}: HTTP {}", response.status()));
    }
    crate::http::read_capped(response, MAX_BYTES)
        .await
        .map_err(|err| format!("{url}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
        assert!(!newer("0.2.0-beta", "0.1.0"));
        assert!(!newer("", "0.1.0"));
    }

    #[test]
    fn checksum_files_are_read_either_way() {
        let digest = "a".repeat(64);
        assert_eq!(
            checksum(&format!("{digest}  {EXE}\n")),
            Some(digest.clone())
        );
        assert_eq!(checksum(&digest.to_uppercase()), Some(digest));
        assert_eq!(checksum("not a hash"), None);
        assert_eq!(checksum(""), None);
    }

    #[test]
    fn leftover_is_removed_even_when_it_is_in_use_for_a_moment() {
        let dir = tempdir("cleanup");
        let old = dir.join("app.exe.old");
        fs::write(&old, "old").unwrap();
        // On Windows an open handle without delete sharing blocks the delete, as a running exe does.
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            let file = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&old)
                .unwrap();
            assert!(
                fs::remove_file(&old).is_err(),
                "the lock must block the delete"
            );
            file
        };
        #[cfg(windows)]
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        assert!(remove_when_free(
            &old,
            40,
            std::time::Duration::from_millis(50)
        ));
        assert!(!old.exists());
        assert!(
            remove_when_free(&old, 1, std::time::Duration::ZERO),
            "nothing left counts as done"
        );
    }

    #[test]
    fn install_swaps_files_and_undoes_a_failure() {
        let dir = tempdir("install");
        let current = dir.join("app.exe");
        let new = dir.join("new.exe");
        fs::write(&current, "old").unwrap();
        fs::write(&new, "new").unwrap();
        install(&current, &new).unwrap();
        assert_eq!(fs::read_to_string(&current).unwrap(), "new");
        assert_eq!(fs::read_to_string(aside(&current)).unwrap(), "old");
        assert!(!new.exists());
        // The new file is missing: the exe must come back as it was.
        let current = dir.join("other.exe");
        fs::write(&current, "keep").unwrap();
        assert!(install(&current, &dir.join("missing.exe")).is_err());
        assert_eq!(fs::read_to_string(&current).unwrap(), "keep");
    }

    /// A release server on localhost: `build` is given its address and returns the files by
    /// path; anything else is a 404.
    async fn serve(build: impl FnOnce(&str) -> HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files = build(&base);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let files = files.clone();
                tokio::spawn(async move {
                    let mut buffer = vec![0; 4096];
                    let n = stream.read(&mut buffer).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                    let (status, body) = match files.get(&path) {
                        Some(body) => ("200 OK", body.clone()),
                        None => ("404 Not Found", Vec::new()),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}
Content-Length: {}
Connection: close

",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                });
            }
        });
        base
    }

    const SEED: [u8; 32] = [7; 32];

    fn key() -> [u8; 32] {
        SigningKey::from_bytes(&SEED).verifying_key().to_bytes()
    }

    fn sign(seed: &[u8; 32], exe: &[u8]) -> String {
        hex(&SigningKey::from_bytes(seed).sign(exe).to_bytes())
    }

    fn release(base: &str, tag: &str, exe: &[u8], digest: &str) -> HashMap<String, Vec<u8>> {
        release_signed(base, tag, exe, digest, &sign(&SEED, exe))
    }

    fn release_signed(
        base: &str,
        tag: &str,
        exe: &[u8],
        digest: &str,
        signature: &str,
    ) -> HashMap<String, Vec<u8>> {
        let json = serde_json::json!({
            "tag_name": tag,
            "assets": [
                { "name": EXE, "browser_download_url": format!("{base}/exe") },
                { "name": format!("{EXE}.sha256"), "browser_download_url": format!("{base}/sum") },
                { "name": format!("{EXE}.sig"), "browser_download_url": format!("{base}/sig") },
            ],
        });
        HashMap::from([
            (
                "/releases/latest".to_string(),
                json.to_string().into_bytes(),
            ),
            ("/exe".to_string(), exe.to_vec()),
            ("/sig".to_string(), signature.as_bytes().to_vec()),
            (
                "/sum".to_string(),
                format!("{digest}  {EXE}\n").into_bytes(),
            ),
        ])
    }

    fn tempdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mvmcc-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_newer_release_is_downloaded_and_checked() {
        let exe = b"pretend this is an exe".to_vec();
        let digest = hex(&Sha256::digest(&exe));
        let url = serve(|base| release(base, "v0.9.0", &exe, &digest)).await;
        let into = tempdir("good");
        let http = reqwest::Client::new();

        let ready = fetch_from(&http, &url, "0.1.0", &into, &key())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready.version, "0.9.0");
        assert_eq!(fs::read(&ready.path).unwrap(), exe);
        // Asked again with the file already there, it is reused.
        let again = fetch_from(&http, &url, "0.1.0", &into, &key())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(again, ready);
        // Already current, or ahead: nothing to do.
        assert_eq!(
            fetch_from(&http, &url, "0.9.0", &into, &key())
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            fetch_from(&http, &url, "1.0.0", &into, &key())
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn a_download_that_fails_its_checksum_is_not_kept() {
        let into = tempdir("bad");
        let url = serve(|base| release(base, "v0.9.0", b"tampered", &"0".repeat(64))).await;
        let err = fetch_from(&reqwest::Client::new(), &url, "0.1.0", &into, &key())
            .await
            .unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert!(fs::read_dir(&into).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn a_release_signed_by_anyone_else_is_refused() {
        let exe = b"pretend this is an exe".to_vec();
        let digest = hex(&Sha256::digest(&exe));
        let forged = sign(&[9; 32], &exe);
        let unsigned = "0".repeat(128);
        let http = reqwest::Client::new();
        for (name, signature) in [("forged", forged), ("unsigned", unsigned)] {
            let into = tempdir(name);
            let url = serve(|base| release_signed(base, "v0.9.0", &exe, &digest, &signature)).await;
            let err = fetch_from(&http, &url, "0.1.0", &into, &key())
                .await
                .unwrap_err();
            assert!(err.contains("signature"), "{err}");
            assert!(fs::read_dir(&into).unwrap().next().is_none());
        }
        // The key that ships until the owner makes one accepts nothing.
        let url = serve(|base| release(base, "v0.9.0", &exe, &digest)).await;
        assert!(
            fetch_from(&http, &url, "0.1.0", &tempdir("zero"), &PUBLIC_KEY)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_download_changed_after_checking_is_not_installed() {
        let exe = b"pretend this is an exe".to_vec();
        let digest = hex(&Sha256::digest(&exe));
        let url = serve(|base| release(base, "v0.9.0", &exe, &digest)).await;
        let into = tempdir("swap");
        let ready = fetch_from(&reqwest::Client::new(), &url, "0.1.0", &into, &key())
            .await
            .unwrap()
            .unwrap();
        assert!(verify_file(&key(), &ready.path).is_ok());
        fs::write(&ready.path, b"something else").unwrap();
        assert!(verify_file(&key(), &ready.path).is_err());
    }

    #[tokio::test]
    async fn a_missing_release_is_an_error_not_a_panic() {
        let url = serve(|_| HashMap::new()).await;
        let err = fetch_from(
            &reqwest::Client::new(),
            &url,
            "0.1.0",
            &tempdir("none"),
            &key(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("404"), "{err}");
    }
}
