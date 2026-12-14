//! Per-tab connection state and chat line classification.

use iced::Color;
use std::collections::HashMap;
use std::ops::Range;

use mvmcc_chat::{Click, Span, spans_to_plain};
use mvmcc_core::{Backoff, BossBar, ChatSender, STABLE_AFTER, Sidebar};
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

/// Characters kept of one incoming line. Core allows a line 256 KiB; 10,000 of those
/// would be gigabytes in a tab and in the chat log. Real chat is a few hundred.
pub const MAX_LINE_CHARS: usize = 4096;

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

impl Incoming {
    /// The line cut to `MAX_LINE_CHARS` and ended with a mark, if it was longer.
    pub fn capped(mut self) -> Self {
        let mut left = MAX_LINE_CHARS;
        let mut keep = 0;
        for span in &mut self.spans {
            keep += 1;
            let count = span.text.chars().count();
            if count > left {
                let end = span
                    .text
                    .char_indices()
                    .nth(left)
                    .map_or(span.text.len(), |(i, _)| i);
                span.text.truncate(end);
                self.spans.truncate(keep);
                self.spans.push(Span {
                    text: " [cut: line too long]".into(),
                    ..Span::default()
                });
                self.content = None;
                return self;
            }
            left -= count;
        }
        self
    }
}

impl Incoming {
    /// Plain-text http(s) addresses made clickable; spans that already click are left alone.
    pub fn linked(mut self) -> Self {
        let mut out = Vec::with_capacity(self.spans.len());
        for span in self.spans {
            if span.click.is_some() || !span.text.contains("http") {
                out.push(span);
                continue;
            }
            let mut rest = span.text.as_str();
            while let Some((start, end)) = find_url(rest) {
                if start > 0 {
                    out.push(Span {
                        text: rest[..start].to_string(),
                        ..span.clone()
                    });
                }
                out.push(Span {
                    text: rest[start..end].to_string(),
                    underlined: true,
                    click: Some(Click::OpenUrl(rest[start..end].to_string())),
                    ..span.clone()
                });
                rest = &rest[end..];
            }
            if !rest.is_empty() {
                out.push(Span {
                    text: rest.to_string(),
                    ..span.clone()
                });
            }
        }
        self.spans = out;
        self
    }
}

/// The first `http://` or `https://` address in `text`, without the punctuation that
/// usually follows one in a sentence.
fn find_url(text: &str) -> Option<(usize, usize)> {
    let start = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| {
            text.match_indices(scheme)
                .find(|(i, _)| {
                    text[..*i]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !c.is_alphanumeric())
                })
                .map(|(i, _)| i)
        })
        .min()?;
    let len = text[start..]
        .find(|c: char| c.is_whitespace() || c.is_control())
        .unwrap_or(text.len() - start);
    let mut end = start + len;
    while let Some(c) = text[start..end].chars().next_back() {
        let unmatched_close = match c {
            ')' => text[start..end].matches('(').count() < text[start..end].matches(')').count(),
            ']' => text[start..end].matches('[').count() < text[start..end].matches(']').count(),
            _ => false,
        };
        if matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '>') || unmatched_close {
            end -= c.len_utf8();
        } else {
            break;
        }
    }
    let scheme = if text[start..].starts_with("https://") {
        8
    } else {
        7
    };
    (end > start + scheme).then_some((start, end))
}

/// Vanilla's private-message chat types: `/msg` to us, and the echo of ours.
pub const WHISPER_IN: &str = "minecraft:msg_command_incoming";
pub const WHISPER_OUT: &str = "minecraft:msg_command_outgoing";
const WHISPER_TYPES: [&str; 2] = [WHISPER_IN, WHISPER_OUT];

/// What may end the nick part of a line, after the sender's name: `Faux: hi`,
/// `<Faux> hi`, `[Rank] Faux [Suffix] » hi`, `Faux | hi`.
const SEPARATORS: [&str; 11] = [
    ": ", "> ", "» ", "| ", " - ", "→ ", "› ", "➤ ", "➜ ", "▶ ", "❯ ",
];
/// The separators that mark a message as begun (`|` and the rest also divide rank tags).
const SPEECH: [&str; 3] = [": ", "> ", "» "];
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
    ///    server text): find the sender's name or a listed player's, by account name or
    ///    tab-list display name, and split at the first separator after it. A plugin may
    ///    send chat with no sender, or one that isn't in the line, so listed players
    ///    count for player messages too.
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
            let shown = shown_names(players);
            let mut names = listed_names(players, &shown);
            if let Some(s) = &msg.sender {
                for alias in [&s.name, &s.display] {
                    names.push(Name::sender(alias, &s.name));
                }
            }
            if let Some(kind) = split_after_name(&spans, &plain, &names) {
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
        let shown = shown_names(players);
        split_after_name(&spans, &plain, &listed_names(players, &shown))
            .unwrap_or(Kind::Server(spans))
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

/// A way a player may be written in a line.
struct Name<'a> {
    /// What to look for.
    alias: &'a str,
    /// The name the line is filed under (mentions and the ignore list go by it).
    player: &'a str,
    /// From the tab list, not the message's own sender.
    listed: bool,
}

