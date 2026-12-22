//! Seam 1: headless tests for pit stops, the pit limiter, Pit Assist and Aero
//! damage through the public session API (Monza track pack).

use std::path::Path;

use engine::SteeringCalibration;
use engine::car::{
    AERO_DAMAGE_HEAVY_IMPACT_MS, AERO_DAMAGE_MIN_IMPACT_MS, Compound, ImpactSeverity,
    SPEC_WHEELBASE_M, WeatherPreset,
};
use engine::input::{ActionState, Preset};
use engine::log::{InputLog, TrackId};
use engine::mfd::MfdPage;
use engine::session::{
    PIT_BOX_HALF_LENGTH_M, PIT_STOP_TICKS, PitPhase, Session, SessionConfig, SessionSnapshot,
    replay_log,
};
use engine::sim::DEFAULT_SUBSTEPS;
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
// Scripted Beginner driver: pure-pursuit steering on the racing line with
// throttle held; braking assist, automatic gearbox, Active Aero and energy
// are automatic. With `pit_entry` it steers for the pit lane path instead of
// the racing line so the car crosses into the lane at Monza's pit entry.
// ---------------------------------------------------------------------------

const BEGINNER_LINE_USAGE: f64 = 0.75;
const DRIVER_LOOKAHEAD_S: f64 = 0.45;
const DRIVER_LOOKAHEAD_MIN_M: f64 = 7.0;
const DRIVER_LOOKAHEAD_MAX_M: f64 = 24.0;
const DRIVER_STEER_DEADBAND: f64 = 0.03;
/// How far before Monza's pit entry station the driver starts steering for
/// the pit lane, metres.
const PIT_ENTRY_APPROACH_M: f64 = 130.0;
/// Planning deceleration of the scripted clean pit approach to the lane
/// limit, m/s^2.
const PIT_APPROACH_DECEL_MS2: f64 = 9.0;
/// Speed margin around the approach target before pedals move, m/s.
const PIT_APPROACH_SPEED_MARGIN_MS: f64 = 0.35;

struct BeginnerDriver {
    offsets: Vec<f64>,
    frame_s: Vec<f64>,
    length_m: f64,
    entry_s_m: f64,
    pit_lane_length_m: f64,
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
            entry_s_m: pack.pit_lane.entry_s_m,
            pit_lane_length_m: track.pit_lane_samples().length_m(),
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

    fn steer_bits(
        &self,
        snapshot: &SessionSnapshot,
        tx: f64,
        tz: f64,
        fallback_lookahead: f64,
    ) -> ActionState {
        let mut actions = ActionState::default();
        let dx = tx - snapshot.x;
        let dz = tz - snapshot.z;
        let (sin_yaw, cos_yaw) = snapshot.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let distance = dx.hypot(dz).max(fallback_lookahead);
        let curvature = 2.0 * eta.sin() / distance;
        let desired_angle = (SPEC_WHEELBASE_M * curvature).atan();
        let desired_steer = (desired_angle / snapshot.steer_lock_rad.max(1e-6)).clamp(-1.0, 1.0);
        if desired_steer > snapshot.steer_input + DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired_steer < snapshot.steer_input - DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }
        actions
    }

    fn actions(
        &self,
        snapshot: &SessionSnapshot,
        track: &TrackGeometry,
        pit_entry: bool,
    ) -> ActionState {
        if pit_entry {
            let delta = if snapshot.s_m >= self.entry_s_m - self.length_m * 0.5 {
                snapshot.s_m - self.entry_s_m
            } else {
                snapshot.s_m + self.length_m - self.entry_s_m
            };
            let lane_s = (delta + 18.0).clamp(0.0, self.pit_lane_length_m);
            let frame = track.pit_lane_frame(lane_s);
            let mut actions = self.steer_bits(snapshot, frame.x, frame.z, DRIVER_LOOKAHEAD_MIN_M);
            // Slow to the pit lane limit by the entry line: the clean pit
            // entry a driver makes before handing over to Pit Assist.
            let limit_ms = track.pit_lane_speed_limit_kmh() / 3.6;
            let to_entry = (-delta).max(0.0);
            let target_ms = if delta < 0.0 {
                (limit_ms * limit_ms + 2.0 * PIT_APPROACH_DECEL_MS2 * to_entry).sqrt()
            } else {
                limit_ms
            };
            let speed_ms = snapshot.speed_kmh / 3.6;
            if speed_ms < target_ms - PIT_APPROACH_SPEED_MARGIN_MS {
                actions = actions.with(ActionState::THROTTLE, true);
            } else if speed_ms > target_ms + PIT_APPROACH_SPEED_MARGIN_MS {
                actions = actions.with(ActionState::BRAKE, true);
            }
            return actions;
        }
        let speed = snapshot.speed_kmh / 3.6;
        let lookahead =
            (DRIVER_LOOKAHEAD_S * speed).clamp(DRIVER_LOOKAHEAD_MIN_M, DRIVER_LOOKAHEAD_MAX_M);
        let target_s = snapshot.s_m + lookahead;
        let frame = track.frame(target_s);
        let offset = self.racing_offset(target_s);
        let tx = frame.x + frame.left_x * offset;
        let tz = frame.z + frame.left_z * offset;
        self.steer_bits(snapshot, tx, tz, lookahead)
            .with(ActionState::THROTTLE, true)
    }

    fn approaching_pit_entry(&self, snapshot: &SessionSnapshot) -> bool {
        let delta = snapshot.s_m - self.entry_s_m;
        snapshot.pit_phase == PitPhase::OnTrack && (-PIT_ENTRY_APPROACH_M..=60.0).contains(&delta)
    }
}

struct PitRun {
    session: Session,
    in_lane_tick: Option<u64>,
    stopped_tick: Option<u64>,
    released_tick: Option<u64>,
    rejoined_tick: Option<u64>,
    wear_before_stop: f64,
    wear_at_completion: f64,
    speed_max_in_lane_kmh: f64,
}

