//! `login` / `respawn` spawn-info decoding and vanilla gravity step.

use mvmcc_proto::Reader;

/// Reads the game mode out of a `login` (`with_header`) or `respawn` packet. Both carry
/// the same spawn info; `login` has the world list and limits in front of it.
pub(crate) fn spawn_game_mode(body: &[u8], with_header: bool) -> Option<i32> {
    let mut r = Reader::new(body);
    if with_header {
        r.i32().ok()?; // entity id
        r.bool().ok()?; // hardcore
        let worlds = r.varint().ok()?;
        if !(0..=1024).contains(&worlds) {
            return None;
        }
        for _ in 0..worlds {
            r.string(32767).ok()?;
        }
        r.varint().ok()?; // max players
        r.varint().ok()?; // view distance
        r.varint().ok()?; // simulation distance
        r.skip(3).ok()?; // reduced debug info, respawn screen, limited crafting
    }
    r.string(32767).ok()?; // dimension type
    r.string(32767).ok()?; // dimension
    r.i64().ok()?; // seed
    r.varint().ok()
}

/// Vanilla's per-tick fall: gravity, then drag. Returns the new vertical velocity.
pub(crate) fn fall_velocity(vy: f64) -> f64 {
    (vy - 0.08) * 0.98
}

#[cfg(test)]
mod tests {
    use mvmcc_proto::Writer;

    use super::*;

    #[test]
    fn game_mode_is_read_from_login_and_respawn() {
        let mut login = Writer::new();
        login.i32(7);
        login.bool(false);
        login.varint(2);
        login.string("minecraft:overworld");
        login.string("minecraft:the_end");
        login.varint(20);
        login.varint(10);
        login.varint(10);
        login.bytes(&[0, 1, 0]);
        login.string("minecraft:the_end");
        login.string("minecraft:the_end");
        login.i64(0);
        login.varint(3); // spectator
        login.bytes(&[0xFF, 0, 0]);
        assert_eq!(spawn_game_mode(&login.into_vec(), true), Some(3));

        let mut respawn = Writer::new();
        respawn.string("minecraft:overworld");
        respawn.string("minecraft:overworld");
        respawn.i64(42);
        respawn.varint(0);
        assert_eq!(spawn_game_mode(&respawn.into_vec(), false), Some(0));
        assert_eq!(spawn_game_mode(&[1, 2], true), None);
    }

    #[test]
    fn falling_matches_vanilla_gravity() {
        let mut vy = 0.0;
        vy = fall_velocity(vy);
        // The first tick is already past the server's -0.03125 "floating" threshold.
        assert!((vy + 0.0784).abs() < 1e-9);
        for _ in 0..1000 {
            vy = fall_velocity(vy);
        }
        assert!((vy + 3.92).abs() < 0.01, "terminal velocity, got {vy}");
    }
}
