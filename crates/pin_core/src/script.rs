//! Scripting contract.
//!
//! Scripts read the world through [`HostView`], draw randomness from the
//! sim-owned [`Pcg32`], and act only by pushing commands into the fixed-capacity
//! [`HostCommandQueue`], which the sim applies in tick step 3 and clears at the
//! start of the next script step (it stays readable until then through
//! `pin_sim::Simulation::last_commands()`). Nothing here allocates after
//! construction.
//!
//! Game flow (CR-028): for tables that opt in to engine-owned game flow, the
//! sim hands the backend a read-only [`GameView`] through
//! [`TableScriptBackend::on_game_view`] before every script step and before each
//! game-flow callback (`on_game_start`, `on_ball_start`, `on_ball_end`,
//! `on_player_change`, `on_game_over`, `on_mode_event`). Rules act on game flow
//! through game commands in the same [`HostCommandQueue`] (score reports, extra
//! balls, ball save, power-ups, per-player slot writes, end of ball), under the
//! same clearing rule. All game-flow storage is fixed-capacity and `Copy`;
//! nothing allocates after construction.

use crate::Pcg32;
use crate::ids::{
    CoilId, DispenserId, DiverterId, FlipperId, LampId, MagnetId, PersistKey, ProfileId, SceneId,
    SoundId, SwitchId,
};
use arrayvec::ArrayVec;
use core::fmt;

/// A switch transition delivered to the script.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SwitchEdge {
    /// The switch closed (ball present / button pressed).
    Closed,
    /// The switch opened.
    Opened,
}

/// Number of switches tracked in [`HostView::switches`].
pub const MAX_SWITCHES: usize = 256;
/// Number of persistent slots in [`HostView::persist`].
pub const MAX_PERSIST: usize = 64;

/// Read-only world state visible to the script.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HostView {
    /// Sim time, ms (= tick number).
    pub tick: u64,
    /// Switch states, a 256-bit bitset indexed by `SwitchId`.
    pub switches: [u64; 4],
    /// Balls currently in play.
    pub balls_in_play: u8,
    /// Persistent values (high scores, audits, settings), indexed by `PersistKey`.
    pub persist: [i64; MAX_PERSIST],
}

impl Default for HostView {
    fn default() -> Self {
        Self {
            tick: 0,
            switches: [0; 4],
            balls_in_play: 0,
            persist: [0; MAX_PERSIST],
        }
    }
}

impl HostView {
    /// True if `switch` is closed. Ids ≥ 256 are reported open.
    #[inline]
    pub fn switch_closed(&self, switch: SwitchId) -> bool {
        let i = switch.index();
        i < MAX_SWITCHES && self.switches[i / 64] & (1u64 << (i % 64)) != 0
    }

    /// Sets the state of `switch`; ids ≥ 256 are ignored.
    #[inline]
    pub fn set_switch(&mut self, switch: SwitchId, closed: bool) {
        let i = switch.index();
        if i < MAX_SWITCHES {
            let bit = 1u64 << (i % 64);
            if closed {
                self.switches[i / 64] |= bit;
            } else {
                self.switches[i / 64] &= !bit;
            }
        }
    }

    /// The persistent value at `key`, or 0 when out of range.
    #[inline]
    pub fn persist_value(&self, key: PersistKey) -> i64 {
        self.persist.get(key.index()).copied().unwrap_or(0)
    }
}

/// Number of per-player integer slots in [`GameView::slots`].
pub const PLAYER_SLOTS: usize = 64;
/// Maximum number of players in one game.
pub const MAX_PLAYERS: usize = 4;

/// The game mode chosen for the current game.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum GameMode {
    /// Standard play.
    #[default]
    Standard,
    /// Practice play.
    Practice,
    /// Arcade play, with awardable power-ups and a score multiplier.
    Arcade,
    /// A single ball per game.
    OneBall,
    /// Play against a time limit.
    Time,
    /// Play against a flip budget.
    Flips,
    /// Play towards a travelled-distance target.
    Distance,
    /// Tournament play (extra balls convert to points on the engine side).
    Tournament,
}

impl GameMode {
    /// Every mode, in index order.
    pub const ALL: [GameMode; 8] = [
        GameMode::Standard,
        GameMode::Practice,
        GameMode::Arcade,
        GameMode::OneBall,
        GameMode::Time,
        GameMode::Flips,
        GameMode::Distance,
        GameMode::Tournament,
    ];

    /// Stable index of this mode (0..=7, in [`GameMode::ALL`] order).
    pub fn index(self) -> u8 {
        self as u8
    }

    /// The mode at index `i`, or `None` when `i >= 8`.
    pub fn from_index(i: u8) -> Option<GameMode> {
        Self::ALL.get(usize::from(i)).copied()
    }
}

/// The difficulty chosen for the current game.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Difficulty {
    /// Easy.
    Easy,
    /// Normal (default).
    #[default]
    Normal,
    /// Hard.
    Hard,
}

impl Difficulty {
    /// Every difficulty, in index order.
    pub const ALL: [Difficulty; 3] = [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard];

    /// Stable index of this difficulty (Easy 0, Normal 1, Hard 2).
    pub fn index(self) -> u8 {
        self as u8
    }

    /// The difficulty at index `i`, or `None` when `i >= 3`.
    pub fn from_index(i: u8) -> Option<Difficulty> {
        Self::ALL.get(usize::from(i)).copied()
    }
}

/// An Arcade-mode power-up rules can award.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PowerUp {
    /// Ball save.
    BallSave,
    /// Score multiplier.
    ScoreMultiplier,
    /// Super slow-motion.
    SuperSlowMotion,
}

