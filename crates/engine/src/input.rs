//! Canonical driver actions, key bindings and the keyboard input layer.
//!
//! A key is on or off, so keys are never sent straight to the car. The action
//! and binding model below maps keys to canonical actions; the input layer
//! turns canonical per-tick action states into smooth steering, throttle and
//! brake commands (ramped steering, speed-sensitive ramp rate, grip-based
//! steering lock, ramped pedals, half-pedal keys) and holds the two fixed
//! presets, Beginner and Advanced.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::car;
use crate::car::{Assists, Car, CarControls};
use crate::profile::DrivingKeys;

/// Every action the game can receive, independent of the keys bound to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Throttle,
    Brake,
    SteerLeft,
    SteerRight,
    HalfThrottle,
    HalfBrake,
    GearUp,
    GearDown,
    Boost,
    OvertakeMode,
    ActiveAero,
    PitLimiter,
    Neutral,
    BrakeBiasRearward,
    BrakeBiasForward,
    MfdOpen,
    MfdNextPage,
    MfdAdjustDown,
    MfdAdjustUp,
    MfdSelectUp,
    MfdSelectDown,
    ResetToTrack,
    HudDetail,
    Radio,
    Pause,
    CameraCycle,
    LookBack,
}

impl Action {
    /// Every canonical action, in the order Settings lists them.
    pub const ALL: [Action; 27] = [
        Action::Throttle,
        Action::Brake,
        Action::SteerLeft,
        Action::SteerRight,
        Action::HalfThrottle,
        Action::HalfBrake,
        Action::GearUp,
        Action::GearDown,
        Action::Boost,
        Action::OvertakeMode,
        Action::ActiveAero,
        Action::PitLimiter,
        Action::Neutral,
        Action::BrakeBiasRearward,
        Action::BrakeBiasForward,
        Action::MfdOpen,
        Action::MfdNextPage,
        Action::MfdAdjustDown,
        Action::MfdAdjustUp,
        Action::MfdSelectUp,
        Action::MfdSelectDown,
        Action::ResetToTrack,
        Action::HudDetail,
        Action::Radio,
        Action::Pause,
        Action::CameraCycle,
        Action::LookBack,
    ];

    /// Name shown to the player in Settings.
    pub fn label(self) -> &'static str {
        match self {
            Action::Throttle => "Throttle",
            Action::Brake => "Brake",
            Action::SteerLeft => "Steer left",
            Action::SteerRight => "Steer right",
            Action::HalfThrottle => "Half throttle",
            Action::HalfBrake => "Half brake",
            Action::GearUp => "Gear up",
            Action::GearDown => "Gear down",
            Action::Boost => "Boost (hold)",
            Action::OvertakeMode => "Overtake Mode",
            Action::ActiveAero => "Active Aero",
            Action::PitLimiter => "Pit limiter",
            Action::Neutral => "Neutral",
            Action::BrakeBiasRearward => "Brake bias rearward",
            Action::BrakeBiasForward => "Brake bias forward",
            Action::MfdOpen => "MFD open",
            Action::MfdNextPage => "MFD next page",
            Action::MfdAdjustDown => "MFD adjust down",
            Action::MfdAdjustUp => "MFD adjust up",
            Action::MfdSelectUp => "MFD select up",
            Action::MfdSelectDown => "MFD select down",
            Action::ResetToTrack => "Reset to track",
            Action::HudDetail => "HUD detail",
            Action::Radio => "Radio",
            Action::Pause => "Pause",
            Action::CameraCycle => "Camera cycle",
            Action::LookBack => "Look back",
        }
    }
}

/// One physical key. Letters are stored uppercase so `w` and `W` are one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    Char(char),
    Space,
    Enter,
    Tab,
    Backspace,
    Esc,
    Up,
    Down,
    Left,
    Right,
}

impl Key {
    /// Builds a key from a typed character, normalising letters to uppercase.
    pub fn from_char(c: char) -> Self {
        if c == ' ' {
            Key::Space
        } else {
            Key::Char(c.to_ascii_uppercase())
        }
    }

    /// Name shown to the player in Settings and stored in the Player profile.
    pub fn label(self) -> String {
        match self {
            Key::Char(c) => c.to_string(),
            Key::Space => "Space".to_string(),
            Key::Enter => "Enter".to_string(),
            Key::Tab => "Tab".to_string(),
            Key::Backspace => "Backspace".to_string(),
            Key::Esc => "Esc".to_string(),
            Key::Up => "Up".to_string(),
            Key::Down => "Down".to_string(),
            Key::Left => "Left".to_string(),
            Key::Right => "Right".to_string(),
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

impl FromStr for Key {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.to_ascii_lowercase().as_str() {
            "space" => return Ok(Key::Space),
            "enter" => return Ok(Key::Enter),
            "tab" => return Ok(Key::Tab),
            "backspace" => return Ok(Key::Backspace),
            "esc" => return Ok(Key::Esc),
            "up" => return Ok(Key::Up),
            "down" => return Ok(Key::Down),
            "left" => return Ok(Key::Left),
            "right" => return Ok(Key::Right),
            _ => {}
        }
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(' '), None) => Ok(Key::Space),
            (Some(c), None) if !c.is_control() => Ok(Key::from_char(c)),
            _ => Err(format!("unknown key '{text}'")),
        }
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The three key layouts the player can edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Beginner,
    Advanced,
    Arrows,
}

impl Layout {
    pub const ALL: [Layout; 3] = [Layout::Beginner, Layout::Advanced, Layout::Arrows];

