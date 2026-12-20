//! Fictional team and driver roster: ten teams with two named drivers each.
//!
//! Names, team entries and livery palette indices are invented for 130R. No
//! real team, driver, sponsor or F1/FIA mark appears. Every car is a Spec car:
//! teams differ only in name, driver names and colours.

/// Number of fictional teams on the grid.
pub const TEAM_COUNT: usize = 10;
/// Named drivers per team: seat 0 is taken by the player when the team is
/// chosen, seat 1 is that team's AI teammate.
pub const TEAM_DRIVER_COUNT: usize = 2;
/// Total named drivers in the roster.
pub const ROSTER_DRIVER_COUNT: usize = TEAM_COUNT * TEAM_DRIVER_COUNT;
/// AI cars on a full grid: the player's teammate plus both cars of the nine
/// other teams (seat 0 of the player's team is the player's own car).
pub const AI_FIELD_COUNT: usize = ROSTER_DRIVER_COUNT - 1;

/// One fictional team: name, drivers and livery palette index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Team {
    /// Team name shown in setup, timing and results.
    pub name: &'static str,
    /// Driver names: seat 0 is the player's seat when this team is chosen,
    /// seat 1 is the AI teammate.
    pub drivers: [&'static str; TEAM_DRIVER_COUNT],
    /// Livery palette index (matches `TEAM_PALETTES` in the renderer).
    pub palette: u8,
}

/// The ten fictional teams with distinct liveries.
pub const TEAMS: [Team; TEAM_COUNT] = [
    Team {
        name: "Asterion Motorsport",
        drivers: ["A. Lindqvist", "M. Quintero"],
        palette: 0,
    },
    Team {
        name: "Boreal Racing",
        drivers: ["D. Kowalski", "K. Vale"],
        palette: 1,
    },
    Team {
        name: "Cinder Motorsport",
        drivers: ["E. Ferreira", "R. Mendez"],
        palette: 2,
    },
    Team {
        name: "Verdant Competition",
        drivers: ["J. Halvorsen", "T. Okafor"],
        palette: 3,
    },
    Team {
        name: "Helios Racing",
        drivers: ["P. Naidoo", "C. Ibarra"],
        palette: 4,
    },
    Team {
        name: "Violet Aero Works",
        drivers: ["B. Sorensen", "L. Brandt"],
        palette: 5,
    },
    Team {
        name: "Tidewater Racing",
        drivers: ["H. Tanabe", "N. Castell"],
        palette: 6,
    },
    Team {
        name: "Alba Racing",
        drivers: ["O. Adeyemi", "F. Kovac"],
        palette: 7,
    },
    Team {
        name: "Meridian Motori",
        drivers: ["S. Varga", "R. Delacroix"],
        palette: 8,
    },
    Team {
        name: "Onyx Competition",
        drivers: ["Y. Takeda", "T. Almeida"],
        palette: 9,
    },
];

/// One AI driver on a race grid: driver name and team index (also the livery
/// palette index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDriver {
    pub name: &'static str,
    pub team: u8,
}

impl FieldDriver {
    /// The team this driver races for.
    pub fn team_entry(&self) -> &'static Team {
        &TEAMS[usize::from(self.team) % TEAM_COUNT]
    }
}

/// Clamps a chosen team index to the roster.
pub fn clamp_team(index: u8) -> u8 {
    index.min((TEAM_COUNT - 1) as u8)
}

/// The team of a chosen team index, clamped to the roster.
pub fn selected_team(index: u8) -> &'static Team {
    &TEAMS[usize::from(clamp_team(index))]
}

/// The 19 AI drivers on a full grid when the player takes seat 0 of
/// `player_team`: the teammate (seat 1) and both drivers of every other team,
/// in roster order. Deterministic, no seeded draw.
pub fn ai_field(player_team: u8) -> [FieldDriver; AI_FIELD_COUNT] {
    let chosen = clamp_team(player_team);
    let mut field = [FieldDriver { name: "", team: 0 }; AI_FIELD_COUNT];
    let mut next = 0;
    for (index, team) in TEAMS.iter().enumerate() {
        let team_index = index as u8;
        let first_seat = usize::from(team_index == chosen);
        for &name in &team.drivers[first_seat..] {
            field[next] = FieldDriver {
                name,
                team: team.palette,
            };
            next += 1;
        }
    }
    field
}