impl<'a> Name<'a> {
    fn sender(alias: &'a str, player: &'a str) -> Self {
        Name {
            alias,
            player,
            listed: false,
        }
    }
}

/// The tab-list display names as plain text, in the players' order.
fn shown_names(players: &[ListedPlayer]) -> Vec<String> {
    players.iter().map(|p| spans_to_plain(&p.spans)).collect()
}

fn listed_names<'a>(players: &'a [ListedPlayer], shown: &'a [String]) -> Vec<Name<'a>> {
    players
        .iter()
        .zip(shown)
        .flat_map(|(p, shown)| {
            [p.name.as_str(), shown.as_str()].map(|alias| Name {
                alias,
                player: &p.name,
                listed: true,
            })
        })
        .collect()
}

/// Rule 2: the earliest whole-word occurrence of one of `names` near the start that has a
/// separator shortly after it; the line splits there.
fn split_after_name(spans: &[Span], plain: &str, names: &[Name]) -> Option<Kind> {
    let mut found: Vec<(usize, usize, &Name)> = names
        .iter()
        .filter_map(|n| find_name(plain, n.alias).map(|at| (at.start, at.end, n)))
        // A listed player named after a message has started is being talked about,
        // not talking.
        .filter(|(start, _, n)| {
            let before = &plain[..*start];
            *start <= MAX_PREFIX && !(n.listed && SPEECH.iter().any(|s| before.contains(s)))
        })
        .collect();
    // At the same place the sender's own entry wins, then the longer match.
    found.sort_by_key(|(start, end, n)| (*start, n.listed, std::cmp::Reverse(*end)));
    found.into_iter().find_map(|(_, after, name)| {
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
            plain_name: name.player.to_string(),
            name: slice_spans(spans, 0, nick_end),
            body: slice_spans(spans, body_start, plain.len()),
        })
    })
}

