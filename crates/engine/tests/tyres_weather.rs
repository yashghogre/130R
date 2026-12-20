//! Seam 1: headless tests for the five tyre Compounds, Tyre wear and the Dry,
//! Light rain and Heavy rain Weather presets through the public library API.

use std::path::Path;

use engine::SteeringCalibration;
use engine::car::{Compound, HIGH_WEAR_THRESHOLD, WeatherPreset, wear_grip_factor};
use engine::input::{ActionState, Preset};
use engine::session::{Session, SessionConfig, SessionSnapshot};
use engine::track::{TrackGeometry, TrackPack};

fn monza() -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks/monza.json");
    let pack = TrackPack::load(&path).expect("the shipped Monza pack loads and validates");
    TrackGeometry::new(pack)
}

fn config(preset: Preset, weather: WeatherPreset, compound: Compound) -> SessionConfig {
    SessionConfig {
        preset,
        calibration: SteeringCalibration::X,
        substeps: 4,
        seed: 130,
        weather,
        compound,
    }
}

// ---------------------------------------------------------------------------
// Scripted Beginner driver: pure-pursuit steering on the racing line with W
// held. Braking assist, automatic gearbox, Active Aero and energy are all
// automatic, so this driver also proves the Beginner aids still work.
// ---------------------------------------------------------------------------

const BEGINNER_LINE_USAGE: f64 = 0.75;
const DRIVER_LOOKAHEAD_S: f64 = 0.45;
const DRIVER_LOOKAHEAD_MIN_M: f64 = 7.0;
const DRIVER_LOOKAHEAD_MAX_M: f64 = 24.0;
const DRIVER_STEER_DEADBAND: f64 = 0.03;

struct BeginnerDriver {
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
}

impl BeginnerDriver {
    fn new(track: &TrackGeometry) -> Self {
        let pack = track.pack();
        let frames = track.samples().frames();
        Self {
            offsets: pack
                .racing_line
                .offset_m
                .iter()
                .map(|offset| offset * BEGINNER_LINE_USAGE)
                .collect(),
            frame_s: frames.iter().map(|frame| frame.s_m).collect(),
            length_m: track.length_m(),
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

    fn actions(&self, snapshot: &SessionSnapshot, track: &TrackGeometry) -> ActionState {
        let mut actions = ActionState::default().with(ActionState::THROTTLE, true);
        let speed = snapshot.speed_kmh / 3.6;
        let lookahead =
            (DRIVER_LOOKAHEAD_S * speed).clamp(DRIVER_LOOKAHEAD_MIN_M, DRIVER_LOOKAHEAD_MAX_M);
        let target_s = snapshot.s_m + lookahead;
        let frame = track.frame(target_s);
        let offset = self.racing_offset(target_s);
        let tx = frame.x + frame.left_x * offset;
        let tz = frame.z + frame.left_z * offset;
        let dx = tx - snapshot.x;
        let dz = tz - snapshot.z;
        let (sin_yaw, cos_yaw) = snapshot.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let curvature = 2.0 * eta.sin() / lookahead;
        let desired_angle = (engine::car::SPEC_WHEELBASE_M * curvature).atan();
        let desired_steer = (desired_angle / snapshot.steer_lock_rad.max(1e-6)).clamp(-1.0, 1.0);
        if desired_steer > snapshot.steer_input + DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired_steer < snapshot.steer_input - DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }
        actions
    }
}

/// What one scripted Beginner lap observed.
struct LapSample {
    lap_ms: u64,
    wear_after: f64,
}

/// Drives `laps` Beginner laps from rest on `track` with `weather` and the
/// requested `compound`, returning the finished session and one sample per lap.
fn beginner_laps(
    track: &TrackGeometry,
    weather: WeatherPreset,
    compound: Compound,
    laps: u32,
) -> (Session, Vec<LapSample>) {
    let driver = BeginnerDriver::new(track);
    let mut session = Session::new(track.clone(), config(Preset::Beginner, weather, compound));
    let mut samples = Vec::new();
    let max_ticks = 260_000u64 * u64::from(laps);
    while session.snapshot().tick < max_ticks && session.snapshot().lap <= laps {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, track);
        session.tick(actions);
        let after = session.snapshot();
        if let Some(lap_ms) = after.last_lap_ms
            && after.last_lap_ms != snapshot.last_lap_ms
        {
            samples.push(LapSample {
                lap_ms,
                wear_after: after.tyre_wear,
            });
        }
    }
    (session, samples)
}

