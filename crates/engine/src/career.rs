//! Career: one five-round Grand Prix season stored in the Player profile.
//!
//! The calendar is fixed: Monza, Suzuka, Monaco, COTA, Buddh. Season setup
//! locks the team, scheme, Race distance, AI difficulty and dry starting
//! Compound for all five rounds. Each round draws its Weather preset once at
//! round start from the Career seed (Dry 60%, Light rain 20%, Heavy rain 20%)
//! and keeps it for Qualifying and the race. Finishing order after penalties
//! awards 25-18-15-12-10-8-6-4-2-1 to the top ten, with no fastest-lap point;
//! drivers' and teams' standings break points ties by countback (wins, then
//! second places, then thirds, and so on).
//!
//! Everything here is deterministic: weather draws and per-round session
//! seeds come from the Career seed through the seeded `RaceRng`, with no wall
//! clock, hash-map order, `f32` or thread spawning.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ai::{AiDifficulty, RACE_CAR_COUNT, RaceRng};
use crate::car::{Compound, WeatherPreset};
use crate::input::{Preset, SteeringCalibration};
use crate::log::TrackId;
use crate::race::{RaceConfig, RaceDistance, RaceSnapshot};
use crate::roster::{self, TEAM_COUNT, TEAM_DRIVER_COUNT};
use crate::sim::DEFAULT_SUBSTEPS;
use crate::teams::valid_team;

/// Schema version written to new Career saves and understood by this build.
pub const CAREER_SCHEMA_VERSION: u32 = 1;
/// Grand Prix rounds in one Career season.
pub const CAREER_ROUND_COUNT: usize = 5;
/// The fixed Career calendar: five Grand Prix rounds in this order.
pub const CAREER_CALENDAR: [TrackId; CAREER_ROUND_COUNT] = [
    TrackId::Monza,
    TrackId::Suzuka,
    TrackId::Monaco,
    TrackId::Cota,
    TrackId::Buddh,
];
/// Points awarded to the top ten finishers after penalties, P1 to P10. No
/// fastest-lap point is awarded.
pub const CAREER_POINTS: [u32; 10] = [25, 18, 15, 12, 10, 8, 6, 4, 2, 1];
/// Weather draw share of Dry (spec: Dry 60%).
pub const DRY_WEATHER_SHARE: f64 = 0.60;
/// Weather draw share of Light rain (spec: Light rain 20%).
pub const LIGHT_RAIN_WEATHER_SHARE: f64 = 0.20;
/// Weather draw share of Heavy rain (spec: Heavy rain 20%).
pub const HEAVY_RAIN_WEATHER_SHARE: f64 = 0.20;
/// Stride between per-round seeds and weather draws (SplitMix64 golden ratio
/// increment, the same constant `RaceRng` uses).
const ROUND_SEED_STRIDE: u64 = 0x9e37_79b9_7f4a_7c15;
/// Domain separator for the Career weather draw RNG ("CAREER" + 1).
const WEATHER_SEED_MIX: u64 = 0x4341_5245_4552_0001;

/// One seat on the 20-car grid: `team` (0..=9) and `seat` (0 is the first
/// driver; seat 0 of the player's team is the player, every other seat is the
/// roster's AI driver).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DriverId {
    pub team: u8,
    pub seat: u8,
}

impl DriverId {
    /// The driver's seat 0 of `team`.
    pub fn new(team: u8, seat: u8) -> Self {
        Self { team, seat }
    }

    /// True when this is the player's seat: seat 0 of `player_team`.
    pub fn is_player(self, player_team: u8) -> bool {
        self.team == roster::clamp_team(player_team) && self.seat == 0
    }

    /// Display name: the Player profile name in the player's seat, otherwise
    /// the fictional roster driver's name.
    pub fn name(self, player_team: u8, player_name: &str) -> String {
        if self.is_player(player_team) {
            player_name.to_string()
        } else {
            let team = roster::selected_team(self.team);
            let seat = usize::from(self.seat).min(TEAM_DRIVER_COUNT - 1);
            team.drivers[seat].to_string()
        }
    }

    /// Team name of this driver.
    pub fn team_name(self) -> &'static str {
        roster::selected_team(self.team).name
    }
}

