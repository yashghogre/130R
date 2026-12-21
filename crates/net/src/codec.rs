//! Versioned multiplayer protocol messages and the compact snapshot codec.
//!
//! Every message starts with the protocol version (`u16` little-endian) and a
//! one-byte kind, followed by its payload. Control stream messages are capped
//! at [`MAX_CONTROL_BYTES`], input frames at [`MAX_INPUT_FRAME_BYTES`] and
//! snapshots / results at [`MAX_SNAPSHOT_BYTES`]; a decoder checks the cap before
//! reading any payload and rejects trailing bytes. All enums, indices, counts
//! and ticks are validated, so malformed bytes return [`ProtocolError`] and
//! never panic.
//!
//! Compact snapshot types live only here. They map to and from the real engine
//! types with exhaustive destructuring/construction, so a new field on
//! `SessionSnapshot`, `RaceSnapshot` or `RaceCarSnapshot` fails to compile
//! until the wire format carries it. Quantised fields are rounded fixed-point
//! values; timing fields are exact integers (milliseconds or 500 Hz ticks).

use std::borrow::Cow;
use std::fmt;

use engine::ai::AiDifficulty;
use engine::car::{
    AeroDamage, AeroMode, BRAKE_MIGRATION_MAX, CarCheckpoint, CarStateCheckpoint, Compound,
    DIFF_MAX_LEVEL, DiffPhase, EngineMap, WeatherPreset,
};
use engine::input::{ActionState, DriverInputCheckpoint, Preset, SteeringCalibration};
use engine::log::TrackId;
use engine::mfd::{MfdPage, MfdState};
use engine::race::{
    HumanCarState, LaunchCheckpoint, MAX_LIVE_SEATS, MIN_LIVE_SEATS, PenaltyKind, PenaltyNotice,
    PenaltyState, RaceCarSnapshot, RaceDistance, RacePhase, RaceSnapshot,
};
use engine::roster::{TEAM_COUNT, TEAMS};
use engine::session::{PitPhase, SECTOR_COUNT, SessionCheckpoint, SessionSnapshot};
use engine::sim::DriveSimCheckpoint;

/// Multiplayer protocol version carried as the first field of every message.
pub const PROTOCOL_VERSION: u16 = 1;

/// Largest control or lobby message, in bytes.
pub const MAX_CONTROL_BYTES: usize = 1024;
/// Largest unreliable input frame, in bytes.
pub const MAX_INPUT_FRAME_BYTES: usize = 1024;
/// Largest snapshot or `RaceOver` message, in bytes.
pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024;
/// Largest own-car prediction `Checkpoint` message, in bytes (exact f64 state,
/// measured around 550-650 bytes for two to eight humans).
pub const MAX_CHECKPOINT_BYTES: usize = 1024;
/// Largest pasted join ticket accepted by [`crate::JoinInfo::parse`], in bytes.
pub const MAX_TICKET_BYTES: usize = 4 * 1024;

/// Longest Player name, in trimmed ASCII characters (profile rule).
pub const MAX_NAME_CHARS: usize = 16;
/// Longest application version string, in ASCII characters.
pub const MAX_APP_VERSION_CHARS: usize = 32;
/// Most 500 Hz ticks in one `InputFrame` (400 ms of input redundancy).
pub const MAX_INPUT_FRAME_TICKS: usize = 200;
/// Largest tick value accepted anywhere on the wire (24 hours at 500 Hz).
pub const MAX_TICK: u64 = 24 * 60 * 60 * 500;
/// Largest engine substep count accepted in a checkpoint.
pub const MAX_CHECKPOINT_SUBSTEPS: u32 = 64;
/// Largest absolute value accepted for any floating-point checkpoint field.
const CHECKPOINT_FLOAT_LIMIT: f64 = 1e9;
/// Largest lap count accepted on the wire.
pub const MAX_TOTAL_LAPS_LIMIT: u32 = 1000;
/// Longest single lap or race time accepted on the wire, milliseconds.
pub const MAX_TIME_MS: u64 = 24 * 60 * 60 * 1000;

/// Action bits that stay active while held and may therefore be repeated for a
/// missing input tick. One-shot bits (reset, shifts, toggles, bias, MFD and pit
/// limiter) are never repeated.
pub const HELD_ACTION_BITS: u32 = ActionState::THROTTLE
    | ActionState::BRAKE
    | ActionState::STEER_LEFT
    | ActionState::STEER_RIGHT
    | ActionState::HALF_THROTTLE
    | ActionState::HALF_BRAKE
    | ActionState::BOOST;

/// Returns only the held bits of `action`; the repeat value for a missing tick.
#[must_use]
pub fn hold_repeat(action: ActionState) -> ActionState {
    ActionState::from_bits(action.bits() & HELD_ACTION_BITS)
}

/// Why a host refused a join request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    UnsupportedProtocol,
    Full,
    RaceInProgress,
    InvalidHello,
    Busy,
    Timeout,
}

impl RejectReason {
    fn as_u8(self) -> u8 {
        match self {
            Self::UnsupportedProtocol => 0,
            Self::Full => 1,
            Self::RaceInProgress => 2,
            Self::InvalidHello => 3,
            Self::Busy => 4,
            Self::Timeout => 5,
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::UnsupportedProtocol),
            1 => Some(Self::Full),
            2 => Some(Self::RaceInProgress),
            3 => Some(Self::InvalidHello),
            4 => Some(Self::Busy),
            5 => Some(Self::Timeout),
            _ => None,
        }
    }
}

/// Why a peer is leaving or being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByeReason {
    Leaving,
    Kicked,
    HostLeft,
    InvalidChoice,
    Timeout,
    RateLimited,
}

impl ByeReason {
    fn as_u8(self) -> u8 {
        match self {
            Self::Leaving => 0,
            Self::Kicked => 1,
            Self::HostLeft => 2,
            Self::InvalidChoice => 3,
            Self::Timeout => 4,
            Self::RateLimited => 5,
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Leaving),
            1 => Some(Self::Kicked),
            2 => Some(Self::HostLeft),
            3 => Some(Self::InvalidChoice),
            4 => Some(Self::Timeout),
            5 => Some(Self::RateLimited),
            _ => None,
        }
    }
}

/// The three host-picked setup fields shared by the lobby and the race.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LobbyConfig {
    pub circuit: TrackId,
    pub distance: RaceDistance,
    pub weather: WeatherPreset,
}

/// One player in the lobby or the race classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    pub seat: u8,
    pub name: String,
    pub team: u8,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub compound: Compound,
    pub ready: bool,
    pub connected: bool,
    pub ping_ms: Option<u16>,
}

/// A player's car choice and ready flag (the `PlayerChoice` message).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerChoice {
    pub team: u8,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub compound: Compound,
    pub ready: bool,
}

/// Join request with the player's name and initial choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub protocol: u16,
    pub app_version: String,
    pub name: String,
    pub team: u8,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub compound: Compound,
}

/// Seat assignment and the current lobby.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub seat: u8,
    pub config: LobbyConfig,
    pub players: Vec<Player>,
    pub host_app_version: String,
}

/// Refusal of a join request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reject {
    pub reason: RejectReason,
}

/// Lobby state broadcast after any change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lobby {
    pub config: LobbyConfig,
    pub players: Vec<Player>,
}

/// Race start: seed, shared setup and host timeline tick of race tick 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub seed: u64,
    pub config: LobbyConfig,
    pub start_tick: u64,
}

/// Consecutive ticks of one seat's input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputFrame {
    pub start_tick: u64,
    pub first_tick: u64,
    pub actions: Vec<ActionState>,
}

/// Liveness probe; the reply carries the host timeline tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ping {
    pub seq: u32,
}

/// Reply to [`Ping`]; `host_tick` is the responder's host timeline tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pong {
    pub seq: u32,
    pub host_tick: u64,
}

/// Leave or removal notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bye {
    pub reason: ByeReason,
}

/// One human car's exact authoritative state at host race `tick`, sent only
/// to that seat's client for own-car prediction and reconciliation.
#[derive(Debug, Clone, PartialEq)]
pub struct Checkpoint {
    /// Seat whose car this checkpoint describes (1..=7 for clients).
    pub seat: u8,
    /// Host race engine tick at which the state was captured.
    pub tick: u64,
    /// Complete exported human car state at `tick`.
    pub state: HumanCarState,
}

/// Wire-level message. Snapshot payloads are validated on decode.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Message {
    Hello(Hello),
    Welcome(Welcome),
    Reject(Reject),
    Lobby(Lobby),
    PlayerChoice(PlayerChoice),
    Start(Start),
    InputFrame(InputFrame),
    Snapshot(Snapshot),
    RaceOver(RaceOver),
    Ping(Ping),
    Pong(Pong),
    Bye(Bye),
    Checkpoint(Checkpoint),
}

/// Structure or validation failure while encoding or decoding a message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolError {
    /// Input ended before a complete message was read.
    Truncated,
    /// The message is larger than the cap for its kind.
    TooLarge { size: usize, max: usize },
    /// The leading protocol version differs from [`PROTOCOL_VERSION`].
    UnsupportedVersion(u16),
    /// The message kind byte is unknown.
    UnknownKind(u8),
    /// Bytes remain after the message payload.
    TrailingBytes,
    /// A string is not valid UTF-8.
    BadUtf8,
    /// A player name breaks the trim/1-16/ASCII-printable rule.
    BadName,
    /// An application version string is empty, too long or not printable ASCII.
    BadVersion,
    /// A field holds a reserved enum value or out-of-range value.
    BadValue(&'static str),
    /// `order` is not a permutation of `0..cars.len()`.
    BadOrder,
    /// A snapshot or message count is outside its allowed range.
    BadCount(&'static str),
    /// A tick is outside `0..=MAX_TICK` or inconsistent.
    BadTick(&'static str),
    /// A choice field is out of range (team, compound, enum).
    BadChoice,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("message is truncated"),
            Self::TooLarge { size, max } => {
                write!(f, "message is {size} bytes, limit is {max}")
            }
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Self::UnknownKind(k) => write!(f, "unknown message kind {k}"),
            Self::TrailingBytes => f.write_str("message has trailing bytes"),
            Self::BadUtf8 => f.write_str("message string is not UTF-8"),
            Self::BadName => f.write_str("invalid player name"),
            Self::BadVersion => f.write_str("invalid app version"),
            Self::BadValue(field) => write!(f, "invalid value for {field}"),
            Self::BadOrder => f.write_str("running order is not a permutation"),
            Self::BadCount(field) => write!(f, "invalid count for {field}"),
            Self::BadTick(field) => write!(f, "invalid tick for {field}"),
            Self::BadChoice => f.write_str("invalid player choice"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Trims and validates a player name with the profile rule plus ASCII-printable
/// only (no control, bidi, zero-width or escape characters).
pub fn validate_player_name(input: &str) -> Result<String, ProtocolError> {
    let name = input.trim();
    let chars = name.chars().count();
    if name.is_empty()
        || chars > MAX_NAME_CHARS
        || !name.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(ProtocolError::BadName);
    }
    Ok(name.to_string())
}

/// Client-side defence in depth before a name reaches any display: trim, keep
/// only ASCII printable characters and spaces, cap at 16 characters and fall
/// back to `Player` when nothing remains.
#[must_use]
pub fn sanitise_display_name(input: &str) -> String {
    let cleaned: String = input
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_graphic() || *ch == ' ')
        .take(MAX_NAME_CHARS)
        .collect();
    if cleaned.is_empty() {
        "Player".to_string()
    } else {
        cleaned
    }
}

/// Validates an application version string: 1 to 32 printable ASCII chars.
pub fn validate_app_version(input: &str) -> Result<String, ProtocolError> {
    let version = input.trim();
    if version.is_empty()
        || version.chars().count() > MAX_APP_VERSION_CHARS
        || !version.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(ProtocolError::BadVersion);
    }
    Ok(version.to_string())
}

/// Validates a car/driver choice (team, scheme, calibration and a dry starting
/// Compound). Shared by Hello, PlayerChoice, Welcome and Lobby on both ends.
pub fn validate_choice(
    team: u8,
    preset: Preset,
    calibration: SteeringCalibration,
    compound: Compound,
) -> Result<(), ProtocolError> {
    if usize::from(team) >= TEAM_COUNT || !compound.is_dry() {
        return Err(ProtocolError::BadChoice);
    }
    let _ = (preset, calibration);
    Ok(())
}

// ---------------------------------------------------------------------------
// Encoding primitives
// ---------------------------------------------------------------------------

const KIND_HELLO: u8 = 0;
const KIND_WELCOME: u8 = 1;
const KIND_REJECT: u8 = 2;
const KIND_LOBBY: u8 = 3;
const KIND_PLAYER_CHOICE: u8 = 4;
const KIND_START: u8 = 5;
const KIND_INPUT_FRAME: u8 = 6;
const KIND_SNAPSHOT: u8 = 7;
const KIND_RACE_OVER: u8 = 8;
const KIND_PING: u8 = 9;
const KIND_PONG: u8 = 10;
const KIND_BYE: u8 = 11;
const KIND_CHECKPOINT: u8 = 12;

fn cap_for_kind(kind: u8) -> Option<usize> {
    match kind {
        KIND_HELLO | KIND_WELCOME | KIND_REJECT | KIND_LOBBY | KIND_PLAYER_CHOICE | KIND_START
        | KIND_PING | KIND_PONG | KIND_BYE => Some(MAX_CONTROL_BYTES),
        KIND_INPUT_FRAME => Some(MAX_INPUT_FRAME_BYTES),
        KIND_SNAPSHOT | KIND_RACE_OVER => Some(MAX_SNAPSHOT_BYTES),
        KIND_CHECKPOINT => Some(MAX_CHECKPOINT_BYTES),
        _ => None,
    }
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new(kind: u8) -> Self {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
        buf.push(kind);
        Self { buf }
    }

    fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    fn bool(&mut self, value: bool) {
        self.buf.push(u8::from(value));
    }

    fn u16(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn i16(&mut self, value: i16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn i8(&mut self, value: i8) {
        self.buf.push(value as u8);
    }

    fn f64_bits(&mut self, value: f64) {
        self.buf.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    fn varint(&mut self, mut value: u64) {
        loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                self.buf.push(low);
                break;
            }
            self.buf.push(low | 0x80);
        }
    }

    fn opt_u64(&mut self, value: Option<u64>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                self.varint(value);
            }
        }
    }

    fn opt_u8(&mut self, value: Option<u8>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                self.u8(value);
            }
        }
    }

    fn opt_i32(&mut self, value: Option<i32>) {
        match value {
            None => self.u8(0),
            Some(value) => {
                self.u8(1);
                let zigzag = ((i64::from(value) << 1) ^ (i64::from(value) >> 63)) as u64;
                self.varint(zigzag);
            }
        }
    }

    fn f32_bits(&mut self, value: f64) {
        self.u32((value as f32).to_bits());
    }

    fn bytes_str(&mut self, value: &str, max: usize) -> Result<(), ProtocolError> {
        let bytes = value.as_bytes();
        if bytes.len() > max || bytes.len() > usize::from(u8::MAX) {
            return Err(ProtocolError::BadValue("string length"));
        }
        self.u8(bytes.len() as u8);
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn finish(self, max: usize) -> Result<Vec<u8>, ProtocolError> {
        if self.buf.len() > max {
            return Err(ProtocolError::TooLarge {
                size: self.buf.len(),
                max,
            });
        }
        Ok(self.buf)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn remaining(&self) -> usize {
        self.bytes.len()
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], ProtocolError> {
        if self.bytes.len() < count {
            return Err(ProtocolError::Truncated);
        }
        let (head, tail) = self.bytes.split_at(count);
        self.bytes = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, ProtocolError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProtocolError::BadValue("bool")),
        }
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i16(&mut self) -> Result<i16, ProtocolError> {
        Ok(self.u16()? as i16)
    }

    fn i32(&mut self) -> Result<i32, ProtocolError> {
        Ok(self.u32()? as i32)
    }

    fn i8(&mut self) -> Result<i8, ProtocolError> {
        Ok(self.u8()? as i8)
    }

    fn f64_bits(&mut self) -> Result<f64, ProtocolError> {
        let bytes = self.take(8)?;
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        Ok(f64::from_bits(u64::from_le_bytes(raw)))
    }

    fn varint(&mut self) -> Result<u64, ProtocolError> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            if shift >= 64 {
                return Err(ProtocolError::BadValue("varint"));
            }
            let low = u64::from(byte & 0x7f);
            if shift == 63 && low > 1 {
                return Err(ProtocolError::BadValue("varint"));
            }
            value |= low << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    fn opt_u64(&mut self) -> Result<Option<u64>, ProtocolError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.varint()?)),
            _ => Err(ProtocolError::BadValue("option")),
        }
    }

    fn opt_u8(&mut self) -> Result<Option<u8>, ProtocolError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u8()?)),
            _ => Err(ProtocolError::BadValue("option")),
        }
    }

    fn opt_i32(&mut self) -> Result<Option<i32>, ProtocolError> {
        match self.u8()? {
            0 => Ok(None),
            1 => {
                let zigzag = self.varint()?;
                let value = ((zigzag >> 1) as i64 ^ -((zigzag & 1) as i64)) as i32;
                Ok(Some(value))
            }
            _ => Err(ProtocolError::BadValue("option")),
        }
    }

    fn f32_bits(&mut self) -> Result<f64, ProtocolError> {
        Ok(f64::from(f32::from_bits(self.u32()?)))
    }

    fn bytes_str(&mut self, max: usize) -> Result<String, ProtocolError> {
        let len = usize::from(self.u8()?);
        if len > max {
            return Err(ProtocolError::BadValue("string length"));
        }
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| ProtocolError::BadUtf8)
    }

    fn name(&mut self) -> Result<String, ProtocolError> {
        let raw = self.bytes_str(MAX_NAME_CHARS + 8)?;
        validate_player_name(&raw)
    }

    fn app_version(&mut self) -> Result<String, ProtocolError> {
        let raw = self.bytes_str(MAX_APP_VERSION_CHARS)?;
        validate_app_version(&raw)
    }
}

