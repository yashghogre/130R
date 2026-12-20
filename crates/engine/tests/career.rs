//! Seam 1: Career through the public library API: fixed calendar, seeded
//! weather draws, locked settings, points after penalties, countback ties,
//! standings, locked results, profile schema 3 and overwrite confirmation.
#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use engine::ai::RACE_CAR_COUNT;
use engine::car::{Compound, WeatherPreset};
use engine::career::{
    CAREER_CALENDAR, CAREER_POINTS, CAREER_ROUND_COUNT, CAREER_SCHEMA_VERSION, Career, CareerError,
    DRY_WEATHER_SHARE, DriverId, DriverStanding, HEAVY_RAIN_WEATHER_SHARE,
    LIGHT_RAIN_WEATHER_SHARE, draw_round_weather, points_for_position, round_seed,
};
use engine::input::{ActionState, Preset};
use engine::log::TrackId;
use engine::profile::{PROFILE_SCHEMA_VERSION, Profile, ProfileError, profile_path};
use engine::race::{
    AiDifficulty, RaceDistance, RacePhase, RaceSession, TRACK_LIMITS_PENALTY_MS,
    TRACK_LIMITS_PENALTY_STRIKE,
};
use engine::roster::{TEAM_COUNT, TEAM_DRIVER_COUNT};
use engine::track::{TrackGeometry, TrackPack};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("engine-{}-{label}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp config dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn monza() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let pack = TrackPack::load(&path).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn all_drivers() -> Vec<DriverId> {
    let mut drivers = Vec::with_capacity(RACE_CAR_COUNT);
    for team in 0..TEAM_COUNT as u8 {
        for seat in 0..TEAM_DRIVER_COUNT as u8 {
            drivers.push(DriverId::new(team, seat));
        }
    }
    drivers
}

/// A full 20-driver finishing order with `placements` (driver, 1-based
/// position) fixed and the remaining drivers filling the remaining positions
/// in roster order.
fn order_with(placements: &[(DriverId, usize)]) -> Vec<DriverId> {
    let mut order: Vec<Option<DriverId>> = vec![None; RACE_CAR_COUNT];
    for &(driver, position) in placements {
        assert!(
            (1..=RACE_CAR_COUNT).contains(&position),
            "position {position} is on the 20-car grid"
        );
        assert!(
            order[position - 1].is_none(),
            "only one driver finishes at position {position}"
        );
        order[position - 1] = Some(driver);
    }
    let mut placed: Vec<DriverId> = placements.iter().map(|&(driver, _)| driver).collect();
    placed.sort();
    placed.dedup();
    assert_eq!(
        placed.len(),
        placements.len(),
        "a finishing order names each driver once"
    );
    let mut remaining = all_drivers()
        .into_iter()
        .filter(|driver| !placed.contains(driver));
    order
        .into_iter()
        .map(|slot| {
            slot.or_else(|| remaining.next())
                .expect("20 positions were filled")
        })
        .collect()
}

fn record_round_with(career: &mut Career, placements: &[(DriverId, usize)]) {
    let weather = career.reveal_weather().expect("a round remains");
    let order = order_with(placements);
    career
        .record_classification(weather, &order)
        .expect("valid classification records the round");
}

fn driver_standing(career: &Career, driver: DriverId) -> &DriverStanding {
    career
        .driver_standings()
        .iter()
        .find(|line| line.driver == driver)
        .expect("the roster driver is in the standings")
}

fn beyond_edge(track: &TrackGeometry, s_m: f64, side: f64, beyond_m: f64) -> f64 {
    let (left, right) = track.width_at(s_m);
    if side >= 0.0 {
        left + beyond_m
    } else {
        -(right + beyond_m)
    }
}

// ---------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------

#[test]
fn career_calendar_runs_five_grand_prix_rounds_in_fixed_order() {
    assert_eq!(CAREER_ROUND_COUNT, 5);
    assert_eq!(
        CAREER_CALENDAR,
        [
            TrackId::Monza,
            TrackId::Suzuka,
            TrackId::Monaco,
            TrackId::Cota,
            TrackId::Buddh
        ]
    );
    assert_eq!(
        CAREER_CALENDAR.map(TrackId::display_name),
        ["Monza", "Suzuka", "Monaco", "COTA", "Buddh"]
    );

    let mut career = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    assert_eq!(career.calendar, CAREER_CALENDAR);
    assert_eq!(career.current_round(), 0);
    assert!(!career.is_complete());
    assert_eq!(career.champion(), None);
    for (round, &circuit) in CAREER_CALENDAR.iter().enumerate() {
        assert_eq!(career.current_round(), round);
        assert_eq!(career.current_track(), Some(circuit));
        let weather = career.reveal_weather().expect("round weather");
        career
            .record_classification(weather, &all_drivers())
            .expect("valid round records");
        let result = career.round_result(round).expect("locked result");
        assert_eq!(usize::from(result.round), round);
        assert_eq!(result.circuit, circuit);
        assert_eq!(result.classification.len(), RACE_CAR_COUNT);
    }
    assert!(career.is_complete());
    assert_eq!(career.current_round(), CAREER_ROUND_COUNT);
    assert_eq!(career.current_track(), None);
    assert_eq!(career.reveal_weather(), None);
    assert_eq!(career.round_config(), None);
    assert!(career.validate().is_ok());
}

// ---------------------------------------------------------------------------
// Locked settings
// ---------------------------------------------------------------------------