impl PowerUp {
    /// Every power-up, in index order.
    pub const ALL: [PowerUp; 3] = [
        PowerUp::BallSave,
        PowerUp::ScoreMultiplier,
        PowerUp::SuperSlowMotion,
    ];

    /// Stable index of this power-up (0..=2, in [`PowerUp::ALL`] order).
    pub fn index(self) -> u8 {
        self as u8
    }

    /// The power-up at index `i`, or `None` when `i >= 3`.
    pub fn from_index(i: u8) -> Option<PowerUp> {
        Self::ALL.get(usize::from(i)).copied()
    }
}

/// Read-only game-flow state, delivered to the backend through
/// [`TableScriptBackend::on_game_view`]. Integer-only.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GameView {
    /// True while a game is in progress.
    pub game_active: bool,
    /// The player up, 0-based.
    pub player_up: u8,
    /// Players in the game (0..=[`MAX_PLAYERS`]).
    pub player_count: u8,
    /// Ball number of the player up, 1-based while a game is active.
    pub ball_number: u8,
    /// Balls per game.
    pub balls_per_game: u8,
    /// The game mode.
    pub mode: GameMode,
    /// The difficulty.
    pub difficulty: Difficulty,
    /// Extra balls the player up has earned and not yet played.
    pub extra_balls_pending: u8,
    /// True while a ball save is running.
    pub ball_save_active: bool,
    /// Current score multiplier (1 = none).
    pub multiplier: u16,
    /// The per-player slots of the player up. The engine saves the outgoing
    /// player's slots and restores the incoming player's on every player change.
    pub slots: [i64; PLAYER_SLOTS],
}

impl Default for GameView {
    fn default() -> Self {
        Self {
            game_active: false,
            player_up: 0,
            player_count: 0,
            ball_number: 0,
            balls_per_game: 0,
            mode: GameMode::default(),
            difficulty: Difficulty::default(),
            extra_balls_pending: 0,
            ball_save_active: false,
            multiplier: 1,
            slots: [0; PLAYER_SLOTS],
        }
    }
}

impl GameView {
    /// The slot value of the player up at `index`, or 0 when
    /// `index >= PLAYER_SLOTS`.
    #[inline]
    pub fn slot(&self, index: usize) -> i64 {
        self.slots.get(index).copied().unwrap_or(0)
    }
}

/// Kinds passed to [`TableScriptBackend::on_mode_event`]. The set is open:
/// the callback takes any `u16`; 0 is reserved and never sent.
pub mod mode_event {
    /// The time limit of a Time game ran out.
    pub const TIME_UP: u16 = 1;
    /// The flip budget of a Flips game is used up.
    pub const FLIPS_EXHAUSTED: u16 = 2;
    /// The distance target of a Distance game was reached.
    pub const DISTANCE_REACHED: u16 = 3;
    /// An Arcade power-up was awarded.
    pub const POWER_UP_AWARDED: u16 = 4;
    /// An Arcade power-up ended.
    pub const POWER_UP_ENDED: u16 = 5;
}

/// Maximum extra-ball awards queued in one script step.
const MAX_EXTRA_BALL_AWARDS: u8 = 4;

/// A command did not fit in its fixed-capacity list and was dropped.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct QueueOverflow;

impl fmt::Display for QueueOverflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("host command queue full; command dropped")
    }
}

impl std::error::Error for QueueOverflow {}

/// Commands issued by every callback in one script step: the switch-edge
/// callbacks, then `on_tick`, all sharing this queue. `on_init` runs once at
/// load, and its commands are applied and visible after load. The sim applies
/// the queue in tick step 3 and clears it at the start of the next script step,
/// so after a tick the queue holds the commands from all of that tick's
/// callbacks (`Simulation::last_commands()`). Capacities are fixed.
///
/// The queue also carries the game-flow commands (score reports, extra balls,
/// ball save, power-ups, per-player slot writes, end of ball; CR-028); the sim
/// applies and clears them under the same rule. With none of them used the
/// queue behaves exactly as before, including its `Debug` text (which then
/// omits the game-flow fields, so transcripts hashed from it do not move).
#[derive(Clone, Default, PartialEq)]
pub struct HostCommandQueue {
    /// `(coil, duration_ms)`.
    pub coil_pulses: ArrayVec<(CoilId, u16), 32>,
    /// `(coil, on)`.
    pub coil_holds: ArrayVec<(CoilId, bool), 32>,
    /// `(magnet, power 0..=1)`.
    pub magnets: ArrayVec<(MagnetId, f32), 8>,
    /// `(flipper, extended)`.
    pub zippers: ArrayVec<(FlipperId, bool), 8>,
    /// `(diverter, active)`.
    pub diverters: ArrayVec<(DiverterId, bool), 16>,
    /// `(dispenser, profile)`.
    pub ball_spawns: ArrayVec<(DispenserId, ProfileId), 8>,
    /// `(lamp, intensity 0..=1)`.
    pub lamps: ArrayVec<(LampId, f32), 256>,
    /// General-illumination tint `[r, g, b, intensity]`.
    pub gi_tint: Option<[f32; 4]>,
    /// `(player, absolute score)`.
    pub scores: ArrayVec<(u8, i64), 4>,
    /// Display scenes to show.
    pub display_scenes: ArrayVec<SceneId, 8>,
    /// `(sound, gain)`.
    pub sounds: ArrayVec<(SoundId, f32), 16>,
    /// `(key, value)`.
    pub persist_writes: ArrayVec<(PersistKey, i64), 8>,
    /// `(player, absolute rules score)` reports for engine-owned game flow.
    pub score_reports: ArrayVec<(u8, i64), 4>,
    /// Extra balls awarded this step (at most 4).
    pub extra_ball_awards: u8,
    /// Ball-save duration in ms (last write wins; 0 means no ball save).
    pub ball_save: Option<u32>,
    /// Arcade power-ups awarded, in order.
    pub power_ups: ArrayVec<PowerUp, 8>,
    /// `(slot, value)` writes to the player up's slots, applied in queue order.
    pub player_slot_writes: ArrayVec<(u8, i64), 16>,
    /// End the current ball now (idempotent).
    pub end_ball_now: bool,
}

