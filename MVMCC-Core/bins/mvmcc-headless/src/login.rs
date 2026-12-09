use std::fs;

use mvmcc_auth::{minecraft_login, poll_device_code, request_device_code, AuthHttp, LiveHttp};
use serde_json::json;

pub async fn run(args: &[String]) -> i32 {
    let mut out_path = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--out" => out_path = rest.next().cloned(),
            "--help" | "-h" => {
                eprintln!("mvmcc-headless login [--out session.json]");
                return 0;
            }
            other => {
                eprintln!("unknown argument {other}");
                return 2;
            }
        }
    }

    let mut http = match LiveHttp::new() {
        Ok(http) => http,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };
    if let Err(err) = login(&mut http, out_path.as_deref()).await {
        eprintln!("{err}");
        return 1;
    }
    0
}

async fn login(
    http: &mut impl AuthHttp,
    out_path: Option<&str>,
) -> Result<(), mvmcc_auth::AuthError> {
    let device = request_device_code(http).await?;
    eprintln!(
        "Go to {}?otc={} and sign in",
        device.verification_uri, device.user_code
    );
    let microsoft = poll_device_code(http, &device).await?;
    let session = minecraft_login(http, &microsoft.access_token).await?;
    let saved = json!({
        "name": session.name,
        "id": session.profile_id,
        "access_token": session.access_token,
        "refresh_token": microsoft.refresh_token,
        "public_key": session.public_key,
        "private_key": session.private_key,
        "public_key_signature": session.public_key_signature,
        "public_key_signature_v2": session.public_key_signature_v2,
        "expires_at": session.expires_at,
    });
    let text = serde_json::to_string_pretty(&saved).unwrap_or_else(|_| "{}".into());
    if let Some(path) = out_path {
        fs::write(path, format!("{text}\n"))
            .map_err(|err| mvmcc_auth::AuthError::Message(err.to_string()))?;
        eprintln!("wrote {path}");
    } else {
        println!("{text}");
    }
    eprintln!("logged in as {}", session.name);
    Ok(())
}
