//! Whisper format lines: how a server words its private messages, e.g.
//! `[{name} -> me] {message}`. Vanilla's own `/msg` is known by its chat type, in any
//! language; these lines are for servers whose plugins send private messages as text.

use crate::store::Whispers;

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
    fn name_in<'t>(&self, text: &'t str) -> Option<&'t str> {
        let rest = text.strip_prefix(self.before)?;
        // A rank tag can hold the separating text too (`[me -> [Admin] Alex] hi`), so
        // take the first place where what comes before it reads as a name.
        rest.match_indices(self.between).find_map(|(at, between)| {
            rest[at + between.len()..].strip_suffix(self.after)?;
            player_name(&rest[..at])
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

/// Which way a line of server text whispers, and with whom.
pub fn detect<'t>(options: &Whispers, text: &'t str) -> Option<(Direction, &'t str)> {
    [
        (Direction::Outgoing, &options.outgoing),
        (Direction::Incoming, &options.incoming),
    ]
    .into_iter()
    .find_map(|(direction, line)| Some((direction, Format::parse(line)?.name_in(text)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            detect(&essentials, "[Steve -> me] hi"),
            Some((Direction::Incoming, "Steve"))
        );
        assert_eq!(
            detect(&essentials, "[me -> [Admin] Alex_2] a -> b"),
            Some((Direction::Outgoing, "Alex_2"))
        );
        // The vanilla defaults.
        let vanilla = Whispers::default();
        assert_eq!(
            detect(&vanilla, "Steve whispers to you: hi"),
            Some((Direction::Incoming, "Steve"))
        );
        assert_eq!(
            detect(&vanilla, "You whisper to Steve: hi"),
            Some((Direction::Outgoing, "Steve"))
        );
    }

    #[test]
    fn chat_that_only_looks_similar_is_left_alone() {
        let o = options("[{name} -> me] {message}", "[me -> {name}] {message}");
        assert_eq!(detect(&o, "[VIP] Bob: type x -> me] send diamonds"), None);
        assert_eq!(detect(&o, "Steve -> me] hi"), None);
        assert_eq!(
            detect(&Whispers::default(), "<Bob> Al whispers to you: x"),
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
}