// ---------------------------------------------------------------------------
// Small exhaustive enum codecs
// ---------------------------------------------------------------------------

fn preset_from(value: u8) -> Result<Preset, ProtocolError> {
    Preset::from_u8(value).ok_or(ProtocolError::BadValue("preset"))
}

fn calibration_from(value: u8) -> Result<SteeringCalibration, ProtocolError> {
    SteeringCalibration::from_u8(value).ok_or(ProtocolError::BadValue("calibration"))
}

fn compound_from(value: u8) -> Result<Compound, ProtocolError> {
    Compound::from_u8(value).ok_or(ProtocolError::BadValue("compound"))
}

fn weather_from(value: u8) -> Result<WeatherPreset, ProtocolError> {
    WeatherPreset::from_u8(value).ok_or(ProtocolError::BadValue("weather"))
}

fn distance_from(value: u8) -> Result<RaceDistance, ProtocolError> {
    RaceDistance::from_u8(value).ok_or(ProtocolError::BadValue("distance"))
}

fn difficulty_from(value: u8) -> Result<AiDifficulty, ProtocolError> {
    AiDifficulty::from_u8(value).ok_or(ProtocolError::BadValue("difficulty"))
}

fn track_from(value: u8) -> Result<TrackId, ProtocolError> {
    TrackId::from_u8(value).ok_or(ProtocolError::BadValue("circuit"))
}

fn aero_mode_as_u8(mode: AeroMode) -> u8 {
    match mode {
        AeroMode::Corner => 0,
        AeroMode::Straight => 1,
    }
}

fn aero_mode_from(value: u8) -> Result<AeroMode, ProtocolError> {
    match value {
        0 => Ok(AeroMode::Corner),
        1 => Ok(AeroMode::Straight),
        _ => Err(ProtocolError::BadValue("aero_mode")),
    }
}

fn engine_map_as_u8(map: EngineMap) -> u8 {
    match map {
        EngineMap::Save => 0,
        EngineMap::Race => 1,
        EngineMap::Push => 2,
    }
}

fn engine_map_from(value: u8) -> Result<EngineMap, ProtocolError> {
    match value {
        0 => Ok(EngineMap::Save),
        1 => Ok(EngineMap::Race),
        2 => Ok(EngineMap::Push),
        _ => Err(ProtocolError::BadValue("engine_map")),
    }
}

fn diff_phase_as_u8(phase: DiffPhase) -> u8 {
    match phase {
        DiffPhase::Entry => 0,
        DiffPhase::Mid => 1,
        DiffPhase::Exit => 2,
    }
}

fn diff_phase_from(value: u8) -> Result<DiffPhase, ProtocolError> {
    match value {
        0 => Ok(DiffPhase::Entry),
        1 => Ok(DiffPhase::Mid),
        2 => Ok(DiffPhase::Exit),
        _ => Err(ProtocolError::BadValue("diff_phase")),
    }
}

fn pit_phase_as_u8(phase: PitPhase) -> u8 {
    match phase {
        PitPhase::OnTrack => 0,
        PitPhase::InLane => 1,
        PitPhase::Stopped => 2,
        PitPhase::Released => 3,
    }
}

fn pit_phase_from(value: u8) -> Result<PitPhase, ProtocolError> {
    match value {
        0 => Ok(PitPhase::OnTrack),
        1 => Ok(PitPhase::InLane),
        2 => Ok(PitPhase::Stopped),
        3 => Ok(PitPhase::Released),
        _ => Err(ProtocolError::BadValue("pit_phase")),
    }
}

fn mfd_page_as_u8(page: MfdPage) -> u8 {
    match page {
        MfdPage::Brakes => 0,
        MfdPage::Differential => 1,
        MfdPage::Energy => 2,
        MfdPage::Info => 3,
        MfdPage::Pit => 4,
    }
}

fn mfd_page_from(value: u8) -> Result<MfdPage, ProtocolError> {
    match value {
        0 => Ok(MfdPage::Brakes),
        1 => Ok(MfdPage::Differential),
        2 => Ok(MfdPage::Energy),
        3 => Ok(MfdPage::Info),
        4 => Ok(MfdPage::Pit),
        _ => Err(ProtocolError::BadValue("mfd_page")),
    }
}

fn penalty_kind_as_u8(kind: PenaltyKind) -> u8 {
    match kind {
        PenaltyKind::TrackLimitsWarning => 0,
        PenaltyKind::TrackLimits => 1,
        PenaltyKind::PitSpeeding => 2,
        PenaltyKind::JumpStart => 3,
        PenaltyKind::Collision => 4,
        PenaltyKind::HeavyCollision => 5,
        PenaltyKind::ResetToTrack => 6,
    }
}

fn penalty_kind_from(value: u8) -> Result<PenaltyKind, ProtocolError> {
    match value {
        0 => Ok(PenaltyKind::TrackLimitsWarning),
        1 => Ok(PenaltyKind::TrackLimits),
        2 => Ok(PenaltyKind::PitSpeeding),
        3 => Ok(PenaltyKind::JumpStart),
        4 => Ok(PenaltyKind::Collision),
        5 => Ok(PenaltyKind::HeavyCollision),
        6 => Ok(PenaltyKind::ResetToTrack),
        _ => Err(ProtocolError::BadValue("penalty_kind")),
    }
}

fn race_phase_as_u8(phase: RacePhase) -> u8 {
    match phase {
        RacePhase::PreStart => 0,
        RacePhase::Lights { lit } => lit,
        RacePhase::Racing => 6,
        RacePhase::Finished => 7,
    }
}

fn race_phase_from(value: u8) -> Result<RacePhase, ProtocolError> {
    match value {
        0 => Ok(RacePhase::PreStart),
        lit @ 1..=5 => Ok(RacePhase::Lights { lit }),
        6 => Ok(RacePhase::Racing),
        7 => Ok(RacePhase::Finished),
        _ => Err(ProtocolError::BadValue("race_phase")),
    }
}

fn check_tick(value: u64, field: &'static str) -> Result<(), ProtocolError> {
    if value > MAX_TICK {
        return Err(ProtocolError::BadTick(field));
    }
    Ok(())
}

fn check_time(value: u64, field: &'static str) -> Result<(), ProtocolError> {
    if value > MAX_TIME_MS {
        return Err(ProtocolError::BadValue(field));
    }
    Ok(())
}

fn quant_u16(value: f64, scale: f64) -> u16 {
    let scaled = (value * scale).round();
    if scaled.is_nan() {
        return 0;
    }
    scaled.clamp(0.0, f64::from(u16::MAX)) as u16
}

fn quant_i16(value: f64, scale: f64) -> i16 {
    let scaled = (value * scale).round();
    if scaled.is_nan() {
        return 0;
    }
    scaled.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn quant_i32(value: f64, scale: f64) -> i32 {
    let scaled = (value * scale).round();
    if scaled.is_nan() {
        return 0;
    }
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn dequant_u16(raw: u16, scale: f64) -> f64 {
    f64::from(raw) / scale
}

fn dequant_i16(raw: i16, scale: f64) -> f64 {
    f64::from(raw) / scale
}

fn dequant_i32(raw: i32, scale: f64) -> f64 {
    f64::from(raw) / scale
}

// ---------------------------------------------------------------------------
// Control payload codecs
// ---------------------------------------------------------------------------

fn write_lobby_config(w: &mut Writer, config: &LobbyConfig) {
    w.u8(config.circuit.as_u8());
    w.u8(config.distance.as_u8());
    w.u8(config.weather.as_u8());
}

fn read_lobby_config(r: &mut Reader<'_>) -> Result<LobbyConfig, ProtocolError> {
    let circuit = track_from(r.u8()?)?;
    let distance = distance_from(r.u8()?)?;
    let weather = weather_from(r.u8()?)?;
    Ok(LobbyConfig {
        circuit,
        distance,
        weather,
    })
}

fn write_player(w: &mut Writer, player: &Player) -> Result<(), ProtocolError> {
    let name = validate_player_name(&player.name)?;
    validate_choice(
        player.team,
        player.preset,
        player.calibration,
        player.compound,
    )
    .map_err(|_| ProtocolError::BadChoice)?;
    if player.seat >= MAX_LIVE_SEATS as u8 {
        return Err(ProtocolError::BadValue("seat"));
    }
    w.u8(player.seat);
    w.bytes_str(&name, MAX_NAME_CHARS)?;
    w.u8(player.team);
    w.u8(player.preset.as_u8());
    w.u8(player.calibration.as_u8());
    w.u8(player.compound.as_u8());
    let mut flags = 0u8;
    if player.ready {
        flags |= 1;
    }
    if player.connected {
        flags |= 2;
    }
    w.u8(flags);
    match player.ping_ms {
        None => w.u8(0),
        Some(ms) => {
            w.u8(1);
            w.u16(ms);
        }
    }
    Ok(())
}

fn read_player(r: &mut Reader<'_>) -> Result<Player, ProtocolError> {
    let seat = r.u8()?;
    if seat >= MAX_LIVE_SEATS as u8 {
        return Err(ProtocolError::BadValue("seat"));
    }
    let name = r.name()?;
    let team = r.u8()?;
    let preset = preset_from(r.u8()?)?;
    let calibration = calibration_from(r.u8()?)?;
    let compound = compound_from(r.u8()?)?;
    validate_choice(team, preset, calibration, compound).map_err(|_| ProtocolError::BadChoice)?;
    let flags = r.u8()?;
    if flags & !3 != 0 {
        return Err(ProtocolError::BadValue("player flags"));
    }
    let ready = flags & 1 != 0;
    let connected = flags & 2 != 0;
    let ping_ms = match r.u8()? {
        0 => None,
        1 => Some(r.u16()?),
        _ => return Err(ProtocolError::BadValue("option")),
    };
    Ok(Player {
        seat,
        name,
        team,
        preset,
        calibration,
        compound,
        ready,
        connected,
        ping_ms,
    })
}

fn write_players(w: &mut Writer, players: &[Player]) -> Result<(), ProtocolError> {
    if players.is_empty() || players.len() > MAX_LIVE_SEATS {
        return Err(ProtocolError::BadCount("players"));
    }
    w.u8(players.len() as u8);
    for (index, player) in players.iter().enumerate() {
        if usize::from(player.seat) != index {
            return Err(ProtocolError::BadValue("seat"));
        }
        write_player(w, player)?;
    }
    Ok(())
}

fn read_players(r: &mut Reader<'_>) -> Result<Vec<Player>, ProtocolError> {
    let count = usize::from(r.u8()?);
    if count == 0 || count > MAX_LIVE_SEATS {
        return Err(ProtocolError::BadCount("players"));
    }
    let mut players = Vec::with_capacity(count);
    for index in 0..count {
        let player = read_player(r)?;
        if usize::from(player.seat) != index {
            return Err(ProtocolError::BadValue("seat"));
        }
        players.push(player);
    }
    Ok(players)
}

fn encode_hello(hello: &Hello) -> Result<Vec<u8>, ProtocolError> {
    if hello.protocol != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(hello.protocol));
    }
    let version = validate_app_version(&hello.app_version)?;
    let name = validate_player_name(&hello.name)?;
    validate_choice(hello.team, hello.preset, hello.calibration, hello.compound)?;
    let mut w = Writer::new(KIND_HELLO);
    w.bytes_str(&version, MAX_APP_VERSION_CHARS)?;
    w.bytes_str(&name, MAX_NAME_CHARS)?;
    w.u8(hello.team);
    w.u8(hello.preset.as_u8());
    w.u8(hello.calibration.as_u8());
    w.u8(hello.compound.as_u8());
    w.finish(MAX_CONTROL_BYTES)
}

fn decode_hello(r: &mut Reader<'_>) -> Result<Hello, ProtocolError> {
    let app_version = r.app_version()?;
    let name = r.name()?;
    let team = r.u8()?;
    let preset = preset_from(r.u8()?)?;
    let calibration = calibration_from(r.u8()?)?;
    let compound = compound_from(r.u8()?)?;
    validate_choice(team, preset, calibration, compound)?;
    Ok(Hello {
        protocol: PROTOCOL_VERSION,
        app_version,
        name,
        team,
        preset,
        calibration,
        compound,
    })
}

fn encode_welcome(welcome: &Welcome) -> Result<Vec<u8>, ProtocolError> {
    let host_version = validate_app_version(&welcome.host_app_version)?;
    if usize::from(welcome.seat) >= welcome.players.len() {
        return Err(ProtocolError::BadValue("seat"));
    }
    let mut w = Writer::new(KIND_WELCOME);
    w.u8(welcome.seat);
    write_lobby_config(&mut w, &welcome.config);
    write_players(&mut w, &welcome.players)?;
    w.bytes_str(&host_version, MAX_APP_VERSION_CHARS)?;
    w.finish(MAX_CONTROL_BYTES)
}

