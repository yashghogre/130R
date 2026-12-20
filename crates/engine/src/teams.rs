//! Fictional team selection helpers for Time Trial and the Player profile,
//! backed by the canonical ten-team roster in [`crate::roster`].

pub use crate::roster::TEAM_COUNT;

/// Fictional team names in palette order, from the canonical roster.
pub const TEAM_NAMES: [&str; TEAM_COUNT] = {
    let mut names = [""; TEAM_COUNT];
    let mut index = 0;
    while index < TEAM_COUNT {
        names[index] = crate::roster::TEAMS[index].name;
        index += 1;
    }
    names
};

/// True when `index` names one of the ten teams.
pub fn valid_team(index: u8) -> bool {
    usize::from(index) < TEAM_COUNT
}

/// Name shown in setup screens for a team index, clamped to a real team.
pub fn team_name(index: u8) -> &'static str {
    crate::roster::selected_team(index).name
}

/// Cycles a team index by `delta` (+1 right, -1 left), wrapping.
pub fn cycle_team(index: u8, delta: i8) -> u8 {
    ((i16::from(index) + i16::from(delta)).rem_euclid(TEAM_COUNT as i16)) as u8
}