impl HostCommandQueue {
    /// True when any game-flow command (CR-028) is queued.
    fn has_game_commands(&self) -> bool {
        !self.score_reports.is_empty()
            || self.extra_ball_awards != 0
            || self.ball_save.is_some()
            || !self.power_ups.is_empty()
            || !self.player_slot_writes.is_empty()
            || self.end_ball_now
    }
}

impl fmt::Debug for HostCommandQueue {
    /// Same text as a derived `Debug`, except that the game-flow fields are
    /// printed only when at least one game-flow command is queued.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("HostCommandQueue");
        d.field("coil_pulses", &self.coil_pulses)
            .field("coil_holds", &self.coil_holds)
            .field("magnets", &self.magnets)
            .field("zippers", &self.zippers)
            .field("diverters", &self.diverters)
            .field("ball_spawns", &self.ball_spawns)
            .field("lamps", &self.lamps)
            .field("gi_tint", &self.gi_tint)
            .field("scores", &self.scores)
            .field("display_scenes", &self.display_scenes)
            .field("sounds", &self.sounds)
            .field("persist_writes", &self.persist_writes);
        if self.has_game_commands() {
            d.field("score_reports", &self.score_reports)
                .field("extra_ball_awards", &self.extra_ball_awards)
                .field("ball_save", &self.ball_save)
                .field("power_ups", &self.power_ups)
                .field("player_slot_writes", &self.player_slot_writes)
                .field("end_ball_now", &self.end_ball_now);
        }
        d.finish()
    }
}

fn push<T, const N: usize>(list: &mut ArrayVec<T, N>, item: T) -> Result<(), QueueOverflow> {
    list.try_push(item).map_err(|_| QueueOverflow)
}

impl HostCommandQueue {
    /// Queues a coil pulse of `duration_ms`.
    pub fn pulse_coil(&mut self, coil: CoilId, duration_ms: u16) -> Result<(), QueueOverflow> {
        push(&mut self.coil_pulses, (coil, duration_ms))
    }

    /// Queues a coil hold on/off.
    pub fn hold_coil(&mut self, coil: CoilId, on: bool) -> Result<(), QueueOverflow> {
        push(&mut self.coil_holds, (coil, on))
    }

    /// Queues a magnet power change.
    pub fn set_magnet(&mut self, magnet: MagnetId, power: f32) -> Result<(), QueueOverflow> {
        push(&mut self.magnets, (magnet, power))
    }

    /// Queues a zipper extend/retract.
    pub fn set_zipper(&mut self, flipper: FlipperId, extended: bool) -> Result<(), QueueOverflow> {
        push(&mut self.zippers, (flipper, extended))
    }

    /// Queues a diverter change.
    pub fn set_diverter(&mut self, diverter: DiverterId, on: bool) -> Result<(), QueueOverflow> {
        push(&mut self.diverters, (diverter, on))
    }

    /// Queues a ball spawn.
    pub fn spawn_ball(
        &mut self,
        dispenser: DispenserId,
        profile: ProfileId,
    ) -> Result<(), QueueOverflow> {
        push(&mut self.ball_spawns, (dispenser, profile))
    }

    /// Queues a lamp intensity.
    pub fn set_lamp(&mut self, lamp: LampId, intensity: f32) -> Result<(), QueueOverflow> {
        push(&mut self.lamps, (lamp, intensity))
    }

    /// Sets the GI tint (last write wins; never overflows).
    pub fn set_gi_tint(&mut self, tint: [f32; 4]) {
        self.gi_tint = Some(tint);
    }

    /// Reports a player's absolute score.
    pub fn set_score(&mut self, player: u8, score: i64) -> Result<(), QueueOverflow> {
        push(&mut self.scores, (player, score))
    }

    /// Queues a display scene.
    pub fn show_scene(&mut self, scene: SceneId) -> Result<(), QueueOverflow> {
        push(&mut self.display_scenes, scene)
    }

    /// Queues a sound.
    pub fn play_sound(&mut self, sound: SoundId, gain: f32) -> Result<(), QueueOverflow> {
        push(&mut self.sounds, (sound, gain))
    }

    /// Queues a persistent write.
    pub fn write_persist(&mut self, key: PersistKey, value: i64) -> Result<(), QueueOverflow> {
        push(&mut self.persist_writes, (key, value))
    }

    /// Reports the absolute rules score of `player` for engine-owned game flow.
    /// The engine adds its multiplier and award layers on top and ignores
    /// players `>= player_count`; `player` is not validated here. The fifth
    /// report in one step is dropped with `Err(QueueOverflow)`.
    pub fn report_score(&mut self, player: u8, score: i64) -> Result<(), QueueOverflow> {
        push(&mut self.score_reports, (player, score))
    }

    /// Awards the player up one extra ball. At most 4 per step; the fifth is
    /// dropped with `Err(QueueOverflow)` and the count stays 4.
    pub fn award_extra_ball(&mut self) -> Result<(), QueueOverflow> {
        if self.extra_ball_awards >= MAX_EXTRA_BALL_AWARDS {
            return Err(QueueOverflow);
        }
        self.extra_ball_awards += 1;
        Ok(())
    }