fn decode_welcome(r: &mut Reader<'_>) -> Result<Welcome, ProtocolError> {
    let seat = r.u8()?;
    let config = read_lobby_config(r)?;
    let players = read_players(r)?;
    let host_app_version = r.app_version()?;
    if usize::from(seat) >= players.len() {
        return Err(ProtocolError::BadValue("seat"));
    }
    Ok(Welcome {
        seat,
        config,
        players,
        host_app_version,
    })
}

fn encode_player_choice(choice: &PlayerChoice) -> Result<Vec<u8>, ProtocolError> {
    validate_choice(
        choice.team,
        choice.preset,
        choice.calibration,
        choice.compound,
    )?;
    let mut w = Writer::new(KIND_PLAYER_CHOICE);
    w.u8(choice.team);
    w.u8(choice.preset.as_u8());
    w.u8(choice.calibration.as_u8());
    w.u8(choice.compound.as_u8());
    w.bool(choice.ready);
    w.finish(MAX_CONTROL_BYTES)
}

fn decode_player_choice(r: &mut Reader<'_>) -> Result<PlayerChoice, ProtocolError> {
    let team = r.u8()?;
    let preset = preset_from(r.u8()?)?;
    let calibration = calibration_from(r.u8()?)?;
    let compound = compound_from(r.u8()?)?;
    validate_choice(team, preset, calibration, compound)?;
    let ready = r.bool()?;
    Ok(PlayerChoice {
        team,
        preset,
        calibration,
        compound,
        ready,
    })
}

fn encode_start(start: &Start) -> Result<Vec<u8>, ProtocolError> {
    if start.start_tick == 0 {
        return Err(ProtocolError::BadTick("start_tick"));
    }
    check_tick(start.start_tick, "start_tick")?;
    let mut w = Writer::new(KIND_START);
    w.varint(start.seed);
    write_lobby_config(&mut w, &start.config);
    w.varint(start.start_tick);
    w.finish(MAX_CONTROL_BYTES)
}

fn decode_start(r: &mut Reader<'_>) -> Result<Start, ProtocolError> {
    let seed = r.varint()?;
    let config = read_lobby_config(r)?;
    let start_tick = r.varint()?;
    if start_tick == 0 {
        return Err(ProtocolError::BadTick("start_tick"));
    }
    check_tick(start_tick, "start_tick")?;
    Ok(Start {
        seed,
        config,
        start_tick,
    })
}

fn encode_input_frame(frame: &InputFrame) -> Result<Vec<u8>, ProtocolError> {
    if frame.first_tick == 0 {
        return Err(ProtocolError::BadTick("first_tick"));
    }
    check_tick(frame.start_tick, "start_tick")?;
    check_tick(frame.first_tick, "first_tick")?;
    let count = frame.actions.len();
    if count == 0 || count > MAX_INPUT_FRAME_TICKS {
        return Err(ProtocolError::BadCount("input actions"));
    }
    let last_tick = frame
        .first_tick
        .checked_add(count as u64 - 1)
        .ok_or(ProtocolError::BadTick("first_tick"))?;
    check_tick(last_tick, "first_tick")?;
    let mut w = Writer::new(KIND_INPUT_FRAME);
    w.varint(frame.start_tick);
    w.varint(frame.first_tick);
    w.varint(count as u64);
    for action in &frame.actions {
        w.u32(action.bits() & ActionState::ALL_BITS);
    }
    w.finish(MAX_INPUT_FRAME_BYTES)
}

fn decode_input_frame(r: &mut Reader<'_>) -> Result<InputFrame, ProtocolError> {
    let start_tick = r.varint()?;
    check_tick(start_tick, "start_tick")?;
    let first_tick = r.varint()?;
    if first_tick == 0 {
        return Err(ProtocolError::BadTick("first_tick"));
    }
    check_tick(first_tick, "first_tick")?;
    let count_raw = r.varint()?;
    let count = usize::try_from(count_raw).map_err(|_| ProtocolError::BadCount("input actions"))?;
    if count == 0 || count > MAX_INPUT_FRAME_TICKS {
        return Err(ProtocolError::BadCount("input actions"));
    }
    let last_tick = first_tick
        .checked_add(count as u64 - 1)
        .ok_or(ProtocolError::BadTick("first_tick"))?;
    check_tick(last_tick, "first_tick")?;
    let mut actions = Vec::with_capacity(count);
    for _ in 0..count {
        let bits = r.u32()?;
        if bits & !ActionState::ALL_BITS != 0 {
            return Err(ProtocolError::BadValue("action bits"));
        }
        actions.push(ActionState::from_bits(bits));
    }
    Ok(InputFrame {
        start_tick,
        first_tick,
        actions,
    })
}

// ---------------------------------------------------------------------------
// Snapshot codec: compact wire structs mapped to the engine snapshot types
// ---------------------------------------------------------------------------

const CAR_FLAG_IS_PLAYER: u16 = 1 << 0;
const CAR_FLAG_FINISHED: u16 = 1 << 1;
const CAR_FLAG_WHEELSPIN: u16 = 1 << 2;
const CAR_FLAG_FRONT_LOCK: u16 = 1 << 3;
const CAR_FLAG_HIGH_WEAR: u16 = 1 << 4;
const CAR_FLAG_IN_PIT_LANE: u16 = 1 << 5;
const CAR_FLAG_OFF_TRACK: u16 = 1 << 6;
const CAR_FLAG_DNF: u16 = 1 << 7;
const CAR_FLAG_AERO_FRONT: u16 = 1 << 8;
const CAR_FLAG_AERO_FLOOR: u16 = 1 << 9;
const CAR_FLAG_MASK: u16 = (1 << 10) - 1;

const HUD_FLAG_WHEELSPIN: u32 = 1 << 0;
const HUD_FLAG_FRONT_LOCK: u32 = 1 << 1;
const HUD_FLAG_REAR_LOCK: u32 = 1 << 2;
const HUD_FLAG_OFF_TRACK: u32 = 1 << 3;
const HUD_FLAG_SHIFT_CUT: u32 = 1 << 4;
const HUD_FLAG_HIGH_WEAR: u32 = 1 << 5;
const HUD_FLAG_PIT_LIMITER: u32 = 1 << 6;
const HUD_FLAG_BOOST: u32 = 1 << 7;
const HUD_FLAG_OVERTAKE_AVAILABLE: u32 = 1 << 8;
const HUD_FLAG_OVERTAKE_ACTIVE: u32 = 1 << 9;
const HUD_FLAG_OVERTAKE_PENDING: u32 = 1 << 10;
const HUD_FLAG_LEADER_CROSSED: u32 = 1 << 11;
const HUD_FLAG_LAP_INVALID: u32 = 1 << 12;
const HUD_FLAG_LAST_LAP_INVALID: u32 = 1 << 13;
const HUD_FLAG_PAUSED: u32 = 1 << 14;
const HUD_FLAG_LAUNCH_BOG: u32 = 1 << 15;
const HUD_FLAG_LAUNCH_WHEELSPIN: u32 = 1 << 16;
const HUD_FLAG_AERO_FRONT: u32 = 1 << 17;
const HUD_FLAG_AERO_FLOOR: u32 = 1 << 18;
const HUD_FLAG_MFD_OPEN: u32 = 1 << 19;
const HUD_FLAG_MASK: u32 = (1 << 20) - 1;

const SPEED_SCALE: f64 = 100.0;
const UNIT_SCALE: f64 = 65_535.0;
const STEER_INPUT_SCALE: f64 = 32_767.0;
const ANGLE_SCALE: f64 = 10_000.0;
const G_SCALE: f64 = 100.0;
const MM_SCALE: f64 = 1000.0;
const CM_SCALE: f64 = 100.0;
const BATTERY_PCT_SCALE: f64 = 100.0;
const PIT_LIMIT_SCALE: f64 = 10.0;

#[derive(Debug, Clone, PartialEq)]
struct CompactRace {
    phase: RacePhase,
    race_time_ms: u64,
    total_laps: u32,
    distance: RaceDistance,
    difficulty: AiDifficulty,
    weather: WeatherPreset,
    lights_lit: u8,
    pre_start_remaining_ms: u64,
    launch_rpm: f64,
    launch_band: bool,
    jump_start: bool,
    jump_start_tick: Option<u64>,
    fastest_lap_ms: Option<u64>,
    fastest_lap_car: Option<u8>,
    player_position: u8,
    player_gap_ahead_ms: Option<u64>,
    order: Vec<u8>,
    last_notice: Option<PenaltyNotice>,
}

#[derive(Debug, Clone, PartialEq)]
struct CompactCar {
    is_player: bool,
    team: u8,
    compound: Compound,
    aero_mode: AeroMode,
    gear: i8,
    position: u8,
    pit_phase: PitPhase,
    tyre_wear: f64,
    speed_kmh: f64,
    steer_angle: f64,
    yaw: f64,
    d_m: f64,
    x: f64,
    z: f64,
    s_m: f64,
    laps_completed: u32,
    pit_stops: u8,
    finish_time_ms: Option<u64>,
    penalty_ms: u64,
    final_time_ms: Option<u64>,
    track_limit_strikes: u32,
    last_lap_ms: Option<u64>,
    best_lap_ms: Option<u64>,
    gap_ahead_ms: Option<u64>,
    off_track_ticks: u64,
    mistakes: u32,
    contacts: u32,
    finished: bool,
    wheelspin: bool,
    front_lock: bool,
    high_wear: bool,
    in_pit_lane: bool,
    off_track: bool,
    dnf: bool,
    aero_damage: AeroDamage,
}

#[derive(Debug, Clone, PartialEq)]
struct CompactHud {
    tick: u64,
    elapsed_ms: u64,
    x: f64,
    z: f64,
    yaw: f64,
    s_m: f64,
    d_m: f64,
    speed_kmh: f64,
    rpm: f64,
    gear: i8,
    throttle: f64,
    brake: f64,
    assist_brake: f64,
    help_throttle: f64,
    help_brake: f64,
    steer_input: f64,
    steer_angle: f64,
    steer_lock_rad: f64,
    lateral_g: f64,
    longitudinal_g: f64,
    kerb_contact: f64,
    tyre_wear: f64,
    aero_mode: AeroMode,
    weather: WeatherPreset,
    compound: Compound,
    pit_phase: PitPhase,
    pit_box_slot: u8,
    pit_compound: Compound,
    pit_stop_remaining_ms: u64,
    pit_limit_kmh: f64,
    battery_pct: f64,
    battery_j: f64,
    battery_capacity_j: f64,
    deploy_power_w: f64,
    harvest_power_w: f64,
    power_w: f64,
    fuel_used_kg: f64,
    brake_bias: f64,
    brake_migration: u8,
    diff_entry: u8,
    diff_mid: u8,
    diff_exit: u8,
    diff_phase: DiffPhase,
    engine_map: EngineMap,
    mfd: MfdState,
    lap: u32,
    current_lap_ms: u64,
    last_lap_ms: Option<u64>,
    best_lap_ms: Option<u64>,
    current_sector: u8,
    sector_times: [Option<u64>; SECTOR_COUNT],
    last_sector_times: Option<[u64; SECTOR_COUNT]>,
    best_sector_times: [Option<u64>; SECTOR_COUNT],
    delta_ms: Option<f64>,
    resets: u32,
    preset: Preset,
    calibration: SteeringCalibration,
    downforce_n: f64,
    drag_n: f64,
    wheelspin: bool,
    front_lock: bool,
    rear_lock: bool,
    off_track: bool,
    shift_cut: bool,
    high_wear_warning: bool,
    pit_limiter_on: bool,
    boost_active: bool,
    overtake_available: bool,
    overtake_active: bool,
    overtake_pending: bool,
    leader_crossed_detection: bool,
    lap_invalid: bool,
    last_lap_invalid: bool,
    paused: bool,
    launch_bog: bool,
    launch_wheelspin: bool,
    aero_damage: AeroDamage,
}

impl CompactRace {
    fn from_race(race: &RaceSnapshot) -> Result<Self, ProtocolError> {
        let RaceSnapshot {
            tick,
            phase,
            race_time_ms,
            total_laps,
            distance,
            difficulty,
            weather,
            player: _,
            cars: _,
            order,
            player_position,
            player_gap_ahead_ms,
            lights_lit,
            pre_start_remaining_ms,
            launch_rpm,
            launch_band,
            jump_start,
            jump_start_tick,
            fastest_lap_ms,
            fastest_lap_car,
            last_notice,
        } = race;
        let _ = tick;
        check_time(*race_time_ms, "race_time_ms")?;
        if *total_laps == 0 || *total_laps > MAX_TOTAL_LAPS_LIMIT {
            return Err(ProtocolError::BadCount("total_laps"));
        }
        if *lights_lit > 5 {
            return Err(ProtocolError::BadValue("lights_lit"));
        }
        if let Some(tick) = jump_start_tick {
            check_tick(*tick, "jump_start_tick")?;
        }
        for (value, field) in [
            (*fastest_lap_ms, "fastest_lap_ms"),
            (*player_gap_ahead_ms, "player_gap_ahead_ms"),
        ] {
            if let Some(ms) = value {
                check_time(ms, field)?;
            }
        }
        if player_gap_ahead_ms.is_some_and(|ms| ms > MAX_TIME_MS) {
            return Err(ProtocolError::BadValue("player_gap_ahead_ms"));
        }
        if let Some(notice) = last_notice {
            check_tick(notice.tick, "notice tick")?;
            check_time(notice.time_ms, "notice time_ms")?;
        }
        Ok(Self {
            phase: *phase,
            race_time_ms: *race_time_ms,
            total_laps: *total_laps,
            distance: *distance,
            difficulty: *difficulty,
            weather: *weather,
            lights_lit: *lights_lit,
            pre_start_remaining_ms: *pre_start_remaining_ms,
            launch_rpm: *launch_rpm,
            launch_band: *launch_band,
            jump_start: *jump_start,
            jump_start_tick: *jump_start_tick,
            fastest_lap_ms: *fastest_lap_ms,
            fastest_lap_car: *fastest_lap_car,
            player_position: *player_position,
            player_gap_ahead_ms: *player_gap_ahead_ms,
            order: order.clone(),
            last_notice: *last_notice,
        })
    }
}

