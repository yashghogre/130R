//! Fictional teams for 130R. Names and liveries are invented; real team
//! names, marks and colour schemes are never used.

/// Number of fictional teams in the game (the ten teams of v1).
pub const TEAM_COUNT: usize = 10;

/// Fictional team names, in palette order (`TEAM_PALETTES` in the renderer).
pub const TEAM_NAMES: [&str; TEAM_COUNT] = [
    "Aurelia Motorsport",
    "Borealis Racing",
    "Cinder Works",
    "Drakon GP",
    "Equinox Racing",
    "Fjord Dynamics",
    "Granite Racing",
    "Helios Works",
    "Ion Racing",
    "Juniper GP",
];

/// True when `index` names one of the ten teams.
pub fn valid_team(index: u8) -> bool {
    usize::from(index) < TEAM_COUNT
}

/// Name shown in setup screens for a team index, clamped to a real team.
pub fn team_name(index: u8) -> &'static str {
    TEAM_NAMES[usize::from(index).min(TEAM_COUNT - 1)]
}

/// Cycles a team index by `delta` (+1 right, -1 left), wrapping.
pub fn cycle_team(index: u8, delta: i8) -> u8 {
    ((i16::from(index) + i16::from(delta)).rem_euclid(TEAM_COUNT as i16)) as u8
}
