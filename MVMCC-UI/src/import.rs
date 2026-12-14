//! Servers from the vanilla launcher's `servers.dat`.

use std::path::PathBuf;

use mvmcc_proto::{Nbt, read_named};

/// Where the vanilla client keeps its list.
pub fn servers_dat() -> PathBuf {
    if cfg!(windows)
        && let Some(appdata) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(appdata)
            .join(".minecraft")
            .join("servers.dat");
    }
    let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(".minecraft").join("servers.dat")
}

/// (name, address) of each entry in a `servers.dat` file.
pub fn parse_servers_dat(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    let ((_, root), _) = read_named(bytes).map_err(|err| format!("not a servers file ({err})"))?;
    let Nbt::Compound(fields) = root else {
        return Err("not a servers file".into());
    };
    let Some(Nbt::List(entries)) = fields
        .into_iter()
        .find_map(|(name, value)| (name == "servers").then_some(value))
    else {
        return Ok(Vec::new());
    };
    let text = |fields: &[(String, Nbt)], key: &str| {
        fields.iter().find_map(|(name, value)| match value {
            Nbt::String(text) if name == key => Some(text.trim().to_string()),
            _ => None,
        })
    };
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let Nbt::Compound(fields) = entry else {
                return None;
            };
            let address = text(fields, "ip").filter(|ip| !ip.is_empty())?;
            let name = text(fields, "name")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| address.clone());
            Some((name, address))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, name: &str, value: &str) {
        out.push(8);
        out.extend((name.len() as u16).to_be_bytes());
        out.extend(name.as_bytes());
        out.extend((value.len() as u16).to_be_bytes());
        out.extend(value.as_bytes());
    }

    fn file(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut out = vec![10, 0, 0, 9, 0, 7];
        out.extend(b"servers");
        out.push(10);
        out.extend((entries.len() as i32).to_be_bytes());
        for (name, ip) in entries {
            string(&mut out, "name", name);
            string(&mut out, "ip", ip);
            out.push(0);
        }
        out.push(0);
        out
    }

    #[test]
    fn entries_are_read_and_nameless_ones_use_their_address() {
        let bytes = file(&[("Home", "play.example.net"), ("", "[::1]:25566"), ("x", "")]);
        assert_eq!(
            parse_servers_dat(&bytes).unwrap(),
            [
                ("Home".to_string(), "play.example.net".to_string()),
                ("[::1]:25566".to_string(), "[::1]:25566".to_string()),
            ]
        );
    }

    #[test]
    fn junk_is_an_error_not_a_panic() {
        assert!(parse_servers_dat(b"").is_err());
        assert!(parse_servers_dat(b"\x0a\x00").is_err());
        assert!(parse_servers_dat(&file(&[("a", "b")])[..20]).is_err());
    }
}
