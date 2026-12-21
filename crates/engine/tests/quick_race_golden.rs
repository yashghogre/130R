//! Seam 1: platform-independent golden outcome assertions for the scripted
//! Quick Race matrix (Advanced/Beginner, Dry/Light rain/Heavy rain, grid 1/20,
//! seeds 130/131) and `new_from_qualifying`, captured from the engine before
//! the one-engine refactor. Only integer, discrete and string fields are
//! asserted (no f64 hashes), so the golden text is portable across platforms.

#![allow(clippy::unwrap_used, reason = "test code asserts on known fixtures")]

use std::fmt::Write as _;
use std::path::Path;

use engine::ai::RACE_CAR_COUNT;
use engine::car::{Compound, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::qualifying::{QualifyingEntry, QualifyingResult};
use engine::race::{AiDifficulty, RaceConfig, RaceDistance, RacePhase, RaceSession, RaceSnapshot};
use engine::roster::{ai_field, selected_team};
use engine::session::SessionSnapshot;
use engine::track::{TrackGeometry, TrackPack};

const GOLDEN: &str = include_str!("golden/quick_race_outcomes.txt");

fn load_track(name: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/tracks/{name}.json"));
    let pack = TrackPack::load(&path).expect("track pack");
    TrackGeometry::new(pack)
}

const LOOKAHEAD_S: f64 = 0.45;
const LOOKAHEAD_MIN_M: f64 = 7.0;
const LOOKAHEAD_MAX_M: f64 = 24.0;
const STEER_DEADBAND: f64 = 0.03;

struct ScriptedDriver {
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
    preset: Preset,
    pace: f64,
    slow_ticks: u32,
}

impl ScriptedDriver {
    fn new(track: &TrackGeometry, preset: Preset, weather: WeatherPreset) -> Self {
        let scale = match preset {
            Preset::Beginner => 0.75,
            Preset::Advanced => 0.85,
        };
        let pace = match (preset, weather) {
            (Preset::Beginner, _) => 1.0,
            (Preset::Advanced, WeatherPreset::Dry) => 0.55,
            (Preset::Advanced, WeatherPreset::LightRain) => 0.42,
            (Preset::Advanced, WeatherPreset::HeavyRain) => 0.36,
        };
        let pack = track.pack();
        let frames = track.samples().frames();
        Self {
            offsets: pack
                .racing_line
                .offset_m
                .iter()
                .map(|offset| offset * scale)
                .collect(),
            frame_s: frames.iter().map(|frame| frame.s_m).collect(),
            length_m: track.length_m(),
            preset,
            pace,
            slow_ticks: 0,
        }
    }

    fn racing_offset(&self, s_m: f64) -> f64 {
        let s = s_m.rem_euclid(self.length_m);
        let index = self.frame_s.partition_point(|&station| station <= s);
        let index = if index == 0 { 0 } else { index - 1 };
        let next = (index + 1) % self.offsets.len();
        let s0 = self.frame_s[index];
        let s1 = self.frame_s[next];
        let span = if next == 0 {
            self.length_m - s0
        } else {
            s1 - s0
        };
        let t = if span > 0.0 {
            ((s - s0) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.offsets[index] + (self.offsets[next] - self.offsets[index]) * t
    }

    fn steering(&self, player: &SessionSnapshot, track: &TrackGeometry) -> ActionState {
        let speed = player.speed_kmh / 3.6;
        let lookahead = (LOOKAHEAD_S * speed).clamp(LOOKAHEAD_MIN_M, LOOKAHEAD_MAX_M);
        let target_s = player.s_m + lookahead;
        let frame = track.frame(target_s);
        let offset = self.racing_offset(target_s);
        let tx = frame.x + frame.left_x * offset;
        let tz = frame.z + frame.left_z * offset;
        let dx = tx - player.x;
        let dz = tz - player.z;
        let (sin_yaw, cos_yaw) = player.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let curvature = 2.0 * eta.sin() / lookahead;
        let desired_angle = (engine::car::SPEC_WHEELBASE_M * curvature).atan();
        let desired = (desired_angle / player.steer_lock_rad.max(1e-6)).clamp(-1.0, 1.0);
        let mut actions = ActionState::default();
        if desired > player.steer_input + STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired < player.steer_input - STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }
        actions
    }

    fn actions(&mut self, snap: &RaceSnapshot, track: &TrackGeometry) -> ActionState {
        if matches!(snap.phase, RacePhase::PreStart | RacePhase::Lights { .. }) {
            return match self.preset {
                Preset::Beginner => ActionState::default().with(ActionState::THROTTLE, true),
                Preset::Advanced => ActionState::default()
                    .with(ActionState::BRAKE, true)
                    .with(ActionState::HALF_THROTTLE, true),
            };
        }
        let player = &snap.player;
        let mut actions = self.steering(player, track);
        match self.preset {
            Preset::Beginner => {
                actions = actions.with(ActionState::THROTTLE, true);
            }
            Preset::Advanced => {
                let speed = player.speed_kmh / 3.6;
                let profile_kmh = track
                    .racing_line_speed_kmh(player.s_m + speed * 0.12)
                    .unwrap_or(300.0);
                let target_ms = profile_kmh / 3.6 * self.pace;
                let off_track = player.off_track;
                if off_track && player.speed_kmh < 5.0 {
                    return ActionState::default().with(ActionState::RESET, true);
                }
                if speed < 0.2 {
                    self.slow_ticks += 1;
                } else {
                    self.slow_ticks = 0;
                }
                if self.slow_ticks > 600 {
                    self.slow_ticks = 0;
                    return ActionState::default().with(ActionState::RESET, true);
                }
                if speed > target_ms + 3.5 {
                    actions = actions.with(ActionState::BRAKE, true);
                } else if speed > target_ms + 0.8 {
                    actions = actions.with(ActionState::HALF_BRAKE, true);
                } else if speed < target_ms - 3.5 {
                    actions = actions.with(ActionState::THROTTLE, true);
                } else if speed < target_ms - 0.4 {
                    actions = actions.with(ActionState::HALF_THROTTLE, true);
                }
                let rpm = player.rpm;
                let gear = player.gear;
                if rpm > 11_500.0 && (1..8).contains(&gear) {
                    actions = actions.with(ActionState::SHIFT_UP, true);
                } else if rpm < 5_500.0 && gear > 1 {
                    actions = actions.with(ActionState::SHIFT_DOWN, true);
                }
            }
        }
        actions
    }
}

fn base_config(preset: Preset, weather: WeatherPreset, grid_slot: u8, seed: u64) -> RaceConfig {
    RaceConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed,
        weather,
        compound: Compound::Medium,
        distance: RaceDistance::Short,
        difficulty: AiDifficulty::Pro,
        team: 0,
        grid_slot,
    }
}

fn qualifying_result(config: &RaceConfig, player_slot: u8) -> QualifyingResult {
    let field = ai_field(config.team);
    // Player takes `player_slot` (1-based); AI cars fill the other slots in
    // reversed roster order, so the grid is a non-trivial permutation.
    let mut grid = [0u8; RACE_CAR_COUNT];
    let mut ai_car = RACE_CAR_COUNT as u8 - 1;
    for (slot, cell) in grid.iter_mut().enumerate() {
        if slot + 1 == usize::from(player_slot) {
            *cell = 0;
        } else {
            *cell = ai_car;
            ai_car -= 1;
        }
    }
    let entries: [QualifyingEntry; RACE_CAR_COUNT] = std::array::from_fn(|slot| {
        let car = grid[slot];
        if car == 0 {
            QualifyingEntry {
                position: (slot + 1) as u8,
                car: 0,
                is_player: true,
                name: "",
                team: config.team,
                team_name: selected_team(config.team).name,
                time_ms: Some(80_000),
            }
        } else {
            let driver = &field[usize::from(car - 1)];
            QualifyingEntry {
                position: (slot + 1) as u8,
                car,
                is_player: false,
                name: driver.name,
                team: driver.team,
                team_name: selected_team(driver.team).name,
                time_ms: Some(80_000 + u64::from(car) * 137),
            }
        }
    });
    QualifyingResult {
        entries,
        grid,
        player_time_ms: Some(80_000),
        player_lap_invalid: false,
        player_flying_lap_ms: Some(80_000),
    }
}

const MAX_TICKS: u64 = 400_000;

/// Formats one scripted race outcome using only platform-independent fields:
/// order, laps, lap/best/finish/penalty times, positions, penalties and
/// discrete flags (no floating-point coordinates or hashes).
fn outcome_text(label: &str, race: &RaceSession, snap: &RaceSnapshot, ticks: u64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "== {label}");
    let _ = writeln!(
        out,
        "ticks={ticks} tick={} phase={:?} race_time_ms={} total_laps={} weather={:?} difficulty={:?} distance={:?}",
        snap.tick,
        snap.phase,
        snap.race_time_ms,
        snap.total_laps,
        snap.weather,
        snap.difficulty,
        snap.distance
    );
    let _ = writeln!(
        out,
        "player_position={} player_gap={:?} launch_band={} jump_start={} jump_tick={:?} lights_lit={} pre_start_remaining_ms={} fastest_lap_ms={:?} fastest_car={:?}",
        snap.player_position,
        snap.player_gap_ahead_ms,
        snap.launch_band,
        snap.jump_start,
        snap.jump_start_tick,
        snap.lights_lit,
        snap.pre_start_remaining_ms,
        snap.fastest_lap_ms,
        snap.fastest_lap_car
    );
    let _ = writeln!(out, "race_config={:?}", race.config());
    let _ = writeln!(out, "order={:?}", snap.order);
    for car in &snap.cars {
        let _ = writeln!(
            out,
            "car idx={} name={:?} player={} team={} team_name={:?} comp={:?} laps={} pos={} fin={} finish={:?} pen={} final={:?} strikes={} last={:?} best={:?} gap={:?} pit={:?} stops={} in_pit={} off={} off_ticks={} spin={} lock={} dmg={:?} wear={} mistakes={} contacts={}",
            car.index,
            car.name,
            car.is_player,
            car.team,
            car.team_name,
            car.compound,
            car.laps_completed,
            car.position,
            car.finished,
            car.finish_time_ms,
            car.penalty_ms,
            car.final_time_ms,
            car.track_limit_strikes,
            car.last_lap_ms,
            car.best_lap_ms,
            car.gap_ahead_ms,
            car.pit_phase,
            car.pit_stops,
            car.in_pit_lane,
            car.off_track,
            car.off_track_ticks,
            car.wheelspin,
            car.front_lock,
            car.aero_damage,
            car.high_wear,
            car.mistakes,
            car.contacts
        );
    }
    out
}

