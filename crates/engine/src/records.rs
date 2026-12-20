//! Time Trial records and Ghosts: the best valid lap per circuit and Weather
//! preset, its three sector times and a compressed canonical input log.
//!
//! A Ghost is stored as a zlib-compressed `130RLOG4` input log (base64 in the
//! JSON Player profile). Replaying that log from the session start reproduces
//! the recorded lap time and final state. Invalid laps and slower laps never
//! replace the stored record or its Ghost.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};

use crate::car::WeatherPreset;
use crate::log::{InputLog, LogError, TrackId};
use crate::session::SECTOR_COUNT;

/// Schema version written to new record tables and understood by this build.
pub const RECORDS_SCHEMA_VERSION: u32 = 1;
/// Largest decompressed Ghost log accepted, bytes. One Monza lap is about
/// 230 kB of actions; this allows over an hour of recorded laps up to the
/// record lap while bounding a corrupt or hostile zlib payload.
pub const MAX_GHOST_LOG_BYTES: usize = 64 * 1024 * 1024;

/// zlib compression used for Ghost logs (default level, deterministic output).
/// The compressed bytes are stored as base64 in the JSON Player profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ghost {
    #[serde(with = "base64_bytes")]
    zlib: Vec<u8>,
}

/// Serialises compressed Ghost bytes as one base64 JSON string.
mod base64_bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        BASE64
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

impl Ghost {
    /// Compresses a canonical input log into a Ghost.
    pub fn from_log(log: &InputLog) -> Result<Self, LogError> {
        let raw = log.to_bytes();
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&raw)
            .map_err(|err| LogError::Io(format!("could not compress the Ghost: {err}")))?;
        let zlib = encoder
            .finish()
            .map_err(|err| LogError::Io(format!("could not compress the Ghost: {err}")))?;
        Ok(Self { zlib })
    }

    /// Decompresses and parses the recorded canonical input log.
    pub fn to_log(&self) -> Result<InputLog, LogError> {
        let decoder = ZlibDecoder::new(self.zlib.as_slice());
        let mut raw = Vec::new();
        decoder
            .take(MAX_GHOST_LOG_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|err| LogError::Io(format!("could not decompress the Ghost: {err}")))?;
        if raw.len() > MAX_GHOST_LOG_BYTES {
            return Err(LogError::Io(format!(
                "the Ghost log is larger than {MAX_GHOST_LOG_BYTES} bytes"
            )));
        }
        InputLog::from_bytes(&raw)
    }

    /// Size of the compressed log as stored in the Player profile, bytes
    /// (before base64 encoding).
    pub fn compressed_len(&self) -> usize {
        self.zlib.len()
    }
}

/// Identifies one circuit and Weather preset record slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordKey {
    pub track: TrackId,
    pub weather: WeatherPreset,
}

impl RecordKey {
    pub fn new(track: TrackId, weather: WeatherPreset) -> Self {
        Self { track, weather }
    }

    /// Stable JSON map key: two numbers, `"<track>:<weather>"`.
    pub fn storage_key(self) -> String {
        format!("{}:{}", self.track.as_u8(), self.weather.as_u8())
    }

    /// Parses a stored key and rejects the unshipped flat test track.
    pub fn parse(key: &str) -> Option<Self> {
        let (track, weather) = key.split_once(':')?;
        let track = TrackId::from_u8(track.parse().ok()?)?;
        let weather = WeatherPreset::from_u8(weather.parse().ok()?)?;
        if track == TrackId::TestTrack {
            return None;
        }
        Some(Self { track, weather })
    }
}

/// One stored best valid lap and the Ghost that set it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LapRecord {
    /// Best valid lap time, milliseconds.
    pub lap_ms: u64,
    /// Sector times of that lap, milliseconds; they add up to `lap_ms`.
    pub sector_ms: [u64; SECTOR_COUNT],
    /// Ghost replaying the recorded actions up to that lap.
    pub ghost: Ghost,
}