/// Drives the scripted Beginner Monza session. With `pit_entry` it steers
/// into the pit lane at the end of lap 1 and lets Pit Assist run the stop and
/// release (passing player throttle and steering keys while assisted to prove
/// they are overridden). Returns when the car has rejoined the circuit after
/// the stop, or when `laps` laps are complete without pitting.
fn beginner_run(
    track: &TrackGeometry,
    compound: Compound,
    pit_entry: bool,
    chosen_pit_compound: Option<Compound>,
    laps: u32,
) -> PitRun {
    let driver = BeginnerDriver::new(track);
    let mut session = Session::new(
        track.clone(),
        config(Preset::Beginner, WeatherPreset::Dry, compound),
    );
    if let Some(chosen) = chosen_pit_compound {
        session.set_pit_compound(chosen);
    }
    let max_ticks = 260_000u64 * u64::from(laps);
    let mut run = PitRun {
        session,
        in_lane_tick: None,
        stopped_tick: None,
        released_tick: None,
        rejoined_tick: None,
        wear_before_stop: 0.0,
        wear_at_completion: 0.0,
        speed_max_in_lane_kmh: 0.0,
    };
    let mut saw_lane = false;
    loop {
        let snapshot = run.session.snapshot();
        if snapshot.tick >= max_ticks {
            break;
        }
        if !pit_entry && snapshot.lap > laps {
            break;
        }
        let in_lane = snapshot.pit_phase != PitPhase::OnTrack;
        let entering = pit_entry
            && snapshot.lap == 1
            && snapshot.pit_phase == PitPhase::OnTrack
            && driver.approaching_pit_entry(&snapshot);
        let actions = if in_lane {
            // Player keys are ignored: Pit Assist owns the car in the lane.
            ActionState::default()
                .with(ActionState::THROTTLE, true)
                .with(ActionState::STEER_LEFT, true)
        } else if entering || (pit_entry && snapshot.lap > 1) {
            driver.actions(&snapshot, track, entering)
        } else {
            driver.actions(&snapshot, track, false)
        };
        run.session.tick(actions);
        let after = run.session.snapshot();
        if after.pit_phase != PitPhase::OnTrack {
            saw_lane = true;
            run.speed_max_in_lane_kmh = run.speed_max_in_lane_kmh.max(after.speed_kmh);
        }
        if run.in_lane_tick.is_none() && after.pit_phase == PitPhase::InLane {
            run.in_lane_tick = Some(after.tick);
        }
        if run.stopped_tick.is_none() && after.pit_phase == PitPhase::Stopped {
            run.stopped_tick = Some(after.tick);
            run.wear_before_stop = after.tyre_wear;
        }
        if run.released_tick.is_none()
            && run.stopped_tick.is_some()
            && after.pit_phase == PitPhase::Released
        {
            run.released_tick = Some(after.tick);
            run.wear_at_completion = after.tyre_wear;
        }
        if saw_lane && after.pit_phase == PitPhase::OnTrack {
            run.rejoined_tick = Some(after.tick);
            if pit_entry {
                break;
            }
        }
        if !pit_entry && after.lap > laps {
            break;
        }
    }
    run
}

/// Drives two clean Beginner laps and returns the tick at which lap 3 starts.
fn beginner_clean_laps_ticks(track: &TrackGeometry, compound: Compound) -> u64 {
    let driver = BeginnerDriver::new(track);
    let mut session = Session::new(
        track.clone(),
        config(Preset::Beginner, WeatherPreset::Dry, compound),
    );
    loop {
        let snapshot = session.snapshot();
        if snapshot.lap > 2 {
            return snapshot.tick;
        }
        let actions = driver.actions(&snapshot, track, false);
        session.tick(actions);
    }
}

// ---------------------------------------------------------------------------
// Advanced manual pit driver: pure-pursuit steering onto and along the lane
// path, manual shifts, braking for the speed limit and the box, the limiter
// key and the release. Placed just before the pit entry by `place_car`.
// ---------------------------------------------------------------------------

const ADVANCED_BRAKE_DECEL_MS2: f64 = 9.0;
const ADVANCED_SPEED_MARGIN_MS: f64 = 0.35;

struct ManualPitDriver {
    entry_s_m: f64,
    length_m: f64,
    pit_lane_length_m: f64,
    box_lane_s_m: f64,
    limit_ms: f64,
    toggled_on: bool,
    toggled_off: bool,
}

impl ManualPitDriver {
    fn new(track: &TrackGeometry, box_slot: u8) -> Self {
        Self {
            entry_s_m: track.pack().pit_lane.entry_s_m,
            length_m: track.length_m(),
            pit_lane_length_m: track.pit_lane_samples().length_m(),
            box_lane_s_m: track.pit_box_lane_s_m(box_slot).expect("box exists"),
            limit_ms: track.pit_lane_speed_limit_kmh() / 3.6,
            toggled_on: false,
            toggled_off: false,
        }
    }

