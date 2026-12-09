//! Standing, falling and answering teleports, as far as the server cares.
//!
//! The client reports every tick. We load no blocks, so we step down like a falling
//! player and the server, which has them, teleports us back when a step would put us in
//! the ground. A player left hanging is kicked for flying after 80 ticks.

use mvmcc_proto::{Reader, Writer};

use mvmcc_common::SessionError;

/// While standing still, test for ground this often (in ticks).
const PROBE_TICKS: u32 = 20;
/// Below this we stop falling: past the void, with nothing left to land on.
const VOID_FLOOR: f64 = -256.0;
/// The server answers a rejected step with a teleport to where it last saw us, which
/// may be a few steps back by the time it arrives.
const TOUCHDOWN_RANGE: f64 = 2.0;

pub(crate) struct Motion {
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    have_pos: bool,
    pub chunks_loaded: bool,
    /// Game mode id (3 = spectator).
    pub game_mode: i32,
    pub flying: bool,
    vy: f64,
    grounded: bool,
    grounded_ticks: u32,
    falling: bool,
}

impl Motion {
    pub(crate) fn new() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            have_pos: false,
            chunks_loaded: false,
            game_mode: 0,
            flying: false,
            vy: 0.0,
            grounded: false,
            grounded_ticks: 0,
            falling: false,
        }
    }

    /// After a respawn or dimension change: wait to be placed again.
    pub(crate) fn new_world(&mut self) {
        self.have_pos = false;
        self.falling = false;
        self.grounded = false;
        self.vy = 0.0;
    }

    /// Takes a `player_position` and returns the confirmation of its teleport id, then the
    /// position-and-look. The server ignores our movement until it has the confirmation.
    pub(crate) fn teleport(&mut self, body: &[u8]) -> Result<(Vec<u8>, Vec<u8>), SessionError> {
        let mut r = Reader::new(body);
        let (x, y, z) = (r.f64()?, r.f64()?, r.f64()?);
        let (yaw, pitch) = (r.f32()?, r.f32()?);
        let relative = r.u8()?;
        let mut confirm = Writer::new();
        confirm.varint(r.varint()?);
        let x = if relative & 1 != 0 { self.x + x } else { x };
        let y = if relative & 2 != 0 { self.y + y } else { y };
        let z = if relative & 4 != 0 { self.z + z } else { z };
        let yaw = if relative & 8 != 0 {
            self.yaw + yaw
        } else {
            yaw
        };
        let pitch = if relative & 16 != 0 {
            self.pitch + pitch
        } else {
            pitch
        };
        // Put back a little above where we had stepped: that is the ground.
        let landed = self.falling && y >= self.y - 0.01 && y - self.y <= TOUCHDOWN_RANGE;
        (self.x, self.y, self.z) = (x, y, z);
        (self.yaw, self.pitch) = (yaw, pitch);
        self.have_pos = true;
        self.falling = false;
        self.grounded = landed;
        self.grounded_ticks = 0;
        self.vy = 0.0;
        log::debug!(
            "teleport to {x:.2} {y:.2} {z:.2}{}",
            if landed { " (landed)" } else { "" }
        );
        let mut out = Writer::new();
        out.f64(x);
        out.f64(y);
        out.f64(z);
        out.f32(yaw);
        out.f32(pitch);
        out.bool(landed);
        Ok((confirm.into_vec(), out.into_vec()))
    }

    /// This tick's movement packet: a step down while falling, else "still here".
    pub(crate) fn tick(&mut self, dead: bool) -> Option<(&'static str, Vec<u8>)> {
        if !self.have_pos {
            return None;
        }
        let gravity = !dead
            && self.chunks_loaded
            && self.game_mode != 3
            && !self.flying
            && self.y >= VOID_FLOOR;
        if gravity && self.grounded {
            self.grounded_ticks += 1;
            if self.grounded_ticks >= PROBE_TICKS {
                // Is the ground still there? If so the server puts us back.
                self.grounded_ticks = 0;
                self.grounded = false;
                self.vy = 0.0;
            }
        }
        let mut out = Writer::new();
        if !gravity || self.grounded {
            out.bool(self.grounded);
            return Some(("minecraft:move_player_status_only", out.into_vec()));
        }
        self.vy = (self.vy - 0.08) * 0.98;
        self.falling = true;
        self.y += self.vy;
        out.f64(self.x);
        out.f64(self.y);
        out.f64(self.z);
        out.bool(false);
        Some(("minecraft:move_player_pos", out.into_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn teleport(y: f64) -> Vec<u8> {
        let mut out = Writer::new();
        for v in [1.0, y, 2.0] {
            out.f64(v);
        }
        out.f32(0.0);
        out.f32(0.0);
        out.u8(0);
        out.varint(7); // teleport id
        out.into_vec()
    }

    #[test]
    fn falls_until_put_back_then_stands() {
        let mut motion = Motion::new();
        assert!(motion.tick(false).is_none(), "nothing before a position");
        motion.teleport(&teleport(70.0)).unwrap();
        motion.chunks_loaded = true;
        let (name, _) = motion.tick(false).unwrap();
        assert_eq!(name, "minecraft:move_player_pos");
        // The server refuses the step: we are on the ground.
        let (confirm, reply) = motion.teleport(&teleport(70.0)).unwrap();
        assert_eq!(confirm, [7]);
        assert_eq!(reply.last(), Some(&1), "on ground");
        for _ in 1..PROBE_TICKS {
            let (name, body) = motion.tick(false).unwrap();
            assert_eq!(name, "minecraft:move_player_status_only");
            assert_eq!(body, [1]);
        }
        let (name, _) = motion.tick(false).unwrap();
        assert_eq!(name, "minecraft:move_player_pos", "probes for ground");
    }

    #[test]
    fn spectators_do_not_fall() {
        let mut motion = Motion::new();
        motion.teleport(&teleport(70.0)).unwrap();
        motion.chunks_loaded = true;
        motion.game_mode = 3;
        let (name, _) = motion.tick(false).unwrap();
        assert_eq!(name, "minecraft:move_player_status_only");
    }
}