    pub fn label(self) -> &'static str {
        match self {
            Layout::Beginner => "Beginner",
            Layout::Advanced => "Advanced",
            Layout::Arrows => "Arrow layout",
        }
    }
}

/// The key already bound to another action in the same layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindingConflict {
    pub key: Key,
    pub action: Action,
}

impl fmt::Display for BindingConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is already bound to {}",
            self.key,
            self.action.label()
        )
    }
}

/// Key maps for the Beginner scheme, the Advanced scheme and the arrow layout.
/// An action missing from a map is not bound in that layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bindings {
    pub beginner: BTreeMap<Action, Key>,
    pub advanced: BTreeMap<Action, Key>,
    pub arrows: BTreeMap<Action, Key>,
}

impl Default for Bindings {
    fn default() -> Self {
        let advanced = defaults_for(Layout::Advanced);
        let beginner = defaults_for(Layout::Beginner);
        let arrows = defaults_for(Layout::Arrows);
        Self {
            beginner,
            advanced,
            arrows,
        }
    }
}

fn defaults_for(layout: Layout) -> BTreeMap<Action, Key> {
    Action::ALL
        .into_iter()
        .filter_map(|action| default_key(layout, action).map(|key| (action, key)))
        .collect()
}

fn default_key(layout: Layout, action: Action) -> Option<Key> {
    use Action::*;
    match layout {
        // Driving keys stay WASD plus Boost; Pause and Camera cycle work in every scheme.
        Layout::Beginner => match action {
            Throttle => Some(Key::Char('W')),
            Brake => Some(Key::Char('S')),
            SteerLeft => Some(Key::Char('A')),
            SteerRight => Some(Key::Char('D')),
            Boost => Some(Key::Space),
            Pause => Some(Key::Esc),
            CameraCycle => Some(Key::Char('C')),
            LookBack => Some(Key::Char('B')),
            _ => None,
        },
        Layout::Advanced => match action {
            Throttle => Some(Key::Char('W')),
            Brake => Some(Key::Char('S')),
            SteerLeft => Some(Key::Char('A')),
            SteerRight => Some(Key::Char('D')),
            HalfThrottle => Some(Key::Char('F')),
            HalfBrake => Some(Key::Char('G')),
            GearUp => Some(Key::Char('E')),
            GearDown => Some(Key::Char('Q')),
            Boost => Some(Key::Space),
            OvertakeMode => Some(Key::Char('Z')),
            ActiveAero => Some(Key::Char('X')),
            PitLimiter => Some(Key::Char('\\')),
            Neutral => Some(Key::Char('N')),
            BrakeBiasRearward => Some(Key::Char('[')),
            BrakeBiasForward => Some(Key::Char(']')),
            MfdOpen => Some(Key::Char('O')),
            MfdNextPage => Some(Key::Tab),
            MfdAdjustDown => Some(Key::Char(',')),
            MfdAdjustUp => Some(Key::Char('.')),
            MfdSelectUp => Some(Key::Char(';')),
            MfdSelectDown => Some(Key::Char('\'')),
            ResetToTrack => Some(Key::Char('R')),
            HudDetail => Some(Key::Char('H')),
            Radio => Some(Key::Char('T')),
            Pause => Some(Key::Esc),
            CameraCycle => Some(Key::Char('C')),
            LookBack => Some(Key::Char('B')),
        },
        // The arrow layout moves the driving keys onto the arrow keys and keeps the rest.
        Layout::Arrows => match action {
            Throttle => Some(Key::Up),
            Brake => Some(Key::Down),
            SteerLeft => Some(Key::Left),
            SteerRight => Some(Key::Right),
            other => default_key(Layout::Advanced, other),
        },
    }
}

impl Bindings {
    pub fn map(&self, layout: Layout) -> &BTreeMap<Action, Key> {
        match layout {
            Layout::Beginner => &self.beginner,
            Layout::Advanced => &self.advanced,
            Layout::Arrows => &self.arrows,
        }
    }

