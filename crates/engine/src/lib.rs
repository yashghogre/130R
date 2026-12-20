//! Core simulation library for 130R.
//!
//! Every gameplay rule lives here, with no terminal or renderer access. The
//! `130r` binary only adapts terminal input into calls on this public API and
//! renders the snapshots it returns.

pub mod car;
pub mod eval;
pub mod input;
pub mod log;
pub mod profile;
pub mod sim;
pub mod test_track;
pub mod track;

pub use car::{AeroMode, Assists, Car, CarControls, CarParams, CarState};
pub use input::{ActionState, Preset, SteeringCalibration};
pub use log::InputLog;
pub use sim::{
    DEFAULT_SUBSTEPS, DriveSim, DriveSnapshot, ReplayResult, SimConfig, TickAccumulator, replay_log,
};
pub use test_track::{TestTrack, TrackPoint};

/// Length of one fixed simulation tick in milliseconds (500 Hz).
pub const TICK_MS: u64 = 2;

/// Session configuration chosen at setup. `seed` drives every random draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionConfig {
    pub seed: u64,
}

/// What a session looks like at one tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub tick: u64,
    pub elapsed_ms: u64,
}

/// A running session: the headless simulation boundary the app drives.
#[derive(Debug, Clone)]
pub struct Session {
    config: SessionConfig,
    tick: u64,
}

impl Session {
    /// Starts a new session at tick zero.
    pub fn start(config: SessionConfig) -> Self {
        Self { config, tick: 0 }
    }

    pub fn config(&self) -> SessionConfig {
        self.config
    }

    /// Advances the simulation by exactly one fixed tick.
    pub fn advance(&mut self) {
        self.tick += 1;
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            tick: self.tick,
            elapsed_ms: self.tick * TICK_MS,
        }
    }
}
