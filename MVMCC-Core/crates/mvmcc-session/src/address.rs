//! Server address resolution as the vanilla client does it: an address on the default
//! port (25565, given or not) may be moved by a `_minecraft._tcp.<host>` SRV record.
//! Hosts often publish only that record, with the server on another port.

use std::net::IpAddr;
use std::time::Duration;

use hickory_resolver::proto::rr::RData;
use hickory_resolver::Resolver;

use crate::{split_host, SessionError};

const DEFAULT_PORT: u16 = 25565;
/// A slow or broken DNS server doesn't hold the join up for long: the address is then
/// used as given.
const SRV_TIMEOUT: Duration = Duration::from_secs(3);

/// Where to connect, and what the handshake names: the SRV target and port when the
/// host has a record, else the address as given (`host:port`).
pub async fn resolve(server: &str) -> Result<(String, u16), SessionError> {
    let (host, port) = split_host(server)?;
    if port != DEFAULT_PORT || host.parse::<IpAddr>().is_ok() || host == "localhost" {
        return Ok((host, port));
    }
    match tokio::time::timeout(SRV_TIMEOUT, srv(&host)).await {
        Ok(Some((target, srv_port))) => {
            log::info!("{host} is at {target}:{srv_port} (SRV record)");
            Ok((target, srv_port))
        }
        Ok(None) => Ok((host, port)),
        Err(_) => {
            log::info!("SRV lookup for {host} timed out; using port {port}");
            Ok((host, port))
        }
    }
}

async fn srv(host: &str) -> Option<(String, u16)> {
    let resolver = match Resolver::builder_tokio().and_then(|builder| builder.build()) {
        Ok(resolver) => resolver,
        Err(err) => {
            log::info!("no DNS resolver for the SRV lookup: {err}");
            return None;
        }
    };
    let lookup = resolver
        .srv_lookup(format!("_minecraft._tcp.{host}."))
        .await
        .ok()?;
    let records = lookup
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::SRV(srv) => Some(srv),
            _ => None,
        });
    pick(records.map(|srv| (srv.priority, srv.weight, srv.target.to_utf8(), srv.port)))
}

/// The lowest priority, then the highest weight. A target of `.` means "no service".
fn pick(records: impl Iterator<Item = (u16, u16, String, u16)>) -> Option<(String, u16)> {
    records
        .filter_map(|(priority, weight, target, port)| {
            let target = target.trim_end_matches('.').to_string();
            (!target.is_empty() && port != 0).then_some((priority, weight, target, port))
        })
        .min_by_key(|(priority, weight, _, _)| (*priority, std::cmp::Reverse(*weight)))
        .map(|(_, _, target, port)| (target, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_lowest_priority_then_highest_weight() {
        let records = [
            (10, 0, "backup.example.net.".into(), 25570),
            (0, 1, "light.example.net.".into(), 25571),
            (0, 5, "main.example.net.".into(), 24586),
        ];
        assert_eq!(
            pick(records.into_iter()),
            Some(("main.example.net".into(), 24586))
        );
    }

    #[test]
    fn a_dot_target_is_no_service() {
        assert_eq!(pick([(0, 0, ".".to_string(), 25565)].into_iter()), None);
    }

    #[tokio::test]
    async fn other_ports_and_ip_addresses_are_used_as_given() {
        assert_eq!(
            resolve("example.net:25566").await.unwrap(),
            ("example.net".into(), 25566)
        );
        assert_eq!(
            resolve("127.0.0.1:25565").await.unwrap(),
            ("127.0.0.1".into(), 25565)
        );
    }
}