    fn map_mut(&mut self, layout: Layout) -> &mut BTreeMap<Action, Key> {
        match layout {
            Layout::Beginner => &mut self.beginner,
            Layout::Advanced => &mut self.advanced,
            Layout::Arrows => &mut self.arrows,
        }
    }

    pub fn get(&self, layout: Layout, action: Action) -> Option<Key> {
        self.map(layout).get(&action).copied()
    }

    /// Fills actions missing from a loaded layout with that layout's default
    /// key. Older profiles predate newly added actions such as Look back;
    /// Advanced-only actions stay unbound in Beginner because they have no
    /// Beginner default.
    pub fn fill_missing_defaults(&mut self) {
        for layout in Layout::ALL {
            let map = self.map_mut(layout);
            for action in Action::ALL {
                if !map.contains_key(&action)
                    && let Some(key) = default_key(layout, action)
                {
                    map.insert(action, key);
                }
            }
        }
    }

    /// Binds `key` to `action` in `layout`, refusing a key already bound to a
    /// different action in the same layout.
    pub fn rebind(
        &mut self,
        layout: Layout,
        action: Action,
        key: Key,
    ) -> Result<(), BindingConflict> {
        let map = self.map_mut(layout);
        if let Some((&other, _)) = map.iter().find(|(a, k)| **a != action && **k == key) {
            return Err(BindingConflict { key, action: other });
        }
        map.insert(action, key);
        Ok(())
    }

    /// The key that performs `action` with the scheme and Driving keys setting.
    pub fn active_key(
        &self,
        preset: Preset,
        driving_keys: DrivingKeys,
        action: Action,
    ) -> Option<Key> {
        match (preset, driving_keys) {
            (Preset::Beginner, DrivingKeys::Wasd) => self.get(Layout::Beginner, action),
            (Preset::Advanced, DrivingKeys::Wasd) => self.get(Layout::Advanced, action),
            (Preset::Advanced, DrivingKeys::Arrows) => self.get(Layout::Arrows, action),
            (Preset::Beginner, DrivingKeys::Arrows) if is_driving_action(action) => {
                self.get(Layout::Arrows, action)
            }
            (Preset::Beginner, DrivingKeys::Arrows) => self.get(Layout::Beginner, action),
        }
    }

    /// The action performed by `key` with the scheme and Driving keys setting.
    pub fn active_action(
        &self,
        preset: Preset,
        driving_keys: DrivingKeys,
        key: Key,
    ) -> Option<Action> {
        match (preset, driving_keys) {
            // Driving actions win over any Beginner action rebound to an arrow key.
            (Preset::Beginner, DrivingKeys::Arrows) => {
                let driving = self
                    .map(Layout::Arrows)
                    .iter()
                    .find_map(|(&action, &bound)| {
                        (is_driving_action(action) && bound == key).then_some(action)
                    });
                driving.or_else(|| {
                    self.map(Layout::Beginner)
                        .iter()
                        .find_map(|(&action, &bound)| {
                            (!is_driving_action(action) && bound == key).then_some(action)
                        })
                })
            }
            (Preset::Beginner, DrivingKeys::Wasd) => {
                action_for_key(self.map(Layout::Beginner), key)
            }
            (Preset::Advanced, DrivingKeys::Wasd) => {
                action_for_key(self.map(Layout::Advanced), key)
            }
            (Preset::Advanced, DrivingKeys::Arrows) => {
                action_for_key(self.map(Layout::Arrows), key)
            }
        }
    }
}

/// The actions the Driving keys setting moves onto the Arrow layout.
const DRIVING_ACTIONS: [Action; 4] = [
    Action::Throttle,
    Action::Brake,
    Action::SteerLeft,
    Action::SteerRight,
];

fn is_driving_action(action: Action) -> bool {
    DRIVING_ACTIONS.contains(&action)
}

fn action_for_key(map: &BTreeMap<Action, Key>, key: Key) -> Option<Action> {
    map.iter()
        .find_map(|(&action, &bound)| (bound == key).then_some(action))
}

/// Canonical action state for one tick. Logged as-is in replays, so it never
/// contains physical key codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActionState(u32);