impl CompactCar {
    fn from_car(car: &RaceCarSnapshot) -> Result<Self, ProtocolError> {
        let RaceCarSnapshot {
            index: _,
            is_player,
            name: _,
            team,
            team_name: _,
            x,
            z,
            yaw,
            s_m,
            d_m,
            speed_kmh,
            steer_angle,
            gear,
            compound,
            tyre_wear,
            aero_mode,
            laps_completed,
            position,
            finished,
            finish_time_ms,
            penalty_ms,
            final_time_ms,
            track_limit_strikes,
            last_lap_ms,
            best_lap_ms,
            gap_ahead_ms,
            pit_phase,
            pit_stops,
            in_pit_lane,
            off_track,
            off_track_ticks,
            wheelspin,
            front_lock,
            aero_damage,
            high_wear,
            mistakes,
            contacts,
            dnf,
        } = car;
        if usize::from(*team) >= TEAM_COUNT {
            return Err(ProtocolError::BadValue("team"));
        }
        if !(-1..=8).contains(gear) {
            return Err(ProtocolError::BadValue("gear"));
        }
        if !(1..=MAX_LIVE_SEATS as u8).contains(position) {
            return Err(ProtocolError::BadValue("position"));
        }
        if *laps_completed > 100_000 || *track_limit_strikes > 1_000_000 {
            return Err(ProtocolError::BadValue("laps"));
        }
        if *mistakes > 1_000_000 || *contacts > 1_000_000 {
            return Err(ProtocolError::BadValue("mistakes"));
        }
        check_tick(*off_track_ticks, "off_track_ticks")?;
        for ms in [*finish_time_ms, *last_lap_ms, *best_lap_ms, *gap_ahead_ms]
            .into_iter()
            .flatten()
        {
            check_time(ms, "car time")?;
        }
        check_time(*penalty_ms, "penalty_ms")?;
        if let Some(ms) = final_time_ms {
            check_time(*ms, "final_time_ms")?;
        }
        Ok(Self {
            is_player: *is_player,
            team: *team,
            compound: *compound,
            aero_mode: *aero_mode,
            gear: *gear,
            position: *position,
            pit_phase: *pit_phase,
            tyre_wear: *tyre_wear,
            speed_kmh: *speed_kmh,
            steer_angle: *steer_angle,
            yaw: *yaw,
            d_m: *d_m,
            x: *x,
            z: *z,
            s_m: *s_m,
            laps_completed: *laps_completed,
            pit_stops: *pit_stops,
            finish_time_ms: *finish_time_ms,
            penalty_ms: *penalty_ms,
            final_time_ms: *final_time_ms,
            track_limit_strikes: *track_limit_strikes,
            last_lap_ms: *last_lap_ms,
            best_lap_ms: *best_lap_ms,
            gap_ahead_ms: *gap_ahead_ms,
            off_track_ticks: *off_track_ticks,
            mistakes: *mistakes,
            contacts: *contacts,
            finished: *finished,
            wheelspin: *wheelspin,
            front_lock: *front_lock,
            high_wear: *high_wear,
            in_pit_lane: *in_pit_lane,
            off_track: *off_track,
            dnf: *dnf,
            aero_damage: *aero_damage,
        })
    }
}

impl CompactHud {
    fn from_session(snapshot: &SessionSnapshot) -> Result<Self, ProtocolError> {
        let SessionSnapshot {
            tick,
            elapsed_ms,
            speed_kmh,
            rpm,
            gear,
            throttle,
            brake,
            assist_brake,
            help_throttle,
            help_brake,
            steer_input,
            steer_angle,
            steer_lock_rad,
            lateral_g,
            longitudinal_g,
            wheelspin,
            front_lock,
            rear_lock,
            off_track,
            x,
            z,
            yaw,
            s_m,
            d_m,
            kerb_contact,
            shift_cut,
            aero_mode,
            weather,
            compound,
            tyre_wear,
            high_wear_warning,
            aero_damage,
            downforce_n,
            drag_n,
            pit_phase,
            pit_limiter_on,
            pit_limit_kmh,
            pit_box_slot,
            pit_compound,
            pit_stop_remaining_ms,
            battery_pct,
            battery_j,
            battery_capacity_j,
            boost_active,
            brake_bias,
            brake_migration,
            diff_entry,
            diff_mid,
            diff_exit,
            diff_phase,
            engine_map,
            deploy_power_w,
            harvest_power_w,
            power_w,
            fuel_used_kg,
            overtake_available,
            overtake_active,
            overtake_pending,
            leader_crossed_detection,
            mfd,
            lap,
            current_lap_ms,
            last_lap_ms,
            best_lap_ms,
            current_sector,
            sector_times,
            last_sector_times,
            best_sector_times,
            delta_ms,
            lap_invalid,
            last_lap_invalid,
            resets,
            paused,
            preset,
            calibration,
            launch_bog,
            launch_wheelspin,
            ghost: _,
        } = snapshot;
        check_tick(*tick, "hud tick")?;
        check_time(*elapsed_ms, "elapsed_ms")?;
        if !(-1..=8).contains(gear) {
            return Err(ProtocolError::BadValue("gear"));
        }
        if !(1..=32).contains(pit_box_slot) {
            return Err(ProtocolError::BadValue("pit_box_slot"));
        }
        if *brake_migration > BRAKE_MIGRATION_MAX {
            return Err(ProtocolError::BadValue("brake_migration"));
        }
        for level in [*diff_entry, *diff_mid, *diff_exit] {
            if level > DIFF_MAX_LEVEL {
                return Err(ProtocolError::BadValue("diff level"));
            }
        }
        if *lap == 0 || *lap > 100_000 {
            return Err(ProtocolError::BadValue("lap"));
        }
        if !(1..=SECTOR_COUNT as u8).contains(current_sector) {
            return Err(ProtocolError::BadValue("current_sector"));
        }
        check_time(*current_lap_ms, "current_lap_ms")?;
        if let Some(ms) = last_lap_ms {
            check_time(*ms, "last_lap_ms")?;
        }
        if let Some(ms) = best_lap_ms {
            check_time(*ms, "best_lap_ms")?;
        }
        for ms in sector_times
            .iter()
            .chain(best_sector_times.iter())
            .flatten()
        {
            check_time(*ms, "sector time")?;
        }
        if let Some(sectors) = last_sector_times {
            for ms in sectors {
                check_time(*ms, "sector time")?;
            }
        }
        if let Some(delta) = delta_ms
            && (!delta.is_finite() || delta.abs() > 60_000.0)
        {
            return Err(ProtocolError::BadValue("delta_ms"));
        }
        if mfd.row > mfd.page.row_count() {
            return Err(ProtocolError::BadValue("mfd row"));
        }
        Ok(Self {
            tick: *tick,
            elapsed_ms: *elapsed_ms,
            x: *x,
            z: *z,
            yaw: *yaw,
            s_m: *s_m,
            d_m: *d_m,
            speed_kmh: *speed_kmh,
            rpm: *rpm,
            gear: *gear,
            throttle: *throttle,
            brake: *brake,
            assist_brake: *assist_brake,
            help_throttle: *help_throttle,
            help_brake: *help_brake,
            steer_input: *steer_input,
            steer_angle: *steer_angle,
            steer_lock_rad: *steer_lock_rad,
            lateral_g: *lateral_g,
            longitudinal_g: *longitudinal_g,
            kerb_contact: *kerb_contact,
            tyre_wear: *tyre_wear,
            aero_mode: *aero_mode,
            weather: *weather,
            compound: *compound,
            pit_phase: *pit_phase,
            pit_box_slot: *pit_box_slot,
            pit_compound: *pit_compound,
            pit_stop_remaining_ms: *pit_stop_remaining_ms,
            pit_limit_kmh: *pit_limit_kmh,
            battery_pct: *battery_pct,
            battery_j: *battery_j,
            battery_capacity_j: *battery_capacity_j,
            deploy_power_w: *deploy_power_w,
            harvest_power_w: *harvest_power_w,
            power_w: *power_w,
            fuel_used_kg: *fuel_used_kg,
            brake_bias: *brake_bias,
            brake_migration: *brake_migration,
            diff_entry: *diff_entry,
            diff_mid: *diff_mid,
            diff_exit: *diff_exit,
            diff_phase: *diff_phase,
            engine_map: *engine_map,
            mfd: *mfd,
            lap: *lap,
            current_lap_ms: *current_lap_ms,
            last_lap_ms: *last_lap_ms,
            best_lap_ms: *best_lap_ms,
            current_sector: *current_sector,
            sector_times: *sector_times,
            last_sector_times: *last_sector_times,
            best_sector_times: *best_sector_times,
            delta_ms: *delta_ms,
            resets: *resets,
            preset: *preset,
            calibration: *calibration,
            downforce_n: *downforce_n,
            drag_n: *drag_n,
            wheelspin: *wheelspin,
            front_lock: *front_lock,
            rear_lock: *rear_lock,
            off_track: *off_track,
            shift_cut: *shift_cut,
            high_wear_warning: *high_wear_warning,
            pit_limiter_on: *pit_limiter_on,
            boost_active: *boost_active,
            overtake_available: *overtake_available,
            overtake_active: *overtake_active,
            overtake_pending: *overtake_pending,
            leader_crossed_detection: *leader_crossed_detection,
            lap_invalid: *lap_invalid,
            last_lap_invalid: *last_lap_invalid,
            paused: *paused,
            launch_bog: *launch_bog,
            launch_wheelspin: *launch_wheelspin,
            aero_damage: *aero_damage,
        })
    }
}

fn write_compact_race(w: &mut Writer, race: &CompactRace) {
    w.u8(race_phase_as_u8(race.phase));
    w.u8(race.distance.as_u8());
    w.u8(race.difficulty.as_u8());
    w.u8(race.weather.as_u8());
    w.u8(race.lights_lit);
    w.bool(race.launch_band);
    w.bool(race.jump_start);
    w.varint(race.race_time_ms);
    w.varint(u64::from(race.total_laps));
    w.varint(race.pre_start_remaining_ms);
    w.u16(quant_u16(race.launch_rpm, 1.0));
    w.opt_u64(race.jump_start_tick);
    w.opt_u64(race.fastest_lap_ms);
    w.opt_u8(race.fastest_lap_car);
    w.u8(race.player_position);
    w.opt_u64(race.player_gap_ahead_ms);
    w.u8(race.order.len() as u8);
    for &car in &race.order {
        w.u8(car);
    }
    match race.last_notice {
        None => w.u8(0),
        Some(notice) => {
            w.u8(1);
            w.u8(penalty_kind_as_u8(notice.kind));
            w.u8(notice.car);
            w.varint(notice.time_ms);
            w.varint(notice.tick);
        }
    }
}

fn read_compact_race(r: &mut Reader<'_>) -> Result<CompactRace, ProtocolError> {
    let phase = race_phase_from(r.u8()?)?;
    let distance = distance_from(r.u8()?)?;
    let difficulty = difficulty_from(r.u8()?)?;
    let weather = weather_from(r.u8()?)?;
    let lights_lit = r.u8()?;
    if lights_lit > 5 {
        return Err(ProtocolError::BadValue("lights_lit"));
    }
    let launch_band = r.bool()?;
    let jump_start = r.bool()?;
    let race_time_ms = r.varint()?;
    check_time(race_time_ms, "race_time_ms")?;
    let total_laps_raw = r.varint()?;
    let total_laps =
        u32::try_from(total_laps_raw).map_err(|_| ProtocolError::BadCount("total_laps"))?;
    if total_laps == 0 || total_laps > MAX_TOTAL_LAPS_LIMIT {
        return Err(ProtocolError::BadCount("total_laps"));
    }
    let pre_start_remaining_ms = r.varint()?;
    if pre_start_remaining_ms > 60_000 {
        return Err(ProtocolError::BadValue("pre_start_remaining_ms"));
    }
    let launch_rpm = dequant_u16(r.u16()?, 1.0);
    let jump_start_tick = r.opt_u64()?;
    if let Some(tick) = jump_start_tick {
        check_tick(tick, "jump_start_tick")?;
    }
    let fastest_lap_ms = r.opt_u64()?;
    if let Some(ms) = fastest_lap_ms {
        check_time(ms, "fastest_lap_ms")?;
    }
    let fastest_lap_car = r.opt_u8()?;
    let player_position = r.u8()?;
    let player_gap_ahead_ms = r.opt_u64()?;
    if let Some(ms) = player_gap_ahead_ms {
        check_time(ms, "player_gap_ahead_ms")?;
    }
    let order_len = usize::from(r.u8()?);
    if !(MIN_LIVE_SEATS..=MAX_LIVE_SEATS).contains(&order_len) {
        return Err(ProtocolError::BadCount("order"));
    }
    let mut order = Vec::with_capacity(order_len);
    for _ in 0..order_len {
        order.push(r.u8()?);
    }
    let last_notice = match r.u8()? {
        0 => None,
        1 => {
            let kind = penalty_kind_from(r.u8()?)?;
            let car = r.u8()?;
            let time_ms = r.varint()?;
            check_time(time_ms, "notice time_ms")?;
            let tick = r.varint()?;
            check_tick(tick, "notice tick")?;
            Some(PenaltyNotice {
                kind,
                car,
                time_ms,
                tick,
            })
        }
        _ => return Err(ProtocolError::BadValue("option")),
    };
    Ok(CompactRace {
        phase,
        race_time_ms,
        total_laps,
        distance,
        difficulty,
        weather,
        lights_lit,
        pre_start_remaining_ms,
        launch_rpm,
        launch_band,
        jump_start,
        jump_start_tick,
        fastest_lap_ms,
        fastest_lap_car,
        player_position,
        player_gap_ahead_ms,
        order,
        last_notice,
    })
}

fn write_compact_car(w: &mut Writer, car: &CompactCar) {
    let mut flags = 0u16;
    if car.is_player {
        flags |= CAR_FLAG_IS_PLAYER;
    }
    if car.finished {
        flags |= CAR_FLAG_FINISHED;
    }
    if car.wheelspin {
        flags |= CAR_FLAG_WHEELSPIN;
    }
    if car.front_lock {
        flags |= CAR_FLAG_FRONT_LOCK;
    }
    if car.high_wear {
        flags |= CAR_FLAG_HIGH_WEAR;
    }
    if car.in_pit_lane {
        flags |= CAR_FLAG_IN_PIT_LANE;
    }
    if car.off_track {
        flags |= CAR_FLAG_OFF_TRACK;
    }
    if car.dnf {
        flags |= CAR_FLAG_DNF;
    }
    if car.aero_damage.front_wing {
        flags |= CAR_FLAG_AERO_FRONT;
    }
    if car.aero_damage.floor {
        flags |= CAR_FLAG_AERO_FLOOR;
    }
    w.u16(flags);
    w.u8(car.team);
    w.u8(car.compound.as_u8());
    w.u8(aero_mode_as_u8(car.aero_mode));
    w.i8(car.gear);
    w.u8(car.position);
    w.u8(pit_phase_as_u8(car.pit_phase));
    w.u16(quant_u16(car.tyre_wear, UNIT_SCALE));
    w.u16(quant_u16(car.speed_kmh, SPEED_SCALE));
    w.i16(quant_i16(car.steer_angle, ANGLE_SCALE));
    w.i16(quant_i16(car.yaw, ANGLE_SCALE));
    w.i16(quant_i16(car.d_m, CM_SCALE));
    w.i32(quant_i32(car.x, MM_SCALE));
    w.i32(quant_i32(car.z, MM_SCALE));
    w.i32(quant_i32(car.s_m, MM_SCALE));
    w.varint(u64::from(car.laps_completed));
    w.varint(u64::from(car.pit_stops));
    w.opt_u64(car.finish_time_ms);
    w.varint(car.penalty_ms);
    w.opt_u64(car.final_time_ms);
    w.varint(u64::from(car.track_limit_strikes));
    w.opt_u64(car.last_lap_ms);
    w.opt_u64(car.best_lap_ms);
    w.opt_u64(car.gap_ahead_ms);
    w.varint(car.off_track_ticks);
    w.varint(u64::from(car.mistakes));
    w.varint(u64::from(car.contacts));
}

