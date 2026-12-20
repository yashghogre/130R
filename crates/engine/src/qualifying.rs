//! Grand Prix Qualifying: a single-lap shootout. The player drives one out-lap
//! from the pit exit and one timed flying lap; only the flying lap counts, and
//! a flying lap invalidated by Track limits leaves the player without a time
//! and last on the grid. Each of the 19 AI cars posts a seeded generated time
//! from its pace and AI difficulty. The classification sorts the 20 cars by
//! time (no time last) into the grid the Grand Prix race starts from.
//!
//! Determinism: every draw (per-driver pace offset and flying-lap form) comes
//! from the session seed; there is no wall clock, no hash-map order, no `f32`
//! and no thread spawning.

use crate::ai::{AI_CAR_COUNT, AI_PACE_OFFSET_RANGE, AiDifficulty, RACE_CAR_COUNT, ai_driver_rng};
use crate::car::WeatherPreset;
use crate::input::ActionState;
use crate::race::{RaceConfig, RaceDistance, ai_starting_compound};
use crate::roster::{self, FieldDriver};
use crate::session::{Session, SessionConfig, SessionSnapshot};
use crate::track::TrackGeometry;

/// Station past the pit lane exit where the Qualifying out-lap starts, m
/// (tuned: the car is rolling on the circuit just after the pit exit).
pub const QUALIFYING_START_PAST_EXIT_M: f64 = 25.0;
/// Rolling speed at the Qualifying start, km/h (the pit lane speed limit).
pub const QUALIFYING_START_SPEED_KMH: f64 = 80.0;
/// Gear selected at the Qualifying start (80 km/h sits in third gear).
pub const QUALIFYING_START_GEAR: i8 = 3;
/// Calibration of the generated AI Qualifying time against the track pack's
/// ideal racing-line lap time (pace 1.0, grip 1.0): tuned so generated times
/// match the measured AI race laps across AI difficulty and Compounds (see
/// `docs/grand-prix.md`).
pub const AI_QUALIFYING_PACE_SCALE: f64 = 1.055;

/// Phase of the Qualifying session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualifyingPhase {
    /// Out-lap: from the pit exit to the first crossing of the start/finish line.
    OutLap,
    /// Flying lap: the timed lap from the first crossing to the second.
    FlyingLap,
    /// The flying lap is complete; the grid is final.
    Finished,
}

impl QualifyingPhase {
    pub fn is_out_lap(self) -> bool {
        self == QualifyingPhase::OutLap
    }

    pub fn is_flying_lap(self) -> bool {
        self == QualifyingPhase::FlyingLap
    }

    pub fn is_finished(self) -> bool {
        self == QualifyingPhase::Finished
    }
}

/// One row of the Qualifying classification, which is also one grid slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualifyingEntry {
    /// Grid position: 1 is pole, 20 is last.
    pub position: u8,
    /// Car index: 0 is the player, 1..=19 are the AI cars in roster order.
    pub car: u8,
    pub is_player: bool,
    /// AI driver name; empty for the player (the app uses the Player profile name).
    pub name: &'static str,
    pub team: u8,
    pub team_name: &'static str,
    /// Flying lap time in milliseconds; `None` when the player's flying lap
    /// was invalidated by Track limits (no time, last on the grid).
    pub time_ms: Option<u64>,
}

/// The Qualifying classification: the 20 cars in grid order with their times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualifyingResult {
    /// Cars in grid order: index 0 is pole, index 19 is last.
    pub entries: [QualifyingEntry; RACE_CAR_COUNT],
    /// Car index at each grid slot: `grid[0]` is pole, `grid[19]` is last.
    pub grid: [u8; RACE_CAR_COUNT],
    /// Player's counted flying lap time, ms (`None` without a valid time).
    pub player_time_ms: Option<u64>,
    /// True when the player's flying lap was invalidated by Track limits.
    pub player_lap_invalid: bool,
    /// Player's flying lap time as driven, ms, once the flying lap is
    /// complete (also set when the lap was invalidated).
    pub player_flying_lap_ms: Option<u64>,
}

impl QualifyingResult {
    /// Grid position of the player's car (1 pole to 20 last).
    pub fn player_position(&self) -> u8 {
        self.entries
            .iter()
            .find(|entry| entry.is_player)
            .map_or(RACE_CAR_COUNT as u8, |entry| entry.position)
    }