    fn actions(&mut self, snapshot: &SessionSnapshot, track: &TrackGeometry) -> ActionState {
        let mut actions = ActionState::default();
        let speed = snapshot.speed_kmh / 3.6;
        let in_lane = snapshot.pit_phase != PitPhase::OnTrack;
        let lane = track.project_pit_lane(snapshot.x, snapshot.z);

        // Toggle the limiter on before pit entry and off after rejoining.
        if !in_lane && !self.toggled_on {
            let to_entry = (self.entry_s_m - snapshot.s_m).rem_euclid(self.length_m);
            if to_entry <= 70.0 {
                actions = actions.with(ActionState::PIT_LIMITER, true);
                self.toggled_on = true;
            }
        }
        if in_lane {
            self.toggled_on = true;
        }
        if self.toggled_on
            && !self.toggled_off
            && !in_lane
            && snapshot.pit_phase == PitPhase::OnTrack
            && snapshot.lap > 1
        {
            actions = actions.with(ActionState::PIT_LIMITER, true);
            self.toggled_off = true;
        }

        // Steering: follow the lane path ahead; before the lane, aim at the
        // lane path point around the entry.
        let target_s = if in_lane {
            let lookahead =
                (DRIVER_LOOKAHEAD_S * speed).clamp(DRIVER_LOOKAHEAD_MIN_M, DRIVER_LOOKAHEAD_MAX_M);
            (lane.lane_s_m + lookahead).min(self.pit_lane_length_m)
        } else {
            let delta = if snapshot.s_m >= self.entry_s_m - self.length_m * 0.5 {
                snapshot.s_m - self.entry_s_m
            } else {
                snapshot.s_m + self.length_m - self.entry_s_m
            };
            (delta + 15.0).clamp(0.0, self.pit_lane_length_m)
        };
        let frame = track.pit_lane_frame(target_s);
        let dx = frame.x - snapshot.x;
        let dz = frame.z - snapshot.z;
        let (sin_yaw, cos_yaw) = snapshot.yaw.sin_cos();
        let x_t = dx * cos_yaw + dz * sin_yaw;
        let y_t = -dx * sin_yaw + dz * cos_yaw;
        let eta = y_t.atan2(x_t);
        let distance = dx.hypot(dz).max(DRIVER_LOOKAHEAD_MIN_M);
        let curvature = 2.0 * eta.sin() / distance;
        let desired_angle = (SPEC_WHEELBASE_M * curvature).atan();
        let desired_steer = (desired_angle / snapshot.steer_lock_rad.max(1e-6)).clamp(-1.0, 1.0);
        if desired_steer > snapshot.steer_input + DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_LEFT, true);
        } else if desired_steer < snapshot.steer_input - DRIVER_STEER_DEADBAND {
            actions = actions.with(ActionState::STEER_RIGHT, true);
        }

        // Gearbox: manual shifts.
        if snapshot.gear >= 1 && snapshot.gear < 8 && snapshot.rpm > 11_500.0 {
            actions = actions.with(ActionState::SHIFT_UP, true);
        } else if snapshot.gear > 1 && snapshot.rpm < 6_500.0 && snapshot.gear <= 8 {
            actions = actions.with(ActionState::SHIFT_DOWN, true);
        }

        // Target speed: pit limit and box stop in the lane; slow to the limit
        // on the approach before entry.
        let target_ms = match snapshot.pit_phase {
            PitPhase::OnTrack => {
                let to_entry = (self.entry_s_m - snapshot.s_m).rem_euclid(self.length_m);
                if to_entry < 150.0 {
                    (self.limit_ms * self.limit_ms + 2.0 * ADVANCED_BRAKE_DECEL_MS2 * to_entry)
                        .sqrt()
                } else {
                    200.0
                }
            }
            PitPhase::InLane => {
                let distance = (self.box_lane_s_m - lane.lane_s_m).max(0.0);
                (2.0 * ADVANCED_BRAKE_DECEL_MS2 * distance)
                    .sqrt()
                    .min(self.limit_ms)
            }
            PitPhase::Stopped => 0.0,
            PitPhase::Released => self.limit_ms,
        };
        if snapshot.pit_phase == PitPhase::Stopped || speed > target_ms + ADVANCED_SPEED_MARGIN_MS {
            actions = actions.with(ActionState::BRAKE, true);
        } else if speed < target_ms - ADVANCED_SPEED_MARGIN_MS {
            actions = actions.with(ActionState::THROTTLE, true);
        }
        actions
    }
}

struct ManualPitRun {
    session: Session,
    limiter_on_seen: bool,
    limiter_off_after_release: bool,
    lane_speed_max_kmh: f64,
    stopped_tick: Option<u64>,
    released_tick: Option<u64>,
    wear_before_stop: f64,
    wear_at_completion: f64,
    rejoined_tick: Option<u64>,
    stopped_in_box: bool,
    box_s_m: f64,
    box_lane_s_m: f64,
}

fn advanced_manual_pit_run(track: &TrackGeometry) -> ManualPitRun {
    let slot = engine::DEFAULT_PIT_BOX_SLOT;
    let box_slot = track.pit_box(slot).expect("default box exists").clone();
    let mut session = Session::new(
        track.clone(),
        config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
    );
    session.set_pit_compound(Compound::Hard);
    // Heavy damage before the stop: the stop must repair it.
    assert_eq!(session.apply_car_impact(20.0), Some(ImpactSeverity::Heavy));
    // Place the car on the track 80 m before the pit entry at 75 km/h in 4th.
    let start_s = track.pack().pit_lane.entry_s_m - 80.0;
    let frame = track.frame(start_s);
    let yaw = frame.tangent_z.atan2(frame.tangent_x);
    session.place_car(frame.x, frame.z, yaw, 75.0 / 3.6, 4);
    let mut driver = ManualPitDriver::new(track, slot);
    let mut run = ManualPitRun {
        session,
        limiter_on_seen: false,
        limiter_off_after_release: false,
        lane_speed_max_kmh: 0.0,
        stopped_tick: None,
        released_tick: None,
        wear_before_stop: 0.0,
        wear_at_completion: 0.0,
        rejoined_tick: None,
        stopped_in_box: false,
        box_s_m: box_slot.s_m,
        box_lane_s_m: track.pit_box_lane_s_m(slot).expect("box lane station"),
    };
    let max_ticks = 40_000u64;
    let mut saw_lane = false;
    while run.session.snapshot().tick < max_ticks {
        let snapshot = run.session.snapshot();
        let actions = driver.actions(&snapshot, track);
        run.session.tick(actions);
        let after = run.session.snapshot();
        if after.pit_limiter_on && after.pit_phase != PitPhase::OnTrack {
            run.limiter_on_seen = true;
            run.lane_speed_max_kmh = run.lane_speed_max_kmh.max(after.speed_kmh);
        }
        if after.pit_phase != PitPhase::OnTrack {
            saw_lane = true;
        }
        if run.stopped_tick.is_none() && after.pit_phase == PitPhase::Stopped {
            run.stopped_tick = Some(after.tick);
            run.wear_before_stop = after.tyre_wear;
            let length = track.length_m();
            let diff = (after.s_m - run.box_s_m).abs();
            let along = diff.min(length - diff);
            let lane = track.project_pit_lane(after.x, after.z);
            run.stopped_in_box = along <= PIT_BOX_HALF_LENGTH_M
                && (lane.lane_s_m - run.box_lane_s_m).abs() <= 1.5
                && after.speed_kmh <= 1.0;
        }
        if run.released_tick.is_none()
            && run.stopped_tick.is_some()
            && after.pit_phase == PitPhase::Released
        {
            run.released_tick = Some(after.tick);
            run.wear_at_completion = after.tyre_wear;
        }
        if saw_lane && after.pit_phase == PitPhase::OnTrack {
            if run.rejoined_tick.is_none() {
                run.rejoined_tick = Some(after.tick);
            }
            if !after.pit_limiter_on && driver.toggled_off {
                // Limiter is off after rejoining the circuit.
                run.limiter_off_after_release = true;
                break;
            }
        }
    }
    run
}