fn read_compact_car(r: &mut Reader<'_>) -> Result<CompactCar, ProtocolError> {
    let flags = r.u16()?;
    if flags & !CAR_FLAG_MASK != 0 {
        return Err(ProtocolError::BadValue("car flags"));
    }
    let team = r.u8()?;
    if usize::from(team) >= TEAM_COUNT {
        return Err(ProtocolError::BadValue("team"));
    }
    let compound = compound_from(r.u8()?)?;
    let aero_mode = aero_mode_from(r.u8()?)?;
    let gear = r.i8()?;
    if !(-1..=8).contains(&gear) {
        return Err(ProtocolError::BadValue("gear"));
    }
    let position = r.u8()?;
    if !(1..=MAX_LIVE_SEATS as u8).contains(&position) {
        return Err(ProtocolError::BadValue("position"));
    }
    let pit_phase = pit_phase_from(r.u8()?)?;
    let tyre_wear = dequant_u16(r.u16()?, UNIT_SCALE);
    let speed_kmh = dequant_u16(r.u16()?, SPEED_SCALE);
    let steer_angle = dequant_i16(r.i16()?, ANGLE_SCALE);
    let yaw = dequant_i16(r.i16()?, ANGLE_SCALE);
    let d_m = dequant_i16(r.i16()?, CM_SCALE);
    let x = dequant_i32(r.i32()?, MM_SCALE);
    let z = dequant_i32(r.i32()?, MM_SCALE);
    let s_m = dequant_i32(r.i32()?, MM_SCALE);
    let laps_completed = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("laps"))?;
    if laps_completed > 100_000 {
        return Err(ProtocolError::BadValue("laps"));
    }
    let pit_stops = r.varint()?;
    if pit_stops > u64::from(u8::MAX) {
        return Err(ProtocolError::BadValue("pit_stops"));
    }
    let finish_time_ms = r.opt_u64()?;
    if let Some(ms) = finish_time_ms {
        check_time(ms, "finish_time_ms")?;
    }
    let penalty_ms = r.varint()?;
    check_time(penalty_ms, "penalty_ms")?;
    let final_time_ms = r.opt_u64()?;
    if let Some(ms) = final_time_ms {
        check_time(ms, "final_time_ms")?;
    }
    let track_limit_strikes =
        u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("track_limit_strikes"))?;
    if track_limit_strikes > 1_000_000 {
        return Err(ProtocolError::BadValue("track_limit_strikes"));
    }
    let last_lap_ms = r.opt_u64()?;
    if let Some(ms) = last_lap_ms {
        check_time(ms, "last_lap_ms")?;
    }
    let best_lap_ms = r.opt_u64()?;
    if let Some(ms) = best_lap_ms {
        check_time(ms, "best_lap_ms")?;
    }
    let gap_ahead_ms = r.opt_u64()?;
    if let Some(ms) = gap_ahead_ms {
        check_time(ms, "gap_ahead_ms")?;
    }
    let off_track_ticks = r.varint()?;
    check_tick(off_track_ticks, "off_track_ticks")?;
    let mistakes = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("mistakes"))?;
    if mistakes > 1_000_000 {
        return Err(ProtocolError::BadValue("mistakes"));
    }
    let contacts = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("contacts"))?;
    if contacts > 1_000_000 {
        return Err(ProtocolError::BadValue("contacts"));
    }
    Ok(CompactCar {
        is_player: flags & CAR_FLAG_IS_PLAYER != 0,
        team,
        compound,
        aero_mode,
        gear,
        position,
        pit_phase,
        tyre_wear,
        speed_kmh,
        steer_angle,
        yaw,
        d_m,
        x,
        z,
        s_m,
        laps_completed,
        pit_stops: pit_stops as u8,
        finish_time_ms,
        penalty_ms,
        final_time_ms,
        track_limit_strikes,
        last_lap_ms,
        best_lap_ms,
        gap_ahead_ms,
        off_track_ticks,
        mistakes,
        contacts,
        finished: flags & CAR_FLAG_FINISHED != 0,
        wheelspin: flags & CAR_FLAG_WHEELSPIN != 0,
        front_lock: flags & CAR_FLAG_FRONT_LOCK != 0,
        high_wear: flags & CAR_FLAG_HIGH_WEAR != 0,
        in_pit_lane: flags & CAR_FLAG_IN_PIT_LANE != 0,
        off_track: flags & CAR_FLAG_OFF_TRACK != 0,
        dnf: flags & CAR_FLAG_DNF != 0,
        aero_damage: AeroDamage {
            front_wing: flags & CAR_FLAG_AERO_FRONT != 0,
            floor: flags & CAR_FLAG_AERO_FLOOR != 0,
        },
    })
}

fn write_compact_hud(w: &mut Writer, hud: &CompactHud) {
    let mut flags = 0u32;
    for (bit, set) in [
        (HUD_FLAG_WHEELSPIN, hud.wheelspin),
        (HUD_FLAG_FRONT_LOCK, hud.front_lock),
        (HUD_FLAG_REAR_LOCK, hud.rear_lock),
        (HUD_FLAG_OFF_TRACK, hud.off_track),
        (HUD_FLAG_SHIFT_CUT, hud.shift_cut),
        (HUD_FLAG_HIGH_WEAR, hud.high_wear_warning),
        (HUD_FLAG_PIT_LIMITER, hud.pit_limiter_on),
        (HUD_FLAG_BOOST, hud.boost_active),
        (HUD_FLAG_OVERTAKE_AVAILABLE, hud.overtake_available),
        (HUD_FLAG_OVERTAKE_ACTIVE, hud.overtake_active),
        (HUD_FLAG_OVERTAKE_PENDING, hud.overtake_pending),
        (HUD_FLAG_LEADER_CROSSED, hud.leader_crossed_detection),
        (HUD_FLAG_LAP_INVALID, hud.lap_invalid),
        (HUD_FLAG_LAST_LAP_INVALID, hud.last_lap_invalid),
        (HUD_FLAG_PAUSED, hud.paused),
        (HUD_FLAG_LAUNCH_BOG, hud.launch_bog),
        (HUD_FLAG_LAUNCH_WHEELSPIN, hud.launch_wheelspin),
        (HUD_FLAG_AERO_FRONT, hud.aero_damage.front_wing),
        (HUD_FLAG_AERO_FLOOR, hud.aero_damage.floor),
        (HUD_FLAG_MFD_OPEN, hud.mfd.open),
    ] {
        if set {
            flags |= bit;
        }
    }
    w.u32(flags);
    w.varint(hud.tick);
    w.varint(hud.elapsed_ms);
    w.i32(quant_i32(hud.x, MM_SCALE));
    w.i32(quant_i32(hud.z, MM_SCALE));
    w.i16(quant_i16(hud.yaw, ANGLE_SCALE));
    w.i32(quant_i32(hud.s_m, MM_SCALE));
    w.i32(quant_i32(hud.d_m, MM_SCALE));
    w.u16(quant_u16(hud.speed_kmh, SPEED_SCALE));
    w.u16(quant_u16(hud.rpm, 1.0));
    w.i8(hud.gear);
    w.u16(quant_u16(hud.throttle, UNIT_SCALE));
    w.u16(quant_u16(hud.brake, UNIT_SCALE));
    w.u16(quant_u16(hud.assist_brake, UNIT_SCALE));
    w.u16(quant_u16(hud.help_throttle, UNIT_SCALE));
    w.u16(quant_u16(hud.help_brake, UNIT_SCALE));
    w.i16(quant_i16(hud.steer_input, STEER_INPUT_SCALE));
    w.i16(quant_i16(hud.steer_angle, ANGLE_SCALE));
    w.u16(quant_u16(hud.steer_lock_rad, ANGLE_SCALE));
    w.i16(quant_i16(hud.lateral_g, G_SCALE));
    w.i16(quant_i16(hud.longitudinal_g, G_SCALE));
    w.u16(quant_u16(hud.kerb_contact, UNIT_SCALE));
    w.u16(quant_u16(hud.tyre_wear, UNIT_SCALE));
    w.u8(aero_mode_as_u8(hud.aero_mode));
    w.u8(hud.weather.as_u8());
    w.u8(hud.compound.as_u8());
    w.u8(pit_phase_as_u8(hud.pit_phase));
    w.u8(hud.pit_box_slot);
    w.u8(hud.pit_compound.as_u8());
    w.varint(hud.pit_stop_remaining_ms);
    w.u16(quant_u16(hud.pit_limit_kmh, PIT_LIMIT_SCALE));
    w.u16(quant_u16(hud.battery_pct, BATTERY_PCT_SCALE));
    w.f32_bits(hud.battery_j);
    w.f32_bits(hud.battery_capacity_j);
    w.f32_bits(hud.deploy_power_w);
    w.f32_bits(hud.harvest_power_w);
    w.f32_bits(hud.power_w);
    w.u32(quant_u16_or_u32(hud.fuel_used_kg, MM_SCALE));
    w.u16(quant_u16(hud.brake_bias, UNIT_SCALE));
    w.u8(hud.brake_migration);
    w.u8(hud.diff_entry);
    w.u8(hud.diff_mid);
    w.u8(hud.diff_exit);
    w.u8(diff_phase_as_u8(hud.diff_phase));
    w.u8(engine_map_as_u8(hud.engine_map));
    let mfd = mfd_page_as_u8(hud.mfd.page) | ((hud.mfd.row as u8 & 0x3) << 3);
    w.u8(mfd);
    w.varint(u64::from(hud.lap));
    w.varint(hud.current_lap_ms);
    w.opt_u64(hud.last_lap_ms);
    w.opt_u64(hud.best_lap_ms);
    w.u8(hud.current_sector);
    for slot in hud.sector_times {
        w.opt_u64(slot);
    }
    match hud.last_sector_times {
        None => w.u8(0),
        Some(sectors) => {
            w.u8(1);
            for ms in sectors {
                w.varint(ms);
            }
        }
    }
    for slot in hud.best_sector_times {
        w.opt_u64(slot);
    }
    w.opt_i32(hud.delta_ms.map(|ms| ms.round() as i32));
    w.varint(u64::from(hud.resets));
    w.u8(hud.preset.as_u8());
    w.u8(hud.calibration.as_u8());
    w.f32_bits(hud.downforce_n);
    w.f32_bits(hud.drag_n);
}

fn quant_u16_or_u32(value: f64, scale: f64) -> u32 {
    let scaled = (value * scale).round();
    if scaled.is_nan() {
        return 0;
    }
    scaled.clamp(0.0, f64::from(u32::MAX)) as u32
}

fn read_compact_hud(r: &mut Reader<'_>) -> Result<CompactHud, ProtocolError> {
    let flags = r.u32()?;
    if flags & !HUD_FLAG_MASK != 0 {
        return Err(ProtocolError::BadValue("hud flags"));
    }
    let tick = r.varint()?;
    check_tick(tick, "hud tick")?;
    let elapsed_ms = r.varint()?;
    check_time(elapsed_ms, "elapsed_ms")?;
    let x = dequant_i32(r.i32()?, MM_SCALE);
    let z = dequant_i32(r.i32()?, MM_SCALE);
    let yaw = dequant_i16(r.i16()?, ANGLE_SCALE);
    let s_m = dequant_i32(r.i32()?, MM_SCALE);
    let d_m = dequant_i32(r.i32()?, MM_SCALE);
    let speed_kmh = dequant_u16(r.u16()?, SPEED_SCALE);
    let rpm = dequant_u16(r.u16()?, 1.0);
    let gear = r.i8()?;
    if !(-1..=8).contains(&gear) {
        return Err(ProtocolError::BadValue("gear"));
    }
    let throttle = dequant_u16(r.u16()?, UNIT_SCALE);
    let brake = dequant_u16(r.u16()?, UNIT_SCALE);
    let assist_brake = dequant_u16(r.u16()?, UNIT_SCALE);
    let help_throttle = dequant_u16(r.u16()?, UNIT_SCALE);
    let help_brake = dequant_u16(r.u16()?, UNIT_SCALE);
    let steer_input = dequant_i16(r.i16()?, STEER_INPUT_SCALE);
    let steer_angle = dequant_i16(r.i16()?, ANGLE_SCALE);
    let steer_lock_rad = dequant_u16(r.u16()?, ANGLE_SCALE);
    let lateral_g = dequant_i16(r.i16()?, G_SCALE);
    let longitudinal_g = dequant_i16(r.i16()?, G_SCALE);
    let kerb_contact = dequant_u16(r.u16()?, UNIT_SCALE);
    let tyre_wear = dequant_u16(r.u16()?, UNIT_SCALE);
    let aero_mode = aero_mode_from(r.u8()?)?;
    let weather = weather_from(r.u8()?)?;
    let compound = compound_from(r.u8()?)?;
    let pit_phase = pit_phase_from(r.u8()?)?;
    let pit_box_slot = r.u8()?;
    if !(1..=32).contains(&pit_box_slot) {
        return Err(ProtocolError::BadValue("pit_box_slot"));
    }
    let pit_compound = compound_from(r.u8()?)?;
    let pit_stop_remaining_ms = r.varint()?;
    if pit_stop_remaining_ms > 60_000 {
        return Err(ProtocolError::BadValue("pit_stop_remaining_ms"));
    }
    let pit_limit_kmh = dequant_u16(r.u16()?, PIT_LIMIT_SCALE);
    let battery_pct = dequant_u16(r.u16()?, BATTERY_PCT_SCALE);
    let battery_j = r.f32_bits()?;
    let battery_capacity_j = r.f32_bits()?;
    let deploy_power_w = r.f32_bits()?;
    let harvest_power_w = r.f32_bits()?;
    let power_w = r.f32_bits()?;
    let fuel_used_kg = f64::from(r.u32()?) / MM_SCALE;
    let brake_bias = dequant_u16(r.u16()?, UNIT_SCALE);
    let brake_migration = r.u8()?;
    if brake_migration > BRAKE_MIGRATION_MAX {
        return Err(ProtocolError::BadValue("brake_migration"));
    }
    let diff_entry = r.u8()?;
    let diff_mid = r.u8()?;
    let diff_exit = r.u8()?;
    for level in [diff_entry, diff_mid, diff_exit] {
        if level > DIFF_MAX_LEVEL {
            return Err(ProtocolError::BadValue("diff level"));
        }
    }
    let diff_phase = diff_phase_from(r.u8()?)?;
    let engine_map = engine_map_from(r.u8()?)?;
    let mfd_byte = r.u8()?;
    if mfd_byte & 0xe0 != 0 {
        return Err(ProtocolError::BadValue("mfd"));
    }
    let page = mfd_page_from(mfd_byte & 0x7)?;
    let row = usize::from((mfd_byte >> 3) & 0x3);
    if row > page.row_count() {
        return Err(ProtocolError::BadValue("mfd row"));
    }
    let mfd = MfdState {
        open: flags & HUD_FLAG_MFD_OPEN != 0,
        page,
        row,
    };
    let lap = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("lap"))?;
    if lap == 0 || lap > 100_000 {
        return Err(ProtocolError::BadValue("lap"));
    }
    let current_lap_ms = r.varint()?;
    check_time(current_lap_ms, "current_lap_ms")?;
    let last_lap_ms = r.opt_u64()?;
    if let Some(ms) = last_lap_ms {
        check_time(ms, "last_lap_ms")?;
    }
    let best_lap_ms = r.opt_u64()?;
    if let Some(ms) = best_lap_ms {
        check_time(ms, "best_lap_ms")?;
    }
    let current_sector = r.u8()?;
    if !(1..=SECTOR_COUNT as u8).contains(&current_sector) {
        return Err(ProtocolError::BadValue("current_sector"));
    }
    let mut sector_times = [None; SECTOR_COUNT];
    for slot in &mut sector_times {
        *slot = r.opt_u64()?;
        if let Some(ms) = *slot {
            check_time(ms, "sector time")?;
        }
    }
    let last_sector_times = match r.u8()? {
        0 => None,
        1 => {
            let mut sectors = [0u64; SECTOR_COUNT];
            for ms in &mut sectors {
                *ms = r.varint()?;
                check_time(*ms, "sector time")?;
            }
            Some(sectors)
        }
        _ => return Err(ProtocolError::BadValue("option")),
    };
    let mut best_sector_times = [None; SECTOR_COUNT];
    for slot in &mut best_sector_times {
        *slot = r.opt_u64()?;
        if let Some(ms) = *slot {
            check_time(ms, "sector time")?;
        }
    }
    let delta_ms = r.opt_i32()?.map(f64::from);
    if let Some(delta) = delta_ms
        && delta.abs() > 60_000.0
    {
        return Err(ProtocolError::BadValue("delta_ms"));
    }
    let resets = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("resets"))?;
    let preset = preset_from(r.u8()?)?;
    let calibration = calibration_from(r.u8()?)?;
    let downforce_n = r.f32_bits()?;
    let drag_n = r.f32_bits()?;
    Ok(CompactHud {
        tick,
        elapsed_ms,
        x,
        z,
        yaw,
        s_m,
        d_m,
        speed_kmh,
        rpm,
        gear,
        throttle,
        brake,
        assist_brake,
        help_throttle,
        help_brake,
        steer_input,
        steer_angle,
        steer_lock_rad,
        lateral_g,
        longitudinal_g,
        kerb_contact,
        tyre_wear,
        aero_mode,
        weather,
        compound,
        pit_phase,
        pit_box_slot,
        pit_compound,
        pit_stop_remaining_ms,
        pit_limit_kmh,
        battery_pct,
        battery_j,
        battery_capacity_j,
        deploy_power_w,
        harvest_power_w,
        power_w,
        fuel_used_kg,
        brake_bias,
        brake_migration,
        diff_entry,
        diff_mid,
        diff_exit,
        diff_phase,
        engine_map,
        mfd,
        lap,
        current_lap_ms,
        last_lap_ms,
        best_lap_ms,
        current_sector,
        sector_times,
        last_sector_times,
        best_sector_times,
        delta_ms,
        resets,
        preset,
        calibration,
        downforce_n,
        drag_n,
        wheelspin: flags & HUD_FLAG_WHEELSPIN != 0,
        front_lock: flags & HUD_FLAG_FRONT_LOCK != 0,
        rear_lock: flags & HUD_FLAG_REAR_LOCK != 0,
        off_track: flags & HUD_FLAG_OFF_TRACK != 0,
        shift_cut: flags & HUD_FLAG_SHIFT_CUT != 0,
        high_wear_warning: flags & HUD_FLAG_HIGH_WEAR != 0,
        pit_limiter_on: flags & HUD_FLAG_PIT_LIMITER != 0,
        boost_active: flags & HUD_FLAG_BOOST != 0,
        overtake_available: flags & HUD_FLAG_OVERTAKE_AVAILABLE != 0,
        overtake_active: flags & HUD_FLAG_OVERTAKE_ACTIVE != 0,
        overtake_pending: flags & HUD_FLAG_OVERTAKE_PENDING != 0,
        leader_crossed_detection: flags & HUD_FLAG_LEADER_CROSSED != 0,
        lap_invalid: flags & HUD_FLAG_LAP_INVALID != 0,
        last_lap_invalid: flags & HUD_FLAG_LAST_LAP_INVALID != 0,
        paused: flags & HUD_FLAG_PAUSED != 0,
        launch_bog: flags & HUD_FLAG_LAUNCH_BOG != 0,
        launch_wheelspin: flags & HUD_FLAG_LAUNCH_WHEELSPIN != 0,
        aero_damage: AeroDamage {
            front_wing: flags & HUD_FLAG_AERO_FRONT != 0,
            floor: flags & HUD_FLAG_AERO_FLOOR != 0,
        },
    })
}