    /// Classification row for car `car` (0 is the player, 1..=19 the AI cars).
    pub fn entry_for(&self, car: u8) -> Option<&QualifyingEntry> {
        self.entries.iter().find(|entry| entry.car == car)
    }
}

/// What the Qualifying HUD, the 3D view, Textmode and tests read. Copy data
/// only; never written back into the simulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualifyingSnapshot {
    /// Ticks since the Qualifying session was created.
    pub tick: u64,
    pub phase: QualifyingPhase,
    pub weather: WeatherPreset,
    pub difficulty: AiDifficulty,
    pub distance: RaceDistance,
    /// Player's car and lap timing under the production timed-session rules.
    pub player: SessionSnapshot,
    /// Provisional classification while driving; final once `phase` is Finished.
    pub result: QualifyingResult,
}

/// A running Qualifying session: the player's car on the circuit and the 19
/// generated AI times.
#[derive(Debug, Clone)]
pub struct QualifyingSession {
    track: TrackGeometry,
    config: RaceConfig,
    player: Session,
    ai_times_ms: [u64; AI_CAR_COUNT],
    phase: QualifyingPhase,
    tick: u64,
}

impl QualifyingSession {
    /// Starts Qualifying on `track` with the Grand Prix session options in
    /// `config` (`grid_slot` is ignored: the grid comes from the times). The
    /// player's car rolls on the circuit just past the pit exit; lap 1 is the
    /// out-lap and lap 2 the timed flying lap.
    pub fn new(track: TrackGeometry, config: RaceConfig) -> Self {
        let mut config = config;
        config.team = roster::clamp_team(config.team);
        config.substeps = config.substeps.max(1);
        config.compound = config.weather.starting_compound(config.compound);
        let ai_times_ms = generate_ai_times(&track, &config);
        let mut player = Session::new(
            track.clone(),
            SessionConfig {
                preset: config.preset,
                calibration: config.calibration,
                substeps: config.substeps,
                seed: config.seed,
                weather: config.weather,
                compound: config.compound,
            },
        );
        // Timed session: leaving the track invalidates the lap, and a manual
        // reset adds its usual lap-time penalty.
        player.set_lap_invalidation(true);
        let start_s = track.pack().pit_lane.exit_s_m + QUALIFYING_START_PAST_EXIT_M;
        let frame = track.frame(start_s);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        player.place_car(
            frame.x,
            frame.z,
            yaw,
            QUALIFYING_START_SPEED_KMH / 3.6,
            QUALIFYING_START_GEAR,
        );
        Self {
            track,
            config,
            player,
            ai_times_ms,
            phase: QualifyingPhase::OutLap,
            tick: 0,
        }
    }

    pub fn config(&self) -> RaceConfig {
        self.config
    }

    pub fn track(&self) -> &TrackGeometry {
        &self.track
    }

    pub fn phase(&self) -> QualifyingPhase {
        self.phase
    }

    /// Advances Qualifying by one fixed 2 ms tick with the player's canonical
    /// actions. Does nothing once the flying lap is complete.
    pub fn tick(&mut self, actions: ActionState) {
        if self.phase == QualifyingPhase::Finished {
            return;
        }
        self.tick += 1;
        self.player.tick(actions);
        let snap = self.player.snapshot();
        match self.phase {
            // Lap 1 is the out-lap: the first line crossing starts the flying lap.
            QualifyingPhase::OutLap if snap.lap >= 2 => self.phase = QualifyingPhase::FlyingLap,
            // Lap 2 is the flying lap: the next line crossing completes Qualifying.
            QualifyingPhase::FlyingLap if snap.lap >= 3 => self.phase = QualifyingPhase::Finished,
            _ => {}
        }
    }

    /// Scenario setup helper for tests and diagnostic hooks: places the
    /// player's car on the circuit at station `s_m` (metres), signed lateral
    /// offset `d_m` (positive left), heading offset `yaw_offset_rad` from the
    /// track tangent, at `speed_ms` in `gear`, restarting the lap clock (see
    /// `Session::place_car`). Keeps the AI times, the phase and the clock.
    pub fn place_player(
        &mut self,
        s_m: f64,
        d_m: f64,
        yaw_offset_rad: f64,
        speed_ms: f64,
        gear: i8,
    ) {
        let frame = self.track.frame(s_m);
        let x = frame.x + frame.left_x * d_m;
        let z = frame.z + frame.left_z * d_m;
        let yaw = frame.tangent_z.atan2(frame.tangent_x) + yaw_offset_rad;
        self.player.place_car(x, z, yaw, speed_ms, gear);
    }

