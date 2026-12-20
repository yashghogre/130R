//! Canonical per-tick input log: the record a Ghost or replay reuses.
//!
//! Format `130RLOG4`: a fixed header (preset, steering calibration, substeps,
//! seed, track id, tick count, Weather preset, starting Compound) plus four
//! bytes per tick (one `ActionState` bitmask, widened from two bytes for the
//! 2026 controls and MFD bits). The spec's compressed binary form arrives
//! later; the replay semantics stay.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::car::{Compound, WeatherPreset};
use crate::input::{ActionState, Preset, SteeringCalibration};

const MAGIC: &[u8; 8] = b"130RLOG4";
const HEADER_LEN: usize = 8 + 1 + 1 + 4 + 8 + 1 + 4 + 1 + 1;
const ACTION_BYTES: usize = 4;
const MAX_SUBSTEPS: u32 = 64;

/// Circuit a log was recorded on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackId {
    #[default]
    TestTrack,
    Monza,
    Buddh,
    Cota,
    Suzuka,
    Monaco,
}

impl TrackId {
    /// Shipped circuit packs in picker order (the flat test track is not a pack).
    pub const SHIPPED: [TrackId; 5] = [
        TrackId::Monza,
        TrackId::Buddh,
        TrackId::Cota,
        TrackId::Suzuka,
        TrackId::Monaco,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TrackId::TestTrack => "test track",
            TrackId::Monza => "monza",
            TrackId::Buddh => "buddh",
            TrackId::Cota => "cota",
            TrackId::Suzuka => "suzuka",
            TrackId::Monaco => "monaco",
        }
    }

    /// Display name used in the HUD and circuit pickers.
    pub fn display_name(self) -> &'static str {
        match self {
            TrackId::TestTrack => "Test track",
            TrackId::Monza => "Monza",
            TrackId::Buddh => "Buddh",
            TrackId::Cota => "COTA",
            TrackId::Suzuka => "Suzuka",
            TrackId::Monaco => "Monaco",
        }
    }

    /// Shipped track pack file name for this circuit, when it has one.
    pub fn pack_file(self) -> Option<&'static str> {
        match self {
            TrackId::TestTrack => None,
            TrackId::Monza => Some("monza.json"),
            TrackId::Buddh => Some("buddh.json"),
            TrackId::Cota => Some("cota.json"),
            TrackId::Suzuka => Some("suzuka.json"),
            TrackId::Monaco => Some("monaco.json"),
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            TrackId::TestTrack => 0,
            TrackId::Monza => 1,
            TrackId::Buddh => 2,
            TrackId::Cota => 3,
            TrackId::Suzuka => 4,
            TrackId::Monaco => 5,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(TrackId::TestTrack),
            1 => Some(TrackId::Monza),
            2 => Some(TrackId::Buddh),
            3 => Some(TrackId::Cota),
            4 => Some(TrackId::Suzuka),
            5 => Some(TrackId::Monaco),
            _ => None,
        }
    }

    /// Track id for a shipped track pack's `circuit` field.
    pub fn for_circuit(circuit: &str) -> Option<Self> {
        match circuit {
            "monza" => Some(TrackId::Monza),
            "suzuka" => Some(TrackId::Suzuka),
            "buddh" => Some(TrackId::Buddh),
            "cota" => Some(TrackId::Cota),
            "monaco" => Some(TrackId::Monaco),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputLog {
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub substeps: u32,
    pub seed: u64,
    pub track: TrackId,
    pub weather: WeatherPreset,
    pub compound: Compound,
    pub actions: Vec<ActionState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogError {
    BadMagic,
    Truncated,
    BadPreset(u8),
    BadCalibration(u8),
    BadSubsteps(u32),
    BadTrack(u8),
    BadWeather(u8),
    BadCompound(u8),
    LengthMismatch {
        declared: u32,
        actual: usize,
    },
    GhostTrackMismatch {
        expected: TrackId,
        found: TrackId,
    },
    GhostWeatherMismatch {
        expected: WeatherPreset,
        found: WeatherPreset,
    },
    SectorSumMismatch {
        lap_ms: u64,
        sectors_ms: u64,
    },
    Io(String),
}

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LogError::BadMagic => write!(f, "not a 130R input log"),
            LogError::Truncated => write!(f, "input log is truncated"),
            LogError::BadPreset(v) => write!(f, "unknown preset id {v}"),
            LogError::BadCalibration(v) => write!(f, "unknown steering calibration id {v}"),
            LogError::BadSubsteps(v) => write!(f, "invalid substep count {v}"),
            LogError::BadTrack(v) => write!(f, "unknown track id {v}"),
            LogError::BadWeather(v) => write!(f, "unknown weather preset id {v}"),
            LogError::BadCompound(v) => write!(f, "unknown compound id {v}"),
            LogError::LengthMismatch { declared, actual } => {
                write!(f, "log declares {declared} ticks but holds {actual}")
            }
            LogError::GhostTrackMismatch { expected, found } => write!(
                f,
                "the Ghost log was recorded on {} but this session is on {}",
                found.display_name(),
                expected.display_name()
            ),
            LogError::GhostWeatherMismatch { expected, found } => write!(
                f,
                "the Ghost log was recorded in {} but this session is in {}",
                found.label(),
                expected.label()
            ),
            LogError::SectorSumMismatch { lap_ms, sectors_ms } => write!(
                f,
                "sector times total {sectors_ms} ms but the lap time is {lap_ms} ms"
            ),
            LogError::Io(message) => write!(f, "log I/O error: {message}"),
        }
    }
}

