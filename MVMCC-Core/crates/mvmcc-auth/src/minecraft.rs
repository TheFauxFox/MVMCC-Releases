//! Xbox Live / XSTS -> Minecraft login chain and session-server join.

use serde_json::json;

use crate::{excerpt, parse_ok, string_field, AuthError, AuthHttp, HttpRequest};

const XBOX_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MINECRAFT_URL: &str = "https://api.minecraftservices.com/authentication/login_with_xbox";
const PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
const CERTIFICATE_URL: &str = "https://api.minecraftservices.com/player/certificates";
const JOIN_URL: &str = "https://sessionserver.mojang.com/session/minecraft/join";

pub struct MinecraftLogin {
    pub access_token: String,
    pub profile_id: String,
    pub name: String,
    pub public_key: String,
    pub private_key: String,
    /// 1.19's form of the certificate. Empty if the service sends none.
    pub public_key_signature: String,
    pub public_key_signature_v2: String,
    pub expires_at: String,
}

/// The Switch access token is sent as the RPS ticket with no `d=` prefix.
pub async fn minecraft_login(
    http: &mut impl AuthHttp,
    microsoft_access_token: &str,
) -> Result<MinecraftLogin, AuthError> {
    let xbox = http
        .exchange(&HttpRequest {
            method: "POST",
            url: XBOX_URL.into(),
            content_type: "application/json",
            body: json!({
                "Properties": {
                    "AuthMethod": "RPS",
                    "SiteName": "user.auth.xboxlive.com",
                    "RpsTicket": microsoft_access_token
                },
                "RelyingParty": "http://auth.xboxlive.com",
                "TokenType": "JWT"
            })
            .to_string(),
            bearer: None,
        })
        .await?;
    let xbox_json = parse_ok(&xbox)?;
    let user_hash = xbox_json["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .ok_or_else(|| AuthError::Message("xbox response missing user hash".into()))?
        .to_string();
    let xbox_token = string_field(&xbox_json, "Token")?;

    let xsts = http
        .exchange(&HttpRequest {
            method: "POST",
            url: XSTS_URL.into(),
            content_type: "application/json",
            body: json!({
                "Properties": {
                    "SandboxId": "RETAIL",
                    "UserTokens": [xbox_token]
                },
                "RelyingParty": "rp://api.minecraftservices.com/",
                "TokenType": "JWT"
            })
            .to_string(),
            bearer: None,
        })
        .await?;
    let xsts_json = parse_ok(&xsts)?;
    let xsts_token = string_field(&xsts_json, "Token")?;

    let minecraft = http
        .exchange(&HttpRequest {
            method: "POST",
            url: MINECRAFT_URL.into(),
            content_type: "application/json",
            body: json!({
                "identityToken": format!("XBL3.0 x={user_hash};{xsts_token}")
            })
            .to_string(),
            bearer: None,
        })
        .await?;
    let minecraft_json = parse_ok(&minecraft)?;
    let access_token = string_field(&minecraft_json, "access_token")?;

    let profile = http
        .exchange(&HttpRequest {
            method: "GET",
            url: PROFILE_URL.into(),
            content_type: "application/json",
            body: String::new(),
            bearer: Some(access_token.clone()),
        })
        .await?;
    let profile_json = parse_ok(&profile)?;

    let certificate = http
        .exchange(&HttpRequest {
            method: "POST",
            url: CERTIFICATE_URL.into(),
            content_type: "application/json",
            body: "{}".into(),
            bearer: Some(access_token.clone()),
        })
        .await?;
    let certificate_json = parse_ok(&certificate)?;
    Ok(MinecraftLogin {
        access_token,
        profile_id: string_field(&profile_json, "id")?,
        name: string_field(&profile_json, "name")?,
        public_key: string_field(&certificate_json["keyPair"], "publicKey")?,
        private_key: string_field(&certificate_json["keyPair"], "privateKey")?,
        public_key_signature: certificate_json["publicKeySignature"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        public_key_signature_v2: string_field(&certificate_json, "publicKeySignatureV2")?,
        expires_at: string_field(&certificate_json, "expiresAt")?,
    })
}

pub async fn join_server(
    access_token: &str,
    profile_id: &str,
    server_id: &str,
) -> Result<(), AuthError> {
    let response = reqwest::Client::builder()
        .build()
        .map_err(|err| AuthError::Message(err.to_string()))?
        .post(JOIN_URL)
        .json(&json!({
            "accessToken": access_token,
            "selectedProfile": profile_id,
            "serverId": server_id,
        }))
        .send()
        .await?;
    let status = response.status();
    if status.is_success() {
        Ok(())
    } else {
        let body = response.text().await.unwrap_or_default();
        Err(AuthError::Message(format!(
            "session join returned {status}: {}",
            excerpt(&body)
        )))
    }
}