#[test]
fn career_locks_team_scheme_distance_difficulty_and_dry_compound_for_the_season() {
    let mut career = Career::new(
        42,
        3,
        AiDifficulty::Expert,
        RaceDistance::Standard,
        Preset::Advanced,
        Compound::Soft,
    );
    assert_eq!(career.team, 3);
    assert_eq!(career.difficulty, AiDifficulty::Expert);
    assert_eq!(career.distance, RaceDistance::Standard);
    assert_eq!(career.preset, Preset::Advanced);
    assert_eq!(career.compound, Compound::Soft);

    let mut seeds = Vec::new();
    for round in 0..CAREER_ROUND_COUNT {
        let config = career.round_config().expect("a round remains");
        assert_eq!(config.team, 3, "team is locked for round {round}");
        assert_eq!(config.preset, Preset::Advanced, "scheme is locked");
        assert_eq!(
            config.distance,
            RaceDistance::Standard,
            "distance is locked"
        );
        assert_eq!(
            config.difficulty,
            AiDifficulty::Expert,
            "difficulty is locked"
        );
        assert_eq!(config.compound, Compound::Soft, "dry Compound is locked");
        assert_eq!(config.seed, round_seed(42, round));
        assert!(!seeds.contains(&config.seed), "each round has its own seed");
        seeds.push(config.seed);
        assert_eq!(config.weather, draw_round_weather(42, round));
        // Qualifying sets the grid; the Career config never picks a grid slot.
        assert_eq!(config.grid_slot, RACE_CAR_COUNT as u8);
        career
            .record_classification(config.weather, &all_drivers())
            .unwrap();
    }

    // The team index clamps to the roster and a wet Compound falls back to a
    // dry one when a Career is built.
    let clamped = Career::new(
        1,
        99,
        AiDifficulty::Rookie,
        RaceDistance::Full,
        Preset::Beginner,
        Compound::Wet,
    );
    assert_eq!(clamped.team, TEAM_COUNT as u8 - 1);
    assert_eq!(clamped.compound, Compound::Medium);
    assert!(clamped.validate().is_ok());

    // Validation refuses a forged Career that changed a locked field.
    let mut wet_compound = career.clone();
    wet_compound.compound = Compound::Wet;
    assert!(
        wet_compound
            .validate()
            .unwrap_err()
            .contains("starting Compound")
    );
    let mut bad_team = career.clone();
    bad_team.team = TEAM_COUNT as u8;
    assert!(bad_team.validate().unwrap_err().contains("team"));
    let mut bad_calendar = career.clone();
    bad_calendar.calendar.swap(0, 1);
    assert!(bad_calendar.validate().unwrap_err().contains("calendar"));
}

// ---------------------------------------------------------------------------
// Weather draw
// ---------------------------------------------------------------------------

#[test]
fn weather_draw_is_seeded_60_20_20_and_kept_for_the_round() {
    assert_eq!(DRY_WEATHER_SHARE, 0.60);
    assert_eq!(LIGHT_RAIN_WEATHER_SHARE, 0.20);
    assert_eq!(HEAVY_RAIN_WEATHER_SHARE, 0.20);
    assert!(
        (DRY_WEATHER_SHARE + LIGHT_RAIN_WEATHER_SHARE + HEAVY_RAIN_WEATHER_SHARE - 1.0).abs()
            < 1e-12
    );

    // One draw per Career seed: the shares match 60/20/20 over 100,000 seeds.
    let samples = 100_000u64;
    let mut counts = [0u32; 3];
    for seed in 0..samples {
        let weather = draw_round_weather(seed, 0);
        let index = WeatherPreset::ALL
            .iter()
            .position(|preset| *preset == weather)
            .unwrap();
        counts[index] += 1;
        assert_eq!(
            draw_round_weather(seed, 0),
            weather,
            "draw is deterministic"
        );
    }
    let shares = counts.map(|count| f64::from(count) / samples as f64);
    assert!(
        (shares[0] - DRY_WEATHER_SHARE).abs() < 0.01,
        "Dry share {} is within 1% of 0.60",
        shares[0]
    );
    assert!(
        (shares[1] - LIGHT_RAIN_WEATHER_SHARE).abs() < 0.01,
        "Light rain share {} is within 1% of 0.20",
        shares[1]
    );
    assert!(
        (shares[2] - HEAVY_RAIN_WEATHER_SHARE).abs() < 0.01,
        "Heavy rain share {} is within 1% of 0.20",
        shares[2]
    );
    assert_eq!(counts.iter().sum::<u32>(), samples as u32);
    assert_eq!(
        counts,
        [59_879, 20_147, 19_974],
        "measured draws over Career seeds 0..100,000"
    );

    // The seeded sequence for Career seed 130, rounds 1..5.
    let sequence: Vec<WeatherPreset> = (0..CAREER_ROUND_COUNT)
        .map(|round| draw_round_weather(130, round))
        .collect();
    assert_eq!(
        sequence,
        vec![
            WeatherPreset::LightRain,
            WeatherPreset::Dry,
            WeatherPreset::Dry,
            WeatherPreset::LightRain,
            WeatherPreset::Dry
        ]
    );
    let seed_1: Vec<WeatherPreset> = (0..CAREER_ROUND_COUNT)
        .map(|round| draw_round_weather(1, round))
        .collect();
    assert_eq!(
        seed_1,
        vec![
            WeatherPreset::Dry,
            WeatherPreset::Dry,
            WeatherPreset::HeavyRain,
            WeatherPreset::Dry,
            WeatherPreset::Dry
        ]
    );
    let seed_9: Vec<WeatherPreset> = (0..CAREER_ROUND_COUNT)
        .map(|round| draw_round_weather(9, round))
        .collect();
    assert_eq!(
        seed_9,
        vec![
            WeatherPreset::HeavyRain,
            WeatherPreset::Dry,
            WeatherPreset::Dry,
            WeatherPreset::HeavyRain,
            WeatherPreset::LightRain
        ]
    );

    // Round start draws once and keeps the weather; a wrong weather is
    // refused and records nothing.
    let mut career = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let drawn = career.reveal_weather().unwrap();
    assert_eq!(drawn, WeatherPreset::LightRain);
    assert_eq!(
        career.reveal_weather(),
        Some(drawn),
        "second reveal keeps it"
    );
    assert_eq!(career.current_weather(), Some(drawn));
    assert_eq!(career.round_config().unwrap().weather, drawn);
    let wrong = WeatherPreset::Dry;
    let err = career
        .record_classification(wrong, &all_drivers())
        .unwrap_err();
    assert_eq!(
        err,
        CareerError::WeatherMismatch {
            expected: drawn,
            found: wrong
        }
    );
    assert_eq!(career.current_round(), 0, "nothing was recorded");
    assert_eq!(career.pending_weather, Some(drawn));

    // Once the round completes the pending weather clears and the next round
    // draws its own weather from the Career seed.
    career.record_classification(drawn, &all_drivers()).unwrap();
    assert_eq!(career.pending_weather, None);
    let next = career.reveal_weather().unwrap();
    assert_eq!(next, WeatherPreset::Dry);
    assert_eq!(next, draw_round_weather(130, 1));
}