/// Where `name` first appears in `text` as whole words. Its words may be spaced
/// differently there: a format such as `{PREFIX} {NICKNAME}` doubles the space that a
/// prefix already ends with.
fn find_name(text: &str, name: &str) -> Option<Range<usize>> {
    let mut words = name.split_whitespace();
    let first = words.next()?;
    let rest: Vec<&str> = words.collect();
    word_starts(text, first).find_map(|start| {
        let mut end = start + first.len();
        for word in &rest {
            let tail = &text[end..];
            let next = tail.trim_start();
            let head = next.get(..word.len())?;
            if next.len() == tail.len() || !head.eq_ignore_ascii_case(word) {
                return None;
            }
            end += tail.len() - next.len() + word.len();
        }
        let after = text[end..].chars().next();
        (!after.is_some_and(is_name_char)).then_some(start..end)
    })
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Every occurrence of `word` in `text` (ASCII case-insensitive) where it isn't part of a
/// longer name: the characters around it are not letters, digits or `_`.
fn word_starts<'a>(text: &'a str, word: &str) -> impl Iterator<Item = usize> + 'a {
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
            if !before.is_some_and(is_name_char) && !after.is_some_and(is_name_char) {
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
    pub at: chrono::NaiveTime,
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
    /// The server's action bar and when it arrived; shown above the chat box, never logged.
    pub overlay: Option<(Vec<Span>, std::time::Instant)>,
    /// The server's boss bars, in the order it added them.
    pub bars: Vec<BossBar>,
    /// The scoreboard objective the server shows at the side.
    pub sidebar: Option<Sidebar>,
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
    /// No unread dot and no notification from this tab until unmuted (this run only).
    pub muted: bool,
    /// Id of the first line that came in after the tab was last in front, which the
    /// log marks with "New messages".
    pub divider: Option<u64>,
    /// The next line from the background starts a new divider.
    pub divider_armed: bool,
    /// When lines went out lately, and lines waiting so a burst can't earn a spam kick.
    pub sent_at: std::collections::VecDeque<Instant>,
    pub outbox: std::collections::VecDeque<String>,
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
        self.overlay = None;
        self.bars.clear();
        self.sidebar = None;
        self.sent_at.clear();
        if !self.outbox.is_empty() {
            let note = format!("{} queued line(s) were not sent.", self.outbox.len());
            self.outbox.clear();
            self.push(Kind::Note(note));
        }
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
            at: chrono::Local::now().time(),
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
    fn plain_text_addresses_become_links_and_the_text_stays_the_same() {
        let line = |text: &str| Incoming {
            spans: vec![Span {
                text: text.into(),
                color: Some(0xff0000),
                ..Span::default()
            }],
            target: None,
            from_player: true,
            sender: None,
            content: Some(0..text.len()),
            chat_type: None,
        };
        let text = "<Steve> see (https://example.com/a_(b)). and http://x.net, ok https:// no";
        let linked = line(text).linked();
        let plain: String = linked.spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(plain, text);
        let urls: Vec<_> = linked
            .spans
            .iter()
            .filter_map(|s| match &s.click {
                Some(Click::OpenUrl(url)) => Some(url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(urls, ["https://example.com/a_(b)", "http://x.net"]);
        assert!(linked.spans.iter().all(|s| s.color == Some(0xff0000)));
        assert_eq!(linked.content, Some(0..text.len()));

        let mut already = line("go https://a.example/x");
        already.spans[0].click = Some(Click::RunCommand("/x".into()));
        assert_eq!(already.linked().spans.len(), 1);
        assert_eq!(line("ahttps://nope.net").linked().spans.len(), 1);
    }

    #[test]
    fn a_huge_line_is_cut_and_a_normal_one_is_not() {
        let span = |text: String| Span {
            text,
            ..Default::default()
        };
        let line = |spans| Incoming {
            spans,
            content: Some(0..3),
            ..Default::default()
        };
        let plain = |line: &Incoming| spans_to_plain(&line.spans);
        let normal = line(vec![span("hello".into()), span(" world".into())]).capped();
        assert_eq!(plain(&normal), "hello world");
        assert_eq!(normal.content, Some(0..3));
        // Spread over spans, in multi-byte characters: cut on a character boundary.
        let big = line(vec![
            span("\u{e9}".repeat(MAX_LINE_CHARS - 10)),
            span("\u{e9}".repeat(1_000_000)),
            span("never kept".into()),
        ])
        .capped();
        let text = plain(&big);
        assert!(text.starts_with('\u{e9}'));
        assert!(text.ends_with("[cut: line too long]"));
        assert!(text.chars().count() < MAX_LINE_CHARS + 30, "{}", text.len());
        assert!(!text.contains("never"));
        assert_eq!(big.content, None);
    }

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

    #[test]
    fn player_messages_also_split_after_a_listed_name() {
        let players = [listed("FauxDev"), listed("Alex")];
        let line = "Member | FauxDev » :3";
        // No sender, or one that isn't in the line: the tab list still places the split.
        for incoming in [player(plain(line)), sent(line, "Server", None)] {
            let kind = Kind::from_chat(incoming, &players);
            assert!(
                matches!(&kind, Kind::Player { plain_name, .. } if plain_name == "FauxDev"),
                "{kind:?}"
            );
            assert_eq!(split(kind), pair("Member | FauxDev »", ":3"));
        }
    }

    #[test]
    fn display_names_match_however_they_are_spaced() {
        // Paper + EssentialsX with a nickname: the line has two spaces after the prefix,
        // the display name one, and the account name isn't in it.
        let line = "Member |  Foxy : hello there";
        let mut incoming = sent(line, "FauxDev", Some(line));
        incoming.sender.as_mut().unwrap().display = "Member | Foxy".into();
        let kind = Kind::from_chat(incoming, &[]);
        assert!(matches!(&kind, Kind::Player { plain_name, .. } if plain_name == "FauxDev"));
        assert_eq!(split(kind), pair("Member |  Foxy :", "hello there"));
        // The same from the tab list, for server text.
        let mut nicked = listed("FauxDev");
        nicked.spans = plain("Member | Foxy");
        let kind = Kind::from_chat(system(plain("Member | Foxy » hi")), &[nicked]);
        assert!(matches!(&kind, Kind::Player { plain_name, .. } if plain_name == "FauxDev"));
        assert_eq!(split(kind), pair("Member | Foxy »", "hi"));
    }

    #[test]
    fn a_listed_name_inside_a_message_does_not_take_the_line() {
        // The speaker goes by a nickname nothing tells us: the line stays whole.
        for line in ["[Member] Foxy: hey Alex: look", "Member » Foxy » Alex | hi"] {
            for incoming in [system(plain(line)), sent(line, "FauxDev", Some(line))] {
                assert!(
                    matches!(
                        Kind::from_chat(incoming, &[listed("Alex")]),
                        Kind::Server(_)
                    ),
                    "{line}"
                );
            }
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