/// Full-brake stop from 200 km/h on the Monza start straight, in world metres
/// driven, with canonical Advanced actions only.
fn braking_distance_from_200_m(
    track: &TrackGeometry,
    weather: WeatherPreset,
    compound: Compound,
) -> f64 {
    let mut session = Session::new(track.clone(), config(Preset::Advanced, weather, compound));
    let max_ticks = 200_000u64;
    let mut tick = 0u64;
    while session.snapshot().speed_kmh < 200.0 && tick < max_ticks {
        let snapshot = session.snapshot();
        let mut actions = ActionState::default();
        if !snapshot.wheelspin {
            // Half throttle is the traction-safe Advanced launch below 130 km/h.
            if snapshot.speed_kmh < 130.0 {
                actions = actions.with(ActionState::HALF_THROTTLE, true);
            } else {
                actions = actions.with(ActionState::THROTTLE, true);
            }
        }
        if snapshot.rpm > 12_500.0 && (1..8).contains(&snapshot.gear) {
            actions = actions.with(ActionState::SHIFT_UP, true);
        }
        session.tick(actions);
        tick += 1;
    }
    let start = session.snapshot();
    assert!(
        start.speed_kmh >= 200.0,
        "{weather:?}: car only reached {:.1} km/h in {tick} ticks",
        start.speed_kmh
    );
    assert!(
        !start.off_track,
        "{weather:?}: car left the track before reaching 200 km/h"
    );
    let (x0, z0) = (start.x, start.z);
    while session.snapshot().speed_kmh > 0.5 && tick < max_ticks {
        session.tick(ActionState::default().with(ActionState::BRAKE, true));
        tick += 1;
    }
    let end = session.snapshot();
    assert!(end.speed_kmh <= 0.5, "{weather:?}: car did not stop");
    (end.x - x0).hypot(end.z - z0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn compounds_have_distinct_grip_and_wear_rates() {
    assert_eq!(Compound::ALL.len(), 5);
    let fresh_grip: Vec<f64> = Compound::ALL.iter().map(|c| c.grip_scale()).collect();
    for pair in fresh_grip.windows(2) {
        assert!(
            pair[0] > pair[1],
            "grip should fall from soft to wet: {fresh_grip:?}"
        );
    }
    let wear: Vec<f64> = Compound::ALL.iter().map(|c| c.wear_rate_per_m()).collect();
    for (i, a) in wear.iter().enumerate() {
        assert!(*a > 0.0, "{} must wear", Compound::ALL[i].label());
        for (j, b) in wear.iter().enumerate().skip(i + 1) {
            assert!(
                (a - b).abs() > 1e-7,
                "{} and {} share a wear rate",
                Compound::ALL[i].label(),
                Compound::ALL[j].label()
            );
        }
    }
    assert!(
        wear[0] > wear[1] && wear[1] > wear[2],
        "soft > medium > hard wear: {wear:?}"
    );
    assert_eq!(Compound::default(), Compound::Medium);
    assert_eq!(WeatherPreset::default(), WeatherPreset::Dry);
    assert!(wear_grip_factor(0.0) > wear_grip_factor(HIGH_WEAR_THRESHOLD));
    assert!(wear_grip_factor(HIGH_WEAR_THRESHOLD) > wear_grip_factor(1.0));
    let labels: Vec<&str> = Compound::ALL.iter().map(|c| c.label()).collect();
    assert_eq!(labels, ["Soft", "Medium", "Hard", "Intermediate", "Wet"]);
}

#[test]
fn dry_compound_grip_and_wear_order_on_track() {
    let track = monza();
    let mut stops = Vec::new();
    for compound in Compound::DRY {
        let distance = braking_distance_from_200_m(&track, WeatherPreset::Dry, compound);
        stops.push((compound, distance));
    }
    let soft_stop = stops[0].1;
    let medium_stop = stops[1].1;
    let hard_stop = stops[2].1;
    assert!(
        soft_stop < medium_stop && medium_stop < hard_stop,
        "dry braking distance should order soft < medium < hard: {stops:?}"
    );

    let mut wears = Vec::new();
    for compound in Compound::DRY {
        let (session, samples) = beginner_laps(&track, WeatherPreset::Dry, compound, 1);
        let replay = session.replay_result();
        assert_eq!(samples.len(), 1, "{compound:?} should complete a lap");
        assert_eq!(replay.off_track_ticks, 0, "{compound:?} lap went off track");
        wears.push((compound, samples[0].wear_after));
    }
    let soft_wear = wears[0].1;
    let medium_wear = wears[1].1;
    let hard_wear = wears[2].1;
    assert!(
        soft_wear > medium_wear && medium_wear > hard_wear && hard_wear > 0.0,
        "one-lap Tyre wear should order soft > medium > hard: {wears:?}"
    );
}

#[test]
fn tyre_wear_builds_over_laps_lowers_grip_and_raises_lap_time_with_hud_warning() {
    let track = monza();
    let driver = BeginnerDriver::new(&track);
    let mut session = Session::new(
        track.clone(),
        config(Preset::Beginner, WeatherPreset::Dry, Compound::Soft),
    );
    assert_eq!(session.snapshot().compound, Compound::Soft);
    assert_eq!(session.snapshot().weather, WeatherPreset::Dry);
    assert_eq!(session.snapshot().tyre_wear, 0.0);
    assert!(!session.snapshot().high_wear_warning);

    // Drive four laps and record lap times, wear and the exact tick the
    // high-wear warning first appears.
    let mut lap_times: Vec<u64> = Vec::new();
    let mut wear_after_lap: Vec<f64> = Vec::new();
    let mut lap_end_ticks: Vec<u64> = Vec::new();
    let mut warning_first_tick: Option<u64> = None;
    let mut previous_warning = false;
    let mut previous_wear = 0.0;
    let max_ticks = 1_100_000u64;
    while session.snapshot().lap <= 4 && session.snapshot().tick < max_ticks {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, &track);
        session.tick(actions);
        let after = session.snapshot();
        assert!(
            after.tyre_wear >= previous_wear - 1e-12,
            "Tyre wear must never fall during a session"
        );
        previous_wear = after.tyre_wear;
        if after.high_wear_warning && !previous_warning {
            assert!(
                warning_first_tick.is_none(),
                "the high-wear warning should be raised once"
            );
            warning_first_tick = Some(after.tick);
            assert!(
                after.tyre_wear >= HIGH_WEAR_THRESHOLD,
                "warning raised at wear {:.3} below the threshold {HIGH_WEAR_THRESHOLD}",
                after.tyre_wear
            );
        }
        if !previous_warning && after.tyre_wear < HIGH_WEAR_THRESHOLD {
            assert!(
                !after.high_wear_warning,
                "warning raised early at wear {:.3}",
                after.tyre_wear
            );
        }
        if after.tyre_wear >= HIGH_WEAR_THRESHOLD {
            assert!(
                after.high_wear_warning,
                "warning missing at wear {:.3}",
                after.tyre_wear
            );
        }
        previous_warning = after.high_wear_warning;
        if let Some(lap_ms) = after.last_lap_ms
            && after.last_lap_ms != snapshot.last_lap_ms
        {
            lap_times.push(lap_ms);
            wear_after_lap.push(after.tyre_wear);
            lap_end_ticks.push(after.tick);
        }
    }
    let end = session.snapshot();
    assert_eq!(session.replay_result().off_track_ticks, 0);
    assert_eq!(lap_times.len(), 4, "four laps should complete");

    // Tyre wear grows lap over lap and grip falls with it.
    for pair in wear_after_lap.windows(2) {
        assert!(
            pair[1] > pair[0],
            "wear should grow over laps: {wear_after_lap:?}"
        );
    }
    assert!(
        wear_grip_factor(wear_after_lap[3]) < wear_grip_factor(wear_after_lap[0]),
        "more wear must leave less grip"
    );

    // Flying laps get slower as the tyres wear: lap 4 (worn) is slower than
    // lap 2 (nearly fresh), and wear costs real lap time.
    assert!(
        lap_times[3] > lap_times[1] + 500,
        "worn lap 4 ({}) should be clearly slower than lap 2 ({}): {lap_times:?}",
        lap_times[3],
        lap_times[1]
    );
    assert!(
        lap_times[2] > lap_times[1],
        "lap times should rise: {lap_times:?}"
    );

    // The warning crossed the threshold during lap 3 (two laps wear ~45%, so
    // 50% is reached early in lap 3) and is still raised at the end.
    let tick = warning_first_tick.expect("high-wear warning should appear within four laps");
    assert!(
        tick > lap_end_ticks[1] && tick <= lap_end_ticks[2],
        "warning at tick {tick} should fall in lap 3 (ticks {}..={}): wear {wear_after_lap:?}",
        lap_end_ticks[1],
        lap_end_ticks[2]
    );
    assert!(end.high_wear_warning);
    assert!(end.tyre_wear > HIGH_WEAR_THRESHOLD);
    // The threshold is a real boundary: wear after lap 2 is below it.
    assert!(wear_after_lap[1] < HIGH_WEAR_THRESHOLD);
    assert!(wear_after_lap[2] > HIGH_WEAR_THRESHOLD);
}

#[test]
fn wet_weather_presets_force_compounds_and_lengthen_braking() {
    let track = monza();

    // Dry keeps a chosen dry Compound (default medium); wet presets force
    // intermediates or wets for every car, whatever was requested.
    let default_config = SessionConfig::default();
    assert_eq!(default_config.weather, WeatherPreset::Dry);
    let default_session = Session::new(track.clone(), default_config);
    assert_eq!(default_session.snapshot().weather, WeatherPreset::Dry);
    assert_eq!(default_session.snapshot().compound, Compound::Medium);
    for (weather, requested, fitted) in [
        (WeatherPreset::Dry, Compound::Soft, Compound::Soft),
        (WeatherPreset::Dry, Compound::Medium, Compound::Medium),
        (WeatherPreset::Dry, Compound::Hard, Compound::Hard),
        (WeatherPreset::Dry, Compound::Intermediate, Compound::Medium),
        (WeatherPreset::Dry, Compound::Wet, Compound::Medium),
        (
            WeatherPreset::LightRain,
            Compound::Soft,
            Compound::Intermediate,
        ),
        (
            WeatherPreset::LightRain,
            Compound::Hard,
            Compound::Intermediate,
        ),
        (WeatherPreset::HeavyRain, Compound::Soft, Compound::Wet),
        (WeatherPreset::HeavyRain, Compound::Hard, Compound::Wet),
    ] {
        let session = Session::new(track.clone(), config(Preset::Advanced, weather, requested));
        let snapshot = session.snapshot();
        assert_eq!(snapshot.weather, weather);
        assert_eq!(
            snapshot.compound, fitted,
            "{weather:?} with requested {requested:?} should fit {fitted:?}"
        );
        assert_eq!(session.config().compound, fitted);
    }

    // Weather presets scale grip down and lengthen braking from 200 km/h.
    assert!(WeatherPreset::Dry.grip_scale() > WeatherPreset::LightRain.grip_scale());
    assert!(WeatherPreset::LightRain.grip_scale() > WeatherPreset::HeavyRain.grip_scale());
    let dry = braking_distance_from_200_m(&track, WeatherPreset::Dry, Compound::Medium);
    let light = braking_distance_from_200_m(&track, WeatherPreset::LightRain, Compound::Medium);
    let heavy = braking_distance_from_200_m(&track, WeatherPreset::HeavyRain, Compound::Medium);
    assert!(
        dry < light && light < heavy,
        "braking distance should order Dry < Light rain < Heavy rain: {dry:.1} m, {light:.1} m, {heavy:.1} m"
    );
    assert!(
        light > dry * 1.15 && heavy > light * 1.1,
        "wet braking should be clearly longer: {dry:.1} m, {light:.1} m, {heavy:.1} m"
    );
}

#[test]
fn weather_stays_fixed_and_beginner_aids_still_work_in_wet_conditions() {
    let track = monza();
    for (weather, requested, fitted) in [
        (
            WeatherPreset::LightRain,
            Compound::Hard,
            Compound::Intermediate,
        ),
        (WeatherPreset::HeavyRain, Compound::Soft, Compound::Wet),
    ] {
        let driver = BeginnerDriver::new(&track);
        let mut session = Session::new(track.clone(), config(Preset::Beginner, weather, requested));
        let first = session.snapshot();
        assert_eq!(first.weather, weather);
        assert_eq!(first.compound, fitted);
        let mut max_gear = 1i8;
        let mut assist_brake_ticks = 0u32;
        let max_ticks = 260_000u64;
        while session.snapshot().lap <= 1 && session.snapshot().tick < max_ticks {
            let snapshot = session.snapshot();
            assert_eq!(snapshot.weather, weather, "weather must stay fixed");
            assert_eq!(snapshot.compound, fitted, "compound must stay fixed");
            let actions = driver.actions(&snapshot, &track);
            session.tick(actions);
            let after = session.snapshot();
            max_gear = max_gear.max(after.gear);
            if after.assist_brake > 0.0 {
                assist_brake_ticks += 1;
            }
        }
        let end = session.snapshot();
        let replay = session.replay_result();
        assert_eq!(end.lap, 2, "{weather:?}: Beginner lap should complete");
        assert_eq!(
            replay.off_track_ticks, 0,
            "{weather:?}: Beginner lap should stay on track"
        );
        assert_eq!(replay.resets, 0);
        assert!(
            max_gear >= 4,
            "{weather:?}: automatic gearbox should climb gears, reached {max_gear}"
        );
        assert!(
            assist_brake_ticks > 1000,
            "{weather:?}: braking assist should brake for corners, {assist_brake_ticks} ticks"
        );
        assert!(
            end.tyre_wear > 0.0,
            "{weather:?}: wet Tyre wear should build over the lap"
        );
    }
}

#[test]
fn beginner_lap_times_order_compounds_and_weather() {
    let track = monza();
    // Dry compounds: more grip gives a faster clean lap.
    let mut dry_laps = Vec::new();
    for compound in Compound::DRY {
        let (session, samples) = beginner_laps(&track, WeatherPreset::Dry, compound, 1);
        assert_eq!(session.replay_result().off_track_ticks, 0);
        dry_laps.push((compound, samples[0].lap_ms));
    }
    assert!(
        dry_laps[0].1 < dry_laps[1].1 && dry_laps[1].1 < dry_laps[2].1,
        "dry Beginner lap times should order soft < medium < hard: {dry_laps:?}"
    );
    // Wet presets are slower than the dry laps.
    let (light_session, light_samples) =
        beginner_laps(&track, WeatherPreset::LightRain, Compound::Medium, 1);
    let (heavy_session, heavy_samples) =
        beginner_laps(&track, WeatherPreset::HeavyRain, Compound::Medium, 1);
    assert_eq!(light_session.replay_result().off_track_ticks, 0);
    assert_eq!(heavy_session.replay_result().off_track_ticks, 0);
    let (soft_lap, hard_lap) = (dry_laps[0].1, dry_laps[2].1);
    let light_lap = light_samples[0].lap_ms;
    let heavy_lap = heavy_samples[0].lap_ms;
    assert!(
        light_lap > hard_lap && heavy_lap > light_lap,
        "wet laps should be slower: soft {soft_lap}, medium {}, hard {hard_lap}, light rain {light_lap}, heavy rain {heavy_lap}",
        dry_laps[1].1
    );
}