/// Record table stored in the Player profile: one best lap per circuit and
/// Weather preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Records {
    #[serde(default = "records_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub best: BTreeMap<String, LapRecord>,
}

fn records_schema() -> u32 {
    RECORDS_SCHEMA_VERSION
}

impl Default for Records {
    fn default() -> Self {
        Self {
            schema_version: RECORDS_SCHEMA_VERSION,
            best: BTreeMap::new(),
        }
    }
}

impl Records {
    /// Stored record for a circuit and Weather preset, if any.
    pub fn get(&self, track: TrackId, weather: WeatherPreset) -> Option<&LapRecord> {
        self.best.get(&RecordKey::new(track, weather).storage_key())
    }

    /// Stored best valid lap time, milliseconds.
    pub fn best_lap_ms(&self, track: TrackId, weather: WeatherPreset) -> Option<u64> {
        self.get(track, weather).map(|record| record.lap_ms)
    }

    /// Stores a completed lap when it is valid and strictly faster than the
    /// stored record for `track` and `weather`. An invalid or slower lap
    /// returns `Ok(false)` and never touches the stored record or Ghost.
    pub fn submit_lap(
        &mut self,
        track: TrackId,
        weather: WeatherPreset,
        valid: bool,
        lap_ms: u64,
        sector_ms: [u64; SECTOR_COUNT],
        log: &InputLog,
    ) -> Result<bool, LogError> {
        if !valid || lap_ms == 0 {
            return Ok(false);
        }
        if self
            .best_lap_ms(track, weather)
            .is_some_and(|existing| existing <= lap_ms)
        {
            return Ok(false);
        }
        if log.track != track {
            return Err(LogError::GhostTrackMismatch {
                expected: track,
                found: log.track,
            });
        }
        if log.weather != weather {
            return Err(LogError::GhostWeatherMismatch {
                expected: weather,
                found: log.weather,
            });
        }
        let sectors_ms: u64 = sector_ms.iter().sum();
        if sectors_ms != lap_ms {
            return Err(LogError::SectorSumMismatch { lap_ms, sectors_ms });
        }
        let ghost = Ghost::from_log(log)?;
        self.schema_version = RECORDS_SCHEMA_VERSION;
        self.best.insert(
            RecordKey::new(track, weather).storage_key(),
            LapRecord {
                lap_ms,
                sector_ms,
                ghost,
            },
        );
        Ok(true)
    }

    /// Checks the record table after loading or before saving: schema version,
    /// valid keys and sector totals, and every Ghost decompresses to a log for
    /// the same circuit and Weather preset.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version > RECORDS_SCHEMA_VERSION {
            return Err(format!(
                "records schema version {} is newer than the supported version {RECORDS_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if self.schema_version < 1 {
            return Err(format!(
                "unsupported records schema version {}",
                self.schema_version
            ));
        }
        for (key, record) in &self.best {
            let parsed =
                RecordKey::parse(key).ok_or_else(|| format!("invalid record key '{key}'"))?;
            if record.lap_ms == 0 {
                return Err(format!("record '{key}' has a zero lap time"));
            }
            let sectors_ms: u64 = record.sector_ms.iter().sum();
            if sectors_ms != record.lap_ms {
                return Err(format!(
                    "record '{key}' sector times total {sectors_ms} ms but the lap time is {} ms",
                    record.lap_ms
                ));
            }
            let log = record
                .ghost
                .to_log()
                .map_err(|err| format!("Ghost for record '{key}' is unreadable: {err}"))?;
            if log.track != parsed.track {
                return Err(format!(
                    "Ghost for record '{key}' was recorded on {}",
                    log.track.display_name()
                ));
            }
            if log.weather != parsed.weather {
                return Err(format!(
                    "Ghost for record '{key}' was recorded in {}",
                    log.weather.label()
                ));
            }
        }
        Ok(())
    }
}
