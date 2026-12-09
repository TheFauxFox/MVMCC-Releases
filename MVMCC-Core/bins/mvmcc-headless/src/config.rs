use std::fs;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    pub server: String,
    pub name: String,
    pub log: Option<String>,
}

#[derive(Deserialize)]
struct File {
    account: Vec<Account>,
    connection: Vec<Connection>,
}

#[derive(Deserialize)]
struct Account {
    id: String,
    kind: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Connection {
    account: String,
    server: String,
    log: Option<String>,
}

pub fn load(path: &str) -> Result<Join, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("{path}: {err}"))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Join, String> {
    let file: File = toml::from_str(text).map_err(|err| err.to_string())?;
    let connection = file
        .connection
        .into_iter()
        .next()
        .ok_or("config needs one [[connection]]")?;
    let account = file
        .account
        .into_iter()
        .find(|account| account.id == connection.account)
        .ok_or_else(|| format!("no account {}", connection.account))?;
    if account.kind != "offline" {
        return Err("only kind = \"offline\" is in this build".into());
    }
    let name = account
        .name
        .filter(|name| !name.is_empty())
        .ok_or("offline account needs name")?;
    let log = connection
        .log
        .map(|template| expand_log(&template, &connection.server, utc_days()));
    Ok(Join {
        server: connection.server,
        name,
        log,
    })
}

pub fn expand_log(template: &str, server: &str, unix_days: i64) -> String {
    template
        .replace("{server}", &server.replace(':', "_"))
        .replace("{date}", &civil_date(unix_days))
}

fn utc_days() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64 / 86_400)
        .unwrap_or(0)
}

fn civil_date(unix_days: i64) -> String {
    let z = unix_days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_config_fills_the_log_path() {
        let join = parse(
            r#"
            [[account]]
            id = "main"
            kind = "offline"
            name = "Mvmcc"

            [[connection]]
            account = "main"
            server = "127.0.0.1:25565"
            log = "logs/{server}/{date}.jsonl"
            "#,
        )
        .unwrap();
        assert_eq!(join.server, "127.0.0.1:25565");
        assert_eq!(join.name, "Mvmcc");
        assert_eq!(
            expand_log("logs/{server}/{date}.jsonl", "127.0.0.1:25565", 0),
            "logs/127.0.0.1_25565/1970-01-01.jsonl"
        );
    }

    #[test]
    fn microsoft_accounts_are_refused() {
        let err = parse(
            r#"
            [[account]]
            id = "main"
            kind = "microsoft"
            [[connection]]
            account = "main"
            server = "play.example.net"
            "#,
        )
        .unwrap_err();
        assert!(err.contains("offline"));
    }
}