/// One classified car of a completed round, in finishing order after
/// penalties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundEntry {
    /// Finishing position, 1 (winner) to 20.
    pub position: u8,
    pub driver: DriverId,
    /// Final race time including penalties, ms (`None` when the car was still
    /// running at the flag and classified by running order).
    pub final_time_ms: Option<u64>,
    /// Race-control time penalty added to the finish time, ms.
    pub penalty_ms: u64,
    /// Championship points awarded for `position`.
    pub points: u32,
}

/// A completed, locked round result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundResult {
    /// Zero-based round index in the Career calendar (0..5).
    pub round: u8,
    pub circuit: TrackId,
    pub weather: WeatherPreset,
    /// All 20 cars in finishing order after penalties (P1 first).
    pub classification: Vec<RoundEntry>,
}

/// One driver's line of the drivers' standings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverStanding {
    pub driver: DriverId,
    pub points: u32,
    /// Finishing counts per position: index 0 is wins, index 1 second places,
    /// index 2 thirds, and so on; used for countback ties.
    pub finishes: [u16; RACE_CAR_COUNT],
}

/// One team's line of the teams' standings: the sum of both cars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamStanding {
    pub team: u8,
    pub points: u32,
    /// Finishing counts of both team cars per position: index 0 is wins,
    /// index 1 second places, and so on; used for countback ties.
    pub finishes: [u16; RACE_CAR_COUNT],
}

/// Drivers' and teams' standings after the completed rounds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Standings {
    /// All 20 drivers in championship order.
    pub drivers: Vec<DriverStanding>,
    /// All 10 teams in championship order.
    pub teams: Vec<TeamStanding>,
}

/// The active Career stored in the Player profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Career {
    #[serde(default = "career_schema")]
    pub schema_version: u32,
    /// Career seed: weather draws and per-round session seeds derive from it.
    pub seed: u64,
    /// Player's team index (0..=9); locked for the season.
    pub team: u8,
    /// AI difficulty; locked for the season.
    pub difficulty: AiDifficulty,
    /// Race distance; locked for the season.
    pub distance: RaceDistance,
    /// Control scheme; locked for the season.
    pub preset: Preset,
    /// Dry starting Compound; locked for the season (wet rounds force
    /// intermediates or wets).
    pub compound: Compound,
    /// The fixed five-round calendar.
    pub calendar: [TrackId; CAREER_ROUND_COUNT],
    /// Completed rounds in order; every result is locked once recorded.
    #[serde(default)]
    pub rounds: Vec<RoundResult>,
    /// Weather drawn for the current round once round start revealed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_weather: Option<WeatherPreset>,
    /// Standings after the completed rounds, recomputed and checked on load.
    #[serde(default)]
    pub standings: Standings,
}

fn career_schema() -> u32 {
    CAREER_SCHEMA_VERSION
}

/// Why a Career operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CareerError {
    /// A new Career needs confirmation before overwriting the active one.
    ActiveCareerExists,
    /// All five rounds are complete; the season has ended.
    SeasonComplete,
    /// The race has not finished yet, so the round cannot be recorded.
    RoundNotFinished,
    /// The Weather preset does not match the round's seeded draw or the
    /// already revealed Weather preset.
    WeatherMismatch {
        expected: WeatherPreset,
        found: WeatherPreset,
    },
    /// The session's locked Career settings (team, difficulty or distance)
    /// differ from the active Career.
    SettingsMismatch,
    /// A Career invariant or classification failed validation.
    Invalid(String),
}

impl fmt::Display for CareerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CareerError::ActiveCareerExists => f.write_str(
                "an active Career already exists in the Player profile; confirm before starting a new Career",
            ),
            CareerError::SeasonComplete => f.write_str("the Career season is already complete"),
            CareerError::RoundNotFinished => {
                f.write_str("the race must finish before the round can be recorded")
            }
            CareerError::WeatherMismatch { expected, found } => write!(
                f,
                "the round weather is {} but this Career round uses {}",
                found.label(),
                expected.label()
            ),
            CareerError::SettingsMismatch => f.write_str(
                "the session settings differ from the Career's locked team, AI difficulty or Race distance",
            ),
            CareerError::Invalid(message) => write!(f, "invalid Career: {message}"),
        }
    }
}

