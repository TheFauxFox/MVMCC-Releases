mod events;
mod format;
mod lang;
mod parse;
mod style;

use std::sync::Arc;

use mvmcc_proto::{read_nameless, Nbt, ProtoError};
use serde_json::Value;

use format::{apply_spans, apply_spans_marked};
pub use lang::{parse_lang, set_locale, with_english, LangTable};
#[cfg(test)]
use parse::java_float;
use parse::{collect_json, collect_nbt};
use style::{budgeted, Style};

/// A styled text run extracted from a Minecraft text component.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Span {
    pub text: String,
    /// RGB colour (`0xRRGGBB`), when explicitly set by the component or a `§` code.
    pub color: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    /// What to show while the pointer is over this run (`hover_event`). Item and entity
    /// hovers are rendered to text: the item's name, or the entity's name, type and UUID.
    pub hover: Option<Arc<[Span]>>,
    /// What clicking this run does (`click_event`). Actions a chat client can't act on
    /// (`change_page`, `show_dialog`, `custom`) are dropped.
    pub click: Option<Click>,
}

impl Span {
    /// True when both runs look and behave the same, so their text can be joined.
    pub fn same_style(&self, other: &Span) -> bool {
        self.color == other.color
            && self.bold == other.bold
            && self.italic == other.italic
            && self.underlined == other.underlined
            && self.strikethrough == other.strikethrough
            && self.hover == other.hover
            && self.click == other.click
    }
}

/// A `click_event` a chat client can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Click {
    OpenUrl(String),
    RunCommand(String),
    SuggestCommand(String),
    CopyToClipboard(String),
}

/// Reads one network NBT component (nameless root tag, as `NbtIo.readAnyTag` writes it) and
/// returns the plain text plus how many bytes were consumed.
pub fn plain_text(bytes: &[u8]) -> Result<(String, usize), ProtoError> {
    let (spans, n) = styled_text(bytes)?;
    Ok((spans_to_plain(&spans), n))
}

/// Reads one network NBT component and returns its styled spans plus how many bytes were consumed.
pub fn styled_text(bytes: &[u8]) -> Result<(Vec<Span>, usize), ProtoError> {
    let (nbt, n) = read_nameless(bytes)?;
    let mut spans = Vec::new();
    budgeted(|| collect_nbt(&nbt, Style::default(), &mut spans));
    Ok((spans, n))
}

/// The root translation key of a network NBT component (`{"translate": ...}`), if it
/// has one: what the text means, whatever language it's shown in.
pub fn translation_key(bytes: &[u8]) -> Option<String> {
    match read_nameless(bytes).ok()?.0 {
        Nbt::Compound(fields) => fields.into_iter().find_map(|(name, value)| match value {
            Nbt::String(key) if name == "translate" => Some(key),
            _ => None,
        }),
        _ => None,
    }
}

pub fn plain_json(text: &str) -> Option<String> {
    styled_json(text).map(|spans| spans_to_plain(&spans))
}

pub fn styled_json(text: &str) -> Option<Vec<Span>> {
    let value: Value = serde_json::from_str(text).ok()?;
    let mut spans = Vec::new();
    budgeted(|| collect_json(&value, Style::default(), &mut spans));
    Some(spans)
}

pub fn spans_to_plain(spans: &[Span]) -> String {
    let mut out = String::new();
    for span in spans {
        out.push_str(&span.text);
    }
    out
}

/// Formats a translation key with arguments the way the vanilla client does. A key that
/// isn't in the language file is used as the format string itself, which is how servers
/// define custom chat decorations such as `"<%s> %s"` or `"%s"`.
pub fn format_translation(key: &str, args: &[Vec<Span>]) -> Vec<Span> {
    let mut out = Vec::new();
    let pattern = lang::lookup(key);
    budgeted(|| {
        apply_spans(
            pattern.as_deref().unwrap_or(key),
            args,
            &Style::default(),
            &mut out,
        )
    });
    out
}