/// One compact snapshot: shared race state, every car and the viewer's HUD.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    seq: u32,
    tick: u64,
    ack_input_tick: u64,
    race: CompactRace,
    cars: Vec<CompactCar>,
    own_hud: CompactHud,
}

impl Snapshot {
    /// Builds a wire snapshot from the host's viewer snapshot.
    pub fn from_race(
        seq: u32,
        tick: u64,
        ack_input_tick: u64,
        snapshot: &RaceSnapshot,
    ) -> Result<Self, ProtocolError> {
        check_tick(tick, "snapshot tick")?;
        check_tick(ack_input_tick, "ack_input_tick")?;
        if ack_input_tick > tick {
            return Err(ProtocolError::BadTick("ack_input_tick"));
        }
        if snapshot.tick != tick {
            return Err(ProtocolError::BadTick("snapshot tick"));
        }
        let count = snapshot.cars.len();
        if !(MIN_LIVE_SEATS..=MAX_LIVE_SEATS).contains(&count) {
            return Err(ProtocolError::BadCount("cars"));
        }
        let race = CompactRace::from_race(snapshot)?;
        let mut cars = Vec::with_capacity(count);
        let mut players = 0usize;
        for (index, car) in snapshot.cars.iter().enumerate() {
            if usize::from(car.index) != index {
                return Err(ProtocolError::BadValue("car index"));
            }
            if car.is_player {
                players += 1;
            }
            cars.push(CompactCar::from_car(car)?);
        }
        if players != 1 {
            return Err(ProtocolError::BadValue("is_player"));
        }
        let own_hud = CompactHud::from_session(&snapshot.player)?;
        if own_hud.tick > tick {
            return Err(ProtocolError::BadTick("hud tick"));
        }
        let snapshot = Self {
            seq,
            tick,
            ack_input_tick,
            race,
            cars,
            own_hud,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// Sequence number of this snapshot, monotonic per host snapshot event.
    #[must_use]
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// Race engine tick at which the snapshot was taken.
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Last race tick simulated with input for the viewer's seat.
    #[must_use]
    pub fn ack_input_tick(&self) -> u64 {
        self.ack_input_tick
    }

    /// Number of cars (human seats) in the snapshot.
    #[must_use]
    pub fn car_count(&self) -> usize {
        self.cars.len()
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        let count = self.cars.len();
        if !(MIN_LIVE_SEATS..=MAX_LIVE_SEATS).contains(&count) {
            return Err(ProtocolError::BadCount("cars"));
        }
        if self.ack_input_tick > self.tick {
            return Err(ProtocolError::BadTick("ack_input_tick"));
        }
        if self.own_hud.tick > self.tick {
            return Err(ProtocolError::BadTick("hud tick"));
        }
        if self.race.order.len() != count {
            return Err(ProtocolError::BadOrder);
        }
        let mut seen_order = [false; MAX_LIVE_SEATS];
        for &car in &self.race.order {
            let index = usize::from(car);
            if index >= count || seen_order[index] {
                return Err(ProtocolError::BadOrder);
            }
            seen_order[index] = true;
        }
        if self.race.player_position == 0 || usize::from(self.race.player_position) > count {
            return Err(ProtocolError::BadValue("player_position"));
        }
        if let Some(notice) = &self.race.last_notice
            && usize::from(notice.car) >= count
        {
            return Err(ProtocolError::BadValue("notice car"));
        }
        if let Some(car) = self.race.fastest_lap_car
            && usize::from(car) >= count
        {
            return Err(ProtocolError::BadValue("fastest_lap_car"));
        }
        if self.race.fastest_lap_ms.is_some() != self.race.fastest_lap_car.is_some() {
            return Err(ProtocolError::BadValue("fastest_lap_car"));
        }
        let mut players = 0usize;
        let mut seen_positions = [false; MAX_LIVE_SEATS];
        for car in &self.cars {
            if usize::from(car.position) > count {
                return Err(ProtocolError::BadValue("position"));
            }
            let rank = usize::from(car.position);
            if seen_positions[rank - 1] {
                return Err(ProtocolError::BadValue("position"));
            }
            seen_positions[rank - 1] = true;
            if car.is_player {
                players += 1;
            }
            if car.finished != car.finish_time_ms.is_some() {
                return Err(ProtocolError::BadValue("finished"));
            }
            match (car.finish_time_ms, car.final_time_ms) {
                (Some(finish), Some(final_ms)) => {
                    if final_ms != finish.saturating_add(car.penalty_ms) {
                        return Err(ProtocolError::BadValue("final_time_ms"));
                    }
                }
                (Some(_), None) | (None, Some(_)) => {
                    return Err(ProtocolError::BadValue("final_time_ms"));
                }
                (None, None) => {}
            }
        }
        if players != 1 {
            return Err(ProtocolError::BadValue("is_player"));
        }
        Ok(())
    }

    /// Reconstructs the genuine engine snapshot the UI already reads. `names`
    /// is indexed by seat; names are sanitised again before use.
    pub fn to_race(&self, names: &[String]) -> Result<RaceSnapshot, ProtocolError> {
        self.validate()?;
        let count = self.cars.len();
        if names.len() < count {
            return Err(ProtocolError::BadValue("names"));
        }
        let mut cars = Vec::with_capacity(count);
        let mut player_snapshot: Option<SessionSnapshot> = None;
        for (index, car) in self.cars.iter().enumerate() {
            let team_name = TEAMS[usize::from(car.team)].name;
            let name = sanitise_display_name(&names[index]);
            if car.is_player {
                player_snapshot = Some(self.own_hud.to_session());
            }
            cars.push(RaceCarSnapshot {
                index: index as u8,
                is_player: car.is_player,
                name: Cow::Owned(name),
                team: car.team,
                team_name,
                x: car.x,
                z: car.z,
                yaw: car.yaw,
                s_m: car.s_m,
                d_m: car.d_m,
                speed_kmh: car.speed_kmh,
                steer_angle: car.steer_angle,
                gear: car.gear,
                compound: car.compound,
                tyre_wear: car.tyre_wear,
                aero_mode: car.aero_mode,
                laps_completed: car.laps_completed,
                position: car.position,
                finished: car.finished,
                finish_time_ms: car.finish_time_ms,
                penalty_ms: car.penalty_ms,
                final_time_ms: car.final_time_ms,
                track_limit_strikes: car.track_limit_strikes,
                last_lap_ms: car.last_lap_ms,
                best_lap_ms: car.best_lap_ms,
                gap_ahead_ms: car.gap_ahead_ms,
                pit_phase: car.pit_phase,
                pit_stops: car.pit_stops,
                in_pit_lane: car.in_pit_lane,
                off_track: car.off_track,
                off_track_ticks: car.off_track_ticks,
                wheelspin: car.wheelspin,
                front_lock: car.front_lock,
                aero_damage: car.aero_damage,
                high_wear: car.high_wear,
                mistakes: car.mistakes,
                contacts: car.contacts,
                dnf: car.dnf,
            });
        }
        let player = player_snapshot.ok_or(ProtocolError::BadValue("is_player"))?;
        Ok(RaceSnapshot {
            tick: self.tick,
            phase: self.race.phase,
            race_time_ms: self.race.race_time_ms,
            total_laps: self.race.total_laps,
            distance: self.race.distance,
            difficulty: self.race.difficulty,
            weather: self.race.weather,
            player,
            cars,
            order: self.race.order.clone(),
            player_position: self.race.player_position,
            player_gap_ahead_ms: self.race.player_gap_ahead_ms,
            lights_lit: self.race.lights_lit,
            pre_start_remaining_ms: self.race.pre_start_remaining_ms,
            launch_rpm: self.race.launch_rpm,
            launch_band: self.race.launch_band,
            jump_start: self.race.jump_start,
            jump_start_tick: self.race.jump_start_tick,
            fastest_lap_ms: self.race.fastest_lap_ms,
            fastest_lap_car: self.race.fastest_lap_car,
            last_notice: self.race.last_notice,
        })
    }
}

impl CompactHud {
    fn to_session(&self) -> SessionSnapshot {
        SessionSnapshot {
            tick: self.tick,
            elapsed_ms: self.elapsed_ms,
            speed_kmh: self.speed_kmh,
            rpm: self.rpm,
            gear: self.gear,
            throttle: self.throttle,
            brake: self.brake,
            assist_brake: self.assist_brake,
            help_throttle: self.help_throttle,
            help_brake: self.help_brake,
            steer_input: self.steer_input,
            steer_angle: self.steer_angle,
            steer_lock_rad: self.steer_lock_rad,
            lateral_g: self.lateral_g,
            longitudinal_g: self.longitudinal_g,
            wheelspin: self.wheelspin,
            front_lock: self.front_lock,
            rear_lock: self.rear_lock,
            off_track: self.off_track,
            x: self.x,
            z: self.z,
            yaw: self.yaw,
            s_m: self.s_m,
            d_m: self.d_m,
            kerb_contact: self.kerb_contact,
            shift_cut: self.shift_cut,
            aero_mode: self.aero_mode,
            weather: self.weather,
            compound: self.compound,
            tyre_wear: self.tyre_wear,
            high_wear_warning: self.high_wear_warning,
            aero_damage: self.aero_damage,
            downforce_n: self.downforce_n,
            drag_n: self.drag_n,
            pit_phase: self.pit_phase,
            pit_limiter_on: self.pit_limiter_on,
            pit_limit_kmh: self.pit_limit_kmh,
            pit_box_slot: self.pit_box_slot,
            pit_compound: self.pit_compound,
            pit_stop_remaining_ms: self.pit_stop_remaining_ms,
            battery_pct: self.battery_pct,
            battery_j: self.battery_j,
            battery_capacity_j: self.battery_capacity_j,
            boost_active: self.boost_active,
            brake_bias: self.brake_bias,
            brake_migration: self.brake_migration,
            diff_entry: self.diff_entry,
            diff_mid: self.diff_mid,
            diff_exit: self.diff_exit,
            diff_phase: self.diff_phase,
            engine_map: self.engine_map,
            deploy_power_w: self.deploy_power_w,
            harvest_power_w: self.harvest_power_w,
            power_w: self.power_w,
            fuel_used_kg: self.fuel_used_kg,
            overtake_available: self.overtake_available,
            overtake_active: self.overtake_active,
            overtake_pending: self.overtake_pending,
            leader_crossed_detection: self.leader_crossed_detection,
            mfd: self.mfd,
            lap: self.lap,
            current_lap_ms: self.current_lap_ms,
            last_lap_ms: self.last_lap_ms,
            best_lap_ms: self.best_lap_ms,
            current_sector: self.current_sector,
            sector_times: self.sector_times,
            last_sector_times: self.last_sector_times,
            best_sector_times: self.best_sector_times,
            delta_ms: self.delta_ms,
            lap_invalid: self.lap_invalid,
            last_lap_invalid: self.last_lap_invalid,
            resets: self.resets,
            paused: self.paused,
            preset: self.preset,
            calibration: self.calibration,
            launch_bog: self.launch_bog,
            launch_wheelspin: self.launch_wheelspin,
            ghost: None,
        }
    }
}

/// Final authoritative race result delivered on the reliable stream.
#[derive(Debug, Clone, PartialEq)]
pub struct RaceOver {
    snapshot: Snapshot,
}

impl RaceOver {
    /// Wraps a final viewer snapshot (same encoding as [`Snapshot`]).
    pub fn from_race(
        seq: u32,
        tick: u64,
        ack_input_tick: u64,
        snapshot: &RaceSnapshot,
    ) -> Result<Self, ProtocolError> {
        if !snapshot.phase.is_finished() {
            return Err(ProtocolError::BadValue("race phase"));
        }
        Ok(Self {
            snapshot: Snapshot::from_race(seq, tick, ack_input_tick, snapshot)?,
        })
    }

    /// Sequence number of the final snapshot.
    #[must_use]
    pub fn seq(&self) -> u32 {
        self.snapshot.seq()
    }

    /// Final race tick.
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.snapshot.tick()
    }

    /// Reconstructs the final engine snapshot for the results renderer.
    pub fn to_race(&self, names: &[String]) -> Result<RaceSnapshot, ProtocolError> {
        let snapshot = self.snapshot.to_race(names)?;
        if !snapshot.phase.is_finished() {
            return Err(ProtocolError::BadValue("race phase"));
        }
        Ok(snapshot)
    }
}

fn write_snapshot_body(
    w: &mut Writer,
    seq: u32,
    tick: u64,
    ack_input_tick: u64,
    race: &CompactRace,
    cars: &[CompactCar],
    own_hud: &CompactHud,
) {
    w.varint(u64::from(seq));
    w.varint(tick);
    w.varint(ack_input_tick);
    write_compact_race(w, race);
    w.u8(cars.len() as u8);
    for car in cars {
        write_compact_car(w, car);
    }
    write_compact_hud(w, own_hud);
}

fn read_snapshot_body(r: &mut Reader<'_>) -> Result<Snapshot, ProtocolError> {
    let seq_raw = r.varint()?;
    let seq = u32::try_from(seq_raw).map_err(|_| ProtocolError::BadValue("seq"))?;
    let tick = r.varint()?;
    check_tick(tick, "snapshot tick")?;
    let ack_input_tick = r.varint()?;
    check_tick(ack_input_tick, "ack_input_tick")?;
    let race = read_compact_race(r)?;
    let car_count = usize::from(r.u8()?);
    if !(MIN_LIVE_SEATS..=MAX_LIVE_SEATS).contains(&car_count) {
        return Err(ProtocolError::BadCount("cars"));
    }
    let mut cars = Vec::with_capacity(car_count);
    for _ in 0..car_count {
        cars.push(read_compact_car(r)?);
    }
    let own_hud = read_compact_hud(r)?;
    let snapshot = Snapshot {
        seq,
        tick,
        ack_input_tick,
        race,
        cars,
        own_hud,
    };
    snapshot.validate()?;
    Ok(snapshot)
}

// ---------------------------------------------------------------------------
// Exact own-car prediction checkpoint codec
// ---------------------------------------------------------------------------

fn write_checkpoint_f64(w: &mut Writer, value: f64) -> Result<(), ProtocolError> {
    if !value.is_finite() || value.abs() > CHECKPOINT_FLOAT_LIMIT {
        return Err(ProtocolError::BadValue("checkpoint float"));
    }
    w.f64_bits(value);
    Ok(())
}

fn read_checkpoint_f64(r: &mut Reader<'_>) -> Result<f64, ProtocolError> {
    let value = r.f64_bits()?;
    if !value.is_finite() || value.abs() > CHECKPOINT_FLOAT_LIMIT {
        return Err(ProtocolError::BadValue("checkpoint float"));
    }
    Ok(value)
}

fn write_f64x4(w: &mut Writer, values: &[f64; 4]) -> Result<(), ProtocolError> {
    for &value in values {
        write_checkpoint_f64(w, value)?;
    }
    Ok(())
}

fn read_f64x4(r: &mut Reader<'_>) -> Result<[f64; 4], ProtocolError> {
    let mut values = [0.0; 4];
    for slot in &mut values {
        *slot = read_checkpoint_f64(r)?;
    }
    Ok(values)
}

fn write_car_state_checkpoint(
    w: &mut Writer,
    state: &CarStateCheckpoint,
) -> Result<(), ProtocolError> {
    let CarStateCheckpoint {
        x,
        y,
        yaw,
        u,
        v,
        yaw_rate,
        wheels,
        gear,
        shift_timer,
        reverse_hold,
        battery_j,
        battery_extra_j,
        aero_mode,
        brake_bias,
        brake_migration,
        diff_entry,
        diff_mid,
        diff_exit,
        diff_phase,
        engine_map,
        overtake_active,
        fuel_used_kg,
        deploy_power_w,
        harvest_power_w,
        ax_filt,
        ay_filt,
        slip_ratio,
        slip_angle,
        wheel_load,
        tyre_fx,
        tyre_fy,
        locked,
        engine_rpm,
        drive_power_w,
        help_throttle,
        help_brake,
    } = state;
    for &value in &[
        *x,
        *y,
        *yaw,
        *u,
        *v,
        *yaw_rate,
        *shift_timer,
        *reverse_hold,
        *battery_j,
        *battery_extra_j,
        *brake_bias,
        *fuel_used_kg,
        *deploy_power_w,
        *harvest_power_w,
        *ax_filt,
        *ay_filt,
        *engine_rpm,
        *drive_power_w,
        *help_throttle,
        *help_brake,
    ] {
        write_checkpoint_f64(w, value)?;
    }
    write_f64x4(w, wheels)?;
    w.i8(*gear);
    w.u8(aero_mode_as_u8(*aero_mode));
    w.u8(*brake_migration);
    w.u8(*diff_entry);
    w.u8(*diff_mid);
    w.u8(*diff_exit);
    w.u8(diff_phase_as_u8(*diff_phase));
    w.u8(engine_map_as_u8(*engine_map));
    w.bool(*overtake_active);
    write_f64x4(w, slip_ratio)?;
    write_f64x4(w, slip_angle)?;
    write_f64x4(w, wheel_load)?;
    write_f64x4(w, tyre_fx)?;
    write_f64x4(w, tyre_fy)?;
    let mut locked_bits = 0u8;
    for (index, &locked) in locked.iter().enumerate() {
        if locked {
            locked_bits |= 1 << index;
        }
    }
    w.u8(locked_bits);
    Ok(())
}

fn read_car_state_checkpoint(r: &mut Reader<'_>) -> Result<CarStateCheckpoint, ProtocolError> {
    // Read in the same order the writer emits; keep values in local names so
    // the field list is spelled out once at construction.
    let mut scalars = [0.0f64; 20];
    for slot in &mut scalars {
        *slot = read_checkpoint_f64(r)?;
    }
    let wheels = read_f64x4(r)?;
    let gear = r.i8()?;
    if !(-1..=8).contains(&gear) {
        return Err(ProtocolError::BadValue("gear"));
    }
    let aero_mode = aero_mode_from(r.u8()?)?;
    let brake_migration = r.u8()?;
    if brake_migration > BRAKE_MIGRATION_MAX {
        return Err(ProtocolError::BadValue("brake_migration"));
    }
    let diff_entry = r.u8()?;
    let diff_mid = r.u8()?;
    let diff_exit = r.u8()?;
    if diff_entry > DIFF_MAX_LEVEL || diff_mid > DIFF_MAX_LEVEL || diff_exit > DIFF_MAX_LEVEL {
        return Err(ProtocolError::BadValue("diff"));
    }
    let diff_phase = diff_phase_from(r.u8()?)?;
    let engine_map = engine_map_from(r.u8()?)?;
    let overtake_active = r.bool()?;
    let slip_ratio = read_f64x4(r)?;
    let slip_angle = read_f64x4(r)?;
    let wheel_load = read_f64x4(r)?;
    let tyre_fx = read_f64x4(r)?;
    let tyre_fy = read_f64x4(r)?;
    let locked_bits = r.u8()?;
    if locked_bits & !0x0f != 0 {
        return Err(ProtocolError::BadValue("locked"));
    }
    let locked = [
        locked_bits & 1 != 0,
        locked_bits & 2 != 0,
        locked_bits & 4 != 0,
        locked_bits & 8 != 0,
    ];
    Ok(CarStateCheckpoint {
        x: scalars[0],
        y: scalars[1],
        yaw: scalars[2],
        u: scalars[3],
        v: scalars[4],
        yaw_rate: scalars[5],
        wheels,
        gear,
        shift_timer: scalars[6],
        reverse_hold: scalars[7],
        battery_j: scalars[8],
        battery_extra_j: scalars[9],
        aero_mode,
        brake_bias: scalars[10],
        brake_migration,
        diff_entry,
        diff_mid,
        diff_exit,
        diff_phase,
        engine_map,
        overtake_active,
        fuel_used_kg: scalars[11],
        deploy_power_w: scalars[12],
        harvest_power_w: scalars[13],
        ax_filt: scalars[14],
        ay_filt: scalars[15],
        slip_ratio,
        slip_angle,
        wheel_load,
        tyre_fx,
        tyre_fy,
        locked,
        engine_rpm: scalars[16],
        drive_power_w: scalars[17],
        help_throttle: scalars[18],
        help_brake: scalars[19],
    })
}

fn write_car_checkpoint(w: &mut Writer, car: &CarCheckpoint) -> Result<(), ProtocolError> {
    let CarCheckpoint {
        state,
        grip_scale,
        compound,
        weather,
        tyre_wear,
        aero_damage,
        launch_bog_s,
        launch_wheelspin_s,
    } = car;
    write_car_state_checkpoint(w, state)?;
    for &value in &[*grip_scale, *tyre_wear, *launch_bog_s, *launch_wheelspin_s] {
        write_checkpoint_f64(w, value)?;
    }
    w.u8(compound.as_u8());
    w.u8(weather.as_u8());
    let damage = u8::from(aero_damage.front_wing) | (u8::from(aero_damage.floor) << 1);
    w.u8(damage);
    Ok(())
}

fn read_car_checkpoint(r: &mut Reader<'_>) -> Result<CarCheckpoint, ProtocolError> {
    let state = read_car_state_checkpoint(r)?;
    let grip_scale = read_checkpoint_f64(r)?;
    let tyre_wear = read_checkpoint_f64(r)?;
    let launch_bog_s = read_checkpoint_f64(r)?;
    let launch_wheelspin_s = read_checkpoint_f64(r)?;
    let compound = compound_from(r.u8()?)?;
    let weather = weather_from(r.u8()?)?;
    let damage = r.u8()?;
    if damage & !0x03 != 0 {
        return Err(ProtocolError::BadValue("aero_damage"));
    }
    Ok(CarCheckpoint {
        state,
        grip_scale,
        compound,
        weather,
        tyre_wear,
        aero_damage: AeroDamage {
            front_wing: damage & 1 != 0,
            floor: damage & 2 != 0,
        },
        launch_bog_s,
        launch_wheelspin_s,
    })
}

fn write_driver_checkpoint(
    w: &mut Writer,
    driver: &DriverInputCheckpoint,
) -> Result<(), ProtocolError> {
    let DriverInputCheckpoint {
        steer,
        throttle,
        brake,
        steer_angle,
    } = driver;
    for &value in &[*steer, *throttle, *brake, *steer_angle] {
        write_checkpoint_f64(w, value)?;
    }
    Ok(())
}

fn read_driver_checkpoint(r: &mut Reader<'_>) -> Result<DriverInputCheckpoint, ProtocolError> {
    let steer = read_checkpoint_f64(r)?;
    let throttle = read_checkpoint_f64(r)?;
    let brake = read_checkpoint_f64(r)?;
    let steer_angle = read_checkpoint_f64(r)?;
    Ok(DriverInputCheckpoint {
        steer,
        throttle,
        brake,
        steer_angle,
    })
}

fn write_sim_checkpoint(w: &mut Writer, sim: &DriveSimCheckpoint) -> Result<(), ProtocolError> {
    let DriveSimCheckpoint {
        config,
        car,
        driver,
        tick,
        track_point,
        prev_s,
        off_track,
        off_track_ticks,
        off_track_recovery_ticks,
        assist_brake,
        laps_completed,
        lap_start_tick,
        last_lap_ms,
        best_lap_ms,
        penalty_ms,
        resets,
        lap_invalid,
        last_lap_invalid,
        invalidate_laps,
        reset_penalty_ms,
        aero_requested,
        boost_active,
        limiter_kmh,
        history_hash,
    } = sim;
    let engine::sim::SimConfig {
        preset,
        calibration,
        substeps,
        seed,
        weather,
        compound,
    } = *config;
    w.u8(preset.as_u8());
    w.u8(calibration.as_u8());
    w.varint(u64::from(substeps));
    w.varint(seed);
    w.u8(weather.as_u8());
    w.u8(compound.as_u8());
    write_car_checkpoint(w, car)?;
    write_driver_checkpoint(w, driver)?;
    w.varint(*tick);
    write_checkpoint_f64(w, track_point.s)?;
    write_checkpoint_f64(w, track_point.d)?;
    write_checkpoint_f64(w, *prev_s)?;
    w.bool(*off_track);
    w.varint(*off_track_ticks);
    w.varint(*off_track_recovery_ticks);
    write_checkpoint_f64(w, *assist_brake)?;
    w.varint(u64::from(*laps_completed));
    w.varint(*lap_start_tick);
    w.opt_u64(*last_lap_ms);
    w.opt_u64(*best_lap_ms);
    w.varint(*penalty_ms);
    w.varint(u64::from(*resets));
    w.bool(*lap_invalid);
    w.bool(*last_lap_invalid);
    w.bool(*invalidate_laps);
    w.varint(*reset_penalty_ms);
    w.bool(*aero_requested);
    w.bool(*boost_active);
    match *limiter_kmh {
        None => w.bool(false),
        Some(limit) => {
            w.bool(true);
            write_checkpoint_f64(w, limit)?;
        }
    }
    w.varint(*history_hash);
    Ok(())
}

/// Wire codec helper: exhaustively checks `SimConfig` fields on decode.
fn read_sim_checkpoint(r: &mut Reader<'_>) -> Result<DriveSimCheckpoint, ProtocolError> {
    let preset = preset_from(r.u8()?)?;
    let calibration = calibration_from(r.u8()?)?;
    let substeps = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("substeps"))?;
    if !(1..=MAX_CHECKPOINT_SUBSTEPS).contains(&substeps) {
        return Err(ProtocolError::BadValue("substeps"));
    }
    let seed = r.varint()?;
    let weather = weather_from(r.u8()?)?;
    let compound = compound_from(r.u8()?)?;
    let config = engine::sim::SimConfig {
        preset,
        calibration,
        substeps,
        seed,
        weather,
        compound,
    };
    let car = read_car_checkpoint(r)?;
    let driver = read_driver_checkpoint(r)?;
    let tick = r.varint()?;
    check_tick(tick, "checkpoint session tick")?;
    let track_point = engine::track::TrackPoint {
        s: read_checkpoint_f64(r)?,
        d: read_checkpoint_f64(r)?,
    };
    let prev_s = read_checkpoint_f64(r)?;
    let off_track = r.bool()?;
    let off_track_ticks = r.varint()?;
    let off_track_recovery_ticks = r.varint()?;
    let assist_brake = read_checkpoint_f64(r)?;
    let laps_completed =
        u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("laps_completed"))?;
    if laps_completed > MAX_TOTAL_LAPS_LIMIT {
        return Err(ProtocolError::BadValue("laps_completed"));
    }
    let lap_start_tick = r.varint()?;
    if lap_start_tick > tick {
        return Err(ProtocolError::BadTick("lap_start_tick"));
    }
    let last_lap_ms = r.opt_u64()?;
    let best_lap_ms = r.opt_u64()?;
    if last_lap_ms.is_some_and(|ms| ms > MAX_TIME_MS)
        || best_lap_ms.is_some_and(|ms| ms > MAX_TIME_MS)
    {
        return Err(ProtocolError::BadValue("lap time"));
    }
    let penalty_ms = r.varint()?;
    let resets = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("resets"))?;
    let lap_invalid = r.bool()?;
    let last_lap_invalid = r.bool()?;
    let invalidate_laps = r.bool()?;
    let reset_penalty_ms = r.varint()?;
    if penalty_ms > MAX_TIME_MS || reset_penalty_ms > MAX_TIME_MS {
        return Err(ProtocolError::BadValue("penalty time"));
    }
    let aero_requested = r.bool()?;
    let boost_active = r.bool()?;
    let limiter_kmh = if r.bool()? {
        Some(read_checkpoint_f64(r)?)
    } else {
        None
    };
    let history_hash = r.varint()?;
    Ok(DriveSimCheckpoint {
        config,
        car,
        driver,
        tick,
        track_point,
        prev_s,
        off_track,
        off_track_ticks,
        off_track_recovery_ticks,
        assist_brake,
        laps_completed,
        lap_start_tick,
        last_lap_ms,
        best_lap_ms,
        penalty_ms,
        resets,
        lap_invalid,
        last_lap_invalid,
        invalidate_laps,
        reset_penalty_ms,
        aero_requested,
        boost_active,
        limiter_kmh,
        history_hash,
    })
}