impl std::error::Error for CareerError {}

/// Points awarded for finishing at `position` (1-based): 25-18-15-12-10-8-6-4-2-1
/// for the top ten, zero outside it.
pub fn points_for_position(position: u8) -> u32 {
    usize::from(position)
        .checked_sub(1)
        .and_then(|index| CAREER_POINTS.get(index).copied())
        .unwrap_or(0)
}

/// Weather preset drawn for round `round` (0..5) from `career_seed`: one
/// uniform draw maps [0, 0.60) to Dry, [0.60, 0.80) to Light rain and
/// [0.80, 1.0) to Heavy rain.
pub fn draw_round_weather(career_seed: u64, round: usize) -> WeatherPreset {
    let mut rng = RaceRng::new(
        career_seed ^ WEATHER_SEED_MIX ^ (round as u64).wrapping_mul(ROUND_SEED_STRIDE),
    );
    let roll = rng.unit();
    if roll < DRY_WEATHER_SHARE {
        WeatherPreset::Dry
    } else if roll < DRY_WEATHER_SHARE + LIGHT_RAIN_WEATHER_SHARE {
        WeatherPreset::LightRain
    } else {
        WeatherPreset::HeavyRain
    }
}

/// Session seed for round `round`: round 0 uses the Career seed itself and
/// each later round adds the golden-ratio stride.
pub fn round_seed(career_seed: u64, round: usize) -> u64 {
    career_seed.wrapping_add((round as u64).wrapping_mul(ROUND_SEED_STRIDE))
}

fn valid_driver(driver: DriverId) -> bool {
    usize::from(driver.team) < TEAM_COUNT && usize::from(driver.seat) < TEAM_DRIVER_COUNT
}

fn validate_round(seed: u64, index: usize, round: &RoundResult) -> Result<(), String> {
    if usize::from(round.round) != index {
        return Err(format!(
            "round {} is stored at position {}",
            round.round, index
        ));
    }
    if round.circuit != CAREER_CALENDAR[index] {
        return Err(format!(
            "round {} is on {} instead of {}",
            index + 1,
            round.circuit.display_name(),
            CAREER_CALENDAR[index].display_name()
        ));
    }
    if round.weather != draw_round_weather(seed, index) {
        return Err(format!(
            "round {} weather {} does not match the Career seed draw {}",
            index + 1,
            round.weather.label(),
            draw_round_weather(seed, index).label()
        ));
    }
    if round.classification.len() != RACE_CAR_COUNT {
        return Err(format!(
            "round {} classifies {} cars instead of {RACE_CAR_COUNT}",
            index + 1,
            round.classification.len()
        ));
    }
    let mut seen = [false; RACE_CAR_COUNT];
    for (rank, entry) in round.classification.iter().enumerate() {
        let position = (rank + 1) as u8;
        if entry.position != position {
            return Err(format!(
                "round {} row {rank} has position {} instead of {position}",
                index + 1,
                entry.position
            ));
        }
        if !valid_driver(entry.driver) {
            return Err(format!(
                "round {} row {rank} names driver team {} seat {} outside the roster",
                index + 1,
                entry.driver.team,
                entry.driver.seat
            ));
        }
        let slot =
            usize::from(entry.driver.team) * TEAM_DRIVER_COUNT + usize::from(entry.driver.seat);
        if seen[slot] {
            return Err(format!(
                "round {} classifies team {} seat {} twice",
                index + 1,
                entry.driver.team,
                entry.driver.seat
            ));
        }
        seen[slot] = true;
        if entry.points != points_for_position(position) {
            return Err(format!(
                "round {} position {position} carries {} points instead of {}",
                index + 1,
                entry.points,
                points_for_position(position)
            ));
        }
    }
    Ok(())
}

