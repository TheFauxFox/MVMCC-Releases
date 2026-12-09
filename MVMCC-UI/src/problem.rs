//! Plain-language explanations for why a tab disconnected or couldn't connect.
//!
//! Core reports a kind ([`ErrorKind`]) with its own technical message; this module
//! turns that into a short title, the details, and what the user can do about it. Kicks
//! keep the server's own text and colours.

use mvmcc_chat::Span;
use mvmcc_core::ErrorKind;

/// One disconnect, as the chat log and the offline bar show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What happened, in a few words.
    pub title: String,
    /// The server's reason (with its colours), or our own explanation.
    pub detail: Vec<Span>,
    /// What to try next, if there is anything useful to say.
    pub hint: Option<String>,
}

fn text(value: impl Into<String>) -> Vec<Span> {
    vec![Span {
        text: value.into(),
        ..Default::default()
    }]
}

/// The server disconnected us. `joining` is true before we reached play.
pub fn kicked(reason: Vec<Span>, joining: bool) -> Problem {
    let empty = reason.iter().all(|s| s.text.trim().is_empty());
    Problem {
        title: if joining {
            "The server refused the join"
        } else {
            "Disconnected by the server"
        }
        .into(),
        detail: if empty {
            text("The server gave no reason.")
        } else {
            reason
        },
        hint: None,
    }
}

/// We couldn't connect, or the connection broke, for a reason of our own or the
/// network's. `message` is Core's (or the sign-in's) technical text.
pub fn failed(kind: ErrorKind, message: &str, address: &str, joining: bool) -> Problem {
    let host = address
        .rsplit_once(':')
        .filter(|(_, port)| port.parse::<u16>().is_ok())
        .map_or(address, |(host, _)| host);
    let (title, detail, hint): (&str, String, Option<&str>) = match kind {
        ErrorKind::Refused => (
            "Couldn't connect",
            format!("Nothing is accepting connections at {address}."),
            Some("The server may be offline, or the address or port may be wrong."),
        ),
        ErrorKind::UnknownHost => (
            "Couldn't find the server",
            format!("{host} doesn't exist or couldn't be looked up."),
            Some("Check the address for typos."),
        ),
        ErrorKind::Unreachable => (
            "Couldn't reach the server",
            format!("Your network can't reach {address}."),
            Some("Check your internet connection."),
        ),
        ErrorKind::TimedOut if joining => (
            "The server didn't answer",
            format!("{address} didn't respond in time."),
            Some("It may be offline, overloaded or behind a firewall."),
        ),
        ErrorKind::TimedOut => (
            "Connection timed out",
            "The server stopped responding.".into(),
            Some("Check your internet connection, then reconnect."),
        ),
        ErrorKind::Closed if joining => (
            "Connection closed while joining",
            "The server ended the connection without saying why.".into(),
            Some("It may be restarting. Try again in a moment."),
        ),
        ErrorKind::Closed => (
            "Connection lost",
            "The server ended the connection without saying why.".into(),
            None,
        ),
        ErrorKind::UnsupportedVersion => (
            "Version not supported",
            sentence(message),
            Some("MVMCC can only join servers on the versions it supports."),
        ),
        ErrorKind::Auth => (
            "Couldn't sign in to the server",
            sentence(message),
            Some("Sign in again from the account menu, then reconnect."),
        ),
        ErrorKind::Address => (
            "That address doesn't work",
            sentence(message),
            Some("Edit the server and use host or host:port."),
        ),
        ErrorKind::Protocol => (
            "Connection error",
            format!("MVMCC couldn't read what the server sent ({message})."),
            Some("This may be a bug in MVMCC. The log has details."),
        ),
        ErrorKind::Other => ("Disconnected", sentence(message), None),
    };
    Problem {
        title: title.into(),
        detail: text(detail),
        hint: hint.map(str::to_string),
    }
}

/// Why a server-list ping failed, in a couple of words.
pub fn ping_failure(kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::Refused => "offline or wrong port".into(),
        ErrorKind::UnknownHost => "unknown host".into(),
        ErrorKind::Unreachable => "network unreachable".into(),
        ErrorKind::TimedOut => "no answer".into(),
        ErrorKind::Closed => "connection closed".into(),
        ErrorKind::Protocol => "unreadable reply".into(),
        _ => message.chars().take(60).collect(),
    }
}

/// `message` with a capital letter and a full stop.
fn sentence(message: &str) -> String {
    let message = message.trim();
    let mut chars = message.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mvmcc_chat::spans_to_plain;

    #[test]
    fn network_errors_name_the_address_and_say_what_to_try() {
        let refused = failed(
            ErrorKind::Refused,
            "os error 10061",
            "play.example.net:25570",
            true,
        );
        assert_eq!(refused.title, "Couldn't connect");
        assert_eq!(
            spans_to_plain(&refused.detail),
            "Nothing is accepting connections at play.example.net:25570."
        );
        assert!(refused.hint.is_some());
        let unknown = failed(
            ErrorKind::UnknownHost,
            "os error 11001",
            "plya.example.net:25565",
            true,
        );
        assert_eq!(
            spans_to_plain(&unknown.detail),
            "plya.example.net doesn't exist or couldn't be looked up."
        );
        // No OS error text reaches the user for kinds we can explain.
        for problem in [refused, unknown] {
            assert!(!spans_to_plain(&problem.detail).contains("os error"));
        }
    }

    #[test]
    fn joining_and_playing_read_differently() {
        assert_eq!(
            failed(ErrorKind::TimedOut, "", "a:1", true).title,
            "The server didn't answer"
        );
        assert_eq!(
            failed(ErrorKind::TimedOut, "", "a:1", false).title,
            "Connection timed out"
        );
        assert_eq!(
            kicked(text("You are not white-listed on this server!"), true).title,
            "The server refused the join"
        );
        assert_eq!(
            kicked(text("Kicked by an operator"), false).title,
            "Disconnected by the server"
        );
    }

    #[test]
    fn kicks_keep_the_servers_text_and_say_when_there_is_none() {
        let reason = vec![Span {
            text: "Banned".into(),
            color: Some(0xFF5555),
            ..Default::default()
        }];
        assert_eq!(kicked(reason.clone(), false).detail, reason);
        assert_eq!(
            spans_to_plain(&kicked(text("  "), false).detail),
            "The server gave no reason."
        );
    }

    #[test]
    fn core_messages_become_sentences() {
        let version = failed(
            ErrorKind::UnsupportedVersion,
            "server is 1.21.4, oldest supported is 26.3",
            "a:1",
            true,
        );
        assert_eq!(
            spans_to_plain(&version.detail),
            "Server is 1.21.4, oldest supported is 26.3."
        );
        assert_eq!(sentence(""), "");
        assert_eq!(sentence("done!"), "Done!");
    }
}
