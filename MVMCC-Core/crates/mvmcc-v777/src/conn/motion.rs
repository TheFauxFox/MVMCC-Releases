//! Player position, teleport acknowledgement, gravity ticks, and `client_tick_end`.

use mvmcc_data::State;
use mvmcc_proto::{Reader, Writer};

use super::Conn;
use crate::packets::spawn::fall_velocity;
use crate::SessionError;

/// While standing still, test for ground this often (in ticks). Vanilla re-sends the
/// position every 20 ticks too, and the server's float check needs 80.
const PROBE_TICKS: u32 = 20;

/// Below this we stop falling: past the void, with nothing left to land on.
const VOID_FLOOR: f64 = -256.0;

/// The server answers a rejected step with a teleport to where it last saw us. We may
/// have stepped a few more times before it arrives, so allow that much.
const TOUCHDOWN_RANGE: f64 = 2.0;

#[derive(Clone, Copy, Default)]
pub(super) struct Pos {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

/// What we know about the player's body, enough to fall like a vanilla client. We don't
/// load blocks, so the server is the only one who knows where the ground is: a downward
/// step it answers with a teleport back means we landed.
pub(super) struct Motion {
    /// A position from the server has arrived since joining.
    pub have_pos: bool,
    /// The server has finished sending chunks, so the world exists to fall in.
    pub chunks_loaded: bool,
    /// Game mode id (3 = spectator), or -1 if not seen.
    pub game_mode: i32,
    /// The server says we are flying (creative flight, spectator).
    pub flying: bool,
    pub vy: f64,
    pub grounded: bool,
    pub grounded_ticks: u32,
    /// We sent a downward step that the server hasn't answered.
    pub falling: bool,
    /// The position reply to the latest teleport, waiting for the next tick:
    /// x, y, z, yaw, pitch, on ground.
    pub pending_reply: Option<(f64, f64, f64, f32, f32, bool)>,
}

impl Motion {
    pub(super) fn new() -> Self {
        Self {
            have_pos: false,
            chunks_loaded: false,
            game_mode: -1,
            flying: false,
            vy: 0.0,
            grounded: false,
            grounded_ticks: 0,
            falling: false,
            pending_reply: None,
        }
    }

    /// Gravity applies unless we are a spectator or flying.
    fn affected_by_gravity(&self) -> bool {
        self.game_mode != 3 && !self.flying
    }
}

impl Conn {
    /// Falls one tick, like a vanilla client standing in the air. Without this the server
    /// sees a player hanging in midair and kicks it for flying after four seconds.
    pub(super) async fn physics_tick(&mut self) -> Result<(), SessionError> {
        // The answer to a teleport goes out here, and takes this tick's place: 26.3
        // disconnects a player who sends two position packets within one server tick.
        if self.play && self.state == State::Play {
            if let Some((x, y, z, yaw, pitch, on_ground)) = self.motion.pending_reply.take() {
                let mut out = Writer::new();
                out.f64(x);
                out.f64(y);
                out.f64(z);
                out.f32(yaw);
                out.f32(pitch);
                // Bit 0 is "on ground"; the server needs it to count a fall as finished.
                out.u8(u8::from(on_ground));
                return self
                    .send(State::Play, "minecraft:move_player_pos_rot", out.into_vec())
                    .await;
            }
        }
        let m = &mut self.motion;
        if !self.play
            || self.state != State::Play
            || self.dead
            || !m.have_pos
            || !m.chunks_loaded
            || !m.affected_by_gravity()
            || self.pos.y < VOID_FLOOR
        {
            return Ok(());
        }
        if m.grounded {
            // Standing on something. Every second, try a step down: if the ground is
            // gone the server lets us fall; if not it teleports us back.
            m.grounded_ticks += 1;
            if m.grounded_ticks < PROBE_TICKS {
                return Ok(());
            }
            m.grounded_ticks = 0;
            m.grounded = false;
            m.vy = 0.0;
        }
        m.vy = fall_velocity(m.vy);
        m.falling = true;
        self.pos.y += m.vy;
        let mut out = Writer::new();
        out.f64(self.pos.x);
        out.f64(self.pos.y);
        out.f64(self.pos.z);
        out.u8(0);
        self.send(State::Play, "minecraft:move_player_pos", out.into_vec())
            .await
    }

    /// Forgets everything about the previous world, when a new one begins.
    pub(super) fn reset_motion(&mut self) {
        self.motion = Motion::new();
    }

    /// Ends a game tick the way the vanilla client does. Only while in play, and only
    /// once the server has sent its first play packet.
    pub(super) async fn client_tick_end(&mut self) -> Result<(), SessionError> {
        if self.play && self.state == State::Play {
            self.send(State::Play, "minecraft:client_tick_end", Vec::new())
                .await?;
        }
        Ok(())
    }

    pub(super) async fn teleport(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let mut r = Reader::new(body);
        let id = r.varint()?;
        let x = r.f64()?;
        let y = r.f64()?;
        let z = r.f64()?;
        let _dx = r.f64()?;
        let _dy = r.f64()?;
        let _dz = r.f64()?;
        let yaw = r.f32()?;
        let pitch = r.f32()?;
        let rel = r.i32()?;
        let abs_x = if rel & 1 != 0 { self.pos.x + x } else { x };
        let abs_y = if rel & 2 != 0 { self.pos.y + y } else { y };
        let abs_z = if rel & 4 != 0 { self.pos.z + z } else { z };
        let abs_yaw = if rel & 8 != 0 {
            self.pos.yaw + yaw
        } else {
            yaw
        };
        let abs_pitch = if rel & 16 != 0 {
            self.pos.pitch + pitch
        } else {
            pitch
        };
        // We were stepping down and the server put us back a little above: that is the
        // ground. Anything else (a /tp, a respawn) just starts us falling from there.
        let landed = self.motion.falling
            && abs_y >= self.pos.y - 0.01
            && abs_y - self.pos.y <= TOUCHDOWN_RANGE;
        self.motion.have_pos = true;
        self.motion.falling = false;
        self.motion.grounded = landed;
        self.motion.grounded_ticks = 0;
        self.motion.vy = 0.0;
        log::debug!(
            "teleport {id} to {abs_x:.2} {abs_y:.2} {abs_z:.2}{}",
            if landed { " (landed)" } else { "" }
        );
        self.pos = Pos {
            x: abs_x,
            y: abs_y,
            z: abs_z,
            yaw: abs_yaw,
            pitch: abs_pitch,
        };
        // 26.3 expects the position and rotation after the teleport id here (mcqueue and
        // Sakurafubuki both encode it). Leaving them out makes the queue fail to parse it.
        let mut ack = Writer::new();
        ack.varint(id);
        ack.f64(abs_x);
        ack.f64(abs_y);
        ack.f64(abs_z);
        ack.f32(abs_yaw);
        ack.f32(abs_pitch);
        self.send(
            State::Play,
            "minecraft:accept_teleportation",
            ack.into_vec(),
        )
        .await?;
        // Vanilla answers a teleport with a position packet too, but a second position
        // packet within one server tick gets us kicked, and a fall step may have just
        // gone out. Hold it for the next tick; if more teleports arrive, the last wins.
        self.motion.pending_reply = Some((abs_x, abs_y, abs_z, abs_yaw, abs_pitch, landed));
        Ok(())
    }
}