impl ActionState {
    pub const THROTTLE: u32 = 1 << 0;
    pub const BRAKE: u32 = 1 << 1;
    pub const STEER_LEFT: u32 = 1 << 2;
    pub const STEER_RIGHT: u32 = 1 << 3;
    pub const HALF_THROTTLE: u32 = 1 << 4;
    pub const HALF_BRAKE: u32 = 1 << 5;
    pub const BOOST: u32 = 1 << 6;
    pub const SHIFT_UP: u32 = 1 << 7;
    pub const SHIFT_DOWN: u32 = 1 << 8;
    pub const AERO_TOGGLE: u32 = 1 << 9;
    pub const BIAS_REARWARD: u32 = 1 << 10;
    pub const BIAS_FORWARD: u32 = 1 << 11;
    pub const RESET: u32 = 1 << 12;
    /// Prototype A/B control: toggles between steering calibrations X and Y.
    pub const CYCLE_CALIBRATION: u32 = 1 << 13;
    /// Toggles Overtake Mode (only when it is unlocked for the current lap).
    pub const OVERTAKE_TOGGLE: u32 = 1 << 14;
    pub const MFD_OPEN: u32 = 1 << 15;
    pub const MFD_NEXT_PAGE: u32 = 1 << 16;
    pub const MFD_SELECT_UP: u32 = 1 << 17;
    pub const MFD_SELECT_DOWN: u32 = 1 << 18;
    pub const MFD_ADJUST_UP: u32 = 1 << 19;
    pub const MFD_ADJUST_DOWN: u32 = 1 << 20;
    /// Toggles the pit limiter on or off (Advanced; Beginner's Pit Assist
    /// engages it automatically in the pit lane).
    pub const PIT_LIMITER: u32 = 1 << 21;
    /// Mask covering every defined action bit.
    pub const ALL_BITS: u32 = (1 << 22) - 1;

    pub fn from_bits(bits: u32) -> Self {
        Self(bits & Self::ALL_BITS)
    }

    pub fn bits(self) -> u32 {
        self.0
    }

    /// Returns a copy with `bit` set or cleared.
    pub fn with(self, bit: u32, held: bool) -> Self {
        if held {
            Self(self.0 | bit)
        } else {
            Self(self.0 & !bit)
        }
    }

    pub fn contains(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    pub fn throttle(self) -> bool {
        self.contains(Self::THROTTLE)
    }
    pub fn brake(self) -> bool {
        self.contains(Self::BRAKE)
    }
    pub fn steer_left(self) -> bool {
        self.contains(Self::STEER_LEFT)
    }
    pub fn steer_right(self) -> bool {
        self.contains(Self::STEER_RIGHT)
    }
    pub fn half_throttle(self) -> bool {
        self.contains(Self::HALF_THROTTLE)
    }
    pub fn half_brake(self) -> bool {
        self.contains(Self::HALF_BRAKE)
    }
    pub fn boost(self) -> bool {
        self.contains(Self::BOOST)
    }
    pub fn shift_up(self) -> bool {
        self.contains(Self::SHIFT_UP)
    }
    pub fn shift_down(self) -> bool {
        self.contains(Self::SHIFT_DOWN)
    }
    pub fn aero_toggle(self) -> bool {
        self.contains(Self::AERO_TOGGLE)
    }
    pub fn bias_rearward(self) -> bool {
        self.contains(Self::BIAS_REARWARD)
    }
    pub fn bias_forward(self) -> bool {
        self.contains(Self::BIAS_FORWARD)
    }
    pub fn reset(self) -> bool {
        self.contains(Self::RESET)
    }
    pub fn cycle_calibration(self) -> bool {
        self.contains(Self::CYCLE_CALIBRATION)
    }
    pub fn overtake_toggle(self) -> bool {
        self.contains(Self::OVERTAKE_TOGGLE)
    }
    pub fn mfd_open(self) -> bool {
        self.contains(Self::MFD_OPEN)
    }
    pub fn mfd_next_page(self) -> bool {
        self.contains(Self::MFD_NEXT_PAGE)
    }
    pub fn mfd_select_up(self) -> bool {
        self.contains(Self::MFD_SELECT_UP)
    }
    pub fn mfd_select_down(self) -> bool {
        self.contains(Self::MFD_SELECT_DOWN)
    }
    pub fn mfd_adjust_up(self) -> bool {
        self.contains(Self::MFD_ADJUST_UP)
    }
    pub fn mfd_adjust_down(self) -> bool {
        self.contains(Self::MFD_ADJUST_DOWN)
    }
    pub fn pit_limiter(self) -> bool {
        self.contains(Self::PIT_LIMITER)
    }
}

/// The two fixed control presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Beginner,
    Advanced,
}

impl Preset {
    pub fn name(self) -> &'static str {
        match self {
            Preset::Beginner => "Beginner",
            Preset::Advanced => "Advanced",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Preset::Beginner => 0,
            Preset::Advanced => 1,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Preset::Beginner),
            1 => Some(Preset::Advanced),
            _ => None,
        }
    }

    /// The internal assist flags for this preset: Beginner turns every aid on,
    /// Advanced leaves every aid off.
    pub fn assists(self) -> Assists {
        match self {
            Preset::Beginner => Assists::beginner(),
            Preset::Advanced => Assists::default(),
        }
    }
}

/// Blind A/B steering calibrations. The player sees only "X" or "Y"; the
/// mapping to parameter sets is documented beside the constants below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteeringCalibration {
    X,
    Y,
}