// ---------------------------------------------------------------------------
// Tests: pit stops
// ---------------------------------------------------------------------------

#[test]
fn beginner_pit_assist_stops_in_box_fits_chosen_compound_resets_wear_and_repairs_damage() {
    let track = monza();
    let driver = BeginnerDriver::new(&track);
    // Start a fresh session manually so damage and the chosen pit Compound are
    // set before the scripted lap drives into the box.
    let mut session = Session::new(
        track.clone(),
        config(Preset::Beginner, WeatherPreset::Dry, Compound::Soft),
    );
    assert_eq!(session.apply_car_impact(20.0), Some(ImpactSeverity::Heavy));
    assert!(session.snapshot().aero_damage.front_wing && session.snapshot().aero_damage.floor);
    // Pick Hard for the stop through the MFD Pit page: open, Tab four times
    // from Brakes to Pit, then adjust up twice (Soft -> Medium -> Hard).
    let tap = |bit: u32| ActionState::default().with(bit, true);
    session.tick(tap(ActionState::MFD_OPEN));
    for _ in 0..4 {
        session.tick(tap(ActionState::MFD_NEXT_PAGE));
    }
    assert_eq!(session.snapshot().mfd.page, MfdPage::Pit);
    session.tick(tap(ActionState::MFD_ADJUST_UP));
    session.tick(tap(ActionState::MFD_ADJUST_UP));
    assert_eq!(session.snapshot().pit_compound, Compound::Hard);
    session.tick(tap(ActionState::MFD_OPEN));
    assert!(!session.snapshot().mfd.open);

    let mut in_lane_tick = None;
    let mut stopped_tick = None;
    let mut released_tick = None;
    let mut rejoined_tick = None;
    let mut wear_before_stop = 0.0;
    let mut min_remaining_ms = u64::MAX;
    let mut max_remaining_ms = 0;
    let mut wear_at_completion = None;
    let mut compound_at_completion = None;
    let mut damage_at_completion = None;
    let mut limiter_during_lane = true;
    let mut max_lane_speed_kmh = 0.0_f64;
    let mut max_ribbon_exit_speed_kmh = 0.0_f64;
    let mut saw_lane = false;
    let box_slot = session.snapshot().pit_box_slot;
    let box_s_m = track.pit_box(box_slot).expect("player box exists").s_m;
    let length = track.length_m();
    let max_ticks = 120_000u64;
    while session.snapshot().tick < max_ticks {
        let snapshot = session.snapshot();
        let in_lane = snapshot.pit_phase != PitPhase::OnTrack;
        let entering = snapshot.lap == 1
            && snapshot.pit_phase == PitPhase::OnTrack
            && driver.approaching_pit_entry(&snapshot);
        let actions = if in_lane {
            // Player throttle and steering are ignored while Pit Assist drives.
            ActionState::default()
                .with(ActionState::THROTTLE, true)
                .with(ActionState::STEER_LEFT, true)
        } else {
            driver.actions(&snapshot, &track, entering)
        };
        session.tick(actions);
        let after = session.snapshot();
        if after.pit_phase != PitPhase::OnTrack {
            saw_lane = true;
            max_lane_speed_kmh = max_lane_speed_kmh.max(after.speed_kmh);
            if !track.is_on_track(after.s_m, after.d_m) {
                max_ribbon_exit_speed_kmh = max_ribbon_exit_speed_kmh.max(after.speed_kmh);
            }
            if !after.pit_limiter_on {
                limiter_during_lane = false;
            }
        }
        if in_lane_tick.is_none() && after.pit_phase == PitPhase::InLane {
            in_lane_tick = Some(after.tick);
        }
        if after.pit_phase == PitPhase::Stopped {
            if stopped_tick.is_none() {
                stopped_tick = Some(after.tick);
                wear_before_stop = after.tyre_wear;
            }
            min_remaining_ms = min_remaining_ms.min(after.pit_stop_remaining_ms);
            max_remaining_ms = max_remaining_ms.max(after.pit_stop_remaining_ms);
            assert!(
                after.speed_kmh <= 1.0,
                "car must be stationary during the stop, {:.2} km/h",
                after.speed_kmh
            );
            assert_eq!(after.compound, Compound::Soft, "old tyres until released");
            assert!(after.aero_damage.is_damaged(), "damage until released");
        }
        if released_tick.is_none()
            && stopped_tick.is_some()
            && after.pit_phase == PitPhase::Released
        {
            released_tick = Some(after.tick);
            wear_at_completion = Some(after.tyre_wear);
            compound_at_completion = Some(after.compound);
            damage_at_completion = Some(after.aero_damage);
        }
        if saw_lane && after.pit_phase == PitPhase::OnTrack {
            rejoined_tick = Some(after.tick);
            break;
        }
    }

    assert!(in_lane_tick.is_some(), "car should enter the pit lane");
    assert!(stopped_tick.is_some(), "Pit Assist should stop in its box");
    let stopped_tick = stopped_tick.expect("stopped tick");
    let released_tick = released_tick.expect("Pit Assist should release the car");
    let rejoined_tick = rejoined_tick.expect("car should rejoin the circuit");

    // The stop happened in the player's own box and lasted 2 s.
    assert_eq!(box_slot, engine::DEFAULT_PIT_BOX_SLOT);
    assert!(
        (max_remaining_ms as f64 / 1000.0) <= engine::PIT_STOP_TIME_S + 0.01
            && (min_remaining_ms as f64 / 1000.0) >= 0.0,
        "stop countdown should start at PIT_STOP_TIME_S ({:.1}) and reach 0: max {max_remaining_ms} ms, min {min_remaining_ms} ms",
        engine::PIT_STOP_TIME_S
    );
    assert_eq!(
        released_tick - stopped_tick,
        u64::from(PIT_STOP_TICKS),
        "stationary stop should last exactly {PIT_STOP_TICKS} ticks"
    );

    // Fresh tyres: the chosen Hard Compound is fitted and Tyre wear resets.
    assert!(
        wear_before_stop > 0.15,
        "the lap should build Tyre wear before the stop, got {wear_before_stop:.4}"
    );
    assert_eq!(compound_at_completion, Some(Compound::Hard));
    assert!(
        wear_at_completion.is_some_and(|wear| (0.0..1e-6).contains(&wear)),
        "a fresh set resets Tyre wear to zero (one release tick of creep is within 1e-6), got {wear_at_completion:?}"
    );
    assert_eq!(
        damage_at_completion,
        Some(engine::AeroDamage::default()),
        "the pit stop repairs all Aero damage"
    );

    // Pit Assist held the limiter. The clean entry slows to the lane limit
    // before the entry line, and the car stays at or below the limit on the
    // pit lane tarmac.
    assert!(
        limiter_during_lane,
        "Pit Assist engages the limiter in lane"
    );
    let end = session.snapshot();
    assert!(
        max_lane_speed_kmh <= end.pit_limit_kmh + 3.5,
        "lane speed should stay near the {:.0} km/h limit, peaked at {max_lane_speed_kmh:.1}",
        end.pit_limit_kmh
    );
    assert!(
        max_ribbon_exit_speed_kmh <= end.pit_limit_kmh + 0.6,
        "on the pit lane tarmac speed should stay at or under the limit, peaked at {max_ribbon_exit_speed_kmh:.1}"
    );

    // Back on the circuit: Pit Assist released the limiter and the car is on
    // the track ribbon, with the stop completed on lap 2.
    assert_eq!(end.pit_phase, PitPhase::OnTrack);
    assert!(!end.pit_limiter_on);
    assert!(!end.off_track);
    let (left, right) = track.width_at(end.s_m);
    assert!(
        end.d_m <= left && end.d_m >= -right,
        "car should be back inside the track width, d = {:.2} m",
        end.d_m
    );
    assert!(
        end.lap >= 2,
        "crossing the line in the pit lane completes lap 1"
    );
    let _ = (rejoined_tick, box_s_m, length);
}