    /// Final classification once the flying lap is complete; before that the
    /// player has no time yet and is classified last.
    pub fn result(&self) -> QualifyingResult {
        let player = self.player.snapshot();
        self.classification(&player)
    }

    /// Snapshot of Qualifying for the HUD, presenters and tests.
    pub fn snapshot(&self) -> QualifyingSnapshot {
        let player = self.player.snapshot();
        QualifyingSnapshot {
            tick: self.tick,
            phase: self.phase,
            weather: self.config.weather,
            difficulty: self.config.difficulty,
            distance: self.config.distance,
            player,
            result: self.classification(&player),
        }
    }

    fn classification(&self, player: &SessionSnapshot) -> QualifyingResult {
        let finished = self.phase == QualifyingPhase::Finished;
        let player_flying_lap_ms = if finished { player.last_lap_ms } else { None };
        let player_lap_invalid = finished && player.last_lap_invalid;
        let player_time_ms = if finished && !player.last_lap_invalid {
            player.last_lap_ms
        } else {
            None
        };

        let field: [FieldDriver; AI_CAR_COUNT] = roster::ai_field(self.config.team);
        let player_team = roster::selected_team(self.config.team);
        let mut rows: Vec<QualifyingEntry> = Vec::with_capacity(RACE_CAR_COUNT);
        rows.push(QualifyingEntry {
            position: 0,
            car: 0,
            is_player: true,
            name: "",
            team: self.config.team,
            team_name: player_team.name,
            time_ms: player_time_ms,
        });
        for (index, driver) in field.iter().enumerate() {
            rows.push(QualifyingEntry {
                position: 0,
                car: (1 + index) as u8,
                is_player: false,
                name: driver.name,
                team: driver.team,
                team_name: roster::selected_team(driver.team).name,
                time_ms: Some(self.ai_times_ms[index]),
            });
        }
        // Fastest time takes pole; a tie goes to the lower car index (the
        // player, index 0, wins a tie); a car with no time sits last.
        rows.sort_by_key(|entry| {
            (
                entry.time_ms.is_none(),
                entry.time_ms.unwrap_or(u64::MAX),
                entry.car,
            )
        });
        let mut entries: [QualifyingEntry; RACE_CAR_COUNT] = rows
            .try_into()
            .expect("Qualifying classifies all 20 cars exactly once");
        let mut grid = [0u8; RACE_CAR_COUNT];
        for (rank, entry) in entries.iter_mut().enumerate() {
            entry.position = (rank + 1) as u8;
            grid[rank] = entry.car;
        }
        QualifyingResult {
            entries,
            grid,
            player_time_ms,
            player_lap_invalid,
            player_flying_lap_ms,
        }
    }
}

/// Generates the 19 AI Qualifying times in milliseconds from the session seed:
/// the track pack's ideal racing-line lap time scaled by the AI difficulty base
/// pace, the AI starting Compound and Weather preset grip, the driver's seeded
/// pace offset and a seeded flying-lap form draw within the AI difficulty's lap
/// form spread. The pace offset and form are the same draws as the driver's
/// race lap 1, so the Qualifying order follows real race pace.
fn generate_ai_times(track: &TrackGeometry, config: &RaceConfig) -> [u64; AI_CAR_COUNT] {
    let reference_s = track.pack().racing_line.speed_model.estimated_lap_time_s;
    let compound = ai_starting_compound(config.weather, config.distance);
    let grip = (compound.grip_scale() * config.weather.grip_scale()).max(0.05);
    let spread = config.difficulty.lap_form_spread();
    let base_pace = config.difficulty.base_pace();
    let mut times = [0u64; AI_CAR_COUNT];
    for (index, slot) in times.iter_mut().enumerate() {
        let mut rng = ai_driver_rng(config.seed, index);
        let pace_offset = rng.range(-AI_PACE_OFFSET_RANGE, AI_PACE_OFFSET_RANGE);
        let form = rng.range(-spread, spread);
        let pace = base_pace * (1.0 + pace_offset + form);
        let time_s = reference_s * AI_QUALIFYING_PACE_SCALE / (pace * grip);
        *slot = (time_s * 1000.0).round().max(1.0) as u64;
    }
    times
}