impl SteeringCalibration {
    pub fn label(self) -> &'static str {
        match self {
            SteeringCalibration::X => "X",
            SteeringCalibration::Y => "Y",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            SteeringCalibration::X => 0,
            SteeringCalibration::Y => 1,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(SteeringCalibration::X),
            1 => Some(SteeringCalibration::Y),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Steering calibration X (reference): numbers from LibreCorsa's keyboard layer
// as quoted in the research report §4.1, plus Spike 2 tuning of the lock curve.
// ---------------------------------------------------------------------------

/// Seconds to ramp from centre to full steering input at speed factor 1 (research §4.1: 0.22 s).
pub const STEER_RISE_TIME_S: f64 = 0.22;
/// Seconds to return to centre; not speed scaled (research §4.1: 0.14 s).
pub const STEER_RETURN_TIME_S: f64 = 0.14;
/// Speed below which the steering ramp uses the slow-corner factor, km/h (research §4.1: 60 km/h).
pub const STEER_SPEED_SLOW_KMH: f64 = 60.0;
/// Ramp-rate multiplier at or below `STEER_SPEED_SLOW_KMH` (research §4.1: 1.3x).
pub const STEER_SPEED_SLOW_FACTOR: f64 = 1.3;
/// Speed above which the steering ramp uses the high-speed factor, km/h (research §4.1: 200 km/h).
pub const STEER_SPEED_FAST_KMH: f64 = 200.0;
/// Ramp-rate multiplier at or above `STEER_SPEED_FAST_KMH` (research §4.1: 0.8x).
pub const STEER_SPEED_FAST_FACTOR: f64 = 0.8;
/// Advanced lock angle as a multiple of the grip-limited angle (tuned in
/// Spike 2: above 1 so Advanced can over-drive the front tyres).
pub const ADVANCED_LOCK_MULTIPLE: f64 = 1.25;
/// Beginner steering ramp at speed factor 1, s (spec Beginner preset: 0.30 s ramp).
pub const BEGINNER_STEER_RISE_TIME_S: f64 = 0.30;
/// Beginner lock angle as a fraction of the grip-limited angle (tuned in
/// Spike 2: below 1 keeps a margin so held keys do not saturate the front).
pub const BEGINNER_LOCK_FRACTION: f64 = 0.92;

// Steering calibration Y (calmer blind A/B candidate, chosen in Spike 2).
/// Calibration Y steer-in time, s (calmer candidate).
pub const CALM_STEER_RISE_TIME_S: f64 = 0.28;
/// Calibration Y steer-out time, s (calmer candidate).
pub const CALM_STEER_RETURN_TIME_S: f64 = 0.16;
/// Calibration Y low-speed ramp-rate multiplier.
pub const CALM_STEER_SPEED_SLOW_FACTOR: f64 = 1.15;
/// Calibration Y high-speed ramp-rate multiplier.
pub const CALM_STEER_SPEED_FAST_FACTOR: f64 = 0.70;
/// Calibration Y Advanced lock multiple (slightly less over-grip).
pub const CALM_ADVANCED_LOCK_MULTIPLE: f64 = 1.15;
/// Calibration Y Beginner steering ramp, s.
pub const CALM_BEGINNER_STEER_RISE_TIME_S: f64 = 0.36;
/// Calibration Y Beginner lock fraction.
pub const CALM_BEGINNER_LOCK_FRACTION: f64 = 0.90;

/// Largest front-wheel steering angle at low speed, radians (tuned: enough for
/// a 9.7 m turning circle at 60 km/h).
pub const LOW_SPEED_LOCK_RAD: f64 = 0.35;
/// Lower bound of the squared speed in the lock curve, (m/s)^2, so the grip
/// angle stays finite at rest and the low-speed cap applies.
const LOCK_SPEED_FLOOR_SQ: f64 = 1.0;

// Pedal ramps. Advanced numbers are from the spec Advanced preset (throttle
// 0.12 s, brake 0.08 s) and research §4.1 (throttle falls in 0.10 s, brake in
// 0.08 s); Beginner numbers are the slower ramps suggested in research §7.1.
/// Advanced throttle rise time, s (spec Advanced preset: 0.12 s).
pub const ADVANCED_THROTTLE_RISE_S: f64 = 0.12;
/// Advanced throttle fall time, s (research §4.1: throttle falls in 0.1 s).
pub const ADVANCED_THROTTLE_FALL_S: f64 = 0.10;
/// Advanced brake rise time, s (spec Advanced preset: 0.08 s).
pub const ADVANCED_BRAKE_RISE_S: f64 = 0.08;
/// Advanced brake fall time, s (research §4.1: brake in 0.08 s when released).
pub const ADVANCED_BRAKE_FALL_S: f64 = 0.08;
/// Beginner throttle rise time, s (research §7.1: slow ramps about 0.25 s).
pub const BEGINNER_THROTTLE_RISE_S: f64 = 0.25;
/// Beginner throttle fall time, s (tuned between research 0.1 s and rise).
pub const BEGINNER_THROTTLE_FALL_S: f64 = 0.15;
/// Beginner brake rise time, s (research §7.1: slow ramps about 0.18 s).
pub const BEGINNER_BRAKE_RISE_S: f64 = 0.18;
/// Beginner brake fall time, s (tuned).
pub const BEGINNER_BRAKE_FALL_S: f64 = 0.12;
/// Pedal output held by the half-throttle and half-brake keys (research §4.1: 0/50/100%).
pub const HALF_PEDAL_LEVEL: f64 = 0.5;

// Automatic gearbox thresholds for Beginner (tuned so each upshift lands the
// engine near 10,700 rpm and downshifts never over-rev).
/// Automatic upshift speed, rpm (tuned).
pub const AUTO_UPSHIFT_RPM: f64 = 12_500.0;
/// Automatic downshift speed, rpm (tuned).
pub const AUTO_DOWNSHIFT_RPM: f64 = 7_000.0;
/// Highest engine speed allowed after an automatic downshift, rpm (tuned below the 15,000 rpm limit).
pub const AUTO_DOWNSHIFT_MAX_RPM: f64 = 11_500.0;

/// One candidate steering calibration.
#[derive(Debug, Clone, PartialEq)]
pub struct SteeringCal {
    /// Seconds to ramp from centre to full steering input at speed factor 1.
    pub rise_time: f64,
    /// Seconds to return to centre (steer-out), not speed scaled.
    pub return_time: f64,
    pub slow_speed_kmh: f64,
    pub slow_speed_factor: f64,
    pub fast_speed_kmh: f64,
    pub fast_speed_factor: f64,
    /// Advanced lock angle as a multiple of the grip-limited angle (>1 over-drives the front).
    pub advanced_lock_multiple: f64,
    /// Beginner seconds to ramp from centre to full steering input.
    pub beginner_rise_time: f64,
    /// Beginner lock angle as a fraction of the grip-limited angle (<1 keeps margin).
    pub beginner_lock_fraction: f64,
}

/// Returns the parameters of steering calibration X or Y.
pub fn steering_cal(calibration: SteeringCalibration) -> SteeringCal {
    match calibration {
        SteeringCalibration::X => SteeringCal {
            rise_time: STEER_RISE_TIME_S,
            return_time: STEER_RETURN_TIME_S,
            slow_speed_kmh: STEER_SPEED_SLOW_KMH,
            slow_speed_factor: STEER_SPEED_SLOW_FACTOR,
            fast_speed_kmh: STEER_SPEED_FAST_KMH,
            fast_speed_factor: STEER_SPEED_FAST_FACTOR,
            advanced_lock_multiple: ADVANCED_LOCK_MULTIPLE,
            beginner_rise_time: BEGINNER_STEER_RISE_TIME_S,
            beginner_lock_fraction: BEGINNER_LOCK_FRACTION,
        },
        SteeringCalibration::Y => SteeringCal {
            rise_time: CALM_STEER_RISE_TIME_S,
            return_time: CALM_STEER_RETURN_TIME_S,
            slow_speed_kmh: STEER_SPEED_SLOW_KMH,
            slow_speed_factor: CALM_STEER_SPEED_SLOW_FACTOR,
            fast_speed_kmh: STEER_SPEED_FAST_KMH,
            fast_speed_factor: CALM_STEER_SPEED_FAST_FACTOR,
            advanced_lock_multiple: CALM_ADVANCED_LOCK_MULTIPLE,
            beginner_rise_time: CALM_BEGINNER_STEER_RISE_TIME_S,
            beginner_lock_fraction: CALM_BEGINNER_LOCK_FRACTION,
        },
    }
}

/// Parameters of the keyboard input layer for one preset and calibration.
#[derive(Debug, Clone, PartialEq)]
pub struct InputParams {
    pub steering: SteeringCal,
    /// Steering lock as a multiple of the grip-limited angle (Beginner <1, Advanced >1).
    pub lock_grip_multiple: f64,
    /// Largest steering angle at the front wheels at low speed, radians.
    pub low_speed_lock_rad: f64,
    pub throttle_rise: f64,
    pub throttle_fall: f64,
    pub brake_rise: f64,
    pub brake_fall: f64,
    pub half_pedal_level: f64,
    pub auto_gearbox: bool,
    pub auto_up_rpm: f64,
    pub auto_down_rpm: f64,
    pub auto_down_max_rpm: f64,
    pub assists: Assists,
}

impl InputParams {
    /// Builds the input-layer parameters for a preset and steering calibration.
    pub fn for_preset(preset: Preset, calibration: SteeringCalibration) -> Self {
        let steering = steering_cal(calibration);
        let assists = preset.assists();
        match preset {
            Preset::Advanced => Self {
                lock_grip_multiple: steering.advanced_lock_multiple,
                steering,
                low_speed_lock_rad: LOW_SPEED_LOCK_RAD,
                throttle_rise: ADVANCED_THROTTLE_RISE_S,
                throttle_fall: ADVANCED_THROTTLE_FALL_S,
                brake_rise: ADVANCED_BRAKE_RISE_S,
                brake_fall: ADVANCED_BRAKE_FALL_S,
                half_pedal_level: HALF_PEDAL_LEVEL,
                auto_gearbox: assists.auto_gearbox,
                auto_up_rpm: AUTO_UPSHIFT_RPM,
                auto_down_rpm: AUTO_DOWNSHIFT_RPM,
                auto_down_max_rpm: AUTO_DOWNSHIFT_MAX_RPM,
                assists,
            },
            Preset::Beginner => Self {
                lock_grip_multiple: steering.beginner_lock_fraction,
                steering,
                low_speed_lock_rad: LOW_SPEED_LOCK_RAD,
                throttle_rise: BEGINNER_THROTTLE_RISE_S,
                throttle_fall: BEGINNER_THROTTLE_FALL_S,
                brake_rise: BEGINNER_BRAKE_RISE_S,
                brake_fall: BEGINNER_BRAKE_FALL_S,
                half_pedal_level: HALF_PEDAL_LEVEL,
                auto_gearbox: assists.auto_gearbox,
                auto_up_rpm: AUTO_UPSHIFT_RPM,
                auto_down_rpm: AUTO_DOWNSHIFT_RPM,
                auto_down_max_rpm: AUTO_DOWNSHIFT_MAX_RPM,
                assists,
            },
        }
    }

    /// Steer-in time for this preset, s.
    pub fn steer_rise_time(&self) -> f64 {
        if self.assists.steering_assist {
            self.steering.beginner_rise_time
        } else {
            self.steering.rise_time
        }
    }
}

/// Speed-sensitive ramp multiplier: 1.3x at 60 km/h easing smoothly to 0.8x at
/// 200 km/h for calibration X. Applied to the steer-in rate; steer-out keeps
/// the fixed return time.
pub fn steering_speed_factor(params: &InputParams, speed_kmh: f64) -> f64 {
    let s = &params.steering;
    if speed_kmh <= s.slow_speed_kmh {
        return s.slow_speed_factor;
    }
    if speed_kmh >= s.fast_speed_kmh {
        return s.fast_speed_factor;
    }
    let t = (speed_kmh - s.slow_speed_kmh) / (s.fast_speed_kmh - s.slow_speed_kmh);
    let eased = t * t * (3.0 - 2.0 * t);
    s.slow_speed_factor + (s.fast_speed_factor - s.slow_speed_factor) * eased
}

/// Steering lock curve: the largest front-wheel angle at the car's current
/// speed, in radians. The grip-limited angle is where the tyres sit at their
/// peak lateral acceleration; Advanced multiplies it above 1 so the driver can
/// over-drive the front, Beginner keeps a margin below 1.
pub fn steering_lock_angle(car: &Car, params: &InputParams) -> f64 {
    let p = &car.params;
    let mode = car.state.aero_mode;
    let speed = car.speed();
    let downforce = 0.5 * p.air_density * p.cla(mode) * speed * speed * car.downforce_scale();
    let total_load = p.mass * car::GRAVITY + downforce;
    let avg_load = total_load / 4.0;
    let mu = p.peak_mu(avg_load) * p.grip_scale * car.grip_scale * car.tyre_grip_scale();
    let a_lat = mu * total_load / p.mass;
    let v2 = (speed * speed).max(LOCK_SPEED_FLOOR_SQ);
    let grip_angle = (p.wheelbase * a_lat / v2).atan();
    params
        .low_speed_lock_rad
        .min(grip_angle * params.lock_grip_multiple)
}

/// Mutable keyboard-layer state exported in a prediction checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DriverInputCheckpoint {
    /// Ramped steering input in [-1, 1], positive left.
    pub steer: f64,
    /// Ramped throttle pedal in [0, 1].
    pub throttle: f64,
    /// Ramped brake pedal in [0, 1].
    pub brake: f64,
    /// Front-wheel steering angle produced this tick, radians.
    pub steer_angle: f64,
}

impl DriverInput {
    /// Exports every mutable field for an exact prediction checkpoint.
    pub(crate) fn export_checkpoint(&self) -> DriverInputCheckpoint {
        let DriverInput {
            steer,
            throttle,
            brake,
            steer_angle,
        } = self;
        DriverInputCheckpoint {
            steer: *steer,
            throttle: *throttle,
            brake: *brake,
            steer_angle: *steer_angle,
        }
    }