#[test]
fn pit_stop_run_replays_deterministically_from_the_canonical_action_log() {
    let track = monza();
    let driver = BeginnerDriver::new(&track);
    let mut session = Session::new(
        track.clone(),
        config(Preset::Beginner, WeatherPreset::Dry, Compound::Soft),
    );
    let mut actions_log: Vec<ActionState> = Vec::with_capacity(120_000);
    let mut saw_lane = false;
    let max_ticks = 120_000u64;
    while session.snapshot().tick < max_ticks {
        let snapshot = session.snapshot();
        let in_lane = snapshot.pit_phase != PitPhase::OnTrack;
        let entering = snapshot.lap == 1
            && snapshot.pit_phase == PitPhase::OnTrack
            && driver.approaching_pit_entry(&snapshot);
        let actions = if in_lane {
            ActionState::default()
        } else {
            driver.actions(&snapshot, &track, entering)
        };
        session.tick(actions);
        actions_log.push(actions);
        let after = session.snapshot();
        if after.pit_phase != PitPhase::OnTrack {
            saw_lane = true;
        }
        if saw_lane && after.pit_phase == PitPhase::OnTrack {
            break;
        }
    }
    assert!(saw_lane, "the scripted run should visit the pit lane");
    let end = session.snapshot();
    assert_eq!(end.pit_phase, PitPhase::OnTrack);
    let log = InputLog {
        preset: Preset::Beginner,
        calibration: SteeringCalibration::X,
        substeps: DEFAULT_SUBSTEPS,
        seed: 130,
        track: TrackId::Monza,
        weather: WeatherPreset::Dry,
        compound: Compound::Soft,
        actions: actions_log.clone(),
    };
    let bytes = log.to_bytes();
    let decoded = InputLog::from_bytes(&bytes).expect("the log round-trips");
    assert_eq!(decoded.actions, log.actions);
    let replay = replay_log(&track, &decoded);
    assert_eq!(replay.ticks, end.tick);
    assert_eq!(replay.final_state_hash, session.state_hash());
    assert_eq!(replay.history_hash, session.history_hash());
    assert_eq!(replay.laps_completed, end.lap - 1);
    assert_eq!(replay.last_lap_ms, end.last_lap_ms);
}