fn golden_section(label: &str) -> &'static str {
    let marker = format!("== {label}\n");
    let start = GOLDEN
        .find(&marker)
        .unwrap_or_else(|| panic!("golden outcome section {label} exists"));
    let body_start = start + marker.len();
    let body = &GOLDEN[body_start..];
    match body.find("\n== ") {
        Some(end) => &body[..end],
        None => body.trim_end(),
    }
}

fn run_golden(label: &str, mut race: RaceSession, config: RaceConfig) {
    let track = load_track("monza");
    let mut driver = ScriptedDriver::new(&track, config.preset, config.weather);
    let mut ticks = 0u64;
    let snap = loop {
        let snap = race.snapshot();
        if snap.phase == RacePhase::Finished {
            break snap;
        }
        let actions = driver.actions(&snap, &track);
        race.tick(actions);
        let after = race.snapshot();
        ticks += 1;
        if after.phase == RacePhase::Finished || ticks >= MAX_TICKS {
            break after;
        }
    };
    let actual = outcome_text(label, &race, &snap, ticks);
    let actual_body = actual
        .split_once('\n')
        .map_or(actual.as_str(), |(_, body)| body);
    let expected = golden_section(label);
    assert_eq!(
        actual_body.trim_end(),
        expected.trim_end(),
        "golden outcome mismatch for {label}"
    );
}

