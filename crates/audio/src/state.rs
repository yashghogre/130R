//! Inputs to the synth: what part of the session snapshot the sound depends on
//! and the Player Settings that control the mix.

/// Weather as heard by the synth, matching the session's Weather preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeatherSound {
    #[default]
    Dry,
    LightRain,
    HeavyRain,
}

/// The parts of a session snapshot that drive the car and ambient voices.
///
/// It is `Copy` and independent of the engine crate, so the audio crate stays
/// pure and its tests build states with `..SoundState::default()`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SoundState {
    /// Engine speed, rpm.
    pub rpm: f64,
    /// Throttle pedal, 0..=1.
    pub throttle: f64,
    /// Selected gear (0 is neutral, -1 reverse); only used for over-run.
    pub gear: i8,
    /// Car speed, km/h.
    pub speed_kmh: f64,
    pub wheelspin: bool,
    pub front_lock: bool,
    pub rear_lock: bool,
    /// How far the car is across a kerb, 0..=1.
    pub kerb_contact: f64,
    /// True while a gear shift torque cut is active.
    pub shift_cut: bool,
    pub boost_active: bool,
    pub overtake_active: bool,
    pub weather: WeatherSound,
    /// True while the session is paused.
    pub paused: bool,
}

/// Player Settings that control the mix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundSettings {
    /// Sound on/off.
    pub sound_on: bool,
    /// Volume percentage, 0 to 100 (values above 100 are clamped).
    pub volume_pct: u8,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            sound_on: true,
            volume_pct: 50,
        }
    }
}