#[test]
fn advanced_manual_pit_limiter_braking_and_box_release_fits_fresh_tyres() {
    let track = monza();
    let run = advanced_manual_pit_run(&track);
    let end = run.session.snapshot();
    assert!(run.limiter_on_seen, "limiter was switched on with the key");
    assert!(
        run.lane_speed_max_kmh <= end.pit_limit_kmh + 0.6,
        "with the limiter on, lane speed should not pass the {:.0} km/h limit (max {:.1})",
        end.pit_limit_kmh,
        run.lane_speed_max_kmh
    );
    assert!(
        run.stopped_in_box,
        "the driver must brake to a stop inside the player's box"
    );
    let stopped = run.stopped_tick.expect("car stopped in its box");
    let released = run.released_tick.expect("stop completed and released");
    assert_eq!(
        released - stopped,
        u64::from(PIT_STOP_TICKS),
        "stationary stop lasts PIT_STOP_TIME_S"
    );
    assert_eq!(run.wear_at_completion, 0.0);
    assert_eq!(
        end.compound,
        Compound::Hard,
        "the chosen pit Compound is fitted"
    );
    assert!(
        !end.aero_damage.is_damaged(),
        "the stop repairs heavy Aero damage"
    );
    assert!(run.rejoined_tick.is_some(), "car rejoins the circuit");
    assert_eq!(end.pit_phase, PitPhase::OnTrack);
    assert!(
        run.limiter_off_after_release,
        "limiter switched off after exit"
    );
    assert!(
        !end.pit_limiter_on,
        "limiter is off once the driver toggles it after rejoining"
    );
}

#[test]
fn advanced_manual_pit_limiter_toggle_caps_speed_while_beginner_ignores_it() {
    let track = monza();
    let limit = track.pit_lane_speed_limit_kmh();
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let limiter = ActionState::default().with(ActionState::PIT_LIMITER, true);

    // Advanced on track: without the limiter key the car accelerates past the
    // pit limit; a single limiter press switches it on and caps the speed.
    let mut session = Session::new(
        track.clone(),
        config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
    );
    assert!(!session.snapshot().pit_limiter_on);
    for _ in 0..1500 {
        session.tick(throttle);
    }
    let fast = session.snapshot();
    assert!(
        fast.speed_kmh > limit + 10.0,
        "without the limiter the car should pass {limit:.0} km/h, got {:.1}",
        fast.speed_kmh
    );
    session.tick(limiter);
    assert!(session.snapshot().pit_limiter_on);
    // Coast back to the limit and hold it there under full throttle.
    for _ in 0..2200 {
        session.tick(throttle);
    }
    let held = session.snapshot();
    assert!(
        held.speed_kmh <= limit + 0.5 && held.speed_kmh > limit - 4.0,
        "limiter should hold about {limit:.0} km/h, got {:.1}",
        held.speed_kmh
    );
    // A second press switches the limiter off and the car accelerates again.
    session.tick(limiter);
    assert!(!session.snapshot().pit_limiter_on);
    let before = session.snapshot().speed_kmh;
    for _ in 0..1200 {
        session.tick(throttle);
    }
    assert!(
        session.snapshot().speed_kmh > before + 20.0,
        "switching the limiter off should let the car accelerate again, {:.1} -> {:.1} km/h",
        before,
        session.snapshot().speed_kmh
    );

    // Beginner on track ignores the limiter key and Pit Assist stays off.
    let mut beginner = Session::new(
        track.clone(),
        config(Preset::Beginner, WeatherPreset::Dry, Compound::Soft),
    );
    assert_eq!(beginner.snapshot().pit_phase, PitPhase::OnTrack);
    beginner.tick(limiter);
    assert!(!beginner.snapshot().pit_limiter_on);
    for _ in 0..2500 {
        beginner.tick(throttle);
    }
    let snap = beginner.snapshot();
    assert!(!snap.pit_limiter_on);
    assert_eq!(snap.pit_phase, PitPhase::OnTrack);
    assert!(
        snap.speed_kmh > limit + 10.0,
        "Beginner should not engage the limiter on track (speed {:.1})",
        snap.speed_kmh
    );
}

#[test]
fn clean_pit_stop_costs_about_20_to_25_seconds_against_staying_on_track() {
    let track = monza();
    let clean_ticks = beginner_clean_laps_ticks(&track, Compound::Soft);
    let pit_run = beginner_run(&track, Compound::Soft, true, Some(Compound::Medium), 2);
    // Keep driving to the end of lap 2 after the stop to compare two laps.
    let mut session = pit_run.session;
    let driver = BeginnerDriver::new(&track);
    while session.snapshot().lap <= 2 {
        let snapshot = session.snapshot();
        let actions = driver.actions(&snapshot, &track, false);
        session.tick(actions);
    }
    let pitting_ticks = session.snapshot().tick;
    let loss_ms = (pitting_ticks - clean_ticks) * engine::TICK_MS;
    let loss_s = loss_ms as f64 / 1000.0;
    assert!(
        (20_000..=25_000).contains(&loss_ms),
        "a clean pit stop should cost about 20-25 s against staying on track, measured {loss_s:.3} s"
    );
}

// ---------------------------------------------------------------------------
// Tests: Aero damage
// ---------------------------------------------------------------------------

#[test]
fn car_impacts_apply_front_wing_and_heavy_impacts_also_damage_the_floor() {
    let track = monza();
    let mut session = Session::new(
        track.clone(),
        config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
    );
    let fresh = session.snapshot();
    assert!(!fresh.aero_damage.is_damaged());
    assert!(!fresh.aero_damage.front_wing && !fresh.aero_damage.floor);

    // Below the threshold there is no damage.
    assert_eq!(
        session.apply_car_impact(AERO_DAMAGE_MIN_IMPACT_MS - 0.01),
        None
    );
    assert!(!session.snapshot().aero_damage.is_damaged());

    // A light car impact damages only the front wing.
    assert_eq!(
        session.apply_car_impact(AERO_DAMAGE_MIN_IMPACT_MS),
        Some(ImpactSeverity::Light)
    );
    let light = session.snapshot();
    assert!(light.aero_damage.front_wing && !light.aero_damage.floor);
    assert_eq!(
        light.aero_damage,
        engine::AeroDamage {
            front_wing: true,
            floor: false
        }
    );

    // A heavy car impact (at or above the heavy threshold) also damages the floor.
    let mut heavy = Session::new(
        track.clone(),
        config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
    );
    assert_eq!(
        heavy.apply_car_impact(AERO_DAMAGE_HEAVY_IMPACT_MS - 0.01),
        Some(ImpactSeverity::Light)
    );
    assert!(!heavy.snapshot().aero_damage.floor);
    assert_eq!(
        heavy.apply_car_impact(AERO_DAMAGE_HEAVY_IMPACT_MS),
        Some(ImpactSeverity::Heavy)
    );
    assert_eq!(
        heavy.snapshot().aero_damage,
        engine::AeroDamage {
            front_wing: true,
            floor: true
        }
    );
}