    /// Replaces every mutable field from a prediction checkpoint.
    pub(crate) fn apply_checkpoint(&mut self, checkpoint: &DriverInputCheckpoint) {
        *self = Self {
            steer: checkpoint.steer,
            throttle: checkpoint.throttle,
            brake: checkpoint.brake,
            steer_angle: checkpoint.steer_angle,
        };
    }
}

/// Stateful keyboard layer. One instance per car.
#[derive(Debug, Clone)]
pub struct DriverInput {
    /// Ramped steering input in [-1, 1], positive left.
    pub steer: f64,
    /// Ramped throttle pedal in [0, 1].
    pub throttle: f64,
    /// Ramped brake pedal in [0, 1].
    pub brake: f64,
    /// Front-wheel steering angle produced this tick, radians.
    pub steer_angle: f64,
}

impl Default for DriverInput {
    fn default() -> Self {
        Self::new()
    }
}

impl DriverInput {
    pub fn new() -> Self {
        Self {
            steer: 0.0,
            throttle: 0.0,
            brake: 0.0,
            steer_angle: 0.0,
        }
    }

    /// Turns one tick of canonical actions into physical car controls.
    pub fn update(
        &mut self,
        car: &Car,
        actions: ActionState,
        preset: Preset,
        calibration: SteeringCalibration,
        dt: f64,
    ) -> CarControls {
        let params = InputParams::for_preset(preset, calibration);

        // Steering: ramp toward +1 (left), -1 (right) or 0.
        let target = f64::from(actions.steer_left() as i8) - f64::from(actions.steer_right() as i8);
        let factor = steering_speed_factor(&params, car.speed_kmh());
        let moving_away =
            target != 0.0 && (self.steer == 0.0 || self.steer.signum() == target.signum());
        let step = if moving_away {
            factor * dt / params.steer_rise_time()
        } else {
            dt / params.steering.return_time
        };
        if self.steer < target {
            self.steer = (self.steer + step).min(target);
        } else if self.steer > target {
            self.steer = (self.steer - step).max(target);
        }
        let lock = steering_lock_angle(car, &params);
        self.steer_angle = self.steer * lock;

        // Pedals: full key beats half key; ramps differ for press and release.
        // In Beginner the automatic box's reverse gear turns held brake into
        // reverse drive, so S backs the car up once reverse is selected.
        let reverse_drive =
            params.auto_gearbox && car.state.gear < 0 && actions.brake() && !actions.throttle();
        let throttle_target = if reverse_drive || actions.throttle() {
            1.0
        } else if actions.half_throttle() {
            params.half_pedal_level
        } else {
            0.0
        };
        let throttle_rate = if throttle_target > self.throttle {
            1.0 / params.throttle_rise
        } else {
            1.0 / params.throttle_fall
        };
        if self.throttle < throttle_target {
            self.throttle = (self.throttle + throttle_rate * dt).min(throttle_target);
        } else if self.throttle > throttle_target {
            self.throttle = (self.throttle - throttle_rate * dt).max(throttle_target);
        }

        let brake_target = if reverse_drive {
            0.0
        } else if actions.brake() {
            1.0
        } else if actions.half_brake() {
            params.half_pedal_level
        } else {
            0.0
        };
        let brake_rate = if brake_target > self.brake {
            1.0 / params.brake_rise
        } else {
            1.0 / params.brake_fall
        };
        if self.brake < brake_target {
            self.brake = (self.brake + brake_rate * dt).min(brake_target);
        } else if self.brake > brake_target {
            self.brake = (self.brake - brake_rate * dt).max(brake_target);
        }

        // Gearbox: automatic in Beginner, paddle edges in Advanced. The
        // automatic box ignores manual shift actions, and throttle while in
        // reverse or neutral walks back up to first gear so the reduced
        // Beginner key set cannot get stuck in reverse.
        let (shift_up, shift_down) = if params.auto_gearbox {
            let gear = car.state.gear;
            let rpm = car.current_rpm();
            let idle = car.state.shift_timer <= 0.0;
            // Only W (throttle) leaves reverse or neutral: in Beginner S drives
            // reverse through the pedal targets above and must never upshift.
            let leave_low = idle && gear <= 0 && actions.throttle();
            let up = leave_low || (idle && (1..8).contains(&gear) && rpm > params.auto_up_rpm);
            let down = idle
                && (2..=8).contains(&gear)
                && rpm < params.auto_down_rpm
                && car.rpm_for(gear - 1, &car.state) < params.auto_down_max_rpm;
            (up, down)
        } else {
            (actions.shift_up(), actions.shift_down())
        };

        CarControls {
            throttle: self.throttle,
            brake: self.brake,
            steer_angle: self.steer_angle,
            boost: actions.boost(),
            shift_up,
            shift_down,
        }
    }
}