fn quick_golden(label: &str, preset: Preset, weather: WeatherPreset, grid_slot: u8, seed: u64) {
    let track = load_track("monza");
    let config = base_config(preset, weather, grid_slot, seed);
    let race = RaceSession::new(track, config);
    run_golden(label, race, config);
}

fn qualifying_golden(
    label: &str,
    preset: Preset,
    weather: WeatherPreset,
    team: u8,
    seed: u64,
    player_slot: u8,
) {
    let track = load_track("monza");
    let mut config = base_config(preset, weather, 20, seed);
    config.team = team;
    config.difficulty = AiDifficulty::Expert;
    let result = qualifying_result(&config, player_slot);
    let race = RaceSession::new_from_qualifying(track, config, &result);
    run_golden(label, race, config);
}

macro_rules! golden_test {
    ($name:ident, $label:literal, $preset:expr, $weather:expr, $grid:expr, $seed:expr) => {
        #[test]
        fn $name() {
            quick_golden($label, $preset, $weather, $grid, $seed);
        }
    };
}

golden_test!(
    golden_adv_dry_grid1_seed130,
    "quick-Advanced-Dry-grid1-seed130",
    Preset::Advanced,
    WeatherPreset::Dry,
    1,
    130
);
golden_test!(
    golden_adv_dry_grid1_seed131,
    "quick-Advanced-Dry-grid1-seed131",
    Preset::Advanced,
    WeatherPreset::Dry,
    1,
    131
);
golden_test!(
    golden_adv_dry_grid20_seed130,
    "quick-Advanced-Dry-grid20-seed130",
    Preset::Advanced,
    WeatherPreset::Dry,
    20,
    130
);
golden_test!(
    golden_adv_dry_grid20_seed131,
    "quick-Advanced-Dry-grid20-seed131",
    Preset::Advanced,
    WeatherPreset::Dry,
    20,
    131
);
golden_test!(
    golden_adv_light_grid1_seed130,
    "quick-Advanced-Light-rain-grid1-seed130",
    Preset::Advanced,
    WeatherPreset::LightRain,
    1,
    130
);
golden_test!(
    golden_adv_light_grid1_seed131,
    "quick-Advanced-Light-rain-grid1-seed131",
    Preset::Advanced,
    WeatherPreset::LightRain,
    1,
    131
);
golden_test!(
    golden_adv_light_grid20_seed130,
    "quick-Advanced-Light-rain-grid20-seed130",
    Preset::Advanced,
    WeatherPreset::LightRain,
    20,
    130
);
golden_test!(
    golden_adv_light_grid20_seed131,
    "quick-Advanced-Light-rain-grid20-seed131",
    Preset::Advanced,
    WeatherPreset::LightRain,
    20,
    131
);
golden_test!(
    golden_adv_heavy_grid1_seed130,
    "quick-Advanced-Heavy-rain-grid1-seed130",
    Preset::Advanced,
    WeatherPreset::HeavyRain,
    1,
    130
);
golden_test!(
    golden_adv_heavy_grid1_seed131,
    "quick-Advanced-Heavy-rain-grid1-seed131",
    Preset::Advanced,
    WeatherPreset::HeavyRain,
    1,
    131
);
golden_test!(
    golden_adv_heavy_grid20_seed130,
    "quick-Advanced-Heavy-rain-grid20-seed130",
    Preset::Advanced,
    WeatherPreset::HeavyRain,
    20,
    130
);
golden_test!(
    golden_adv_heavy_grid20_seed131,
    "quick-Advanced-Heavy-rain-grid20-seed131",
    Preset::Advanced,
    WeatherPreset::HeavyRain,
    20,
    131
);
golden_test!(
    golden_beg_dry_grid1_seed130,
    "quick-Beginner-Dry-grid1-seed130",
    Preset::Beginner,
    WeatherPreset::Dry,
    1,
    130
);
golden_test!(
    golden_beg_dry_grid1_seed131,
    "quick-Beginner-Dry-grid1-seed131",
    Preset::Beginner,
    WeatherPreset::Dry,
    1,
    131
);
golden_test!(
    golden_beg_dry_grid20_seed130,
    "quick-Beginner-Dry-grid20-seed130",
    Preset::Beginner,
    WeatherPreset::Dry,
    20,
    130
);
golden_test!(
    golden_beg_dry_grid20_seed131,
    "quick-Beginner-Dry-grid20-seed131",
    Preset::Beginner,
    WeatherPreset::Dry,
    20,
    131
);
golden_test!(
    golden_beg_light_grid1_seed130,
    "quick-Beginner-Light-rain-grid1-seed130",
    Preset::Beginner,
    WeatherPreset::LightRain,
    1,
    130
);
golden_test!(
    golden_beg_light_grid1_seed131,
    "quick-Beginner-Light-rain-grid1-seed131",
    Preset::Beginner,
    WeatherPreset::LightRain,
    1,
    131
);
golden_test!(
    golden_beg_light_grid20_seed130,
    "quick-Beginner-Light-rain-grid20-seed130",
    Preset::Beginner,
    WeatherPreset::LightRain,
    20,
    130
);
golden_test!(
    golden_beg_light_grid20_seed131,
    "quick-Beginner-Light-rain-grid20-seed131",
    Preset::Beginner,
    WeatherPreset::LightRain,
    20,
    131
);
golden_test!(
    golden_beg_heavy_grid1_seed130,
    "quick-Beginner-Heavy-rain-grid1-seed130",
    Preset::Beginner,
    WeatherPreset::HeavyRain,
    1,
    130
);
golden_test!(
    golden_beg_heavy_grid1_seed131,
    "quick-Beginner-Heavy-rain-grid1-seed131",
    Preset::Beginner,
    WeatherPreset::HeavyRain,
    1,
    131
);
golden_test!(
    golden_beg_heavy_grid20_seed130,
    "quick-Beginner-Heavy-rain-grid20-seed130",
    Preset::Beginner,
    WeatherPreset::HeavyRain,
    20,
    130
);
golden_test!(
    golden_beg_heavy_grid20_seed131,
    "quick-Beginner-Heavy-rain-grid20-seed131",
    Preset::Beginner,
    WeatherPreset::HeavyRain,
    20,
    131
);

#[test]
fn golden_qualifying_advanced_dry_team0_seed130_slot8() {
    qualifying_golden(
        "qualifying-Advanced-Dry-team0-seed130-slot8",
        Preset::Advanced,
        WeatherPreset::Dry,
        0,
        130,
        8,
    );
}

#[test]
fn golden_qualifying_beginner_light_team3_seed131_slot15() {
    qualifying_golden(
        "qualifying-Beginner-Light-rain-team3-seed131-slot15",
        Preset::Beginner,
        WeatherPreset::LightRain,
        3,
        131,
        15,
    );
}