impl Career {
    /// A new Career season with the given locked settings and seed. The team
    /// index is clamped to the roster; a non-dry Compound falls back to Medium.
    pub fn new(
        seed: u64,
        team: u8,
        difficulty: AiDifficulty,
        distance: RaceDistance,
        preset: Preset,
        compound: Compound,
    ) -> Self {
        let mut career = Self {
            schema_version: CAREER_SCHEMA_VERSION,
            seed,
            team: roster::clamp_team(team),
            difficulty,
            distance,
            preset,
            compound: if compound.is_dry() {
                compound
            } else {
                Compound::Medium
            },
            calendar: CAREER_CALENDAR,
            rounds: Vec::new(),
            pending_weather: None,
            standings: Standings::default(),
        };
        career.standings = career.compute_standings();
        career
    }

    /// Zero-based index of the next round to run (5 when the season is done).
    pub fn current_round(&self) -> usize {
        self.rounds.len()
    }

    /// True once all five rounds are complete.
    pub fn is_complete(&self) -> bool {
        self.rounds.len() >= CAREER_ROUND_COUNT
    }

    /// Circuit of the next round, if the season is not complete.
    pub fn current_track(&self) -> Option<TrackId> {
        CAREER_CALENDAR.get(self.current_round()).copied()
    }

    /// Driver seat of the player on this Career's team.
    pub fn player_driver(&self) -> DriverId {
        DriverId::new(self.team, 0)
    }

    /// Driver in car index `car` (0 is the player, 1..=19 are the AI cars in
    /// roster order), or `None` outside the 20-car grid.
    pub fn driver_for_car(&self, car: u8) -> Option<DriverId> {
        if car == 0 {
            return Some(self.player_driver());
        }
        let mut index = 1u8;
        for team in 0..TEAM_COUNT as u8 {
            let first_seat = u8::from(team == self.team);
            for seat in first_seat..TEAM_DRIVER_COUNT as u8 {
                if index == car {
                    return Some(DriverId::new(team, seat));
                }
                index += 1;
            }
        }
        None
    }

    /// Reveals the current round's Weather preset from the Career seed once
    /// and keeps it for later calls; `None` when the season is complete.
    pub fn reveal_weather(&mut self) -> Option<WeatherPreset> {
        if self.is_complete() {
            return None;
        }
        let round = self.current_round();
        let weather = match self.pending_weather {
            Some(weather) => weather,
            None => {
                let weather = draw_round_weather(self.seed, round);
                self.pending_weather = Some(weather);
                weather
            }
        };
        Some(weather)
    }

    /// Weather already drawn for the current round, if revealed.
    pub fn current_weather(&self) -> Option<WeatherPreset> {
        self.pending_weather
    }

    /// Race configuration for the current round with `weather` and the locked
    /// Career settings.
    pub fn race_config(&self, weather: WeatherPreset) -> RaceConfig {
        RaceConfig {
            preset: self.preset,
            calibration: SteeringCalibration::X,
            substeps: DEFAULT_SUBSTEPS,
            seed: round_seed(self.seed, self.current_round()),
            weather,
            compound: self.compound,
            distance: self.distance,
            difficulty: self.difficulty,
            team: self.team,
            grid_slot: RACE_CAR_COUNT as u8,
        }
    }

    /// Reveals the current round's weather if needed and returns its race
    /// configuration; `None` when the season is complete.
    pub fn round_config(&mut self) -> Option<RaceConfig> {
        let weather = self.reveal_weather()?;
        Some(self.race_config(weather))
    }

    /// Checks the Weather preset against the round's seeded draw or already
    /// revealed pending weather.
    fn check_weather(&self, weather: WeatherPreset) -> Result<(), CareerError> {
        let round = self.current_round();
        let expected = self
            .pending_weather
            .unwrap_or_else(|| draw_round_weather(self.seed, round));
        if weather != expected {
            return Err(CareerError::WeatherMismatch {
                expected,
                found: weather,
            });
        }
        Ok(())
    }

    fn finish_round(
        &mut self,
        weather: WeatherPreset,
        classification: Vec<RoundEntry>,
    ) -> Result<&RoundResult, CareerError> {
        if self.is_complete() {
            return Err(CareerError::SeasonComplete);
        }
        let round = self.current_round();
        let result = RoundResult {
            round: round as u8,
            circuit: CAREER_CALENDAR[round],
            weather,
            classification,
        };
        validate_round(self.seed, round, &result).map_err(CareerError::Invalid)?;
        self.rounds.push(result);
        self.pending_weather = None;
        self.standings = self.compute_standings();
        self.rounds.last().ok_or(CareerError::SeasonComplete)
    }

