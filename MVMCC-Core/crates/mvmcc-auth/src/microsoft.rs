//! Microsoft OAuth device-code sign-in and token refresh.

use std::time::Duration;

use serde_json::Value;

use crate::{parse_ok, string_field, u64_field, AuthError, AuthHttp, HttpRequest, REDACTED};

pub const SWITCH_CLIENT_ID: &str = "00000000441cc96b";
pub const SWITCH_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";

const DEVICE_URL: &str = "https://login.live.com/oauth20_connect.srf";
const TOKEN_URL: &str = "https://login.live.com/oauth20_token.srf";

#[derive(Clone)]
pub struct DeviceCode {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Clone)]
pub struct MicrosoftToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
}

// By hand, so a `{:?}` never puts a token in a log. The user code is shown to the user.
impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("device_code", &REDACTED)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

impl std::fmt::Debug for MicrosoftToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrosoftToken")
            .field("access_token", &REDACTED)
            .field("refresh_token", &REDACTED)
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

pub async fn request_device_code(http: &mut impl AuthHttp) -> Result<DeviceCode, AuthError> {
    let body = form(&[
        ("client_id", SWITCH_CLIENT_ID),
        ("scope", SWITCH_SCOPE),
        ("response_type", "device_code"),
    ]);
    let response = http
        .exchange(&HttpRequest {
            method: "POST",
            url: DEVICE_URL.into(),
            content_type: "application/x-www-form-urlencoded",
            body,
            bearer: None,
        })
        .await?;
    let json = parse_ok(&response)?;
    Ok(DeviceCode {
        user_code: string_field(&json, "user_code")?,
        device_code: string_field(&json, "device_code")?,
        verification_uri: string_field(&json, "verification_uri")?,
        expires_in: u64_field(&json, "expires_in")?,
        interval: u64_field(&json, "interval")?,
    })
}

pub async fn poll_device_code(
    http: &mut impl AuthHttp,
    device: &DeviceCode,
) -> Result<MicrosoftToken, AuthError> {
    poll(http, device, Duration::from_secs(1), Duration::from_secs(5)).await
}

/// `floor` is the shortest wait between polls; `step` is what `slow_down` adds (RFC 8628).
pub(crate) async fn poll(
    http: &mut impl AuthHttp,
    device: &DeviceCode,
    floor: Duration,
    step: Duration,
) -> Result<MicrosoftToken, AuthError> {
    let mut wait = Duration::from_secs(device.interval).max(floor);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(device.expires_in.max(1));
    let body = form(&[
        ("client_id", SWITCH_CLIENT_ID),
        ("device_code", &device.device_code),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ]);
    let url = format!("{TOKEN_URL}?client_id={SWITCH_CLIENT_ID}");
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(AuthError::Message("device code expired".into()));
        }
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        let response = http
            .exchange(&HttpRequest {
                method: "POST",
                url: url.clone(),
                content_type: "application/x-www-form-urlencoded",
                body: body.clone(),
                bearer: None,
            })
            .await?;
        let json = serde_json::from_str::<Value>(&response.body)
            .map_err(|err| AuthError::Message(err.to_string()))?;
        match json.get("error").and_then(Value::as_str) {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                wait += step;
                continue;
            }
            _ => {}
        }
        if let Some(error) = json.get("error").and_then(Value::as_str) {
            return Err(AuthError::Message(error.into()));
        }
        return Ok(MicrosoftToken {
            access_token: string_field(&json, "access_token")?,
            refresh_token: string_field(&json, "refresh_token")?,
            expires_in: u64_field(&json, "expires_in")?,
        });
    }
}

pub async fn refresh_microsoft(
    http: &mut impl AuthHttp,
    refresh_token: &str,
) -> Result<MicrosoftToken, AuthError> {
    let body = form(&[
        ("client_id", SWITCH_CLIENT_ID),
        ("scope", SWITCH_SCOPE),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ]);
    let response = http
        .exchange(&HttpRequest {
            method: "POST",
            url: TOKEN_URL.into(),
            content_type: "application/x-www-form-urlencoded",
            body,
            bearer: None,
        })
        .await?;
    let json = parse_ok(&response)?;
    Ok(MicrosoftToken {
        access_token: string_field(&json, "access_token")?,
        refresh_token: string_field(&json, "refresh_token")?,
        expires_in: u64_field(&json, "expires_in")?,
    })
}

fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{key}={}", form_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn form_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
