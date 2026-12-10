//! Per-tab connection state and chat line classification.

use iced::Color;
use std::collections::HashMap;
use std::ops::Range;

use mvmcc_chat::{Span, spans_to_plain};
use mvmcc_core::{Backoff, ChatSender, STABLE_AFTER};
use std::time::Instant;

use crate::chatlog;
use crate::input::{Completion, History};
use crate::link::{ListedPlayer, TabId, Who};
use crate::problem::Problem;
use crate::style;

/// Lines kept per tab; older ones are dropped.
const MAX_LINES: usize = 10_000;
/// Lines drawn at a time, newest first. Scrolling near the top of what's drawn adds
/// another page; back at the bottom it drops to one page again. Every drawn line holds
/// its own text layout, so drawing all 10k lines of a tab costs hundreds of MB.
pub const PAGE: usize = 200;
/// How close to an end of the log (in pixels) counts as being there.
const NEAR_END: f32 = 120.0;

/// How many lines to draw after a scroll, given the distances from the top and bottom
/// of the drawn log.
pub fn shown_after_scroll(shown: usize, len: usize, from_top: f32, from_bottom: f32) -> usize {
    if from_bottom <= NEAR_END {
        PAGE
    } else if from_top <= NEAR_END && shown < len {
        (shown + PAGE).min(len)
    } else {
        shown
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Offline,
    Connecting,
    LoggingIn,
    Joining,
    Online,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Offline => "disconnected",
            Phase::Connecting => "connecting...",
            Phase::LoggingIn => "logging in...",
            Phase::Joining => "joining...",
            Phase::Online => "connected",
        }
    }

    pub fn colour(self) -> Color {
        match self {
            Phase::Offline => style::colours().faint,
            Phase::Online => style::colours().success,
            _ => style::colours().warning,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Player {
        plain_name: String,
        name: Vec<Span>,
        body: Vec<Span>,
    },
    Joined(Vec<Span>),
    Left(Vec<Span>),
    Whisper(Vec<Span>),
    Server(Vec<Span>),
    Note(String),
    /// A disconnect or failed connection, explained.
    Problem(Problem),
}

/// A chat line as Core delivered it.
#[derive(Debug, Clone, Default)]
pub struct Incoming {
    pub spans: Vec<Span>,
    /// A player's message (`player_chat`), not command output or plugin text.
    pub from_player: bool,
    /// The sender of a player message.
    pub sender: Option<ChatSender>,
    /// Where the message sits in the plain text, when the server's format places it.
    pub content: Option<Range<usize>>,
    /// The chat type's registry id (player messages), e.g. `minecraft:msg_command_incoming`.
    pub chat_type: Option<String>,
    /// Who an outgoing whisper went to, as the server names them.
    pub target: Option<String>,
}

/// Vanilla's private-message chat types: `/msg` to us, and the echo of ours.
pub const WHISPER_IN: &str = "minecraft:msg_command_incoming";
pub const WHISPER_OUT: &str = "minecraft:msg_command_outgoing";
const WHISPER_TYPES: [&str; 2] = [WHISPER_IN, WHISPER_OUT];

/// What may end the nick part of a line, after the sender's name: `Faux: hi`,
/// `<Faux> hi`, `[Rank] Faux [Suffix] » hi`, `Faux | hi`.
const SEPARATORS: [&str; 7] = [": ", "> ", "» ", "| ", " - ", "→ ", "› "];
/// How far past the name a separator may be (a suffix tag fits, a sentence doesn't).
const MAX_SUFFIX: usize = 40;
/// How far into the line the name may start (a rank prefix fits).
const MAX_PREFIX: usize = 80;

impl Kind {
    /// Classifies a chat line and, for player messages, splits it into the nick column
    /// (the sender and whatever the server put around the name) and the message:
    /// 1. A player message whose format places the message after a prefix: split there.
    ///    This covers any rank/suffix layout the server builds into its chat format.
    /// 2. Otherwise (plugins that send the whole formatted line as the message, or
    ///    server text): find the sender's name (for server text, a listed player's) and
    ///    split at the first separator after it.
    /// 3. Anything else stays a server line, shown whole.
    pub fn from_chat(msg: Incoming, players: &[ListedPlayer]) -> Self {
        let spans = msg.spans;
        let plain = spans_to_plain(&spans);
        // By chat type, not by text: the text is in whatever language the player picked.
        if msg
            .chat_type
            .as_deref()
            .is_some_and(|t| WHISPER_TYPES.contains(&t))
        {
            return Kind::Whisper(spans);
        }
        if msg.from_player {
            let name = msg.sender.as_ref().map(|s| s.name.clone());
            if let Some(range) = msg.content.clone()
                && let Some(kind) = split_at_content(&spans, &plain, range, name.as_deref())
            {
                return kind;
            }
            let candidates: Vec<&str> = msg
                .sender
                .iter()
                .flat_map(|s| [s.name.as_str(), s.display.as_str()])
                .collect();
            if let Some(kind) = split_after_name(&spans, &plain, &candidates) {
                return kind;
            }
            if let Some((plain_name, name, body)) = split_player_chat(&spans, &plain) {
                return Kind::Player {
                    plain_name,
                    name,
                    body,
                };
            }
            return Kind::Server(spans);
        }
        if let Some(prefix) = plain.strip_suffix(" joined the game") {
            return Kind::Joined(slice_spans(&spans, 0, prefix.len()));
        }
        if let Some(prefix) = plain.strip_suffix(" left the game") {
            return Kind::Left(slice_spans(&spans, 0, prefix.len()));
        }
        let listed: Vec<&str> = players.iter().map(|p| p.name.as_str()).collect();
        split_after_name(&spans, &plain, &listed).unwrap_or(Kind::Server(spans))
    }
}

impl Kind {
    /// The line as the text it reads as: what is copied, and what find searches.
    pub fn text(&self) -> String {
        match self {
            Kind::Player { name, body, .. } => {
                format!("{} {}", spans_to_plain(name), spans_to_plain(body))
            }
            Kind::Joined(spans) => format!("{} joined", spans_to_plain(spans)),
            Kind::Left(spans) => format!("{} left", spans_to_plain(spans)),
            Kind::Whisper(spans) | Kind::Server(spans) => spans_to_plain(spans),
            Kind::Note(text) => text.clone(),
            Kind::Problem(problem) => {
                format!("{}: {}", problem.title, spans_to_plain(&problem.detail))
            }
        }
    }
}

/// Where `query` appears in `text`, ignoring case: byte ranges that don't overlap.
pub fn find_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut found = Vec::new();
    let mut from = 0;
    while !needle.is_empty() && from < text.len() {
        let mut matched = 0;
        let end = text[from..].char_indices().find_map(|(at, c)| {
            for lower in c.to_lowercase() {
                if needle.get(matched) != Some(&lower) {
                    return Some(None);
                }
                matched += 1;
            }
            (matched == needle.len()).then_some(Some(from + at + c.len_utf8()))
        });
        match end.flatten() {
            Some(end) => {
                found.push(from..end);
                from = end;
            }
            None => from += text[from..].chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

/// Rule 1: the decoration before the message is the nick; nothing may follow the message.
fn split_at_content(
    spans: &[Span],
    plain: &str,
    range: Range<usize>,
    sender: Option<&str>,
) -> Option<Kind> {
    let head = plain.get(..range.start)?.trim_end();
    let tail = plain.get(range.end..)?;
    if head.is_empty() || !tail.trim().is_empty() || range.is_empty() {
        return None;
    }
    let plain_name = sender.map_or_else(|| head.to_string(), str::to_string);
    Some(Kind::Player {
        plain_name,
        name: slice_spans(spans, 0, head.len()),
        body: slice_spans(spans, range.start, range.end),
    })
}

/// Rule 2: the earliest whole-word occurrence of one of `names` near the start, then the
/// first separator shortly after it.
fn split_after_name(spans: &[Span], plain: &str, names: &[&str]) -> Option<Kind> {
    let (start, name) = names
        .iter()
        .filter(|n| !n.is_empty())
        .filter_map(|n| find_word(plain, n).map(|at| (at, *n)))
        .filter(|(at, _)| *at <= MAX_PREFIX)
        .min_by_key(|(at, _)| *at)?;
    let after = start + name.len();
    let window = &plain[after..];
    let (offset, sep) = SEPARATORS
        .iter()
        .filter_map(|sep| window.find(sep).map(|at| (at, *sep)))
        .filter(|(at, _)| *at <= MAX_SUFFIX)
        .min_by_key(|(at, _)| *at)?;
    let body_start = after + offset + sep.len();
    let nick_end = after + offset + sep.trim_end().len();
    if plain[body_start..].trim().is_empty() {
        return None;
    }
    Some(Kind::Player {
        plain_name: name.to_string(),
        name: slice_spans(spans, 0, nick_end),
        body: slice_spans(spans, body_start, plain.len()),
    })
}

/// Byte offset of `word` in `text` (ASCII case-insensitive) where it isn't part of a
/// longer name: the characters around it are not letters, digits or `_`.
fn find_word(text: &str, word: &str) -> Option<usize> {
    word_starts(text, word).next()
}

/// Every whole-word occurrence of `word` in `text`, as in [`find_word`].
fn word_starts<'a>(text: &'a str, word: &str) -> impl Iterator<Item = usize> + 'a {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    // ASCII lowercasing keeps byte offsets, so they index `text` as well.
    let lower = text.to_ascii_lowercase();
    let needle = word.to_ascii_lowercase();
    let mut from = 0;
    std::iter::from_fn(move || {
        if needle.is_empty() {
            return None;
        }
        while let Some(found) = lower[from..].find(&needle) {
            let at = from + found;
            let end = at + needle.len();
            from = at + lower[at..].chars().next().map_or(1, char::len_utf8);
            let before = text[..at].chars().next_back();
            let after = text[end..].chars().next();
            if !before.is_some_and(is_name) && !after.is_some_and(is_name) {
                return Some(at);
            }
        }
        None
    })
}

/// Where any of `words` appear in `text` as whole words (ASCII case-insensitive): sorted
/// byte ranges, overlapping ones merged.
pub fn word_ranges(text: &str, words: &[&str]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = words
        .iter()
        .flat_map(|word| word_starts(text, word).map(|at| at..at + word.len()))
        .collect();
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Where a line mentions one of `words`: byte ranges in the spans its body shows (a
/// player line's message, a whisper's or server line's whole text). The user's own
/// messages, join/leave lines and client notes never mention.
pub fn mentions(kind: &Kind, me: &str, words: &[&str]) -> Vec<Range<usize>> {
    let spans = match kind {
        Kind::Player {
            plain_name, body, ..
        } if !plain_name.eq_ignore_ascii_case(me) => body,
        Kind::Whisper(spans) | Kind::Server(spans) => spans,
        _ => return Vec::new(),
    };
    word_ranges(&spans_to_plain(spans), words)
}

fn split_player_chat(spans: &[Span], plain: &str) -> Option<(String, Vec<Span>, Vec<Span>)> {
    let gt = plain.find("> ")?;
    let lt = plain[..gt].rfind('<')?;
    let plain_name = plain[lt + 1..gt].trim().to_string();
    if plain_name.is_empty() {
        return None;
    }
    // The nick column keeps everything the server put around the name, brackets
    // included, so `[Admin] <~Faux>` and `<~Faux>` both render as sent.
    let name = slice_spans(spans, 0, gt + 1);
    let body = slice_spans(spans, gt + 2, plain.len());
    Some((plain_name, name, body))
}

fn slice_spans(spans: &[Span], start: usize, end: usize) -> Vec<Span> {
    if start >= end {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut offset = 0usize;
    for s in spans {
        let len = s.text.len();
        let s_end = offset + len;
        if s_end > start && offset < end {
            let from = start.saturating_sub(offset);
            let to = (end - offset).min(len);
            if from < to {
                out.push(Span {
                    text: s.text[from..to].to_string(),
                    ..s.clone()
                });
            }
        }
        offset = s_end;
        if offset >= end {
            break;
        }
    }
    out
}

pub struct Line {
    /// Tells lines apart within a tab; older ones are trimmed away.
    pub id: u64,
    pub time: String,
    pub kind: Kind,
    /// Mention ranges in the body's text, highlighted when drawn.
    pub highlights: Vec<Range<usize>>,
    /// The line mentions the user (a highlighted word, or a whisper to them).
    pub mention: bool,
    /// The other player, for a whisper filed in a thread.
    pub with: Option<String>,
}

/// A private conversation in a tab.
pub struct Thread {
    pub name: String,
    pub unread: bool,
}

pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub address: String,
    pub who: Who,
    pub phase: Phase,
    pub lines: Vec<Line>,
    /// Private conversations seen, in the order they began.
    pub threads: Vec<Thread>,
    /// The conversation being shown; `None` is all chat.
    pub thread: Option<String>,
    /// Unsent text of the views not being shown, so it can't go to someone else.
    pub drafts: HashMap<Option<String>, String>,
    /// How many of the newest lines are drawn (see [`PAGE`]).
    pub shown: usize,
    pub players: Vec<ListedPlayer>,
    pub draft: String,
    pub unread: bool,
    pub joined_once: bool,
    /// Set while dead: the death screen's text. Chat is blocked until we respawn.
    pub dead: Option<Vec<Span>>,
    /// Health and food (each out of 20), as last reported by the server.
    pub vitals: Option<(f32, i32)>,
    /// Lines sent from this tab, for Up/Down.
    pub history: History,
    /// What the find box holds, while it is open: only lines containing it are shown.
    pub find: Option<String>,
    /// The Tab completion in progress, while the draft still shows its current match.
    pub completion: Option<Completion>,
    /// A command-suggestion request waiting for the server: its id and the draft sent.
    pub suggesting: Option<(i32, String)>,
    /// A mention arrived while the tab wasn't open.
    pub mentioned: bool,
    /// Why the tab went offline, for the bar that replaces the chat box.
    pub ended: Option<Problem>,
    /// When this tab last showed a desktop notification, to keep bursts to one.
    pub notified_at: Option<Instant>,
    /// When the tab reconnects by itself, while it's waiting to.
    pub retry_at: Option<Instant>,
    /// Reconnects tried since a session last held (the backoff's attempt count).
    pub retries: u32,
    /// When this connection first reached play.
    pub joined_at: Option<Instant>,
    /// When something was last sent, for the stay-active command; `None` starts its wait
    /// afresh.
    pub active_at: Option<Instant>,
}

impl Tab {
    /// After the connection ended (`go_offline`): reconnect by itself later if `wanted`
    /// (the server's option, and Core's call on the kick) and the tab had joined, or is
    /// already retrying. A server that was never reached isn't retried.
    pub fn plan_retry(&mut self, wanted: bool, now: Instant) {
        // Only a session that held starts the backoff over: a server that kicks right
        // after each join must not be rejoined every couple of seconds.
        if self
            .joined_at
            .take()
            .is_some_and(|at| now.saturating_duration_since(at) >= STABLE_AFTER)
        {
            self.retries = 0;
        }
        if !wanted || !(self.joined_once || self.retries > 0) {
            self.retries = 0;
            return;
        }
        self.retries += 1;
        if let Some(delay) = Backoff::default().delay(self.retries) {
            self.retry_at = Some(now + delay);
        }
    }

    /// The connection ended: the tab goes offline and the log explains why.
    pub fn go_offline(&mut self, problem: Problem) {
        self.phase = Phase::Offline;
        self.dead = None;
        self.vitals = None;
        self.players.clear();
        self.completion = None;
        self.suggesting = None;
        self.ended = Some(problem.clone());
        self.push(Kind::Problem(problem));
    }

    /// Adds a line of the client's own (a note or a problem), which also goes in the
    /// log; server chat is logged where it arrives.
    pub fn push(&mut self, kind: Kind) {
        let logged = match &kind {
            Kind::Note(note) => Some(note.clone()),
            Kind::Problem(problem) => Some(format!(
                "{}: {}",
                problem.title,
                spans_to_plain(&problem.detail)
            )),
            _ => None,
        };
        if let Some(text) = logged {
            chatlog::write(self.who.name(), &self.address, &text);
        }
        self.push_marked(kind, Vec::new(), false);
    }

    /// Puts the newest line in the conversation with `name`.
    pub fn file_whisper(&mut self, name: &str, tab_shown: bool) {
        let at = self
            .threads
            .iter()
            .position(|t| t.name.eq_ignore_ascii_case(name));
        let at = at.unwrap_or_else(|| {
            self.threads.push(Thread {
                name: name.to_string(),
                unread: false,
            });
            self.threads.len() - 1
        });
        let thread = &mut self.threads[at];
        let seen = tab_shown && self.thread.as_deref() == Some(thread.name.as_str());
        thread.unread |= !seen;
        if let Some(line) = self.lines.last_mut() {
            line.with = Some(thread.name.clone());
        }
    }

    /// Shows a conversation, or all chat, each with its own unsent text.
    pub fn open_thread(&mut self, name: Option<String>) {
        if let Some(t) = self
            .threads
            .iter_mut()
            .find(|t| Some(&t.name) == name.as_ref())
        {
            t.unread = false;
        }
        if name == self.thread {
            return;
        }
        let draft = self.drafts.remove(&name).unwrap_or_default();
        let old = std::mem::replace(&mut self.draft, draft);
        self.drafts.insert(self.thread.take(), old);
        self.thread = name;
        self.shown = PAGE;
        self.completion = None;
        self.suggesting = None;
        self.history.stop();
    }

    /// The lines of the view being shown.
    pub fn visible_lines(&self) -> impl DoubleEndedIterator<Item = &Line> {
        let query = self.find.as_deref().unwrap_or_default();
        self.lines
            .iter()
            .filter(|line| self.thread.is_none() || line.with == self.thread)
            .filter(move |line| {
                query.is_empty() || !find_ranges(&line.kind.text(), query).is_empty()
            })
    }

    pub fn push_marked(&mut self, kind: Kind, highlights: Vec<Range<usize>>, mention: bool) {
        self.lines.push(Line {
            id: self.lines.last().map_or(0, |line| line.id + 1),
            time: chrono::Local::now().format("%H:%M").to_string(),
            kind,
            highlights,
            mention,
            with: None,
        });
        // Trim a page at a time, not one line per new line: each trim moves every line.
        if self.lines.len() >= MAX_LINES + PAGE {
            let drop = self.lines.len() - MAX_LINES;
            self.lines.drain(..drop);
        }
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // one expected range reads clearer as [a..b]
mod tests {
    use super::*;

    #[test]
    fn the_log_draws_a_page_and_grows_only_near_the_top() {
        // At the bottom: one page, however long the tab is.
        assert_eq!(shown_after_scroll(600, 10_000, 5_000.0, 0.0), PAGE);
        // Scrolled up but not near the top: unchanged.
        assert_eq!(shown_after_scroll(PAGE, 10_000, 900.0, 900.0), PAGE);
        // Near the top: one more page, never past the end of the history.
        assert_eq!(shown_after_scroll(PAGE, 10_000, 10.0, 3_000.0), 2 * PAGE);
        assert_eq!(shown_after_scroll(PAGE, 250, 10.0, 3_000.0), 250);
        assert_eq!(shown_after_scroll(250, 250, 10.0, 3_000.0), 250);
    }

    fn plain(text: &str) -> Vec<Span> {
        vec![Span {
            text: text.into(),
            ..Default::default()
        }]
    }

    #[test]
    fn chat_lines_are_classified() {
        assert_eq!(
            Kind::from_chat(player(plain("<Steve> hello there")), &[]),
            Kind::Player {
                plain_name: "Steve".into(),
                name: plain("<Steve>"),
                body: plain("hello there"),
            }
        );
        assert_eq!(
            Kind::from_chat(system(plain("Steve joined the game")), &[]),
            Kind::Joined(plain("Steve"))
        );
        assert_eq!(
            Kind::from_chat(system(plain("Steve left the game")), &[]),
            Kind::Left(plain("Steve"))
        );
        assert!(matches!(
            Kind::from_chat(whisper("Rcon whispers to you: hi", "incoming"), &[]),
            Kind::Whisper(_)
        ));
        assert!(matches!(
            Kind::from_chat(system(plain("[Server] restart soon")), &[]),
            Kind::Server(_)
        ));
    }

    fn player(spans: Vec<Span>) -> Incoming {
        Incoming {
            spans,
            from_player: true,
            ..Incoming::default()
        }
    }

    /// A private message as Core sends it (`msg_command_<direction>`).
    fn whisper(line: &str, direction: &str) -> Incoming {
        Incoming {
            chat_type: Some(format!("minecraft:msg_command_{direction}")),
            ..sent(line, "Rcon", Some(line.rsplit(": ").next().unwrap()))
        }
    }

    #[test]
    fn whispers_are_recognised_in_any_language() {
        for (line, direction) in [
            ("Faux flüstert dir zu: hallo", "incoming"),
            ("Du flüsterst Faux zu: hallo", "outgoing"),
            ("Faux vous chuchote : salut", "incoming"),
        ] {
            assert!(
                matches!(
                    Kind::from_chat(whisper(line, direction), &[]),
                    Kind::Whisper(_)
                ),
                "{line}"
            );
        }
        // Ordinary chat in German stays player chat, and English text alone no longer
        // makes a whisper.
        let mut german = sent("<Faux> hallo", "Faux", Some("hallo"));
        german.chat_type = Some("minecraft:chat".into());
        assert!(matches!(Kind::from_chat(german, &[]), Kind::Player { .. }));
        assert!(matches!(
            Kind::from_chat(system(plain("Steve whispers to you: hi")), &[]),
            Kind::Server(_)
        ));
    }

    fn system(spans: Vec<Span>) -> Incoming {
        Incoming {
            spans,
            ..Incoming::default()
        }
    }

    /// A player message as Core sends it: the sender and where the content sits.
    fn sent(line: &str, sender: &str, content: Option<&str>) -> Incoming {
        Incoming {
            spans: plain(line),
            target: None,
            from_player: true,
            sender: Some(ChatSender {
                name: sender.into(),
                display: sender.into(),
            }),
            content: content.map(|c| {
                let at = line.rfind(c).unwrap();
                at..at + c.len()
            }),
            chat_type: None,
        }
    }

    /// (nick, body) of a Player line, or None for anything else.
    fn split(kind: Kind) -> Option<(String, String)> {
        match kind {
            Kind::Player { name, body, .. } => Some((spans_to_plain(&name), spans_to_plain(&body))),
            _ => None,
        }
    }

    fn pair(nick: &str, body: &str) -> Option<(String, String)> {
        Some((nick.into(), body.into()))
    }

    #[test]
    fn server_chat_formats_split_where_the_message_starts() {
        for (line, nick) in [
            ("[Rank] Faux [Suffix]: hello there", "[Rank] Faux [Suffix]:"),
            ("||Rank|| Faux hello there", "||Rank|| Faux"),
            ("{Rank} Faux hello there", "{Rank} Faux"),
            ("\u{E001} Faux hello there", "\u{E001} Faux"),
            ("<Faux> hello there", "<Faux>"),
        ] {
            assert_eq!(
                split(Kind::from_chat(
                    sent(line, "Faux", Some("hello there")),
                    &[]
                )),
                pair(nick, "hello there"),
                "{line}"
            );
        }
    }

    #[test]
    fn whole_line_messages_split_after_the_senders_name() {
        // Paper chat plugins send the formatted line as the message itself.
        for (line, nick) in [
            ("[Rank] Faux [Suffix]: hello there", "[Rank] Faux [Suffix]:"),
            ("{Rank} Faux » hello there", "{Rank} Faux »"),
            ("\u{E001} Faux | hello there", "\u{E001} Faux |"),
            ("[Owner] FAUX: hello there", "[Owner] FAUX:"),
        ] {
            assert_eq!(
                split(Kind::from_chat(sent(line, "Faux", Some(line)), &[])),
                pair(nick, "hello there"),
                "{line}"
            );
        }
        // No separator after the name: no way to tell where the message starts.
        let line = "||Rank|| Faux hello there";
        assert!(matches!(
            Kind::from_chat(sent(line, "Faux", Some(line)), &[]),
            Kind::Server(_)
        ));
        // The name must be a whole word: "Al" is not in "Alex: hi".
        let line = "Alex: hi";
        assert!(matches!(
            Kind::from_chat(sent(line, "Al", Some(line)), &[]),
            Kind::Server(_)
        ));
    }

    #[test]
    fn server_text_splits_only_after_a_listed_name_and_a_separator() {
        let players = [listed("Steve"), listed("Alex")];
        assert_eq!(
            split(Kind::from_chat(
                system(plain("[Discord] Steve: hi all")),
                &players
            )),
            pair("[Discord] Steve:", "hi all")
        );
        for line in [
            "There are 2 of a max of 20 players online: Steve, Alex",
            "Steve was slain by Zombie",
            "Steve has made the advancement [Stone Age]",
        ] {
            assert!(
                matches!(
                    Kind::from_chat(system(plain(line)), &players),
                    Kind::Server(_)
                ),
                "{line}"
            );
        }
    }

    fn listed(name: &str) -> ListedPlayer {
        ListedPlayer {
            id: String::new(),
            name: name.into(),
            spans: Vec::new(),
        }
    }

    #[test]
    fn command_output_with_angle_brackets_stays_a_server_line() {
        // /help on vanilla 26.3.
        for line in [
            "/attribute <target> <attribute> (get|base|modifier)",
            "/damage <target> <amount> [<damageType>]",
            "/fill <from> <to> <block> [outline|hollow|destroy|strict|replace|keep]",
        ] {
            assert!(
                matches!(
                    Kind::from_chat(system(plain(line)), &[listed("Steve")]),
                    Kind::Server(_)
                ),
                "{line}"
            );
        }
    }

    #[test]
    fn server_text_uses_the_nick_column_only_for_listed_players() {
        let relayed = || plain("[Discord] <Steve> hi all");
        assert!(matches!(
            Kind::from_chat(system(relayed()), &[listed("steve")]),
            Kind::Player { .. }
        ));
        assert!(matches!(
            Kind::from_chat(system(relayed()), &[listed("Alex")]),
            Kind::Server(_)
        ));
        assert!(matches!(
            Kind::from_chat(player(plain("<anything> goes")), &[]),
            Kind::Player { .. }
        ));
    }

    #[test]
    fn coloured_nick_keeps_prefixes_and_brackets() {
        let spans = vec![
            Span {
                text: "[Admin] ".into(),
                color: Some(0xFF5555),
                ..Default::default()
            },
            Span {
                text: "<".into(),
                ..Default::default()
            },
            Span {
                text: "~Faux".into(),
                color: Some(0xFFAA00),
                ..Default::default()
            },
            Span {
                text: "> suh".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            Kind::from_chat(player(spans), &[]),
            Kind::Player {
                plain_name: "~Faux".into(),
                name: vec![
                    Span {
                        text: "[Admin] ".into(),
                        color: Some(0xFF5555),
                        ..Default::default()
                    },
                    Span {
                        text: "<".into(),
                        ..Default::default()
                    },
                    Span {
                        text: "~Faux".into(),
                        color: Some(0xFFAA00),
                        ..Default::default()
                    },
                    Span {
                        text: ">".into(),
                        ..Default::default()
                    },
                ],
                body: plain("suh"),
            }
        );
    }

    #[test]
    fn mentions_are_whole_words_in_any_case() {
        assert_eq!(
            word_ranges("hey Faux, fauxfox and FAUX!", &["faux"]),
            [4..8, 22..26]
        );
        // Overlapping keywords merge; phrases work; empty keywords match nothing.
        assert_eq!(
            word_ranges("the build team meets", &["build", "build team", ""]),
            [4..14]
        );
        assert!(word_ranges("faux_alt said hi", &["faux"]).is_empty());
    }

    #[test]
    fn own_lines_and_notes_never_mention() {
        let line = |nick: &str, body: &str| Kind::Player {
            plain_name: nick.into(),
            name: plain(nick),
            body: plain(body),
        };
        assert_eq!(
            mentions(&line("Steve", "hi Faux"), "Faux", &["faux"]),
            [3..7]
        );
        assert!(mentions(&line("faux", "I am Faux"), "Faux", &["faux"]).is_empty());
        assert_eq!(
            mentions(
                &Kind::Server(plain("[Broadcast] Faux won")),
                "Faux",
                &["faux"]
            ),
            [12..16]
        );
        assert!(mentions(&Kind::Joined(plain("Faux")), "Faux", &["faux"]).is_empty());
        assert!(mentions(&Kind::Note("Connected as Faux".into()), "Faux", &["faux"]).is_empty());
    }
}