    /// Records and locks a finished race as the current round: classification
    /// comes from `snapshot.order` (already ordered by final time including
    /// penalties), awards points to the top ten and updates the standings.
    /// The snapshot must use the Career's locked settings and the round's
    /// weather. Records nothing on error.
    pub fn record_round(&mut self, snapshot: &RaceSnapshot) -> Result<&RoundResult, CareerError> {
        if self.is_complete() {
            return Err(CareerError::SeasonComplete);
        }
        if !snapshot.phase.is_finished() {
            return Err(CareerError::RoundNotFinished);
        }
        if snapshot.difficulty != self.difficulty
            || snapshot.distance != self.distance
            || snapshot.cars[0].team != self.team
        {
            return Err(CareerError::SettingsMismatch);
        }
        self.check_weather(snapshot.weather)?;
        let mut entries = Vec::with_capacity(RACE_CAR_COUNT);
        for (rank, &car_index) in snapshot.order.iter().enumerate() {
            let car = snapshot.cars.get(usize::from(car_index)).ok_or_else(|| {
                CareerError::Invalid(format!(
                    "race classification names car {car_index}, which does not exist"
                ))
            })?;
            let driver = self.driver_for_car(car_index).ok_or_else(|| {
                CareerError::Invalid(format!(
                    "race classification names car {car_index}, which is not on the 20-car grid"
                ))
            })?;
            let position = (rank + 1) as u8;
            entries.push(RoundEntry {
                position,
                driver,
                final_time_ms: car.final_time_ms,
                penalty_ms: car.penalty_ms,
                points: points_for_position(position),
            });
        }
        self.finish_round(snapshot.weather, entries)
    }

    /// Records and locks a round from a full 20-driver finishing order (P1
    /// first) after penalties, with no stored times. Used for headless season
    /// tests and result entry; the Weather preset must match the round's
    /// seeded draw or revealed pending weather. Records nothing on error.
    pub fn record_classification(
        &mut self,
        weather: WeatherPreset,
        order: &[DriverId],
    ) -> Result<&RoundResult, CareerError> {
        if self.is_complete() {
            return Err(CareerError::SeasonComplete);
        }
        self.check_weather(weather)?;
        if order.len() != RACE_CAR_COUNT {
            return Err(CareerError::Invalid(format!(
                "a round classification lists {} drivers instead of {RACE_CAR_COUNT}",
                order.len()
            )));
        }
        let entries = order
            .iter()
            .enumerate()
            .map(|(rank, &driver)| {
                let position = (rank + 1) as u8;
                RoundEntry {
                    position,
                    driver,
                    final_time_ms: None,
                    penalty_ms: 0,
                    points: points_for_position(position),
                }
            })
            .collect();
        self.finish_round(weather, entries)
    }

    /// The locked result of completed round `round`, if recorded.
    pub fn round_result(&self, round: usize) -> Option<&RoundResult> {
        self.rounds.get(round)
    }

    /// Drivers' standings in championship order.
    pub fn driver_standings(&self) -> &[DriverStanding] {
        &self.standings.drivers
    }

    /// Teams' standings in championship order.
    pub fn team_standings(&self) -> &[TeamStanding] {
        &self.standings.teams
    }

    /// Champion driver of a completed season (the leader of the drivers'
    /// standings).
    pub fn champion(&self) -> Option<DriverId> {
        if self.is_complete() {
            self.standings.drivers.first().map(|line| line.driver)
        } else {
            None
        }
    }

    /// Champion team of a completed season (the leader of the teams'
    /// standings).
    pub fn team_champion(&self) -> Option<u8> {
        if self.is_complete() {
            self.standings.teams.first().map(|line| line.team)
        } else {
            None
        }
    }

