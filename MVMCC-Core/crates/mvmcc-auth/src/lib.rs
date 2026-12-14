mod microsoft;
mod minecraft;
mod session;

use serde_json::Value;

pub use microsoft::{
    poll_device_code, refresh_microsoft, request_device_code, DeviceCode, MicrosoftToken,
    SWITCH_CLIENT_ID, SWITCH_SCOPE,
};
pub use minecraft::{join_server, minecraft_login, MinecraftLogin};
pub use session::{load_session, session_from_json, SavedSession};

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
}

/// Shown by `Debug` in place of a token, key or body that may hold one.
pub(crate) const REDACTED: &str = "<redacted>";

/// The longest piece of a service's error body kept in an error message.
const MAX_ERROR_BODY: usize = 300;

#[derive(Clone)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub content_type: &'static str,
    pub body: String,
    pub bearer: Option<String>,
}

#[derive(Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

// By hand: bodies carry tokens (refresh tokens in forms, access tokens in replies), and a
// `{:?}` must never put one in a log.
impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("content_type", &self.content_type)
            .field(
                "body",
                &format_args!("{REDACTED} ({} bytes)", self.body.len()),
            )
            .field("bearer", &self.bearer.as_ref().map(|_| REDACTED))
            .finish()
    }
}

impl std::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field(
                "body",
                &format_args!("{REDACTED} ({} bytes)", self.body.len()),
            )
            .finish()
    }
}

/// A service's error body fit for a message: one line, at most `MAX_ERROR_BODY` bytes.
pub(crate) fn excerpt(body: &str) -> String {
    let line: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = line.trim();
    if line.len() <= MAX_ERROR_BODY {
        return line.to_string();
    }
    let mut cut = MAX_ERROR_BODY;
    while !line.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...", &line[..cut])
}

pub trait AuthHttp {
    fn exchange(
        &mut self,
        request: &HttpRequest,
    ) -> impl std::future::Future<Output = Result<HttpResponse, AuthError>> + Send;
}

/// A request that stalls fails instead of hanging a sign-in or a join forever.
pub(crate) fn client() -> Result<reqwest::Client, AuthError> {
    reqwest::Client::builder()
        .user_agent("MVMCC")
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|err| AuthError::Message(err.to_string()))
}

pub struct LiveHttp {
    client: reqwest::Client,
}

impl LiveHttp {
    pub fn new() -> Result<Self, AuthError> {
        Ok(Self { client: client()? })
    }
}

impl AuthHttp for LiveHttp {
    async fn exchange(&mut self, request: &HttpRequest) -> Result<HttpResponse, AuthError> {
        let mut call = self
            .client
            .request(
                reqwest::Method::from_bytes(request.method.as_bytes()).unwrap(),
                &request.url,
            )
            .header("Accept", "application/json");
        if let Some(token) = &request.bearer {
            call = call.header("Authorization", format!("Bearer {token}"));
        }
        if !request.body.is_empty() || request.method == "POST" {
            call = call
                .header("Content-Type", request.content_type)
                .body(request.body.clone());
        }
        let response = call.send().await?;
        let status = response.status().as_u16();
        let body = response.text().await?;
        Ok(HttpResponse { status, body })
    }
}

pub(crate) fn parse_ok(response: &HttpResponse) -> Result<Value, AuthError> {
    if !(200..300).contains(&response.status) {
        return Err(AuthError::Message(format!(
            "HTTP {} {}",
            response.status,
            excerpt(&response.body)
        )));
    }
    serde_json::from_str(&response.body).map_err(|err| AuthError::Message(err.to_string()))
}

pub(crate) fn string_field(json: &Value, key: &str) -> Result<String, AuthError> {
    json.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| AuthError::Message(format!("missing {key}")))
}

