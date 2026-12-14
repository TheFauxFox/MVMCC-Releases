//! Whisper format lines: how a server words its private messages, e.g.
//! `[{name} -> me] {message}`. Vanilla's own `/msg` is known by its chat type, in any
//! language; these lines are for servers whose plugins send private messages as text.

use crate::link::ListedPlayer;
use crate::store::Whispers;
use mvmcc_chat::spans_to_plain;

pub const VANILLA_INCOMING: &str = "{name} whispers to you: {message}";
pub const VANILLA_OUTGOING: &str = "You whisper to {name}: {message}";
/// Shown under a format box that can't be used.
pub const NEEDS: &str = "Needs {name}, some text, then {message}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// To us.
    Incoming,
    /// Ours, echoed back.
    Outgoing,
}

/// A format line split around its two placeholders.
#[derive(Debug, Clone, Copy)]
pub struct Format<'a> {
    before: &'a str,
    between: &'a str,
    after: &'a str,
}

impl<'a> Format<'a> {
    /// `None` unless `{name}` comes first, then `{message}`, with text in between.
    pub fn parse(line: &'a str) -> Option<Self> {
        let (before, rest) = line.split_once("{name}")?;
        let (between, after) = rest.split_once("{message}")?;
        (!between.is_empty()).then_some(Self {
            before,
            between,
            after,
        })
    }

    /// The other player's name, if `text` is worded like this.
    fn name_in(&self, text: &str, players: &[ListedPlayer]) -> Option<String> {
        let rest = text.strip_prefix(self.before)?;
        // A rank tag can hold the separating text too (`[me -> [Admin] Alex] hi`), so
        // take the first place where what comes before it reads as a name.
        rest.match_indices(self.between).find_map(|(at, between)| {
            rest[at + between.len()..].strip_suffix(self.after)?;
            let written = &rest[..at];
            listed(written, players).or_else(|| player_name(written).map(str::to_string))
        })
    }
}

/// `text` as a player name, after any bracketed tags (`[Admin] Steve`). Anything else
/// is refused, so ordinary chat that happens to contain a format's words isn't taken
/// for a whisper. (`.` starts Bedrock players' names behind Geyser.)
pub fn player_name(text: &str) -> Option<&str> {
    let mut rest = text.trim();
    loop {
        let close = match rest.chars().next() {
            Some('[') => ']',
            Some('(') => ')',
            _ => break,
        };
        rest = rest.split_once(close)?.1.trim_start();
    }
    let ok = (1..=17).contains(&rest.len())
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    ok.then_some(rest)
}

/// The account name of the listed player written as `written`: their account name, or
/// their tab-list display name (`Member | Faux`), however it is spaced.
fn listed(written: &str, players: &[ListedPlayer]) -> Option<String> {
    let same = |shown: &str| {
        let words = |text: &str| {
            text.split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
        };
        words(written) == words(shown)
    };
    players
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(written.trim()))
        .or_else(|| players.iter().find(|p| same(&spans_to_plain(&p.spans))))
        .map(|p| p.name.clone())
}

/// The name to file a whisper under, for a partner the server itself names (a vanilla
/// whisper's sender or target), so both directions land in one conversation. That is
/// the account name whenever the tab list tells it, however the partner is written.
pub fn partner(written: &str, players: &[ListedPlayer]) -> String {
    if let Some(name) = listed(written, players) {
        return name;
    }
    // A rank and a name, say: the one listed account name among the words.
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    let mut inside = players.iter().filter(|p| {
        written
            .split(|c| !is_name(c))
            .any(|word| word.eq_ignore_ascii_case(&p.name))
    });
    if let (Some(player), None) = (inside.next(), inside.next()) {
        return player.name.clone();
    }
    // Not on the list: a name is usually the last word (`Member | ~Nick`).
    player_name(written)
        .or_else(|| player_name(written.split_whitespace().last()?.trim_start_matches('~')))
        .map_or_else(|| written.trim().to_string(), str::to_string)
}

/// Which way a line of server text whispers, and with whom.
pub fn detect(
    options: &Whispers,
    text: &str,
    players: &[ListedPlayer],
) -> Option<(Direction, String)> {
    [
        (Direction::Outgoing, &options.outgoing),
        (Direction::Incoming, &options.incoming),
    ]
    .into_iter()
    .find_map(|(direction, line)| {
        let name = Format::parse(line)?.name_in(text, players)?;
        Some((direction, name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(options: &Whispers, text: &str) -> Option<(Direction, String)> {
        super::detect(options, text, &[])
    }

    fn player(name: &str, shown: &str) -> ListedPlayer {
        ListedPlayer {
            id: String::new(),
            name: name.into(),
            spans: vec![mvmcc_chat::Span {
                text: shown.into(),
                ..Default::default()
            }],
        }
    }

    fn options(incoming: &str, outgoing: &str) -> Whispers {
        Whispers {
            threads: true,
            incoming: incoming.into(),
            outgoing: outgoing.into(),
        }
    }

    #[test]
    fn plugin_formats_are_matched_both_ways() {
        let essentials = options("[{name} -> me] {message}", "[me -> {name}] {message}");
        assert_eq!(
            found(&essentials, "[Steve -> me] hi"),
            Some((Direction::Incoming, "Steve".into()))
        );
        assert_eq!(
            found(&essentials, "[me -> [Admin] Alex_2] a -> b"),
            Some((Direction::Outgoing, "Alex_2".into()))
        );
        // The vanilla defaults.
        let vanilla = Whispers::default();
        assert_eq!(
            found(&vanilla, "Steve whispers to you: hi"),
            Some((Direction::Incoming, "Steve".into()))
        );
        assert_eq!(
            found(&vanilla, "You whisper to Steve: hi"),
            Some((Direction::Outgoing, "Steve".into()))
        );
    }

    #[test]
    fn chat_that_only_looks_similar_is_left_alone() {
        let o = options("[{name} -> me] {message}", "[me -> {name}] {message}");
        assert_eq!(found(&o, "[VIP] Bob: type x -> me] send diamonds"), None);
        assert_eq!(found(&o, "Steve -> me] hi"), None);
        assert_eq!(
            found(&Whispers::default(), "<Bob> Al whispers to you: x"),
            None
        );
    }

    #[test]
    fn unusable_formats_are_refused() {
        for bad in [
            "",
            "{name}{message}",
            "{message} from {name}",
            "from {name}",
        ] {
            assert!(Format::parse(bad).is_none(), "{bad}");
        }
        assert!(Format::parse("From {name}: {message}").is_some());
    }

    #[test]
    fn a_partner_is_the_same_however_the_server_writes_them() {
        let players = [
            player("FauxDev", "Member | FauxDev"),
            player("Alex", "Alex"),
        ];
        for written in [
            "FauxDev",
            "fauxdev",
            "Member | FauxDev",
            "Member |  FauxDev",
            "[Owner] FauxDev",
        ] {
            assert_eq!(partner(written, &players), "FauxDev", "{written}");
        }
        // Nobody listed: the last word, which plugins accept as a nickname.
        assert_eq!(partner("Member | ~Foxy", &players), "Foxy");
        // Server text worded with a display name is a whisper with that player.
        let vanilla = Whispers::default();
        assert_eq!(
            super::detect(&vanilla, "Member | FauxDev whispers to you: hi", &players),
            Some((Direction::Incoming, "FauxDev".into()))
        );
        // A listed name among other words is not enough for text.
        assert_eq!(
            super::detect(&vanilla, "<Bob> Alex whispers to you: hi", &players),
            None
        );
    }
}