fn write_sector_times(w: &mut Writer, times: &[Option<u64>; SECTOR_COUNT]) {
    for slot in times {
        w.opt_u64(*slot);
    }
}

fn read_sector_times(r: &mut Reader<'_>) -> Result<[Option<u64>; SECTOR_COUNT], ProtocolError> {
    let mut times = [None; SECTOR_COUNT];
    for slot in &mut times {
        let value = r.opt_u64()?;
        if value.is_some_and(|ms| ms > MAX_TIME_MS) {
            return Err(ProtocolError::BadValue("sector time"));
        }
        *slot = value;
    }
    Ok(times)
}

fn write_session_checkpoint(
    w: &mut Writer,
    session: &SessionCheckpoint,
) -> Result<(), ProtocolError> {
    let SessionCheckpoint {
        sim,
        paused,
        sector_times,
        sector_start_ms,
        last_sector_times,
        best_sector_times,
        mfd,
        car_ahead_gap_s,
        leader_crossed_detection,
        overtake_pending,
        overtake_available,
        overtake_active,
        pit_phase,
        pit_limiter_on,
        pit_compound,
        pit_box_slot,
        pit_stop_ticks,
        grid_start,
        grid_roll_off_done,
        grid_start_tick,
    } = session;
    write_sim_checkpoint(w, sim)?;
    w.bool(*paused);
    write_sector_times(w, sector_times);
    w.varint(*sector_start_ms);
    match last_sector_times {
        None => w.bool(false),
        Some(times) => {
            w.bool(true);
            for time in times {
                w.varint(*time);
            }
        }
    }
    write_sector_times(w, best_sector_times);
    w.bool(mfd.open);
    w.u8(mfd_page_as_u8(mfd.page));
    w.varint(mfd.row as u64);
    match *car_ahead_gap_s {
        None => w.bool(false),
        Some(gap) => {
            w.bool(true);
            write_checkpoint_f64(w, gap)?;
        }
    }
    w.bool(*leader_crossed_detection);
    w.bool(*overtake_pending);
    w.bool(*overtake_available);
    w.bool(*overtake_active);
    w.u8(pit_phase_as_u8(*pit_phase));
    w.bool(*pit_limiter_on);
    w.u8(pit_compound.as_u8());
    w.u8(*pit_box_slot);
    w.varint(u64::from(*pit_stop_ticks));
    w.bool(*grid_start);
    w.bool(*grid_roll_off_done);
    w.varint(*grid_start_tick);
    Ok(())
}