pub(crate) fn u64_field(json: &Value, key: &str) -> Result<u64, AuthError> {
    json.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| AuthError::Message(format!("missing {key}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn error_bodies_are_cut_to_one_short_line() {
        assert_eq!(
            super::excerpt(" {\"error\":\"x\"}\r\n"),
            "{\"error\":\"x\"}"
        );
        let long = super::excerpt(&"é".repeat(1000));
        assert!(long.len() <= super::MAX_ERROR_BODY + 3 && long.ends_with("..."));
        let response = super::HttpResponse {
            status: 500,
            body: "x".repeat(100_000),
        };
        let err = super::parse_ok(&response).unwrap_err().to_string();
        assert!(err.len() < 400, "{}", err.len());
    }

    #[test]
    fn debug_output_never_shows_secrets() {
        let request = super::HttpRequest {
            method: "POST",
            url: "https://login.live.com/oauth20_token.srf".into(),
            content_type: "application/x-www-form-urlencoded",
            body: "refresh_token=secret-refresh".into(),
            bearer: Some("secret-bearer".into()),
        };
        let response = super::HttpResponse {
            status: 200,
            body: "{\"access_token\":\"secret-access\"}".into(),
        };
        let token = super::MicrosoftToken {
            access_token: "secret-access".into(),
            refresh_token: "secret-refresh".into(),
            expires_in: 3600,
        };
        let code = super::DeviceCode {
            user_code: "ABC123".into(),
            device_code: "secret-device".into(),
            verification_uri: "https://www.microsoft.com/link".into(),
            expires_in: 900,
            interval: 5,
        };
        let session = super::SavedSession {
            name: "Mvmcc".into(),
            id: [1; 16],
            access_token: "secret-access".into(),
            private_key_pem: "secret-key".into(),
            certificate: vec![1, 2, 3],
            certificate_v1: Vec::new(),
            expires_ms: 0,
        };
        let shown = format!("{request:?} {response:?} {token:?} {code:?} {session:?}");
        assert!(!shown.contains("secret"), "{shown}");
        // What is safe to show still is.
        assert!(
            shown.contains("oauth20_token") && shown.contains("ABC123") && shown.contains("Mvmcc")
        );
    }

    use super::*;

    struct Script {
        responses: Vec<HttpResponse>,
        seen: Vec<HttpRequest>,
    }

    impl AuthHttp for Script {
        async fn exchange(&mut self, request: &HttpRequest) -> Result<HttpResponse, AuthError> {
            self.seen.push(request.clone());
            self.responses
                .pop()
                .ok_or_else(|| AuthError::Message("no scripted response left".into()))
        }
    }

    #[tokio::test]
    async fn slow_down_adds_to_the_wait_and_polling_goes_on() {
        let reply = |body: &str| HttpResponse {
            status: 400,
            body: body.into(),
        };
        let mut script = Script {
            responses: vec![
                HttpResponse {
                    status: 200,
                    body: r#"{"access_token":"a","refresh_token":"r","expires_in":1}"#.into(),
                },
                reply(r#"{"error":"slow_down"}"#),
                reply(r#"{"error":"authorization_pending"}"#),
            ],
            seen: Vec::new(),
        };
        let device = DeviceCode {
            user_code: String::new(),
            device_code: "d".into(),
            verification_uri: String::new(),
            expires_in: 60,
            interval: 0,
        };
        let step = std::time::Duration::from_millis(80);
        let started = std::time::Instant::now();
        let token = microsoft::poll(&mut script, &device, std::time::Duration::ZERO, step)
            .await
            .unwrap();
        assert_eq!(token.access_token, "a");
        assert_eq!(script.seen.len(), 3);
        // Pending, then slow_down: only the poll after it waited the extra step.
        assert!(started.elapsed() >= step, "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn switch_chain_matches_recorded_http() {
        let mut script = Script {
            responses: vec![
                HttpResponse {
                    status: 200,
                    body: r#"{"keyPair":{"privateKey":"cHJpdmF0ZQ","publicKey":"cHVibGlj"},"publicKeySignature":"c2lnMQ","publicKeySignatureV2":"c2lnMg","expiresAt":"2030-01-01T00:00:00.0000000Z","refreshedAfter":"2029-12-01T00:00:00.0000000Z"}"#.into(),
                },
                HttpResponse {
                    status: 200,
                    body: r#"{"id":"11111111111111111111111111111111","name":"Mvmcc"}"#.into(),
                },
                HttpResponse {
                    status: 200,
                    body: r#"{"username":"Mvmcc","roles":[],"access_token":"mc-token","token_type":"Bearer","expires_in":86400}"#.into(),
                },
                HttpResponse {
                    status: 200,
                    body: r#"{"Token":"xsts-token","DisplayClaims":{"xui":[{"uhs":"userhash"}]},"NotAfter":"2030-01-01T00:00:00Z"}"#.into(),
                },
                HttpResponse {
                    status: 200,
                    body: r#"{"Token":"xbl-token","DisplayClaims":{"xui":[{"uhs":"userhash"}]},"NotAfter":"2030-01-01T00:00:00Z"}"#.into(),
                },
                HttpResponse {
                    status: 200,
                    body: r#"{"token_type":"bearer","expires_in":3600,"access_token":"msa-token","refresh_token":"refresh-1"}"#.into(),
                },
                HttpResponse {
                    status: 400,
                    body: r#"{"error":"authorization_pending"}"#.into(),
                },
                HttpResponse {
                    status: 200,
                    body: r#"{"user_code":"ABC123","device_code":"device-1","verification_uri":"https://www.microsoft.com/link","expires_in":900,"interval":0}"#.into(),
                },
            ],
            seen: Vec::new(),
        };

        let device = request_device_code(&mut script).await.unwrap();
        assert_eq!(device.user_code, "ABC123");
        let microsoft = poll_device_code(&mut script, &device).await.unwrap();
        assert_eq!(microsoft.access_token, "msa-token");
        let login = minecraft_login(&mut script, &microsoft.access_token)
            .await
            .unwrap();
        assert_eq!(login.name, "Mvmcc");
        assert_eq!(login.access_token, "mc-token");
        assert_eq!(login.public_key_signature, "c2lnMQ");
        assert_eq!(login.public_key_signature_v2, "c2lnMg");
        assert!(script.responses.is_empty());

        let device_body = &script.seen[0].body;
        assert!(device_body.contains("client_id=00000000441cc96b"));
        assert!(device_body.contains("scope=service%3A%3Auser.auth.xboxlive.com%3A%3AMBI_SSL"));
        assert!(device_body.contains("response_type=device_code"));
        assert_eq!(
            script.seen[0].url,
            "https://login.live.com/oauth20_connect.srf"
        );

        assert!(script.seen[2]
            .body
            .contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
        assert!(!script.seen[2].body.contains("d%3D"));

        let xbox: Value = serde_json::from_str(&script.seen[3].body).unwrap();
        assert_eq!(xbox["Properties"]["RpsTicket"], "msa-token");
        assert_eq!(xbox["RelyingParty"], "http://auth.xboxlive.com");
        assert!(!script.seen[3].body.contains("d=msa-token"));

        let xsts: Value = serde_json::from_str(&script.seen[4].body).unwrap();
        assert_eq!(xsts["RelyingParty"], "rp://api.minecraftservices.com/");
        assert_eq!(xsts["Properties"]["SandboxId"], "RETAIL");
        assert_eq!(xsts["Properties"]["UserTokens"][0], "xbl-token");

        let mc: Value = serde_json::from_str(&script.seen[5].body).unwrap();
        assert_eq!(mc["identityToken"], "XBL3.0 x=userhash;xsts-token");

        assert_eq!(
            script.seen[6].url,
            "https://api.minecraftservices.com/minecraft/profile"
        );
        assert_eq!(script.seen[6].bearer.as_deref(), Some("mc-token"));
        assert_eq!(
            script.seen[7].url,
            "https://api.minecraftservices.com/player/certificates"
        );
        assert_eq!(script.seen[7].method, "POST");
    }
}
