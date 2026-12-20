//! Canonical driving actions and the key bindings that reach them.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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
    ResetToTrack,
    HudDetail,
    Radio,
    Pause,
    CameraCycle,
}

impl Action {
    /// Every canonical action, in the order Settings lists them.
    pub const ALL: [Action; 24] = [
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
        Action::ResetToTrack,
        Action::HudDetail,
        Action::Radio,
        Action::Pause,
        Action::CameraCycle,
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
            Action::ResetToTrack => "Reset to track",
            Action::HudDetail => "HUD detail",
            Action::Radio => "Radio",
            Action::Pause => "Pause",
            Action::CameraCycle => "Camera cycle",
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
            ResetToTrack => Some(Key::Char('R')),
            HudDetail => Some(Key::Char('H')),
            Radio => Some(Key::Char('T')),
            Pause => Some(Key::Esc),
            CameraCycle => Some(Key::Char('C')),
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
}
