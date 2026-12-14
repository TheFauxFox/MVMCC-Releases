//! 1.20.2 to 1.20.4's scoreboard and boss bar packets. Text is JSON in 1.20.2 and NBT
//! after; from 1.20.3 a score is its own packet, with an optional display name and
//! number format.

use mvmcc_common::{BossBars, BossOp, NumberFormat, Scoreboard, Text};
use mvmcc_proto::{ProtoError, Reader};

use super::read_component_spans;

/// The longest name a scoreboard packet may carry.
const MAX_TEXT: usize = 4096;

fn optional_text(r: &mut Reader<'_>) -> Result<Option<Text>, ProtoError> {
    if r.bool()? {
        Ok(Some(Text::Spans(read_component_spans(r)?)))
    } else {
        Ok(None)
    }
}

fn number_format(r: &mut Reader<'_>) -> Result<Option<NumberFormat>, ProtoError> {
    if !r.bool()? {
        return Ok(None);
    }
    Ok(Some(match r.varint()? {
        0 => NumberFormat::Blank,
        1 => {
            read_component_spans(r)?; // a style: only the colours of the number
            NumberFormat::Number
        }
        2 => NumberFormat::Fixed(read_component_spans(r)?),
        _ => return Err(ProtoError::OutOfRange),
    }))
}

pub(crate) fn boss(bars: &mut BossBars, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let id = r.uuid()?;
    let op = match r.varint()? {
        0 => {
            let title = read_component_spans(&mut r)?;
            let health = r.f32()?;
            let color = r.varint()?;
            let division = r.varint()?;
            r.u8()?; // flags
            BossOp::Add {
                title,
                health,
                color,
                division,
            }
        }
        1 => BossOp::Remove,
        2 => BossOp::Health(r.f32()?),
        3 => BossOp::Title(read_component_spans(&mut r)?),
        4 => BossOp::Style {
            color: r.varint()?,
            division: r.varint()?,
        },
        _ => BossOp::Flags,
    };
    bars.apply(id, op);
    Ok(())
}

/// `formats`: from 1.20.3 an objective carries a number format.
pub(crate) fn objective(
    board: &mut Scoreboard,
    body: &[u8],
    formats: bool,
) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let name = r.string(MAX_TEXT)?;
    match r.u8()? {
        0 | 2 => {
            let title = read_component_spans(&mut r)?;
            r.varint()?; // type
            let format = if formats {
                number_format(&mut r)?.unwrap_or_default()
            } else {
                NumberFormat::Number
            };
            board.set_objective(&name, Text::Spans(title), format);
        }
        1 => board.remove_objective(&name),
        _ => {}
    }
    Ok(())
}

pub(crate) fn display(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let slot = r.varint()?;
    board.display(slot, &r.string(MAX_TEXT)?);
    Ok(())
}

/// 1.20.2: owner, action, objective, value.
pub(crate) fn score_old(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let owner = r.string(MAX_TEXT)?;
    let action = r.varint()?;
    let objective = r.string(MAX_TEXT)?;
    if action == 1 {
        board.remove_score(
            &owner,
            (!objective.is_empty()).then_some(objective.as_str()),
        );
    } else {
        board.set_score(&owner, &objective, r.varint()?, None, None);
    }
    Ok(())
}

/// 1.20.3: owner, objective, value, display name, number format.
pub(crate) fn score(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let owner = r.string(MAX_TEXT)?;
    let objective = r.string(MAX_TEXT)?;
    let value = r.varint()?;
    let display = optional_text(&mut r)?;
    let format = number_format(&mut r)?;
    board.set_score(&owner, &objective, value, display, format);
    Ok(())
}

pub(crate) fn reset_score(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let owner = r.string(MAX_TEXT)?;
    let objective = if r.bool()? {
        Some(r.string(MAX_TEXT)?)
    } else {
        None
    };
    board.remove_score(&owner, objective.as_deref());
    Ok(())
}