// ---------------------------------------------------------------------------
// Points after penalties (real finished race snapshot)
// ---------------------------------------------------------------------------

#[test]
fn career_points_go_to_the_top_ten_after_penalties_with_no_fastest_lap_point() {
    assert_eq!(CAREER_POINTS, [25, 18, 15, 12, 10, 8, 6, 4, 2, 1]);
    assert_eq!(
        (1..=20).map(points_for_position).collect::<Vec<_>>(),
        vec![
            25, 18, 15, 12, 10, 8, 6, 4, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ]
    );
    assert_eq!(points_for_position(0), 0);
    assert_eq!(points_for_position(21), 0);

    // Run a real final-lap race (Short, Dry, Pro, Beginner from last) and give
    // T. Okafor three track-limit strikes after it finishes, so its +5 s
    // penalty drops it behind the player in the classification.
    let track = monza();
    let mut career = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let config = career.round_config().expect("round configuration");
    assert_eq!(config.weather, WeatherPreset::LightRain);
    let mut race = RaceSession::new(track.clone(), config);
    race.start_on_final_lap();
    let mut penalised = false;
    for _ in 0..40_000 {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Finished {
            break;
        }
        if !penalised && snap.cars[7].finished && !snap.cars[0].finished {
            let station = 300.0;
            let off_d = beyond_edge(&track, station, 1.0, 2.0);
            // Strikes 1 and 2 add nothing, then strikes 3, 4 and 5 each add
            // +5 s: +15 s drops T. Okafor behind the player in the wet race.
            for _ in 0..TRACK_LIMITS_PENALTY_STRIKE + 2 {
                race.place_ai_car(7, station, off_d, 0.0, 5.0, 2);
                race.tick(ActionState::default());
                race.place_ai_car(7, station, 0.0, 0.0, 5.0, 2);
                race.tick(ActionState::default());
            }
            penalised = true;
            continue;
        }
        race.tick(ActionState::default().with(ActionState::THROTTLE, true));
    }
    assert!(penalised, "T. Okafor finished before the player");
    let end = race.snapshot();
    assert_eq!(end.phase, RacePhase::Finished);
    assert_eq!(end.cars[7].penalty_ms, TRACK_LIMITS_PENALTY_MS * 3);

    // Wrong locked settings or weather are refused without recording anything.
    let mut wrong_distance = career.clone();
    wrong_distance.distance = RaceDistance::Full;
    assert_eq!(
        wrong_distance.record_round(&end).unwrap_err(),
        CareerError::SettingsMismatch
    );
    let mut wrong_team = career.clone();
    wrong_team.team = 1;
    assert_eq!(
        wrong_team.record_round(&end).unwrap_err(),
        CareerError::SettingsMismatch
    );
    let mut wrong_weather = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    wrong_weather.reveal_weather();
    assert_eq!(
        wrong_weather.record_round(&end).unwrap_err(),
        CareerError::WeatherMismatch {
            expected: WeatherPreset::Dry,
            found: WeatherPreset::LightRain
        }
    );
    assert_eq!(wrong_weather.rounds.len(), 0);

    // Recording the finished race locks it with points after penalties.
    let result = career.record_round(&end).unwrap().clone();
    assert_eq!(result.round, 0);
    assert_eq!(result.circuit, TrackId::Monza);
    assert_eq!(result.weather, WeatherPreset::LightRain);
    assert_eq!(result.classification.len(), RACE_CAR_COUNT);
    let player = career.player_driver();
    let okafor_driver = career.driver_for_car(7).unwrap();
    assert_eq!(okafor_driver.name(0, "Yash"), "T. Okafor");
    assert_eq!(player.name(0, "Yash"), "Yash");
    assert_eq!(player.name(0, "Other"), "Other");
    for (rank, entry) in result.classification.iter().enumerate() {
        let position = (rank + 1) as u8;
        assert_eq!(entry.position, position);
        assert_eq!(entry.points, points_for_position(position));
        let car = &end.cars[usize::from(end.order[rank])];
        assert_eq!(entry.penalty_ms, car.penalty_ms);
        assert_eq!(entry.final_time_ms, car.final_time_ms);
    }
    let player_entry = result
        .classification
        .iter()
        .find(|entry| entry.driver == player)
        .unwrap();
    let okafor_entry = result
        .classification
        .iter()
        .find(|entry| entry.driver == okafor_driver)
        .unwrap();
    assert_eq!(okafor_entry.penalty_ms, TRACK_LIMITS_PENALTY_MS * 3);
    assert!(
        player_entry.position < okafor_entry.position,
        "the +5 s penalty drops Okafor behind the player: player P{} vs Okafor P{}",
        player_entry.position,
        okafor_entry.position
    );
    assert_eq!(
        okafor_entry.points,
        points_for_position(okafor_entry.position)
    );
    assert_eq!(
        player_entry.points,
        points_for_position(player_entry.position)
    );

    // Points go to the top ten only: the round total is exactly 101 and the
    // fastest lap (Fastest lap is tracked by the snapshot) adds no point.
    let total: u32 = result.classification.iter().map(|entry| entry.points).sum();
    assert_eq!(total, 101);
    assert!(end.fastest_lap_ms.is_some());
    for entry in &result.classification {
        if entry.position <= 10 {
            assert!(entry.points > 0, "P{} scores", entry.position);
        } else {
            assert_eq!(entry.points, 0, "P{} scores nothing", entry.position);
        }
    }

    // Standings carry exactly those points for the player and the penalised
    // driver after penalties.
    let player_line = driver_standing(&career, player);
    let okafor_line = driver_standing(&career, okafor_driver);
    assert_eq!(player_line.points, player_entry.points);
    assert_eq!(okafor_line.points, okafor_entry.points);
    assert_eq!(
        career
            .driver_standings()
            .iter()
            .map(|line| line.points)
            .sum::<u32>(),
        101
    );
    // The player's team total also includes the teammate's points.
    let teammate = DriverId::new(0, 1);
    let team_line = career
        .team_standings()
        .iter()
        .find(|line| line.team == 0)
        .unwrap();
    assert_eq!(
        team_line.points,
        player_line.points + driver_standing(&career, teammate).points
    );
}