    /// Recomputes the drivers' and teams' standings from the completed rounds:
    /// points plus finishing counts per position; ties break by countback
    /// (wins, then second places, then thirds, and so on) and then by seat
    /// order on the roster (or team index for teams).
    pub fn compute_standings(&self) -> Standings {
        let mut drivers: Vec<DriverStanding> = Vec::with_capacity(RACE_CAR_COUNT);
        for team in 0..TEAM_COUNT as u8 {
            for seat in 0..TEAM_DRIVER_COUNT as u8 {
                drivers.push(DriverStanding {
                    driver: DriverId::new(team, seat),
                    points: 0,
                    finishes: [0; RACE_CAR_COUNT],
                });
            }
        }
        let mut teams: Vec<TeamStanding> = (0..TEAM_COUNT as u8)
            .map(|team| TeamStanding {
                team,
                points: 0,
                finishes: [0; RACE_CAR_COUNT],
            })
            .collect();
        for round in &self.rounds {
            for entry in &round.classification {
                if !valid_driver(entry.driver) {
                    continue;
                }
                let place = usize::from(entry.position).saturating_sub(1);
                let driver_index = usize::from(entry.driver.team) * TEAM_DRIVER_COUNT
                    + usize::from(entry.driver.seat);
                if let Some(line) = drivers.get_mut(driver_index) {
                    line.points = line.points.saturating_add(entry.points);
                    if let Some(count) = line.finishes.get_mut(place) {
                        *count = count.saturating_add(1);
                    }
                }
                if let Some(line) = teams.get_mut(usize::from(entry.driver.team)) {
                    line.points = line.points.saturating_add(entry.points);
                    if let Some(count) = line.finishes.get_mut(place) {
                        *count = count.saturating_add(1);
                    }
                }
            }
        }
        drivers.sort_by(compare_driver_standing);
        teams.sort_by(compare_team_standing);
        Standings { drivers, teams }
    }

    /// Checks the Career save after loading or before saving: schema version,
    /// locked settings, fixed calendar, every locked round result, the pending
    /// weather draw and the standings recomputed from the results.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version > CAREER_SCHEMA_VERSION {
            return Err(format!(
                "career schema version {} is newer than the supported version {CAREER_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if self.schema_version < 1 {
            return Err(format!(
                "unsupported career schema version {}",
                self.schema_version
            ));
        }
        if !valid_team(self.team) {
            return Err(format!(
                "career team {} is not one of the {TEAM_COUNT} fictional teams",
                self.team
            ));
        }
        if !self.compound.is_dry() {
            return Err(format!(
                "career starting Compound {} is not a dry Compound",
                self.compound.label()
            ));
        }
        if self.calendar != CAREER_CALENDAR {
            return Err("career calendar is not Monza, Suzuka, Monaco, COTA, Buddh".to_string());
        }
        if self.rounds.len() > CAREER_ROUND_COUNT {
            return Err(format!(
                "career has {} completed rounds instead of at most {CAREER_ROUND_COUNT}",
                self.rounds.len()
            ));
        }
        for (index, round) in self.rounds.iter().enumerate() {
            validate_round(self.seed, index, round)?;
        }
        if let Some(weather) = self.pending_weather {
            let round = self.rounds.len();
            if round >= CAREER_ROUND_COUNT {
                return Err("a complete career still has a pending round weather".to_string());
            }
            let drawn = draw_round_weather(self.seed, round);
            if weather != drawn {
                return Err(format!(
                    "pending round weather {} does not match the Career seed draw {}",
                    weather.label(),
                    drawn.label()
                ));
            }
        }
        let expected = self.compute_standings();
        if self.standings != expected {
            return Err("career standings do not match the completed round results".to_string());
        }
        Ok(())
    }
}

fn compare_driver_standing(a: &DriverStanding, b: &DriverStanding) -> Ordering {
    b.points
        .cmp(&a.points)
        .then_with(|| b.finishes.cmp(&a.finishes))
        .then_with(|| a.driver.cmp(&b.driver))
}

fn compare_team_standing(a: &TeamStanding, b: &TeamStanding) -> Ordering {
    b.points
        .cmp(&a.points)
        .then_with(|| b.finishes.cmp(&a.finishes))
        .then_with(|| a.team.cmp(&b.team))
}