    /// Starts (or restarts) a ball save of `duration_ms`. Last write wins;
    /// never overflows. A duration of 0 means "no ball save".
    pub fn start_ball_save(&mut self, duration_ms: u32) {
        self.ball_save = Some(duration_ms);
    }

    /// Awards an Arcade power-up. The ninth in one step is dropped with
    /// `Err(QueueOverflow)`.
    pub fn award_power_up(&mut self, kind: PowerUp) -> Result<(), QueueOverflow> {
        push(&mut self.power_ups, kind)
    }

    /// Writes `value` to per-player slot `slot` of the player up. A slot
    /// `>= PLAYER_SLOTS` is rejected, not stored, with `Err(QueueOverflow)`;
    /// otherwise the seventeenth write in one step is dropped with
    /// `Err(QueueOverflow)`. Writes apply in queue order.
    pub fn set_player_slot(&mut self, slot: u8, value: i64) -> Result<(), QueueOverflow> {
        if usize::from(slot) >= PLAYER_SLOTS {
            return Err(QueueOverflow);
        }
        push(&mut self.player_slot_writes, (slot, value))
    }

    /// Ends the current ball now. Idempotent; never overflows.
    pub fn end_ball_now(&mut self) {
        self.end_ball_now = true;
    }

    /// Total queued commands (GI tint counts as one; extra-ball awards count
    /// their number; a ball save and end-ball-now count as one each).
    pub fn len(&self) -> usize {
        self.coil_pulses.len()
            + self.coil_holds.len()
            + self.magnets.len()
            + self.zippers.len()
            + self.diverters.len()
            + self.ball_spawns.len()
            + self.lamps.len()
            + usize::from(self.gi_tint.is_some())
            + self.scores.len()
            + self.display_scenes.len()
            + self.sounds.len()
            + self.persist_writes.len()
            + self.score_reports.len()
            + usize::from(self.extra_ball_awards)
            + usize::from(self.ball_save.is_some())
            + self.power_ups.len()
            + self.player_slot_writes.len()
            + usize::from(self.end_ball_now)
    }

    /// True when nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Empties every list without releasing storage (none is heap-allocated).
    pub fn clear(&mut self) {
        self.coil_pulses.clear();
        self.coil_holds.clear();
        self.magnets.clear();
        self.zippers.clear();
        self.diverters.clear();
        self.ball_spawns.clear();
        self.lamps.clear();
        self.gi_tint = None;
        self.scores.clear();
        self.display_scenes.clear();
        self.sounds.clear();
        self.persist_writes.clear();
        self.score_reports.clear();
        self.extra_ball_awards = 0;
        self.ball_save = None;
        self.power_ups.clear();
        self.player_slot_writes.clear();
        self.end_ball_now = false;
    }
}

/// Everything a script callback receives.
pub struct HostCtx<'a> {
    /// Read-only world state.
    pub view: &'a HostView,
    /// Sim-owned, seeded generator, recorded in replays.
    pub rng: &'a mut Pcg32,
    /// Command output.
    pub cmd: &'a mut HostCommandQueue,
}

/// A table rules backend (Lua 5.4 or Wasm). Selected by the extension of
/// `script_entry` in `table.toml`.
///
/// The game-flow methods (CR-028) have default no-op bodies, so a backend that
/// does not use engine-owned game flow implements only the four required
/// methods. The engine saves the outgoing player's slots and restores the
/// incoming player's on every player change, so [`GameView::slots`] always
/// shows the player up; writes from [`HostCommandQueue::set_player_slot`]
/// apply to the player up.
pub trait TableScriptBackend: Send {
    /// Called once after the table loads.
    fn on_init(&mut self, ctx: &mut HostCtx);
    /// Called every tick (tick step 2), after switch edges.
    fn on_tick(&mut self, ctx: &mut HostCtx);
    /// Called for each switch edge collected in the previous tick.
    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx);
    /// Called on the sim thread at a tick boundary with source already read by the I/O worker.
    fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError>;

    /// Receives the latest game-flow snapshot. The sim calls it immediately
    /// before every script step and before each game-flow callback, so the
    /// backend can cache it; this is how rules read [`GameView`].
    fn on_game_view(&mut self, game: &GameView) {
        let _ = game;
    }
    /// Called when a game starts.
    fn on_game_start(&mut self, ctx: &mut HostCtx) {
        let _ = ctx;
    }
    /// Called when `player` (0-based) starts ball `ball` (1-based).
    fn on_ball_start(&mut self, player: u8, ball: u8, ctx: &mut HostCtx) {
        let _ = (player, ball, ctx);
    }
    /// Called when ball `ball` (1-based) of `player` (0-based) ends.
    fn on_ball_end(&mut self, player: u8, ball: u8, ctx: &mut HostCtx) {
        let _ = (player, ball, ctx);
    }
    /// Called when the player up changes to `player` (0-based), after the
    /// engine restored that player's slots.
    fn on_player_change(&mut self, player: u8, ctx: &mut HostCtx) {
        let _ = (player, ctx);
    }
    /// Called when the game ends.
    fn on_game_over(&mut self, ctx: &mut HostCtx) {
        let _ = ctx;
    }
    /// Called for a game-mode event; `kind` is one of [`mode_event`] or any
    /// other non-zero value.
    fn on_mode_event(&mut self, kind: u16, ctx: &mut HostCtx) {
        let _ = (kind, ctx);
    }
}