// ---------------------------------------------------------------------------
// Countback ties
// ---------------------------------------------------------------------------

#[test]
fn countback_ties_break_on_wins_then_second_places_then_thirds_and_so_on() {
    // Wins: A and B both score 25 with no other points; A has one win, B has
    // none (18 + 4 + 2 + 1 = 25). B has the lower DriverId, so only countback
    // puts A ahead.
    let a = DriverId::new(9, 1);
    let b = DriverId::new(1, 0);
    assert!(b < a, "the fallback seat order favours B");
    let mut career = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let c = DriverId::new(5, 0);
    let d = DriverId::new(3, 1);
    let e = DriverId::new(7, 0);
    record_round_with(&mut career, &[(a, 1), (b, 2)]);
    record_round_with(&mut career, &[(c, 1), (b, 8), (a, 20)]);
    record_round_with(&mut career, &[(d, 1), (b, 9), (a, 20)]);
    record_round_with(&mut career, &[(e, 1), (b, 10), (a, 20)]);
    let line_a = driver_standing(&career, a);
    let line_b = driver_standing(&career, b);
    assert_eq!(line_a.points, 25);
    assert_eq!(line_b.points, 25);
    assert_eq!(line_a.finishes[0], 1, "A won once");
    assert_eq!(line_b.finishes[0], 0, "B never won");
    let pos_a = career
        .driver_standings()
        .iter()
        .position(|line| line.driver == a)
        .unwrap();
    let pos_b = career
        .driver_standings()
        .iter()
        .position(|line| line.driver == b)
        .unwrap();
    assert!(
        pos_a < pos_b,
        "more wins puts A (standings row {pos_a}) ahead of B (row {pos_b})"
    );

    // Second places: A and B both score 43 with one win each; A has one second
    // place, B none (12 + 6 with 25 = 43 for B over three rounds).
    let a = DriverId::new(9, 0);
    let b = DriverId::new(1, 1);
    let mut career = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let f = DriverId::new(5, 1);
    record_round_with(&mut career, &[(a, 1), (b, 4)]);
    record_round_with(&mut career, &[(b, 1), (a, 2)]);
    record_round_with(&mut career, &[(f, 1), (b, 7), (a, 20)]);
    let line_a = driver_standing(&career, a);
    let line_b = driver_standing(&career, b);
    assert_eq!(line_a.points, 43);
    assert_eq!(line_b.points, 43);
    assert_eq!(line_a.finishes[..2], [1, 1]);
    assert_eq!(line_b.finishes[..2], [1, 0]);
    let pos_a = career
        .driver_standings()
        .iter()
        .position(|line| line.driver == a)
        .unwrap();
    let pos_b = career
        .driver_standings()
        .iter()
        .position(|line| line.driver == b)
        .unwrap();
    assert!(
        pos_a < pos_b,
        "a second place puts A (row {pos_a}) ahead of B (row {pos_b})"
    );

    // Third places: A and B both score 40 with one win and no second places;
    // A has a third place, B has none (25 + 8 + 6 + 1 = 40 for B).
    let a = DriverId::new(9, 1);
    let b = DriverId::new(1, 0);
    let mut career = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let g = DriverId::new(4, 0);
    let h = DriverId::new(6, 1);
    record_round_with(&mut career, &[(a, 1), (b, 6)]);
    record_round_with(&mut career, &[(g, 1), (a, 3), (b, 7)]);
    record_round_with(&mut career, &[(b, 1), (a, 20)]);
    record_round_with(&mut career, &[(h, 1), (b, 10), (a, 20)]);
    let line_a = driver_standing(&career, a);
    let line_b = driver_standing(&career, b);
    assert_eq!(line_a.points, 40);
    assert_eq!(line_b.points, 40);
    assert_eq!(line_a.finishes[..3], [1, 0, 1]);
    assert_eq!(line_b.finishes[..3], [1, 0, 0]);
    let pos_a = career
        .driver_standings()
        .iter()
        .position(|line| line.driver == a)
        .unwrap();
    let pos_b = career
        .driver_standings()
        .iter()
        .position(|line| line.driver == b)
        .unwrap();
    assert!(
        pos_a < pos_b,
        "a third place puts A (row {pos_a}) ahead of B (row {pos_b})"
    );

    // Standings remain a total order: every adjacent pair is ordered by points
    // first, then countback.
    for pair in career.driver_standings().windows(2) {
        assert!(
            pair[0].points >= pair[1].points,
            "standings sort by points first"
        );
        if pair[0].points == pair[1].points {
            assert!(
                pair[0].finishes >= pair[1].finishes,
                "equal points sort by countback"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Drivers' and teams' standings
// ---------------------------------------------------------------------------

#[test]
fn drivers_and_teams_standings_sum_both_cars_and_accumulate_both_tables() {
    let mut career = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    assert_eq!(career.driver_standings().len(), RACE_CAR_COUNT);
    assert_eq!(career.team_standings().len(), TEAM_COUNT);
    assert!(
        career
            .driver_standings()
            .iter()
            .all(|line| line.points == 0 && line.finishes == [0; RACE_CAR_COUNT])
    );
    assert!(
        career
            .team_standings()
            .iter()
            .all(|line| line.points == 0 && line.finishes == [0; RACE_CAR_COUNT])
    );

    // Round 1: team 2 finishes first and second (43 points), team 5 third.
    let team2_seat0 = DriverId::new(2, 0);
    let team2_seat1 = DriverId::new(2, 1);
    let team5_seat0 = DriverId::new(5, 0);
    record_round_with(
        &mut career,
        &[(team2_seat0, 1), (team2_seat1, 2), (team5_seat0, 3)],
    );
    assert_eq!(driver_standing(&career, team2_seat0).points, 25);
    assert_eq!(driver_standing(&career, team2_seat0).finishes[..2], [1, 0]);
    assert_eq!(driver_standing(&career, team2_seat1).points, 18);
    assert_eq!(driver_standing(&career, team2_seat1).finishes[..2], [0, 1]);
    assert_eq!(driver_standing(&career, team5_seat0).points, 15);
    let team2 = career
        .team_standings()
        .iter()
        .find(|line| line.team == 2)
        .unwrap();
    assert_eq!(team2.points, 43);
    assert_eq!(team2.finishes[..2], [1, 1]);
    assert_eq!(team2.finishes[2..], [0; RACE_CAR_COUNT - 2]);
    assert_eq!(
        career.team_standings()[0].team,
        2,
        "team 2 leads after round 1"
    );

    // Round 2: team 8 wins; team 2 finishes 11th and 12th (no points).
    let team8_seat1 = DriverId::new(8, 1);
    record_round_with(
        &mut career,
        &[(team8_seat1, 1), (team2_seat0, 11), (team2_seat1, 12)],
    );
    let team2 = career
        .team_standings()
        .iter()
        .find(|line| line.team == 2)
        .unwrap();
    assert_eq!(team2.points, 43, "team points accumulate");
    assert_eq!(driver_standing(&career, team2_seat0).points, 25);
    assert_eq!(driver_standing(&career, team2_seat1).points, 18);
    assert_eq!(
        driver_standing(&career, team2_seat0).finishes[10],
        1,
        "11th place is counted for countback"
    );

    // Round 3: team 2's first car is fourth (12 points) and its second is
    // fifth (10 points), so team 2 adds 22 points.
    record_round_with(
        &mut career,
        &[(DriverId::new(6, 0), 1), (team2_seat0, 4), (team2_seat1, 5)],
    );

    // Every team's points equal the sum of its two drivers' points; each
    // round adds exactly 101 points to each table.
    let rounds_done = career.current_round() as u32;
    assert_eq!(rounds_done, 3);
    for team in 0..TEAM_COUNT as u8 {
        let line = career
            .team_standings()
            .iter()
            .find(|line| line.team == team)
            .unwrap();
        let seats: u32 = (0..TEAM_DRIVER_COUNT as u8)
            .map(|seat| driver_standing(&career, DriverId::new(team, seat)).points)
            .sum();
        assert_eq!(line.points, seats, "team {team} sums both cars");
    }
    let team2 = career
        .team_standings()
        .iter()
        .find(|line| line.team == 2)
        .unwrap();
    assert_eq!(team2.points, 65);
    let driver_total: u32 = career
        .driver_standings()
        .iter()
        .map(|line| line.points)
        .sum();
    let team_total: u32 = career.team_standings().iter().map(|line| line.points).sum();
    assert_eq!(driver_total, 101 * rounds_done);
    assert_eq!(team_total, 101 * rounds_done);

    // Standings are a total order and every roster driver and team appears once.
    let mut drivers: Vec<DriverId> = career
        .driver_standings()
        .iter()
        .map(|line| line.driver)
        .collect();
    drivers.sort();
    assert_eq!(drivers, all_drivers());
    let mut teams: Vec<u8> = career
        .team_standings()
        .iter()
        .map(|line| line.team)
        .collect();
    teams.sort();
    assert_eq!(teams, (0..TEAM_COUNT as u8).collect::<Vec<_>>());
    for pair in career.team_standings().windows(2) {
        assert!(pair[0].points >= pair[1].points);
        if pair[0].points == pair[1].points {
            assert!(pair[0].finishes >= pair[1].finishes);
        }
    }
}

// ---------------------------------------------------------------------------
// Locked results and validation
// ---------------------------------------------------------------------------

#[test]
fn completed_rounds_are_locked_and_tampered_results_are_refused() {
    let mut career = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    // A race that has not finished cannot be recorded.
    let unfinished = RaceSession::new(monza(), career.race_config(WeatherPreset::LightRain));
    assert_eq!(
        career.record_round(&unfinished.snapshot()).unwrap_err(),
        CareerError::RoundNotFinished
    );
    assert_eq!(career.current_round(), 0);

    let weather = career.reveal_weather().unwrap();
    let locked = career
        .record_classification(weather, &all_drivers())
        .unwrap()
        .clone();
    assert!(career.pending_weather.is_none(), "pending weather clears");
    assert_eq!(career.round_result(0), Some(&locked));
    assert_eq!(locked.classification[0].driver, DriverId::new(0, 0));
    assert_eq!(locked.classification[0].points, 25);

    // Round 1 is fixed to its seeded weather (Dry): another weather is refused
    // and cannot overwrite or append to round 0.
    let err = career
        .record_classification(WeatherPreset::HeavyRain, &all_drivers())
        .unwrap_err();
    assert_eq!(
        err,
        CareerError::WeatherMismatch {
            expected: WeatherPreset::Dry,
            found: WeatherPreset::HeavyRain
        }
    );
    assert_eq!(career.rounds.len(), 1);
    assert_eq!(career.round_result(0), Some(&locked));

    // Later rounds leave the locked round 0 untouched.
    for round in 1..CAREER_ROUND_COUNT {
        let weather = career.reveal_weather().unwrap();
        assert_eq!(weather, draw_round_weather(130, round));
        career
            .record_classification(weather, &all_drivers())
            .unwrap();
    }
    assert_eq!(career.round_result(0), Some(&locked));
    assert!(career.is_complete());

    // A complete season refuses any further round.
    let err = career
        .record_classification(WeatherPreset::Dry, &all_drivers())
        .unwrap_err();
    assert_eq!(err, CareerError::SeasonComplete);
    assert_eq!(career.rounds.len(), CAREER_ROUND_COUNT);

    // A classification must name all 20 drivers exactly once and match weather.
    let mut fresh = Career::new(
        1,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let dry = fresh.reveal_weather().unwrap();
    assert_eq!(dry, WeatherPreset::Dry);
    let short = &all_drivers()[..19];
    assert!(matches!(
        fresh.record_classification(dry, short),
        Err(CareerError::Invalid(_))
    ));
    let mut duplicate = all_drivers();
    duplicate[19] = duplicate[0];
    assert!(matches!(
        fresh.record_classification(dry, &duplicate),
        Err(CareerError::Invalid(_))
    ));
    assert_eq!(
        fresh.current_round(),
        0,
        "invalid classifications record nothing"
    );

    // Validation refuses tampered saves: wrong weather, points, classification
    // order, standings, schema or pending weather.
    let base = career.clone();
    assert!(base.validate().is_ok());
    let mut bad_weather = base.clone();
    bad_weather.rounds[0].weather = WeatherPreset::Dry;
    assert!(bad_weather.validate().unwrap_err().contains("seed draw"));
    let mut bad_points = base.clone();
    bad_points.rounds[0].classification[0].points = 24;
    assert!(bad_points.validate().unwrap_err().contains("points"));
    let mut bad_position = base.clone();
    bad_position.rounds[0].classification.swap(0, 1);
    assert!(bad_position.validate().unwrap_err().contains("position"));
    let mut bad_standings = base.clone();
    bad_standings.standings.drivers[0].points += 1;
    assert!(bad_standings.validate().unwrap_err().contains("standings"));
    let mut bad_schema = base.clone();
    bad_schema.schema_version = CAREER_SCHEMA_VERSION + 1;
    assert!(bad_schema.validate().unwrap_err().contains("newer"));
    let mut bad_pending = base.clone();
    bad_pending.rounds.truncate(4);
    bad_pending.pending_weather = Some(WeatherPreset::HeavyRain);
    assert!(bad_pending.validate().is_err());
}

// ---------------------------------------------------------------------------
// Mid-round quit: nothing saved, same weather and seed on restart
// ---------------------------------------------------------------------------

#[test]
fn mid_round_quit_saves_nothing_and_restart_keeps_the_same_weather_and_seed() {
    let temp = TempDir::new("career-quit");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    let career = Career::new(
        130,
        2,
        AiDifficulty::Expert,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Soft,
    );
    profile.start_career(career.clone(), false).unwrap();
    profile.save_to_dir(dir).unwrap();

    // Round start reveals and persists the pending weather before Qualifying.
    let weather = profile
        .career
        .as_mut()
        .unwrap()
        .reveal_weather()
        .expect("round 1 weather");
    assert_eq!(weather, WeatherPreset::LightRain);
    profile.save_to_dir(dir).unwrap();
    let revealed = fs::read(profile_path(dir)).unwrap();
    let before = profile.career.clone().unwrap();
    let first_config = before.race_config(weather);
    assert_eq!(first_config.seed, round_seed(130, 0));
    assert_eq!(first_config.weather, weather);
    assert_eq!(first_config.team, 2);

    // Quitting mid-round makes no profile changes: a restart loads the same
    // incomplete Career, the same revealed weather, the same seed and the
    // same round configuration.
    let reloaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");
    let career = reloaded.career.as_ref().expect("Career is active");
    assert_eq!(career.current_round(), 0);
    assert!(career.rounds.is_empty(), "no round was saved");
    assert_eq!(career.pending_weather, Some(weather));
    assert_eq!(career.current_track(), Some(TrackId::Monza));
    assert_eq!(career.race_config(weather), first_config);
    assert_eq!(
        career.driver_standings(),
        before.driver_standings(),
        "standings are untouched"
    );

    // Restarting the round reveals the same weather again and saves the same
    // bytes; the round can then be completed and locked.
    let mut restarted = reloaded;
    let career_mut = restarted.career.as_mut().unwrap();
    assert_eq!(career_mut.reveal_weather(), Some(weather));
    assert_eq!(career_mut.round_config().unwrap(), first_config);
    restarted.save_to_dir(dir).unwrap();
    assert_eq!(
        fs::read(profile_path(dir)).unwrap(),
        revealed,
        "restarting without completing writes the same Career state"
    );
    let career_mut = restarted.career.as_mut().unwrap();
    let order = order_with(&[(DriverId::new(2, 0), 1)]);
    career_mut.record_classification(weather, &order).unwrap();
    restarted.save_to_dir(dir).unwrap();
    let mut done = Profile::load_from_dir(dir).unwrap().unwrap();
    let career = done.career.as_mut().unwrap();
    assert_eq!(career.rounds.len(), 1);
    assert_eq!(career.pending_weather, None);
    assert_eq!(career.current_track(), Some(TrackId::Suzuka));
    let next_weather = career.round_config().unwrap().weather;
    assert_eq!(next_weather, draw_round_weather(130, 1));
    assert_eq!(career.driver_standings()[0].driver, DriverId::new(2, 0));
}

// ---------------------------------------------------------------------------
// Profile schema 3, migration and overwrite confirmation
// ---------------------------------------------------------------------------

#[test]
fn profile_schema_3_round_trips_the_career_and_upgrades_older_schemas() {
    assert_eq!(PROFILE_SCHEMA_VERSION, 3);
    let temp = TempDir::new("career-profile");
    let dir = temp.path().join("config");

    let mut profile = Profile::new("Yash").unwrap();
    assert_eq!(profile.schema_version, 3);
    assert!(profile.career.is_none());
    let mut career = Career::new(
        130,
        3,
        AiDifficulty::Expert,
        RaceDistance::Standard,
        Preset::Advanced,
        Compound::Soft,
    );
    let first_weather = career.reveal_weather().unwrap();
    let first_order = order_with(&[(DriverId::new(3, 0), 1)]);
    career
        .record_classification(first_weather, &first_order)
        .unwrap();
    let second_weather = career.reveal_weather().unwrap();
    assert_eq!(second_weather, WeatherPreset::Dry);
    profile.start_career(career.clone(), false).unwrap();
    profile.save_to_dir(&dir).unwrap();

    let raw = fs::read_to_string(profile_path(&dir)).unwrap();
    for needle in [
        "\"schema_version\": 3",
        "\"career\"",
        "\"schema_version\": 1",
        "\"seed\": 130",
        "\"team\": 3",
        "\"difficulty\": \"expert\"",
        "\"distance\": \"standard\"",
        "\"preset\": \"advanced\"",
        "\"compound\": \"soft\"",
        "\"pending_weather\": \"dry\"",
        "\"calendar\"",
        "\"monza\"",
        "\"suzuka\"",
        "\"monaco\"",
        "\"cota\"",
        "\"buddh\"",
        "\"rounds\"",
        "\"standings\"",
    ] {
        assert!(
            raw.contains(needle),
            "profile JSON is missing {needle}: {raw}"
        );
    }

    let loaded = Profile::load_from_dir(&dir)
        .unwrap()
        .expect("profile loads");
    assert_eq!(loaded, profile);
    let loaded_career = loaded.career.as_ref().unwrap();
    assert_eq!(loaded_career.team, 3);
    assert_eq!(loaded_career.difficulty, AiDifficulty::Expert);
    assert_eq!(loaded_career.distance, RaceDistance::Standard);
    assert_eq!(loaded_career.preset, Preset::Advanced);
    assert_eq!(loaded_career.compound, Compound::Soft);
    assert_eq!(loaded_career.current_round(), 1);
    assert_eq!(loaded_career.pending_weather, Some(second_weather));
    assert_eq!(loaded_career.rounds[0].weather, first_weather);
    assert_eq!(loaded_career.calendar, CAREER_CALENDAR);
    assert_eq!(loaded_career.driver_standings(), career.driver_standings());
    assert_eq!(loaded_career.team_standings(), career.team_standings());
    assert_eq!(
        loaded_career.driver_standings()[0].driver,
        DriverId::new(3, 0),
        "the player leads after winning round 1"
    );
    assert!(loaded_career.validate().is_ok());

    // A new profile without a Career writes `"career": null`.
    let fresh_dir = temp.path().join("fresh");
    Profile::new("Fresh")
        .unwrap()
        .save_to_dir(&fresh_dir)
        .unwrap();
    let fresh_raw = fs::read_to_string(profile_path(&fresh_dir)).unwrap();
    assert!(fresh_raw.contains("\"schema_version\": 3"), "{fresh_raw}");
    assert!(fresh_raw.contains("\"career\": null"), "{fresh_raw}");

    // Schema 2 (records, no Career) and schema 1 profiles load and upgrade in
    // memory to schema 3 with no Career.
    let legacy_schema_2 = "{\n  \"schema_version\": 2,\n  \"name\": \"Yash\",\n  \"settings\": {\"team\": 1, \"sound_on\": false},\n  \"records\": {\"schema_version\": 1, \"best\": {}}\n}\n";
    let legacy_dir = temp.path().join("legacy-2");
    fs::create_dir_all(&legacy_dir).unwrap();
    fs::write(profile_path(&legacy_dir), legacy_schema_2).unwrap();
    let older = Profile::load_from_dir(&legacy_dir)
        .unwrap()
        .expect("schema 2 profile loads");
    assert_eq!(older.schema_version, 3);
    assert!(older.career.is_none());
    assert_eq!(older.settings.team, 1);
    assert!(!older.settings.sound_on);
    assert!(older.records.best.is_empty());
    older.save_to_dir(&legacy_dir).unwrap();
    let upgraded = fs::read_to_string(profile_path(&legacy_dir)).unwrap();
    assert!(upgraded.contains("\"schema_version\": 3"), "{upgraded}");
    assert!(upgraded.contains("\"career\": null"), "{upgraded}");

    let legacy_schema_1 = "{\n  \"schema_version\": 1,\n  \"name\": \"Yash\",\n  \"settings\": {\"camera\": \"t_cam\"}\n}\n";
    let legacy_dir = temp.path().join("legacy-1");
    fs::create_dir_all(&legacy_dir).unwrap();
    fs::write(profile_path(&legacy_dir), legacy_schema_1).unwrap();
    let older = Profile::load_from_dir(&legacy_dir)
        .unwrap()
        .expect("schema 1 profile loads");
    assert_eq!(older.schema_version, 3);
    assert!(older.career.is_none());

    // A newer schema (4) is refused and left untouched.
    let newer_dir = temp.path().join("newer");
    fs::create_dir_all(&newer_dir).unwrap();
    let future = "{\n  \"schema_version\": 4,\n  \"name\": \"Future\",\n  \"settings\": {}\n}\n";
    fs::write(profile_path(&newer_dir), future).unwrap();
    assert!(matches!(
        Profile::load_from_dir(&newer_dir),
        Err(ProfileError::NewerSchema { found: 4, .. })
    ));
    assert_eq!(
        fs::read_to_string(profile_path(&newer_dir)).unwrap(),
        future
    );

    // A corrupted Career (tampered points) is refused on load and never
    // overwritten.
    let tampered_dir = temp.path().join("tampered");
    fs::create_dir_all(&tampered_dir).unwrap();
    let tampered = raw.replacen("\"points\": 25", "\"points\": 24", 1);
    assert_ne!(
        tampered, raw,
        "the saved Career has a 25-point entry to tamper"
    );
    fs::write(profile_path(&tampered_dir), &tampered).unwrap();
    let err = Profile::load_from_dir(&tampered_dir).unwrap_err();
    assert!(matches!(err, ProfileError::Invalid { .. }), "{err:?}");
    assert!(err.to_string().contains("points"), "{err}");
    assert_eq!(
        fs::read_to_string(profile_path(&tampered_dir)).unwrap(),
        tampered
    );
}

#[test]
fn new_career_asks_for_confirmation_before_overwriting_the_active_one() {
    let temp = TempDir::new("career-overwrite");
    let dir = temp.path();
    let first = Career::new(
        130,
        0,
        AiDifficulty::Pro,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Medium,
    );
    let second = Career::new(
        1,
        4,
        AiDifficulty::Legend,
        RaceDistance::Standard,
        Preset::Advanced,
        Compound::Soft,
    );

    let mut profile = Profile::new("Yash").unwrap();
    profile.start_career(first.clone(), false).unwrap();
    assert_eq!(profile.career, Some(first.clone()));

    // With an active Career, starting a new one without confirmation fails and
    // keeps the active Career.
    let err = profile.start_career(second.clone(), false).unwrap_err();
    assert_eq!(err, CareerError::ActiveCareerExists);
    assert_eq!(profile.career, Some(first.clone()));

    // Confirmed, the new Career replaces the active one and saves atomically.
    profile.start_career(second.clone(), true).unwrap();
    assert_eq!(profile.career, Some(second.clone()));
    profile.save_to_dir(dir).unwrap();
    let loaded = Profile::load_from_dir(dir).unwrap().unwrap();
    assert_eq!(loaded.career, Some(second.clone()));

    // An invalid Career is refused even with confirmation and does not
    // overwrite the active one.
    let mut invalid = first.clone();
    invalid.schema_version = CAREER_SCHEMA_VERSION + 1;
    assert!(matches!(
        loaded.clone().start_career(invalid, true),
        Err(CareerError::Invalid(_))
    ));
    assert_eq!(profile.career, Some(second));

    // With no active Career, confirmation is not needed.
    let mut fresh = Profile::new("Yash").unwrap();
    fresh.start_career(first.clone(), false).unwrap();
    assert_eq!(fresh.career, Some(first));
}

// ---------------------------------------------------------------------------
// Full five-round season
// ---------------------------------------------------------------------------

#[test]
fn full_five_round_season_completes_with_a_champion_and_auto_save() {
    let temp = TempDir::new("career-season");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    let seed = 9;
    let team = 1u8;
    let player = DriverId::new(team, 0);
    let teammate = DriverId::new(team, 1);
    let career = Career::new(
        seed,
        team,
        AiDifficulty::Legend,
        RaceDistance::Short,
        Preset::Beginner,
        Compound::Soft,
    );
    profile.start_career(career.clone(), false).unwrap();
    profile.save_to_dir(dir).unwrap();

    let expected_weather: Vec<WeatherPreset> = (0..CAREER_ROUND_COUNT)
        .map(|round| draw_round_weather(seed, round))
        .collect();
    assert_eq!(
        expected_weather,
        vec![
            WeatherPreset::HeavyRain,
            WeatherPreset::Dry,
            WeatherPreset::Dry,
            WeatherPreset::HeavyRain,
            WeatherPreset::LightRain
        ]
    );

    for round in 0..CAREER_ROUND_COUNT {
        // Between rounds: reveal the weather and save (the round intro).
        let weather = profile
            .career
            .as_mut()
            .unwrap()
            .reveal_weather()
            .expect("a round remains");
        assert_eq!(weather, expected_weather[round]);
        assert_eq!(
            profile.career.as_ref().unwrap().current_track(),
            Some(CAREER_CALENDAR[round])
        );
        profile.save_to_dir(dir).unwrap();
        let before = Profile::load_from_dir(dir).unwrap().unwrap();
        assert_eq!(before.career.as_ref().unwrap().current_round(), round);

        // Complete the round (the player wins, the teammate finishes second)
        // and auto-save it locked.
        let order = order_with(&[(player, 1), (teammate, 2)]);
        profile
            .career
            .as_mut()
            .unwrap()
            .record_classification(weather, &order)
            .unwrap();
        profile.save_to_dir(dir).unwrap();
        let saved = Profile::load_from_dir(dir).unwrap().unwrap();
        let saved_career = saved.career.as_ref().unwrap();
        assert_eq!(saved_career.rounds.len(), round + 1);
        assert_eq!(saved_career.current_round(), round + 1);
        assert_eq!(saved_career.pending_weather, None);
        assert_eq!(saved_career.rounds[round].circuit, CAREER_CALENDAR[round]);
        assert_eq!(saved_career.rounds[round].weather, expected_weather[round]);
        assert_eq!(saved_career.rounds[round].classification[0].driver, player);

        let player_line = driver_standing(saved_career, player);
        assert_eq!(player_line.points, 25 * (round as u32 + 1));
        assert_eq!(player_line.finishes[0], round as u16 + 1);
        let teammate_line = driver_standing(saved_career, teammate);
        assert_eq!(teammate_line.points, 18 * (round as u32 + 1));
        let team_line = saved_career
            .team_standings()
            .iter()
            .find(|line| line.team == team)
            .unwrap();
        assert_eq!(team_line.points, 43 * (round as u32 + 1));
        assert_eq!(
            saved_career
                .driver_standings()
                .iter()
                .map(|line| line.points)
                .sum::<u32>(),
            101 * (round as u32 + 1)
        );
        if round + 1 < CAREER_ROUND_COUNT {
            assert_eq!(saved_career.champion(), None);
            assert_eq!(saved_career.team_champion(), None);
        }
    }

    let finished = Profile::load_from_dir(dir).unwrap().unwrap();
    let career = finished.career.as_ref().unwrap();
    assert!(career.is_complete());
    assert_eq!(career.rounds.len(), CAREER_ROUND_COUNT);
    assert_eq!(career.champion(), Some(player));
    assert_eq!(career.team_champion(), Some(team));
    let champion_line = &career.driver_standings()[0];
    assert_eq!(champion_line.driver, player);
    assert_eq!(champion_line.points, 125);
    assert_eq!(champion_line.finishes[0], 5);
    let teams_champion = &career.team_standings()[0];
    assert_eq!(teams_champion.team, team);
    assert_eq!(teams_champion.points, 215);
    assert_eq!(teams_champion.finishes[0], 5);
    assert_eq!(teams_champion.finishes[1], 5);

    // The finished Career still validates and refuses new rounds.
    assert!(career.validate().is_ok());
    let mut locked = career.clone();
    let err = locked
        .record_classification(WeatherPreset::Dry, &all_drivers())
        .unwrap_err();
    assert_eq!(err, CareerError::SeasonComplete);
    assert_eq!(locked.rounds.len(), CAREER_ROUND_COUNT);
    let raw = fs::read_to_string(profile_path(dir)).unwrap();
    assert!(raw.contains("\"rounds\""), "{raw}");
    assert!(raw.contains("\"standings\""), "{raw}");
    assert!(raw.contains("\"finishes\""), "{raw}");
    assert!(
        !raw.contains("\"pending_weather\""),
        "a complete Career stores no pending weather: {raw}"
    );
}