#[test]
fn aero_damage_lowers_downforce_adds_drag_and_slows_the_car() {
    let track = monza();
    let place_fast = |session: &mut Session| {
        let frame = track.frame(120.0);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        session.place_car(frame.x, frame.z, yaw, 250.0 / 3.6, 8);
    };
    let mut session = Session::new(
        track.clone(),
        config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
    );
    place_fast(&mut session);
    let clean = session.snapshot();
    let clean_downforce = clean.downforce_n;
    let clean_drag = clean.drag_n;
    let clean_lock = clean.steer_lock_rad;
    assert!(clean_downforce > 5_000.0 && clean_drag > 1_000.0);

    // Light damage (front wing): 15% less downforce, 10% more drag.
    assert_eq!(session.apply_car_impact(6.0), Some(ImpactSeverity::Light));
    let light = session.snapshot();
    assert!(
        (light.downforce_n / clean_downforce - 0.85).abs() < 1e-6,
        "front wing damage downforce ratio {:.4}",
        light.downforce_n / clean_downforce
    );
    assert!(
        (light.drag_n / clean_drag - 1.10).abs() < 1e-6,
        "front wing damage drag ratio {:.4}",
        light.drag_n / clean_drag
    );
    assert!(
        light.steer_lock_rad < clean_lock,
        "less downforce should lower the grip-limited steering lock"
    );

    // Heavy damage (front wing and floor): 35% less downforce, 16% more drag.
    assert_eq!(session.apply_car_impact(20.0), Some(ImpactSeverity::Heavy));
    let heavy = session.snapshot();
    assert!(
        (heavy.downforce_n / clean_downforce - 0.65).abs() < 1e-6,
        "heavy damage downforce ratio {:.4}",
        heavy.downforce_n / clean_downforce
    );
    assert!(
        (heavy.drag_n / clean_drag - 1.16).abs() < 1e-6,
        "heavy damage drag ratio {:.4}",
        heavy.drag_n / clean_drag
    );
    assert!(heavy.downforce_n < light.downforce_n && heavy.drag_n > light.drag_n);

    // On track, damage costs speed: coasting from 250 km/h for 1 s, the
    // damaged car slows more than the clean car.
    let coast_drop = |damage: f64| -> f64 {
        let mut test = Session::new(
            track.clone(),
            config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
        );
        if damage > 0.0 {
            assert!(test.apply_car_impact(damage).is_some());
        }
        place_fast(&mut test);
        let start = test.snapshot().speed_kmh;
        for _ in 0..500 {
            test.tick(ActionState::default());
        }
        start - test.snapshot().speed_kmh
    };
    let clean_drop = coast_drop(0.0);
    let damaged_drop = coast_drop(20.0);
    assert!(
        damaged_drop > clean_drop + 0.5,
        "damage should add drag and slow the car more: clean -{clean_drop:.3} vs damaged -{damaged_drop:.3} km/h"
    );
}

#[test]
fn wall_impacts_apply_aero_damage_and_keep_the_car_inside_the_barrier() {
    let track = monza();
    let station = 260.0;
    let frame = track.frame(station);
    let track_yaw = frame.tangent_z.atan2(frame.tangent_x);
    let footprint_overrun = |snapshot: &SessionSnapshot| -> f64 {
        let (sin_yaw, cos_yaw) = snapshot.yaw.sin_cos();
        engine::wall::CAR_FOOTPRINT_M
            .iter()
            .map(|&(local_x, local_z)| {
                let px = snapshot.x + sin_yaw * local_x + cos_yaw * local_z;
                let pz = snapshot.z - cos_yaw * local_x + sin_yaw * local_z;
                let point = track.project_local_near(px, pz, snapshot.s_m);
                let (left_barrier, _) = track.barrier_offsets(point.s);
                point.d - left_barrier
            })
            .fold(f64::NEG_INFINITY, f64::max)
    };

    let drive_into_left_wall = |angle_rad: f64, speed_kmh: f64| -> Session {
        let mut session = Session::new(
            track.clone(),
            config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
        );
        // Aim the car to the left of the straight at a known angle (yaw
        // positive turns left).
        session.place_car(frame.x, frame.z, track_yaw + angle_rad, speed_kmh / 3.6, 5);
        let throttle = ActionState::default().with(ActionState::THROTTLE, true);
        for _ in 0..2500 {
            session.tick(throttle);
            let snap = session.snapshot();
            if snap.aero_damage.is_damaged() {
                break;
            }
        }
        session
    };

    // A light angled wall hit damages only the front wing; the car stays
    // inside the barrier line afterwards.
    let light = drive_into_left_wall(0.09, 200.0);
    let light_snap = light.snapshot();
    assert!(
        light_snap.aero_damage.front_wing,
        "a wall hit should damage the front wing (d = {:.2}, speed {:.1})",
        light_snap.d_m, light_snap.speed_kmh
    );
    assert!(
        !light_snap.aero_damage.floor,
        "a light wall hit should not damage the floor"
    );
    let light_overrun = footprint_overrun(&light_snap);
    assert!(
        light_overrun <= 0.03,
        "no part of the car may cross the barrier line after a light hit: overrun {light_overrun:.3} m"
    );

    // A hard perpendicular wall hit is heavy: front wing and floor.
    let heavy = drive_into_left_wall(0.45, 180.0);
    let heavy_snap = heavy.snapshot();
    assert!(
        heavy_snap.aero_damage.front_wing && heavy_snap.aero_damage.floor,
        "a heavy wall hit should damage the front wing and the floor (damage {:?})",
        heavy_snap.aero_damage
    );
    let heavy_overrun = footprint_overrun(&heavy_snap);
    assert!(
        heavy_overrun <= 0.03,
        "no part of the car may cross the barrier line after a heavy hit: overrun {heavy_overrun:.3} m"
    );
    // The wall costs speed on impact.
    assert!(
        heavy_snap.speed_kmh < 170.0,
        "the heavy wall hit should scrub speed, got {:.1} km/h",
        heavy_snap.speed_kmh
    );
}

