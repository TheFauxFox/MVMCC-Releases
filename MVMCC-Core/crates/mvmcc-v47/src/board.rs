//! 1.8's scoreboard packets: text is plain strings, with `§` codes. There are no boss
//! bar packets in this version.

use mvmcc_common::{NumberFormat, Scoreboard, Text};
use mvmcc_proto::{ProtoError, Reader};

/// The longest string a scoreboard packet may carry.
const MAX_TEXT: usize = 4096;

pub(crate) fn objective(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let name = r.string(MAX_TEXT)?;
    match r.u8()? {
        0 | 2 => {
            let title = r.string(MAX_TEXT)?;
            board.set_objective(&name, Text::Legacy(title), NumberFormat::Number);
        }
        1 => board.remove_objective(&name),
        _ => {}
    }
    Ok(())
}

pub(crate) fn display(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let slot = i32::from(r.u8()?);
    board.display(slot, &r.string(MAX_TEXT)?);
    Ok(())
}

pub(crate) fn score(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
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

pub(crate) fn team(board: &mut Scoreboard, body: &[u8]) -> Result<(), ProtoError> {
    let mut r = Reader::new(body);
    let name = r.string(MAX_TEXT)?;
    let mode = r.u8()?;
    if mode == 1 {
        board.remove_team(&name);
        return Ok(());
    }
    if mode == 0 || mode == 2 {
        let _display = r.string(MAX_TEXT)?;
        let prefix = r.string(MAX_TEXT)?;
        let suffix = r.string(MAX_TEXT)?;
        r.u8()?; // friendly fire flags
        r.string(MAX_TEXT)?; // name tag visibility
        r.u8()?; // colour
        board.set_team(&name, Text::Legacy(prefix), Text::Legacy(suffix));
    }
    if matches!(mode, 0 | 3 | 4) {
        let count = r.varint()?;
        let count = usize::try_from(count).map_err(|_| ProtoError::OutOfRange)?;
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
    use mvmcc_chat::spans_to_plain;
    use mvmcc_proto::Writer;

    #[test]
    fn a_sidebar_with_a_team_decorated_line() {
        let mut board = Scoreboard::default();
        let mut w = Writer::new();
        w.string("side");
        w.u8(0);
        w.string("\u{a7}eTitle");
        w.string("integer");
        objective(&mut board, &w.into_vec()).unwrap();
        let mut w = Writer::new();
        w.u8(1);
        w.string("side");
        display(&mut board, &w.into_vec()).unwrap();
        let mut w = Writer::new();
        w.string("t");
        w.u8(0);
        w.string("t");
        w.string("Kills: ");
        w.string("");
        w.u8(0);
        w.string("always");
        w.u8(0);
        w.varint(1);
        w.string("zed");
        team(&mut board, &w.into_vec()).unwrap();
        let mut w = Writer::new();
        w.string("zed");
        w.varint(0);
        w.string("side");
        w.varint(7);
        score(&mut board, &w.into_vec()).unwrap();
        let side = board.update().unwrap().unwrap();
        assert_eq!(spans_to_plain(&side.title), "Title");
        assert_eq!(spans_to_plain(&side.lines[0].spans), "Kills: zed");
        assert_eq!(side.lines[0].score.as_deref(), Some("7"));
    }

    #[test]
    fn truncated_packets_are_errors() {
        let mut board = Scoreboard::default();
        assert!(objective(&mut board, &[3, b'a']).is_err());
        assert!(team(&mut board, &[0]).is_err());
        let mut w = Writer::new();
        w.string("t");
        w.u8(3);
        w.varint(1_000_000);
        assert!(team(&mut board, &w.into_vec()).is_err());
    }
}