pub(crate) fn team(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let name = r.string(MAX_TEXT)?;
    let mode = r.u8()?;
    if mode == 1 {
        board.remove_team(&name);
        return Ok(());
    }
    if mode == 0 || mode == 2 {
        read_component_spans(&mut r)?; // display name
        r.u8()?; // friendly fire flags
        r.string(MAX_TEXT)?; // name tag visibility
        r.string(MAX_TEXT)?; // collision rule
        r.varint()?; // colour
        let prefix = read_component_spans(&mut r)?;
        let suffix = read_component_spans(&mut r)?;
        board.set_team(&name, Text::Spans(prefix), Text::Spans(suffix));
    }
    if matches!(mode, 0 | 3 | 4) {
        let count = usize::try_from(r.varint()?).map_err(|_| ProtoError::OutOfRange)?;
        if count > r.remaining() {
            return Err(ProtoError::OutOfRange);
        }
        let players = (0..count)
            .map(|_| r.string(MAX_TEXT))
            .collect::<Result<Vec<_>, _>>()?;
        if mode == 4 {
            board.remove_members(&name, &players);
        } else {
            board.add_members(&name, players);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::with_text_format;
    use mvmcc_chat::spans_to_plain;
    use mvmcc_proto::Writer;

    /// A string tag as a nameless network NBT root.
    fn nbt_text(w: &mut Writer, text: &str) {
        w.u8(8);
        w.i16(text.len() as i16);
        w.bytes(text.as_bytes());
    }

    #[test]
    fn a_1_20_3_sidebar_with_blank_numbers() {
        let mut board = Scoreboard::default();
        let mut w = Writer::new();
        w.string("side");
        w.u8(0);
        nbt_text(&mut w, "Title");
        w.varint(0);
        w.bool(false);
        with_text_format(false, || objective(&mut board, &w.into_vec(), true)).unwrap();
        let mut w = Writer::new();
        w.varint(1);
        w.string("side");
        display(&mut board, &w.into_vec()).unwrap();
        let mut w = Writer::new();
        w.string("zed");
        w.string("side");
        w.varint(3);
        w.bool(true);
        nbt_text(&mut w, "Zed!");
        w.bool(true);
        w.varint(0);
        with_text_format(false, || score(&mut board, &w.into_vec())).unwrap();
        let side = board.update().unwrap().unwrap();
        assert_eq!(spans_to_plain(&side.title), "Title");
        assert_eq!(spans_to_plain(&side.lines[0].spans), "Zed!");
        assert_eq!(side.lines[0].score, None);
        let mut w = Writer::new();
        w.string("zed");
        w.bool(false);
        reset_score(&mut board, &w.into_vec()).unwrap();
        assert!(board.update().unwrap().unwrap().lines.is_empty());
    }

    #[test]
    fn a_1_20_2_json_score_and_team() {
        let mut board = Scoreboard::default();
        let mut w = Writer::new();
        w.string("side");
        w.u8(0);
        w.string(r#"{"text":"Old"}"#);
        w.varint(0);
        with_text_format(true, || objective(&mut board, &w.into_vec(), false)).unwrap();
        let mut w = Writer::new();
        w.string("t");
        w.u8(0);
        w.string(r#"{"text":"t"}"#);
        w.u8(0);
        w.string("always");
        w.string("never");
        w.varint(0);
        w.string(r#"{"text":"> "}"#);
        w.string(r#"{"text":""}"#);
        w.varint(1);
        w.string("zed");
        with_text_format(true, || team(&mut board, &w.into_vec())).unwrap();
        let mut w = Writer::new();
        w.varint(1);
        w.string("side");
        display(&mut board, &w.into_vec()).unwrap();
        let mut w = Writer::new();
        w.string("zed");
        w.varint(0);
        w.string("side");
        w.varint(4);
        score_old(&mut board, &w.into_vec()).unwrap();
        let side = board.update().unwrap().unwrap();
        assert_eq!(spans_to_plain(&side.lines[0].spans), "> zed");
    }

    #[test]
    fn a_boss_bar_in_nbt() {
        let mut bars = BossBars::default();
        let mut w = Writer::new();
        w.uuid(&[3; 16]);
        w.varint(0);
        nbt_text(&mut w, "Wither");
        w.f32(0.5);
        w.varint(5);
        w.varint(0);
        w.u8(2);
        with_text_format(false, || boss(&mut bars, &w.into_vec())).unwrap();
        let now = bars.update().unwrap();
        assert_eq!(spans_to_plain(&now[0].title), "Wither");
    }

    #[test]
    fn truncated_packets_are_errors() {
        let mut board = Scoreboard::default();
        assert!(score(&mut board, &[2, b'a']).is_err());
        assert!(team(&mut board, &[0]).is_err());
    }
}
