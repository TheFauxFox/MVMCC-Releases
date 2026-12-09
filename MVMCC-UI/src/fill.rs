//! Generated chat for the memory and start-up budgets (`MVMCC_DEV_FILL=<lines per tab>`).
//! A mix like a busy server's: coloured player chat, joins and leaves, whispers, and
//! server lines with hover text.

use std::sync::Arc;

use mvmcc_chat::Span;

use crate::chat::Kind;

const NAMES: [&str; 8] = [
    "Steve",
    "Alex",
    "Notch_Fan99",
    "xXBuilderXx",
    "Kai",
    "MinerMoss",
    "Ruby",
    "TheFauxFox",
];
const WORDS: [&str; 16] = [
    "anyone", "selling", "diamonds", "at", "spawn", "the", "farm", "is", "broken", "again", "lol",
    "brb", "who", "wants", "to", "raid",
];

fn span(text: String, color: Option<u32>) -> Span {
    Span {
        text,
        color,
        ..Span::default()
    }
}

/// The `i`th generated line.
pub fn line(i: usize) -> Kind {
    let name = NAMES[i % NAMES.len()];
    let words = 4 + (i * 7) % 18;
    let body: String = (0..words)
        .map(|w| WORDS[(i * 31 + w * 17) % WORDS.len()])
        .collect::<Vec<_>>()
        .join(" ");
    match i % 10 {
        0 => Kind::Joined(vec![span(
            format!("{name} joined the game"),
            Some(0xFFFF55),
        )]),
        1 => Kind::Left(vec![span(format!("{name} left the game"), Some(0xFFFF55))]),
        2 => Kind::Whisper(vec![span(
            format!("{name} whispers to you: {body}"),
            Some(0xAAAAAA),
        )]),
        3 => {
            let hover = Arc::from(vec![span(format!("Sent by the server, line {i}"), None)]);
            Kind::Server(vec![
                span("[Server] ".into(), Some(0xFF5555)),
                Span {
                    hover: Some(hover),
                    ..span(body, Some(0x55FFFF))
                },
            ])
        }
        _ => Kind::Player {
            plain_name: name.into(),
            name: vec![
                span("[VIP] ".into(), Some(0x55FF55)),
                span(name.into(), None),
            ],
            body: vec![span(body, None)],
        },
    }
}
