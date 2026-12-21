//! Core simulation library for 130R.
//!
//! Every gameplay rule lives here, with no terminal or renderer access. The
//! `130r` binary only adapts terminal input into calls on this public API and
//! renders the snapshots it returns.

#![forbid(unsafe_code)]

pub mod ai;
pub mod car;
pub mod career;
pub mod eval;
pub mod input;
pub mod log;
pub mod mfd;
pub mod profile;
pub mod qualifying;
pub mod race;
pub mod records;
pub mod roster;
pub mod session;
pub mod sim;
pub mod teams;
pub mod test_track;
pub mod track;
pub mod wall;

pub use ai::{AI_CAR_COUNT, AiDifficulty, RACE_CAR_COUNT, RaceRng};
pub use car::{
    AeroDamage, AeroMode, Assists, Car, CarCheckpoint, CarControls, CarParams, CarState,
    CarStateCheckpoint, Compound, DiffPhase, EngineMap, HIGH_WEAR_THRESHOLD, ImpactSeverity,
    WeatherPreset, wear_grip_factor,
};
pub use career::{
    CAREER_CALENDAR, CAREER_POINTS, CAREER_ROUND_COUNT, CAREER_SCHEMA_VERSION, Career, CareerError,
    DRY_WEATHER_SHARE, DriverId, DriverStanding, HEAVY_RAIN_WEATHER_SHARE,
    LIGHT_RAIN_WEATHER_SHARE, RoundEntry, RoundResult, Standings, TeamStanding, draw_round_weather,
    points_for_position, round_seed,
};
pub use input::{ActionState, DriverInputCheckpoint, Preset, SteeringCalibration};
pub use log::{InputLog, TrackId};
pub use mfd::{MfdPage, MfdState};
pub use qualifying::{
    QualifyingEntry, QualifyingPhase, QualifyingResult, QualifyingSession, QualifyingSnapshot,
};
pub use race::{
    HumanCarState, HumanCheckpoint, LIVE_FINISH_GRACE_MS, LIVE_PIT_BOX_SLOTS, LaunchCheckpoint,
    MAX_LIVE_SEATS, MIN_LIVE_SEATS, PenaltyKind, PenaltyNotice, PenaltyState, RaceCarSnapshot,
    RaceConfig, RaceDistance, RacePhase, RaceSession, RaceSnapshot, SeatConfig, official_lap_count,
};
pub use records::{Ghost, LapRecord, RECORDS_SCHEMA_VERSION, RecordKey, Records};
pub use roster::{
    AI_FIELD_COUNT, FieldDriver, ROSTER_DRIVER_COUNT, TEAM_COUNT, TEAMS, Team, ai_field,
    clamp_team, selected_team,
};
pub use session::{
    DEFAULT_PIT_BOX_SLOT, GhostSnapshot, LaunchOutcome, PIT_BOX_HALF_LENGTH_M, PIT_STOP_TIME_S,
    PitPhase, Pose, Session, SessionCheckpoint, SessionConfig, SessionSnapshot,
    interpolate_ghost_pose, interpolate_pose, replay_log as replay_session,
};
pub use sim::{
    DEFAULT_SUBSTEPS, DriveSim, DriveSimCheckpoint, DriveSnapshot, ReplayResult, SimConfig,
    TickAccumulator, replay_log,
};
pub use test_track::{TestTrack, TrackPoint};
pub use track::{TrackGeometry, TrackModel, TrackPack};

/// Length of one fixed simulation tick in milliseconds (500 Hz).
pub const TICK_MS: u64 = 2;