// ---------------------------------------------------------------------------
// Tests: pit Compound selection
// ---------------------------------------------------------------------------

#[test]
fn mfd_pit_page_and_weather_preset_choose_the_pit_stop_compound() {
    let track = monza();
    let tap = |bit: u32| ActionState::default().with(bit, true);

    // Dry: Medium default start, cycle Soft / Medium / Hard on the Pit page.
    let mut dry = Session::new(
        track.clone(),
        config(Preset::Advanced, WeatherPreset::Dry, Compound::Medium),
    );
    assert_eq!(dry.snapshot().pit_compound, Compound::Medium);
    dry.tick(tap(ActionState::MFD_OPEN));
    for _ in 0..4 {
        dry.tick(tap(ActionState::MFD_NEXT_PAGE));
    }
    assert_eq!(dry.snapshot().mfd.page, MfdPage::Pit);
    dry.tick(tap(ActionState::MFD_ADJUST_UP));
    assert_eq!(dry.snapshot().pit_compound, Compound::Hard);
    dry.tick(tap(ActionState::MFD_ADJUST_UP));
    assert_eq!(
        dry.snapshot().pit_compound,
        Compound::Soft,
        "Pit Compound wraps at the ends"
    );
    dry.tick(tap(ActionState::MFD_ADJUST_DOWN));
    assert_eq!(dry.snapshot().pit_compound, Compound::Hard);
    dry.tick(tap(ActionState::MFD_ADJUST_DOWN));
    assert_eq!(dry.snapshot().pit_compound, Compound::Medium);

    // Wet presets force intermediates or wets for the stop as well.
    for (weather, forced) in [
        (WeatherPreset::LightRain, Compound::Intermediate),
        (WeatherPreset::HeavyRain, Compound::Wet),
    ] {
        let mut wet = Session::new(
            track.clone(),
            config(Preset::Advanced, weather, Compound::Soft),
        );
        assert_eq!(wet.snapshot().compound, forced);
        assert_eq!(wet.snapshot().pit_compound, forced);
        wet.set_pit_compound(Compound::Soft);
        assert_eq!(
            wet.snapshot().pit_compound,
            forced,
            "{weather:?} forces the stop Compound"
        );
        wet.tick(tap(ActionState::MFD_OPEN));
        for _ in 0..4 {
            wet.tick(tap(ActionState::MFD_NEXT_PAGE));
        }
        assert_eq!(wet.snapshot().mfd.page, MfdPage::Pit);
        wet.tick(tap(ActionState::MFD_ADJUST_UP));
        wet.tick(tap(ActionState::MFD_ADJUST_DOWN));
        assert_eq!(
            wet.snapshot().pit_compound,
            forced,
            "{weather:?}: adjusting the Pit page keeps the forced Compound"
        );
    }
}

#[test]
fn on_track_cars_never_trigger_pit_lane_on_any_circuit() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/tracks");
    for circuit in ["monza", "suzuka", "monaco", "cota", "buddh"] {
        let path = data.join(format!("{circuit}.json"));
        let pack = TrackPack::load(&path).expect("shipped pack loads");
        let track = TrackGeometry::new(pack);
        let length = track.length_m();
        let entry_s = track.pack().pit_lane.entry_s_m;
        let exit_s = track.pack().pit_lane.exit_s_m;
        let mut session = Session::new(
            track.clone(),
            config(Preset::Advanced, WeatherPreset::Dry, Compound::Soft),
        );
        for (centre, label) in [(entry_s, "entry"), (exit_s, "exit")] {
            for step in -20..=150 {
                let s = region_station(centre + f64::from(step) * 2.0, length);
                let frame = track.frame(s);
                let yaw = frame.tangent_z.atan2(frame.tangent_x);
                let (left, right) = track.width_at(s);
                let mut d = -right;
                while d <= left + 1e-9 {
                    let x = frame.x + frame.left_x * d;
                    let z = frame.z + frame.left_z * d;
                    let point = track.project(x, z);
                    if track.is_on_track(point.s, point.d) {
                        session.place_car(x, z, yaw, 0.0, 1);
                        session.tick(ActionState::default());
                        let snap = session.snapshot();
                        assert_eq!(
                            snap.pit_phase,
                            PitPhase::OnTrack,
                            "{circuit} {label} s={s:.1} d={d:.2} (projected s={:.1} d={:.2}) was wrongly InLane",
                            point.s,
                            point.d
                        );
                    }
                    d += 0.5;
                }
            }
        }
    }
}

/// Wraps `s_m` into `[0, length)`.
fn region_station(s_m: f64, length: f64) -> f64 {
    if length > 0.0 {
        s_m.rem_euclid(length)
    } else {
        s_m
    }
}

// Keep the unused helper warning-free: the run helper is used for timing/tests.
#[test]
fn beginner_pit_assist_run_helper_reports_stop_states() {
    let track = monza();
    let run = beginner_run(&track, Compound::Soft, true, Some(Compound::Hard), 1);
    let end = run.session.snapshot();
    assert_eq!(end.compound, Compound::Hard);
    assert!(run.in_lane_tick.is_some());
    assert!(run.stopped_tick.is_some());
    assert!(run.released_tick.is_some());
    assert!(run.rejoined_tick.is_some());
    assert!(
        run.wear_at_completion < 1e-6,
        "fresh tyres should reset wear, got {}",
        run.wear_at_completion
    );
    assert!(run.wear_before_stop > 0.15);
    assert_eq!(end.pit_phase, PitPhase::OnTrack);
    assert!(!end.pit_limiter_on);
}