/// `format_translation`, plus the byte range of argument `mark` in the result's plain
/// text (where the pattern first uses it), or `None` if the pattern doesn't use it.
pub fn format_translation_marked(
    key: &str,
    args: &[Vec<Span>],
    mark: usize,
) -> (Vec<Span>, Option<std::ops::Range<usize>>) {
    let mut out = Vec::new();
    let pattern = lang::lookup(key);
    let range = budgeted(|| {
        apply_spans_marked(
            pattern.as_deref().unwrap_or(key),
            args,
            &Style::default(),
            &mut out,
            Some(mark),
        )
    });
    (out, range)
}

#[cfg(test)]
mod tests {
    use crate::style::MAX_OUTPUT;

    /// `{"translate":"<pattern>","with":[<inner>]}` wrapped `depth` times around `inner`.
    fn nested(pattern: &str, depth: usize, inner: &str) -> String {
        let mut json = inner.to_string();
        for _ in 0..depth {
            json = format!(r#"{{"translate":"zz.none","fallback":"{pattern}","with":[{json}]}}"#);
        }
        json
    }

    #[test]
    fn a_repeated_argument_can_not_blow_up() {
        // Ten copies per level, twelve levels: 10^12 characters if expanded in full,
        // from under a kilobyte.
        let json = nested(&"%1$s".repeat(10), 12, r#"{"text":"x"}"#);
        assert!(json.len() < 1200);
        let started = std::time::Instant::now();
        let plain = plain_json(&json).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // The copies made on the way out count too, so a bomb may come out empty.
        assert!(plain.len() <= MAX_OUTPUT, "{}", plain.len());
        assert!(plain.bytes().all(|b| b == b'x'));
        // The budget is per component: the next one starts afresh.
        assert_eq!(plain_json(r#"{"text":"after"}"#).unwrap(), "after");
    }

    #[test]
    fn a_long_click_is_shared_not_copied_into_every_child() {
        // 20,000 children of alternating colours under one 200 KB command: copying the
        // command into each would be 4 GB.
        let command = "a".repeat(200_000);
        let children = (0..20_000)
            .map(|i| format!(r#"{{"text":"c","color":"{}"}}"#, ["red", "blue"][i % 2]))
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{"text":"","click_event":{{"action":"run_command","command":"/{command}"}},"extra":[{children}]}}"#
        );
        let started = std::time::Instant::now();
        let spans = styled_json(&json).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(spans.len() <= 2, "{} spans", spans.len());
        assert!(spans
            .iter()
            .all(|s| s.click == Some(Click::RunCommand(format!("/{command}")))));
    }

    #[test]
    fn a_translation_of_ordinary_size_is_untouched() {
        let json = nested("[%s]", 3, r#"{"text":"hi"}"#);
        assert_eq!(plain_json(&json).unwrap(), "[[[hi]]]");
    }

    use super::*;

    #[test]
    fn literal_text_component() {
        let bytes = [
            0x0A, // compound
            0x08, 0x00, 0x04, b't', b'e', b'x', b't', 0x00, 0x05, b'h', b'e', b'l', b'l', b'o',
            0x00, // end
            0x01, // overlay flag that is not part of the nbt
        ];
        let (text, n) = plain_text(&bytes).unwrap();
        assert_eq!(text, "hello");
        assert_eq!(n, bytes.len() - 1);
    }

    #[test]
    fn keybinds_and_objects_read_as_text() {
        for (component, expected) in [
            (r#"{"keybind":"key.jump"}"#, "Jump"),
            (r#"{"keybind":"key.mod.unknown"}"#, "key.mod.unknown"),
            (
                r#"{"sprite":"minecraft:item/diamond","atlas":"minecraft:blocks"}"#,
                "[item/diamond]",
            ),
            (
                r#"{"sprite":"icon/x","atlas":"mod:gui"}"#,
                "[icon/x@mod:gui]",
            ),
            (r#"{"player":"Steve"}"#, "[Steve head]"),
            (r#"{"player":{"id":[0,0,0,1]}}"#, "[unknown player head]"),
            (
                r#"{"sprite":"item/diamond","fallback":{"text":"gem"}}"#,
                "gem",
            ),
        ] {
            assert_eq!(
                plain_json(component).as_deref(),
                Some(expected),
                "{component}"
            );
        }
    }

    #[test]
    fn unknown_key_stays_visible() {
        let text = plain_json(r#"{"translate":"not.a.real.key"}"#).unwrap();
        assert_eq!(text, "not.a.real.key");
    }

    #[test]
    fn json_translate_component() {
        let text = plain_json(r#"{"translate":"multiplayer.disconnect.not_whitelisted"}"#).unwrap();
        assert_eq!(text, "You are not white-listed on this server!");
    }

    #[test]
    fn join_message_keeps_the_sentence() {
        let text =
            plain_json(r#"{"translate":"multiplayer.player.joined","with":[{"text":"Mvmcc"}]}"#)
                .unwrap();
        assert_eq!(text, "Mvmcc joined the game");
    }

    #[test]
    fn nbt_join_message_keeps_the_sentence() {
        let mut bytes = Vec::new();
        bytes.push(0x0A);
        nbt_string(&mut bytes, "translate", "multiplayer.player.joined");
        bytes.push(0x09);
        nbt_name(&mut bytes, "with");
        bytes.push(0x0A);
        bytes.extend_from_slice(&1i32.to_be_bytes());
        nbt_string(&mut bytes, "text", "Mvmcc");
        bytes.push(0x00);
        bytes.push(0x00);
        let (text, n) = plain_text(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(text, "Mvmcc joined the game");
    }

    /// `/list` as vanilla 26.3 sends it: the counts are int tags, wrapped as
    /// `{"": n}` because the list also holds a text compound.
    #[test]
    fn number_arguments_are_rendered() {
        let mut bytes = vec![0x0A];
        nbt_string(&mut bytes, "translate", "commands.list.players");
        bytes.push(0x09);
        nbt_name(&mut bytes, "with");
        bytes.push(0x0A);
        bytes.extend_from_slice(&3i32.to_be_bytes());
        for n in [1i32, 20] {
            bytes.push(0x03);
            nbt_name(&mut bytes, "");
            bytes.extend_from_slice(&n.to_be_bytes());
            bytes.push(0x00);
        }
        nbt_string(&mut bytes, "text", "Mvmcc");
        bytes.push(0x00);
        bytes.push(0x00);
        let (text, n) = plain_text(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(text, "There are 1 of a max of 20 players online: Mvmcc");

        // A list of only numbers stays a plain int list.
        let mut bytes = vec![0x0A];
        nbt_string(&mut bytes, "translate", "commands.list.players");
        bytes.push(0x09);
        nbt_name(&mut bytes, "with");
        bytes.push(0x03);
        bytes.extend_from_slice(&2i32.to_be_bytes());
        bytes.extend_from_slice(&0i32.to_be_bytes());
        bytes.extend_from_slice(&5i32.to_be_bytes());
        bytes.push(0x00);
        let (text, _) = plain_text(&bytes).unwrap();
        assert_eq!(text, "There are 0 of a max of 5 players online: ");
    }

    #[test]
    fn numbers_print_the_way_java_prints_them() {
        let json = |args: &str| {
            plain_json(&format!(
                r#"{{"translate":"commands.list.players","with":{args}}}"#
            ))
            .unwrap()
        };
        assert_eq!(
            json("[3, 2.5, true]"),
            "There are 3 of a max of 2.5 players online: true"
        );
        assert_eq!(java_float(1.0), "1.0");
        assert_eq!(java_float(0.1f32 as f64), "0.10000000149011612");
        assert_eq!(java_float(1.5e10), "1.5E10");
        assert_eq!(java_float(1e7), "1.0E7");
        assert_eq!(java_float(0.0001), "1.0E-4");
        assert_eq!(java_float(f64::NAN), "NaN");
        assert_eq!(java_float(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn indexed_arguments_stay_in_order() {
        let text =
            plain_json(r#"{"translate":"death.attack.arrow","with":["Alex","Steve"]}"#).unwrap();
        assert_eq!(text, "Alex was shot by Steve");
    }

    #[test]
    fn heterogeneous_nbt_list_unwraps_empty_key_strings() {
        // { "text": "~", "extra": [ { "": "AAAAAAAAAAA" } ] }
        let mut bytes = Vec::new();
        bytes.push(0x0A);
        nbt_string(&mut bytes, "text", "~");
        bytes.push(0x09); // list
        nbt_name(&mut bytes, "extra");
        bytes.push(0x0A); // compound elements
        bytes.extend_from_slice(&1i32.to_be_bytes());
        nbt_string(&mut bytes, "", "AAAAAAAAAAA");
        bytes.push(0x00); // end element compound
        bytes.push(0x00); // end root compound
        let (text, n) = plain_text(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(text, "~AAAAAAAAAAA");
    }

    #[test]
    fn styled_json_preserves_hex_and_named_colors() {
        let spans = styled_json(
            r##"{"text":"","extra":[{"text":"~","color":"#ff5500"},{"text":"Faux","color":"gold","bold":true}]}"##,
        )
        .unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "~");
        assert_eq!(spans[0].color, Some(0xFF5500));
        assert!(!spans[0].bold);
        assert_eq!(spans[1].text, "Faux");
        assert_eq!(spans[1].color, Some(0xFFAA00));
        assert!(spans[1].bold);
    }

    #[test]
    fn legacy_section_and_hex_codes_produce_spans() {
        let spans = styled_json(r#""§x§f§f§0§0§8§8~§lFaux§r hi""#).unwrap();
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].text, "~");
        assert_eq!(spans[0].color, Some(0xFF0088));
        assert_eq!(spans[1].text, "Faux");
        assert_eq!(spans[1].color, Some(0xFF0088));
        assert!(spans[1].bold);
        assert_eq!(spans[2].text, " hi");
        assert_eq!(spans[2].color, None);
    }

    fn spans(items: &[(&str, Option<u32>)]) -> Vec<Span> {
        items
            .iter()
            .map(|(text, color)| Span {
                text: (*text).into(),
                color: *color,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn game_mode_messages_are_translated() {
        let mode = format_translation("gameMode.survival", &[]);
        assert_eq!(spans_to_plain(&mode), "Survival Mode");
        let line = format_translation("gameMode.changed", std::slice::from_ref(&mode));
        assert_eq!(
            spans_to_plain(&line),
            "Your game mode has been updated to Survival Mode"
        );
        let target = spans(&[("~AAAA", None)]);
        let other = format_translation("commands.gamemode.success.other", &[target, mode]);
        assert_eq!(
            spans_to_plain(&other),
            "Set ~AAAA's game mode to Survival Mode"
        );
    }

    #[test]
    fn every_translation_key_can_be_found() {
        for probe in ["chat.type.text", "death.attack.anvil", "gameMode.changed"] {
            assert!(lang::lookup(probe).is_some(), "{probe}");
        }
        assert!(lang::lookup("not.a.real.key").is_none());
    }

    #[test]
    fn decoration_keeps_the_sender_colours() {
        let sender = spans(&[("~Faux", Some(0xFFAA00))]);
        let content = spans(&[("hi", None)]);
        let out = format_translation("chat.type.text", &[sender, content]);
        assert_eq!(spans_to_plain(&out), "<~Faux> hi");
        assert!(out
            .iter()
            .any(|s| s.text == "~Faux" && s.color == Some(0xFFAA00)));
    }

    #[test]
    fn custom_decoration_keys_are_format_strings() {
        let sender = spans(&[("Steve", None)]);
        let content = spans(&[("hi", None)]);
        let args = [sender, content];
        assert_eq!(
            spans_to_plain(&format_translation("%s: %s", &args)),
            "Steve: hi"
        );
        // Only the sender is used, so the content is dropped, as in vanilla.
        assert_eq!(spans_to_plain(&format_translation("%s", &args)), "Steve");
        assert_eq!(
            spans_to_plain(&format_translation("%2$s <%1$s>", &args)),
            "hi <Steve>"
        );
    }

    fn hover_text(span: &Span) -> String {
        spans_to_plain(span.hover.as_deref().expect("hover"))
    }

    #[test]
    fn json_click_and_hover_events_reach_the_span() {
        let spans = styled_json(
            r#"{"text":"Go to ","extra":[{"text":"spawn","color":"gold","underlined":true,
                "click_event":{"action":"suggest_command","command":"/spawn"},
                "hover_event":{"action":"show_text","value":{"text":"Suggests /spawn","italic":true}}}]}"#,
        )
        .unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].click, None);
        assert_eq!(spans[0].hover, None);
        assert_eq!(spans[1].text, "spawn");
        assert_eq!(spans[1].click, Some(Click::SuggestCommand("/spawn".into())));
        assert_eq!(hover_text(&spans[1]), "Suggests /spawn");
        assert!(spans[1].hover.as_deref().unwrap()[0].italic);
    }

    #[test]
    fn legacy_camel_case_events_still_parse() {
        let spans = styled_json(
            r#"{"text":"site","clickEvent":{"action":"open_url","value":"https://example.com"},
                "hoverEvent":{"action":"show_text","contents":"Open it"}}"#,
        )
        .unwrap();
        assert_eq!(
            spans[0].click,
            Some(Click::OpenUrl("https://example.com".into()))
        );
        assert_eq!(hover_text(&spans[0]), "Open it");
        let copy = styled_json(
            r#"{"text":"x","clickEvent":{"action":"copy_to_clipboard","value":"abc"}}"#,
        )
        .unwrap();
        assert_eq!(copy[0].click, Some(Click::CopyToClipboard("abc".into())));
    }

    #[test]
    fn camel_case_events_in_nbt_parse_too() {
        // 1.20.3 to 1.21.4 send these in NBT.
        let text = |value: &str| Nbt::String(value.into());
        let compound = |fields: Vec<(&str, Nbt)>| {
            Nbt::Compound(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
        };
        let component = compound(vec![
            ("text", text("site")),
            (
                "clickEvent",
                compound(vec![
                    ("action", text("open_url")),
                    ("value", text("https://example.com")),
                ]),
            ),
            (
                "hoverEvent",
                compound(vec![
                    ("action", text("show_text")),
                    ("contents", text("Open it")),
                ]),
            ),
        ]);
        let mut out = Vec::new();
        parse::collect_nbt(&component, style::Style::default(), &mut out);
        assert_eq!(
            out[0].click,
            Some(Click::OpenUrl("https://example.com".into()))
        );
        assert_eq!(hover_text(&out[0]), "Open it");
    }

    #[test]
    fn unsafe_or_unusable_clicks_are_dropped() {
        for click in [
            r#"{"action":"open_url","url":"javascript:alert(1)"}"#,
            r#"{"action":"open_url","url":"file:///C:/Windows"}"#,
            r#"{"action":"change_page","page":2}"#,
            r#"{"action":"run_command"}"#,
        ] {
            let spans = styled_json(&format!(r#"{{"text":"x","click_event":{click}}}"#)).unwrap();
            assert_eq!(spans[0].click, None, "{click}");
        }
    }

    #[test]
    fn children_inherit_events_and_runs_split_where_events_change() {
        let spans = styled_json(
            r#"{"text":"a","click_event":{"action":"run_command","command":"/a"},
                "extra":["b",{"text":"c","click_event":{"action":"run_command","command":"/c"}}]}"#,
        )
        .unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "ab");
        assert_eq!(spans[0].click, Some(Click::RunCommand("/a".into())));
        assert_eq!(spans[1].text, "c");
        assert_eq!(spans[1].click, Some(Click::RunCommand("/c".into())));
    }

    #[test]
    fn translated_arguments_keep_their_own_events() {
        let spans = styled_json(
            r#"{"translate":"multiplayer.player.joined","with":[{"text":"Steve",
                "hover_event":{"action":"show_entity","id":"minecraft:player",
                "uuid":[1,2,3,4],"name":"Steve"}}]}"#,
        )
        .unwrap();
        assert_eq!(spans_to_plain(&spans), "Steve joined the game");
        assert_eq!(spans[0].text, "Steve");
        assert_eq!(
            hover_text(&spans[0]),
            "Steve\nType: Player\n00000001-0000-0002-0000-000300000004"
        );
        assert_eq!(spans[1].hover, None);
    }

    #[test]
    fn item_hovers_use_the_language_file() {
        let spans = styled_json(
            r#"{"text":"[item]","hover_event":{"action":"show_item","id":"minecraft:diamond_sword","count":2}}"#,
        )
        .unwrap();
        assert_eq!(hover_text(&spans[0]), "Diamond Sword x2");
        let legacy = styled_json(
            r#"{"text":"[item]","hoverEvent":{"action":"show_item","contents":{"id":"minecraft:stone"}}}"#,
        )
        .unwrap();
        assert_eq!(hover_text(&legacy[0]), "Stone");
    }

    #[test]
    fn legacy_section_colour_keeps_the_click() {
        let spans = styled_json(
            r#"{"text":"§aGreen §lbold","click_event":{"action":"run_command","command":"/x"}}"#,
        )
        .unwrap();
        assert!(spans
            .iter()
            .all(|s| s.click == Some(Click::RunCommand("/x".into()))));
    }

    #[test]
    fn nbt_events_parse() {
        // { text:"spawn", click_event:{action:"run_command", command:"/spawn"},
        //   hover_event:{action:"show_text", value:"Teleport"} }
        let mut bytes = vec![0x0A];
        nbt_string(&mut bytes, "text", "spawn");
        bytes.push(0x0A);
        nbt_name(&mut bytes, "click_event");
        nbt_string(&mut bytes, "action", "run_command");
        nbt_string(&mut bytes, "command", "/spawn");
        bytes.push(0x00);
        bytes.push(0x0A);
        nbt_name(&mut bytes, "hover_event");
        nbt_string(&mut bytes, "action", "show_text");
        nbt_string(&mut bytes, "value", "Teleport");
        bytes.push(0x00);
        bytes.push(0x00);
        let (spans, n) = styled_text(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(spans[0].click, Some(Click::RunCommand("/spawn".into())));
        assert_eq!(hover_text(&spans[0]), "Teleport");
    }

    #[test]
    fn marked_argument_range_points_at_the_content() {
        let sender = spans(&[("[Admin] ", Some(0xFF5555)), ("Faux", None)]);
        let content = spans(&[("héllo", None)]);
        let args = [sender, content];
        let (out, range) = format_translation_marked("chat.type.text", &args, 1);
        let plain = spans_to_plain(&out);
        assert_eq!(plain, "<[Admin] Faux> héllo");
        assert_eq!(&plain[range.unwrap()], "héllo");
        let (out, range) = format_translation_marked("%2$s <%1$s>", &args, 1);
        assert_eq!(&spans_to_plain(&out)[range.unwrap()], "héllo");
        assert_eq!(format_translation_marked("%s", &args, 1).1, None);
    }

    fn nbt_name(out: &mut Vec<u8>, name: &str) {
        let bytes = name.as_bytes();
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(bytes);
    }

    fn nbt_string(out: &mut Vec<u8>, name: &str, value: &str) {
        out.push(0x08);
        nbt_name(out, name);
        nbt_name(out, value);
    }
}