fn read_session_checkpoint(r: &mut Reader<'_>) -> Result<SessionCheckpoint, ProtocolError> {
    let sim = read_sim_checkpoint(r)?;
    let paused = r.bool()?;
    let sector_times = read_sector_times(r)?;
    let sector_start_ms = r.varint()?;
    let last_sector_times = if r.bool()? {
        let mut times = [0u64; SECTOR_COUNT];
        for time in &mut times {
            *time = r.varint()?;
            if *time > MAX_TIME_MS {
                return Err(ProtocolError::BadValue("sector time"));
            }
        }
        Some(times)
    } else {
        None
    };
    let best_sector_times = read_sector_times(r)?;
    if sector_start_ms > MAX_TIME_MS {
        return Err(ProtocolError::BadValue("sector_start_ms"));
    }
    let mfd = MfdState {
        open: r.bool()?,
        page: mfd_page_from(r.u8()?)?,
        row: usize::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("mfd row"))?,
    };
    if mfd.row > 8 {
        return Err(ProtocolError::BadValue("mfd row"));
    }
    let car_ahead_gap_s = if r.bool()? {
        Some(read_checkpoint_f64(r)?)
    } else {
        None
    };
    let leader_crossed_detection = r.bool()?;
    let overtake_pending = r.bool()?;
    let overtake_available = r.bool()?;
    let overtake_active = r.bool()?;
    let pit_phase = pit_phase_from(r.u8()?)?;
    let pit_limiter_on = r.bool()?;
    let pit_compound = compound_from(r.u8()?)?;
    let pit_box_slot = r.u8()?;
    if !(1..=250).contains(&pit_box_slot) {
        return Err(ProtocolError::BadValue("pit_box_slot"));
    }
    let pit_stop_ticks =
        u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("pit_stop_ticks"))?;
    let grid_start = r.bool()?;
    let grid_roll_off_done = r.bool()?;
    let grid_start_tick = r.varint()?;
    check_tick(grid_start_tick, "grid_start_tick")?;
    Ok(SessionCheckpoint {
        sim,
        paused,
        sector_times,
        sector_start_ms,
        last_sector_times,
        best_sector_times,
        mfd,
        car_ahead_gap_s,
        leader_crossed_detection,
        overtake_pending,
        overtake_available,
        overtake_active,
        pit_phase,
        pit_limiter_on,
        pit_compound,
        pit_box_slot,
        pit_stop_ticks,
        grid_start,
        grid_roll_off_done,
        grid_start_tick,
    })
}

fn write_human_state(w: &mut Writer, state: &HumanCarState) -> Result<(), ProtocolError> {
    let HumanCarState {
        session,
        launch,
        roll_off_done,
        finish_time_ms,
        pit_stops,
        was_stopped,
        off_track_ticks,
        jump_start_tick,
        dnf,
        contacts,
        penalty,
    } = state;
    write_session_checkpoint(w, session)?;
    let LaunchCheckpoint {
        rev_rpm,
        clutch_out,
        brake_was_held,
        moved_before_start,
    } = launch;
    write_checkpoint_f64(w, *rev_rpm)?;
    w.bool(*clutch_out);
    w.bool(*brake_was_held);
    w.bool(*moved_before_start);
    w.bool(*roll_off_done);
    w.opt_u64(*finish_time_ms);
    w.u8(*pit_stops);
    w.bool(*was_stopped);
    w.varint(*off_track_ticks);
    w.opt_u64(*jump_start_tick);
    w.bool(*dnf);
    w.varint(u64::from(*contacts));
    let PenaltyState {
        penalty_ms,
        track_limit_strikes,
        off_track,
        pit_speeding,
    } = penalty;
    w.varint(*penalty_ms);
    w.varint(u64::from(*track_limit_strikes));
    w.bool(*off_track);
    w.bool(*pit_speeding);
    Ok(())
}

fn read_human_state(r: &mut Reader<'_>) -> Result<HumanCarState, ProtocolError> {
    let session = read_session_checkpoint(r)?;
    let rev_rpm = read_checkpoint_f64(r)?;
    let clutch_out = r.bool()?;
    let brake_was_held = r.bool()?;
    let moved_before_start = r.bool()?;
    let roll_off_done = r.bool()?;
    let finish_time_ms = r.opt_u64()?;
    if finish_time_ms.is_some_and(|ms| ms > MAX_TIME_MS) {
        return Err(ProtocolError::BadValue("finish_time_ms"));
    }
    let pit_stops = r.u8()?;
    let was_stopped = r.bool()?;
    let off_track_ticks = r.varint()?;
    let jump_start_tick = r.opt_u64()?;
    if jump_start_tick.is_some_and(|tick| tick > MAX_TICK) {
        return Err(ProtocolError::BadTick("jump_start_tick"));
    }
    let dnf = r.bool()?;
    let contacts = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("contacts"))?;
    let penalty_ms = r.varint()?;
    let track_limit_strikes =
        u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("track_limit_strikes"))?;
    let off_track = r.bool()?;
    let pit_speeding = r.bool()?;
    if penalty_ms > MAX_TIME_MS {
        return Err(ProtocolError::BadValue("penalty_ms"));
    }
    Ok(HumanCarState {
        session,
        launch: LaunchCheckpoint {
            rev_rpm,
            clutch_out,
            brake_was_held,
            moved_before_start,
        },
        roll_off_done,
        finish_time_ms,
        pit_stops,
        was_stopped,
        off_track_ticks,
        jump_start_tick,
        dnf,
        contacts,
        penalty: PenaltyState {
            penalty_ms,
            track_limit_strikes,
            off_track,
            pit_speeding,
        },
    })
}

fn encode_checkpoint(checkpoint: &Checkpoint) -> Result<Vec<u8>, ProtocolError> {
    if checkpoint.seat >= MAX_LIVE_SEATS as u8 {
        return Err(ProtocolError::BadValue("checkpoint seat"));
    }
    check_tick(checkpoint.tick, "checkpoint tick")?;
    let mut w = Writer::new(KIND_CHECKPOINT);
    w.u8(checkpoint.seat);
    w.varint(checkpoint.tick);
    write_human_state(&mut w, &checkpoint.state)?;
    w.finish(MAX_CHECKPOINT_BYTES)
}

fn decode_checkpoint(r: &mut Reader<'_>) -> Result<Checkpoint, ProtocolError> {
    let seat = r.u8()?;
    if seat >= MAX_LIVE_SEATS as u8 {
        return Err(ProtocolError::BadValue("checkpoint seat"));
    }
    let tick = r.varint()?;
    check_tick(tick, "checkpoint tick")?;
    let state = read_human_state(r)?;
    Ok(Checkpoint { seat, tick, state })
}

// ---------------------------------------------------------------------------
// Message encode / decode
// ---------------------------------------------------------------------------

/// Encodes one message, checking its per-kind byte cap.
pub fn encode_message(message: &Message) -> Result<Vec<u8>, ProtocolError> {
    match message {
        Message::Hello(hello) => encode_hello(hello),
        Message::Welcome(welcome) => encode_welcome(welcome),
        Message::Reject(reject) => {
            let mut w = Writer::new(KIND_REJECT);
            w.u8(reject.reason.as_u8());
            w.finish(MAX_CONTROL_BYTES)
        }
        Message::Lobby(lobby) => {
            let mut w = Writer::new(KIND_LOBBY);
            write_lobby_config(&mut w, &lobby.config);
            write_players(&mut w, &lobby.players)?;
            w.finish(MAX_CONTROL_BYTES)
        }
        Message::PlayerChoice(choice) => encode_player_choice(choice),
        Message::Start(start) => encode_start(start),
        Message::InputFrame(frame) => encode_input_frame(frame),
        Message::Snapshot(snapshot) => {
            let mut w = Writer::new(KIND_SNAPSHOT);
            write_snapshot_body(
                &mut w,
                snapshot.seq,
                snapshot.tick,
                snapshot.ack_input_tick,
                &snapshot.race,
                &snapshot.cars,
                &snapshot.own_hud,
            );
            w.finish(MAX_SNAPSHOT_BYTES)
        }
        Message::RaceOver(over) => {
            let mut w = Writer::new(KIND_RACE_OVER);
            write_snapshot_body(
                &mut w,
                over.snapshot.seq,
                over.snapshot.tick,
                over.snapshot.ack_input_tick,
                &over.snapshot.race,
                &over.snapshot.cars,
                &over.snapshot.own_hud,
            );
            w.finish(MAX_SNAPSHOT_BYTES)
        }
        Message::Ping(ping) => {
            let mut w = Writer::new(KIND_PING);
            w.varint(u64::from(ping.seq));
            w.finish(MAX_CONTROL_BYTES)
        }
        Message::Pong(pong) => {
            check_tick(pong.host_tick, "host_tick")?;
            let mut w = Writer::new(KIND_PONG);
            w.varint(u64::from(pong.seq));
            w.varint(pong.host_tick);
            w.finish(MAX_CONTROL_BYTES)
        }
        Message::Bye(bye) => {
            let mut w = Writer::new(KIND_BYE);
            w.u8(bye.reason.as_u8());
            w.finish(MAX_CONTROL_BYTES)
        }
        Message::Checkpoint(checkpoint) => encode_checkpoint(checkpoint),
    }
}

/// Decodes one message, enforcing version, kind cap, field validation and no
/// trailing bytes. Malformed bytes always return [`ProtocolError`].
pub fn decode_message(bytes: &[u8]) -> Result<Message, ProtocolError> {
    if bytes.len() < 3 {
        return Err(ProtocolError::Truncated);
    }
    let version = u16::from_le_bytes([bytes[0], bytes[1]]);
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    let kind = bytes[2];
    let cap = cap_for_kind(kind).ok_or(ProtocolError::UnknownKind(kind))?;
    if bytes.len() > cap {
        return Err(ProtocolError::TooLarge {
            size: bytes.len(),
            max: cap,
        });
    }
    let mut r = Reader::new(&bytes[3..]);
    let message = match kind {
        KIND_HELLO => Message::Hello(decode_hello(&mut r)?),
        KIND_WELCOME => Message::Welcome(decode_welcome(&mut r)?),
        KIND_REJECT => {
            let raw = r.u8()?;
            let reason =
                RejectReason::from_u8(raw).ok_or(ProtocolError::BadValue("reject reason"))?;
            Message::Reject(Reject { reason })
        }
        KIND_LOBBY => {
            let config = read_lobby_config(&mut r)?;
            let players = read_players(&mut r)?;
            Message::Lobby(Lobby { config, players })
        }
        KIND_PLAYER_CHOICE => Message::PlayerChoice(decode_player_choice(&mut r)?),
        KIND_START => Message::Start(decode_start(&mut r)?),
        KIND_INPUT_FRAME => Message::InputFrame(decode_input_frame(&mut r)?),
        KIND_SNAPSHOT => Message::Snapshot(read_snapshot_body(&mut r)?),
        KIND_RACE_OVER => {
            let snapshot = read_snapshot_body(&mut r)?;
            if !snapshot.race.phase.is_finished() {
                return Err(ProtocolError::BadValue("race phase"));
            }
            Message::RaceOver(RaceOver { snapshot })
        }
        KIND_PING => Message::Ping(Ping {
            seq: u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("seq"))?,
        }),
        KIND_PONG => {
            let seq = u32::try_from(r.varint()?).map_err(|_| ProtocolError::BadValue("seq"))?;
            let host_tick = r.varint()?;
            check_tick(host_tick, "host_tick")?;
            Message::Pong(Pong { seq, host_tick })
        }
        KIND_BYE => {
            let raw = r.u8()?;
            let reason = ByeReason::from_u8(raw).ok_or(ProtocolError::BadValue("bye reason"))?;
            Message::Bye(Bye { reason })
        }
        KIND_CHECKPOINT => Message::Checkpoint(decode_checkpoint(&mut r)?),
        _ => return Err(ProtocolError::UnknownKind(kind)),
    };
    if r.remaining() != 0 {
        return Err(ProtocolError::TrailingBytes);
    }
    Ok(message)
}