/// Script failures. A failed script drops into a safe "tilt" state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptError {
    /// Source failed to compile or load.
    Load(String),
    /// A callback raised an error.
    Runtime(String),
    /// The per-callback instruction (or fuel) budget was exhausted.
    BudgetExceeded,
    /// The script exceeded its memory cap.
    MemoryLimit,
    /// The entry file's extension names no known backend.
    UnsupportedBackend(String),
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptError::Load(m) => write!(f, "script load error: {m}"),
            ScriptError::Runtime(m) => write!(f, "script runtime error: {m}"),
            ScriptError::BudgetExceeded => f.write_str("script instruction budget exceeded"),
            ScriptError::MemoryLimit => f.write_str("script memory limit exceeded"),
            ScriptError::UnsupportedBackend(e) => write!(f, "unsupported script backend: {e}"),
        }
    }
}

impl std::error::Error for ScriptError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SeedableRng;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn set_then_get_leaves_other_bits(bits in any::<[u64; 4]>(), id in any::<u16>(),
                                          closed in any::<bool>()) {
            let mut v = HostView { switches: bits, ..HostView::default() };
            v.set_switch(SwitchId(id), closed);
            if usize::from(id) < MAX_SWITCHES {
                prop_assert_eq!(v.switch_closed(SwitchId(id)), closed);
                let i = usize::from(id);
                for (w, (&got, &orig)) in v.switches.iter().zip(bits.iter()).enumerate() {
                    let mask = if w == i / 64 { !(1u64 << (i % 64)) } else { !0 };
                    prop_assert_eq!(got & mask, orig & mask);
                }
            } else {
                prop_assert_eq!(v.switches, bits);
                prop_assert!(!v.switch_closed(SwitchId(id)));
            }
        }

        #[test]
        fn switch_closed_reads_the_bitset(bits in any::<[u64; 4]>(), id in 0u16..256) {
            let v = HostView { switches: bits, ..HostView::default() };
            let i = usize::from(id);
            prop_assert_eq!(v.switch_closed(SwitchId(id)), bits[i / 64] >> (i % 64) & 1 == 1);
        }
    }

    #[test]
    fn switch_bitset() {
        let mut v = HostView::default();
        for i in [0u16, 63, 64, 200, 255] {
            assert!(!v.switch_closed(SwitchId(i)));
            v.set_switch(SwitchId(i), true);
            assert!(v.switch_closed(SwitchId(i)));
        }
        v.set_switch(SwitchId(64), false);
        assert!(!v.switch_closed(SwitchId(64)));
        assert!(v.switch_closed(SwitchId(63)));
        v.set_switch(SwitchId(300), true);
        assert!(!v.switch_closed(SwitchId(300)));
        v.persist[3] = 42;
        assert_eq!(v.persist_value(PersistKey(3)), 42);
        assert_eq!(v.persist_value(PersistKey(999)), 0);
    }

    #[test]
    fn queue_capacities_and_overflow() {
        let mut q = HostCommandQueue::default();
        assert!(q.is_empty());
        for i in 0..32 {
            q.pulse_coil(CoilId(i), 10).unwrap();
            q.hold_coil(CoilId(i), true).unwrap();
        }
        assert_eq!(q.pulse_coil(CoilId(0), 1), Err(QueueOverflow));
        assert_eq!(q.hold_coil(CoilId(0), true), Err(QueueOverflow));
        for i in 0..8 {
            q.set_magnet(MagnetId(i), 0.5).unwrap();
            q.set_zipper(FlipperId(i), true).unwrap();
            q.spawn_ball(DispenserId(i), ProfileId(0)).unwrap();
            q.show_scene(SceneId(i)).unwrap();
            q.write_persist(PersistKey(i), 1).unwrap();
        }
        assert!(q.set_magnet(MagnetId(0), 1.0).is_err());
        assert!(q.set_zipper(FlipperId(0), false).is_err());
        assert!(q.spawn_ball(DispenserId(0), ProfileId(0)).is_err());
        assert!(q.show_scene(SceneId(0)).is_err());
        assert!(q.write_persist(PersistKey(0), 0).is_err());
        for i in 0..16 {
            q.set_diverter(DiverterId(i), true).unwrap();
            q.play_sound(SoundId(i), 1.0).unwrap();
        }
        assert!(q.set_diverter(DiverterId(0), true).is_err());
        assert!(q.play_sound(SoundId(0), 1.0).is_err());
        for i in 0..256 {
            q.set_lamp(LampId(i), 1.0).unwrap();
        }
        assert!(q.set_lamp(LampId(0), 1.0).is_err());
        for p in 0..4 {
            q.set_score(p, 1000).unwrap();
        }
        assert!(q.set_score(4, 0).is_err());
        q.set_gi_tint([1.0; 4]);
        assert_eq!(q.len(), 32 * 2 + 8 * 5 + 16 * 2 + 256 + 4 + 1);
        q.clear();
        assert!(q.is_empty());
        assert_eq!(q, HostCommandQueue::default());
        assert!(!QueueOverflow.to_string().is_empty());
    }

    struct Echo {
        ticks: u32,
    }

    impl TableScriptBackend for Echo {
        fn on_init(&mut self, ctx: &mut HostCtx) {
            ctx.cmd.set_score(0, 0).unwrap();
        }
        fn on_tick(&mut self, ctx: &mut HostCtx) {
            self.ticks += 1;
            let r = crate::Rng::next_u32(ctx.rng);
            ctx.cmd.set_score(0, i64::from(r % 10)).unwrap();
        }
        fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
            if edge == SwitchEdge::Closed && ctx.view.switch_closed(switch) {
                ctx.cmd.pulse_coil(CoilId(switch.0), 20).unwrap();
            }
        }
        fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError> {
            if source.is_empty() {
                Err(ScriptError::Load("empty".into()))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn backend_is_object_safe_and_send() {
        let mut view = HostView::default();
        view.set_switch(SwitchId(7), true);
        let mut rng = Pcg32::seed_from_u64(1);
        let mut cmd = HostCommandQueue::default();
        let mut backend: Box<dyn TableScriptBackend> = Box::new(Echo { ticks: 0 });
        let mut ctx = HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        backend.on_init(&mut ctx);
        backend.on_tick(&mut ctx);
        backend.on_switch_edge(SwitchId(7), SwitchEdge::Closed, &mut ctx);
        assert_eq!(cmd.coil_pulses.as_slice(), &[(CoilId(7), 20)]);
        assert_eq!(cmd.scores.len(), 2);
        assert!(backend.apply_reload(b"").is_err());
        assert!(backend.apply_reload(b"x").is_ok());
        fn assert_send<T: Send + ?Sized>() {}
        assert_send::<dyn TableScriptBackend>();
    }

    // ---- KP-212 / CR-028 game-flow surface ----

    proptest! {
        /// REQ 2-4: index/from_index round-trip over every u8.
        #[test]
        fn game_enum_index_round_trip(i in any::<u8>()) {
            match GameMode::from_index(i) {
                Some(m) => { prop_assert!(i < 8); prop_assert_eq!(m.index(), i); }
                None => prop_assert!(i >= 8),
            }
            match Difficulty::from_index(i) {
                Some(d) => { prop_assert!(i < 3); prop_assert_eq!(d.index(), i); }
                None => prop_assert!(i >= 3),
            }
            match PowerUp::from_index(i) {
                Some(p) => { prop_assert!(i < 3); prop_assert_eq!(p.index(), i); }
                None => prop_assert!(i >= 3),
            }
        }

        /// REQ 5 / AC1: `GameView::slot` reads in range and returns 0 out of range.
        #[test]
        fn game_view_slot_bounds_prop(vals in any::<[i64; 32]>(), idx in any::<usize>()) {
            let mut g = GameView::default();
            g.slots[..32].copy_from_slice(&vals);
            g.slots[32..].copy_from_slice(&vals);
            let want = if idx < PLAYER_SLOTS { vals[idx % 32] } else { 0 };
            prop_assert_eq!(g.slot(idx), want);
        }
    }

    /// REQ 2-4: enum order, indices, defaults and out-of-range lookups.
    #[test]
    fn game_enums_order_and_round_trip() {
        use GameMode::*;
        assert_eq!(
            GameMode::ALL,
            [
                Standard, Practice, Arcade, OneBall, Time, Flips, Distance, Tournament
            ]
        );
        for (i, m) in GameMode::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(m.index()), i);
            assert_eq!(GameMode::from_index(m.index()), Some(m));
        }
        assert_eq!(GameMode::from_index(8), None);
        assert_eq!(GameMode::default(), Standard);
        assert_eq!(
            Difficulty::ALL,
            [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard]
        );
        for (i, d) in Difficulty::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(d.index()), i);
            assert_eq!(Difficulty::from_index(d.index()), Some(d));
        }
        assert_eq!(Difficulty::from_index(3), None);
        assert_eq!(Difficulty::default(), Difficulty::Normal);
        assert_eq!(
            PowerUp::ALL,
            [
                PowerUp::BallSave,
                PowerUp::ScoreMultiplier,
                PowerUp::SuperSlowMotion
            ]
        );
        for (i, p) in PowerUp::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(p.index()), i);
            assert_eq!(PowerUp::from_index(p.index()), Some(p));
        }
        assert_eq!(PowerUp::from_index(3), None);
    }

    /// REQ 1, REQ 5, REQ 6 / AC1: constants, `GameView` defaults and slot bounds.
    #[test]
    fn game_view_defaults_and_slot_bounds() {
        assert_eq!(PLAYER_SLOTS, 64);
        assert_eq!(MAX_PLAYERS, 4);
        let mut g = GameView::default();
        assert!(!g.game_active);
        assert_eq!(
            (g.player_up, g.player_count, g.ball_number, g.balls_per_game),
            (0, 0, 0, 0)
        );
        assert_eq!(g.mode, GameMode::Standard);
        assert_eq!(g.difficulty, Difficulty::Normal);
        assert_eq!(g.extra_balls_pending, 0);
        assert!(!g.ball_save_active);
        assert_eq!(g.multiplier, 1);
        assert_eq!(g.slots, [0; PLAYER_SLOTS]);
        g.slots[0] = -5;
        g.slots[63] = 9;
        assert_eq!(g.slot(0), -5);
        assert_eq!(g.slot(63), 9);
        assert_eq!(g.slot(64), 0);
        assert_eq!(g.slot(usize::MAX), 0);
        let kinds = [
            mode_event::TIME_UP,
            mode_event::FLIPS_EXHAUSTED,
            mode_event::DISTANCE_REACHED,
            mode_event::POWER_UP_AWARDED,
            mode_event::POWER_UP_ENDED,
        ];
        assert_eq!(kinds, [1, 2, 3, 4, 5]);
    }

    /// REQ 7 `report_score` / AC1: 4 fit, the 5th overflows, content kept.
    #[test]
    fn report_score_encode_and_overflow() {
        let mut q = HostCommandQueue::default();
        for p in 0..4u8 {
            q.report_score(p, i64::from(p) * 100 - 1).unwrap();
        }
        assert_eq!(q.report_score(7, 5), Err(QueueOverflow));
        assert_eq!(
            q.score_reports.as_slice(),
            &[(0, -1), (1, 99), (2, 199), (3, 299)]
        );
        assert!(q.scores.is_empty());
        assert_eq!(q.len(), 4);
    }

    /// REQ 7 `award_extra_ball` / AC1: 4 fit, the 5th overflows, counter stays 4.
    #[test]
    fn award_extra_ball_encode_and_overflow() {
        let mut q = HostCommandQueue::default();
        for n in 1..=4u8 {
            q.award_extra_ball().unwrap();
            assert_eq!(q.extra_ball_awards, n);
        }
        assert_eq!(q.award_extra_ball(), Err(QueueOverflow));
        assert_eq!(q.extra_ball_awards, 4);
        assert_eq!(q.len(), 4);
    }

    /// REQ 7 `start_ball_save` / AC1: last write wins, never overflows.
    #[test]
    fn start_ball_save_last_write_wins() {
        let mut q = HostCommandQueue::default();
        for d in 0..100u32 {
            q.start_ball_save(d * 10);
        }
        q.start_ball_save(5000);
        assert_eq!(q.ball_save, Some(5000));
        q.start_ball_save(0);
        assert_eq!(q.ball_save, Some(0));
        assert_eq!(q.len(), 1);
    }

    /// REQ 7 `award_power_up` / AC1: 8 fit in order, the 9th overflows.
    #[test]
    fn award_power_up_encode_and_overflow() {
        let mut q = HostCommandQueue::default();
        let order: [PowerUp; 8] =
            core::array::from_fn(|i| PowerUp::ALL[(i * 2 + 1) % PowerUp::ALL.len()]);
        for p in order {
            q.award_power_up(p).unwrap();
        }
        assert_eq!(q.award_power_up(PowerUp::BallSave), Err(QueueOverflow));
        assert_eq!(q.power_ups.as_slice(), &order);
        assert_eq!(q.len(), 8);
    }

    /// REQ 7 `set_player_slot` / AC1: slot bounds and 16-write capacity.
    #[test]
    fn set_player_slot_bounds_and_overflow() {
        let mut q = HostCommandQueue::default();
        assert_eq!(q.set_player_slot(64, 1), Err(QueueOverflow));
        assert_eq!(q.set_player_slot(255, 1), Err(QueueOverflow));
        assert!(q.player_slot_writes.is_empty());
        q.set_player_slot(63, -7).unwrap();
        for i in 0..15u8 {
            q.set_player_slot(i, i64::from(i)).unwrap();
        }
        assert_eq!(q.set_player_slot(1, 1), Err(QueueOverflow));
        assert_eq!(q.set_player_slot(64, 1), Err(QueueOverflow));
        assert_eq!(q.player_slot_writes.len(), 16);
        assert_eq!(q.player_slot_writes[0], (63, -7));
        assert_eq!(q.player_slot_writes[15], (14, 14));
        assert_eq!(q.len(), 16);
    }

    /// REQ 7 `end_ball_now` / AC1: idempotent, counts once.
    #[test]
    fn end_ball_now_idempotent() {
        let mut q = HostCommandQueue::default();
        q.end_ball_now();
        q.end_ball_now();
        assert!(q.end_ball_now);
        assert_eq!(q.len(), 1);
    }

    /// REQ 7 / AC2: `len` counts every new command, `clear` restores the default.
    #[test]
    fn game_commands_len_and_clear() {
        let mut q = HostCommandQueue::default();
        assert!(q.is_empty());
        q.set_score(0, 1).unwrap();
        q.report_score(0, 2).unwrap();
        q.report_score(1, 3).unwrap();
        q.award_extra_ball().unwrap();
        q.award_extra_ball().unwrap();
        q.award_extra_ball().unwrap();
        q.start_ball_save(8000);
        q.award_power_up(PowerUp::ScoreMultiplier).unwrap();
        q.set_player_slot(5, 6).unwrap();
        q.end_ball_now();
        assert_eq!(q.len(), 1 + 2 + 3 + 1 + 1 + 1 + 1);
        assert!(!q.is_empty());
        assert_ne!(q, HostCommandQueue::default());
        q.clear();
        assert!(q.is_empty());
        assert_eq!(q.len(), 0);
        assert_eq!(q, HostCommandQueue::default());
        // Each new field on its own makes the queue non-empty.
        let mut q = HostCommandQueue::default();
        q.end_ball_now();
        assert!(!q.is_empty());
        let mut q = HostCommandQueue::default();
        q.start_ball_save(0);
        assert!(!q.is_empty());
    }

    /// REQ 8: a backend overriding every game-flow callback receives them
    /// through `&mut dyn TableScriptBackend`.
    #[derive(Default)]
    struct Flow {
        log: ArrayVec<(u8, u8, u16), 16>,
        last_view: Option<GameView>,
    }

    impl TableScriptBackend for Flow {
        fn on_init(&mut self, _ctx: &mut HostCtx) {}
        fn on_tick(&mut self, _ctx: &mut HostCtx) {}
        fn on_switch_edge(&mut self, _s: SwitchId, _e: SwitchEdge, _ctx: &mut HostCtx) {}
        fn apply_reload(&mut self, _source: &[u8]) -> Result<(), ScriptError> {
            Ok(())
        }
        fn on_game_view(&mut self, game: &GameView) {
            self.last_view = Some(*game);
        }
        fn on_game_start(&mut self, ctx: &mut HostCtx) {
            self.log.push((1, 0, 0));
            ctx.cmd.start_ball_save(3000);
        }
        fn on_ball_start(&mut self, player: u8, ball: u8, ctx: &mut HostCtx) {
            self.log.push((2, player, u16::from(ball)));
            ctx.cmd.award_extra_ball().unwrap();
        }
        fn on_ball_end(&mut self, player: u8, ball: u8, ctx: &mut HostCtx) {
            self.log.push((3, player, u16::from(ball)));
            ctx.cmd.report_score(player, 1234).unwrap();
        }
        fn on_player_change(&mut self, player: u8, ctx: &mut HostCtx) {
            self.log.push((4, player, 0));
            ctx.cmd.set_player_slot(2, 9).unwrap();
        }
        fn on_game_over(&mut self, ctx: &mut HostCtx) {
            self.log.push((5, 0, 0));
            ctx.cmd.end_ball_now();
        }
        fn on_mode_event(&mut self, kind: u16, ctx: &mut HostCtx) {
            self.log.push((6, 0, kind));
            ctx.cmd.award_power_up(PowerUp::SuperSlowMotion).unwrap();
        }
    }

    /// REQ 8: default no-op game-flow methods leave the queue untouched and the
    /// trait stays object-safe and `Send`.
    #[test]
    fn default_game_callbacks_are_no_ops() {
        let view = HostView::default();
        let mut rng = Pcg32::seed_from_u64(3);
        let mut cmd = HostCommandQueue::default();
        let mut backend: Box<dyn TableScriptBackend> = Box::new(Echo { ticks: 0 });
        let mut ctx = HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        backend.on_game_view(&GameView::default());
        backend.on_game_start(&mut ctx);
        backend.on_ball_start(0, 1, &mut ctx);
        backend.on_ball_end(0, 1, &mut ctx);
        backend.on_player_change(1, &mut ctx);
        backend.on_game_over(&mut ctx);
        backend.on_mode_event(mode_event::TIME_UP, &mut ctx);
        assert_eq!(cmd, HostCommandQueue::default());
        fn assert_send<T: Send + ?Sized>() {}
        assert_send::<dyn TableScriptBackend>();
    }

    /// REQ 8: overridden game-flow callbacks are dispatched through the trait object.
    #[test]
    fn overridden_game_callbacks_dispatch_through_dyn() {
        let view = HostView::default();
        let mut rng = Pcg32::seed_from_u64(4);
        let mut cmd = HostCommandQueue::default();
        let mut flow = Flow::default();
        let game = GameView {
            game_active: true,
            player_count: 2,
            player_up: 1,
            ball_number: 2,
            mode: GameMode::Arcade,
            ..GameView::default()
        };
        {
            let backend: &mut dyn TableScriptBackend = &mut flow;
            let mut ctx = HostCtx {
                view: &view,
                rng: &mut rng,
                cmd: &mut cmd,
            };
            backend.on_game_view(&game);
            backend.on_game_start(&mut ctx);
            backend.on_ball_start(1, 2, &mut ctx);
            backend.on_ball_end(1, 2, &mut ctx);
            backend.on_player_change(0, &mut ctx);
            backend.on_game_over(&mut ctx);
            backend.on_mode_event(mode_event::POWER_UP_ENDED, &mut ctx);
        }
        assert_eq!(flow.last_view, Some(game));
        assert_eq!(
            flow.log.as_slice(),
            &[
                (1, 0, 0),
                (2, 1, 2),
                (3, 1, 2),
                (4, 0, 0),
                (5, 0, 0),
                (6, 0, 5)
            ]
        );
        assert_eq!(cmd.ball_save, Some(3000));
        assert_eq!(cmd.extra_ball_awards, 1);
        assert_eq!(cmd.score_reports.as_slice(), &[(1, 1234)]);
        assert_eq!(cmd.player_slot_writes.as_slice(), &[(2, 9)]);
        assert!(cmd.end_ball_now);
        assert_eq!(cmd.power_ups.as_slice(), &[PowerUp::SuperSlowMotion]);
        assert_eq!(cmd.len(), 6);
    }

    /// REQ 7 / AC2 (replay transcripts): with no game command queued the
    /// `Debug` text is exactly the pre-CR-028 derived form; with one queued,
    /// every game-flow field is shown.
    #[test]
    fn debug_text_unchanged_without_game_commands() {
        let mut q = HostCommandQueue::default();
        q.pulse_coil(CoilId(3), 20).unwrap();
        q.set_gi_tint([1.0, 0.5, 0.25, 1.0]);
        q.set_score(1, 77).unwrap();
        let old = "HostCommandQueue { coil_pulses: [(CoilId(3), 20)], coil_holds: [], \
                   magnets: [], zippers: [], diverters: [], ball_spawns: [], lamps: [], \
                   gi_tint: Some([1.0, 0.5, 0.25, 1.0]), scores: [(1, 77)], \
                   display_scenes: [], sounds: [], persist_writes: [] }";
        assert_eq!(format!("{q:?}"), old);
        assert!(!format!("{:?}", HostCommandQueue::default()).contains("score_reports"));
        let setters: [fn(&mut HostCommandQueue); 6] = [
            |q| q.report_score(0, 1).unwrap(),
            |q| q.award_extra_ball().unwrap(),
            |q| q.start_ball_save(0),
            |q| q.award_power_up(PowerUp::BallSave).unwrap(),
            |q| q.set_player_slot(0, 0).unwrap(),
            |q| q.end_ball_now(),
        ];
        for set in setters {
            let mut g = q.clone();
            set(&mut g);
            let text = format!("{g:?}");
            assert!(text.starts_with(&old[..old.len() - 2]), "{text}");
            for field in [
                "score_reports",
                "extra_ball_awards",
                "ball_save",
                "power_ups",
                "player_slot_writes",
                "end_ball_now",
            ] {
                assert!(text.contains(field), "{field} missing in {text}");
            }
            g.clear();
            assert!(!format!("{g:?}").contains("end_ball_now"));
        }
    }

    #[test]
    fn script_error_display() {
        for e in [
            ScriptError::Load("a".into()),
            ScriptError::Runtime("b".into()),
            ScriptError::BudgetExceeded,
            ScriptError::MemoryLimit,
            ScriptError::UnsupportedBackend(".py".into()),
        ] {
            assert!(!e.to_string().is_empty());
        }
    }
}