impl std::error::Error for LogError {}

impl InputLog {
    pub fn tick_count(&self) -> usize {
        self.actions.len()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.actions.len() * ACTION_BYTES);
        bytes.extend_from_slice(MAGIC);
        bytes.push(self.preset.as_u8());
        bytes.push(self.calibration.as_u8());
        bytes.extend_from_slice(&self.substeps.to_le_bytes());
        bytes.extend_from_slice(&self.seed.to_le_bytes());
        bytes.push(self.track.as_u8());
        let len = u32::try_from(self.actions.len()).unwrap_or(u32::MAX);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.push(self.weather.as_u8());
        bytes.push(self.compound.as_u8());
        for action in &self.actions {
            bytes.extend_from_slice(&action.bits().to_le_bytes());
        }
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LogError> {
        if bytes.len() < HEADER_LEN {
            return Err(if bytes.len() >= 8 && &bytes[..8] != MAGIC {
                LogError::BadMagic
            } else {
                LogError::Truncated
            });
        }
        if &bytes[..8] != MAGIC {
            return Err(LogError::BadMagic);
        }
        let preset = Preset::from_u8(bytes[8]).ok_or(LogError::BadPreset(bytes[8]))?;
        let calibration =
            SteeringCalibration::from_u8(bytes[9]).ok_or(LogError::BadCalibration(bytes[9]))?;
        let substeps = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]);
        if substeps == 0 || substeps > MAX_SUBSTEPS {
            return Err(LogError::BadSubsteps(substeps));
        }
        let seed = u64::from_le_bytes([
            bytes[14], bytes[15], bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21],
        ]);
        let track = TrackId::from_u8(bytes[22]).ok_or(LogError::BadTrack(bytes[22]))?;
        let declared = u32::from_le_bytes([bytes[23], bytes[24], bytes[25], bytes[26]]);
        let weather = WeatherPreset::from_u8(bytes[27]).ok_or(LogError::BadWeather(bytes[27]))?;
        let compound = Compound::from_u8(bytes[28]).ok_or(LogError::BadCompound(bytes[28]))?;
        let body = &bytes[HEADER_LEN..];
        if !body.len().is_multiple_of(ACTION_BYTES) {
            return Err(LogError::Truncated);
        }
        let actual = body.len() / ACTION_BYTES;
        if actual != declared as usize {
            return Err(LogError::LengthMismatch { declared, actual });
        }
        let (words, _) = body.as_chunks::<ACTION_BYTES>();
        let actions = words
            .iter()
            .map(|word| ActionState::from_bits(u32::from_le_bytes(*word)))
            .collect();
        Ok(Self {
            preset,
            calibration,
            substeps,
            seed,
            track,
            weather,
            compound,
            actions,
        })
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        fs::write(path, self.to_bytes())
    }

    pub fn load(path: &Path) -> Result<Self, LogError> {
        let bytes = fs::read(path).map_err(|err| LogError::Io(err.to_string()))?;
        Self::from_bytes(&bytes)
    }
}
