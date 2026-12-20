//! Estimated racing line and speed profile for the authoring tool.
//!
//! The racing line is a minimum-curvature elastic band: Laplacian smoothing of
//! the centreline points, clamped at every step to the track width minus a
//! lateral margin. The speed profile uses a steady-state corner limit from the
//! line's curvature plus forward acceleration and backward braking passes
//! around the closed loop. Both are estimates, not measured telemetry.

use engine::track::Centerline;
use engine::track::CenterlineSamples;
use engine::track::RacingLine;
use engine::track::SpeedModel;
use engine::track::WidthProfile;

/// Clearance kept between the racing line and the track edge.
pub const LATERAL_MARGIN_M: f64 = 0.6;
/// Laplacian smoothing step.
const SMOOTHING_ALPHA: f64 = 0.35;
/// Smoothing iterations; enough for the band to settle at Monza.
const SMOOTHING_ITERATIONS: usize = 4000;
/// Curvature smoothing window radius in centreline samples (3 samples ≈ 12 m).
const CURVATURE_HALF_WINDOW: usize = 3;
/// Assumed steady lateral acceleration limit (about 3.6 g), in m/s².
const MAX_LATERAL_ACCEL_MPS2: f64 = 35.0;
/// Assumed braking deceleration limit (about 3.1 g), in m/s².
const MAX_BRAKING_DECEL_MPS2: f64 = 30.0;
/// Assumed traction-limited acceleration, in m/s².
const MAX_ACCEL_MPS2: f64 = 11.0;
/// Assumed top speed on the longest straight, in km/h.
const TOP_SPEED_KMH: f64 = 340.0;
/// Forward and backward passes around the closed loop so limits settle.
const CLOSED_LOOP_PASSES: usize = 4;

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Computes the racing line offsets and speed profile for `centerline` with
/// the default top-speed cap (the longest straight at Monza).
pub fn compute(
    centerline: &Centerline,
    samples: &CenterlineSamples,
    width: &WidthProfile,
) -> RacingLine {
    compute_with_top_speed(centerline, samples, width, TOP_SPEED_KMH)
}

/// Computes the racing line offsets and speed profile with an explicit
/// top-speed cap in km/h (for example a lower cap at street circuits).
pub fn compute_with_top_speed(
    centerline: &Centerline,
    samples: &CenterlineSamples,
    width: &WidthProfile,
    top_speed_kmh: f64,
) -> RacingLine {
    let points = &centerline.points;
    let frames = samples.frames();
    let count = points.len();
    let length_m = samples.length_m();

    let mut lower = Vec::with_capacity(count);
    let mut upper = Vec::with_capacity(count);
    for frame in frames {
        let (left_width, right_width) = width.sample(frame.s_m, length_m);
        upper.push(left_width - LATERAL_MARGIN_M);
        lower.push(-(right_width - LATERAL_MARGIN_M));
    }

    let mut band: Vec<[f64; 2]> = points.to_vec();
    for _ in 0..SMOOTHING_ITERATIONS {
        let mut next = Vec::with_capacity(count);
        for index in 0..count {
            let previous = band[(index + count - 1) % count];
            let current = band[index];
            let following = band[(index + 1) % count];
            let smoothed_x =
                current[0] + SMOOTHING_ALPHA * ((previous[0] + following[0]) / 2.0 - current[0]);
            let smoothed_z =
                current[1] + SMOOTHING_ALPHA * ((previous[1] + following[1]) / 2.0 - current[1]);
            let frame = frames[index];
            let offset = ((smoothed_x - frame.x) * frame.left_x
                + (smoothed_z - frame.z) * frame.left_z)
                .clamp(lower[index], upper[index]);
            next.push([
                frame.x + frame.left_x * offset,
                frame.z + frame.left_z * offset,
            ]);
        }
        band = next;
    }

    let mut offset_m = Vec::with_capacity(count);
    let mut racing_points = Vec::with_capacity(count);
    for index in 0..count {
        let frame = frames[index];
        let offset = round_to(
            (band[index][0] - frame.x) * frame.left_x + (band[index][1] - frame.z) * frame.left_z,
            3,
        );
        offset_m.push(offset);
        racing_points.push([
            frame.x + frame.left_x * offset,
            frame.z + frame.left_z * offset,
        ]);
    }

    // Heading change per metre at each point of the closed racing line.
    let mut curvature = Vec::with_capacity(count);
    for index in 0..count {
        let previous = racing_points[(index + count - 1) % count];
        let current = racing_points[index];
        let following = racing_points[(index + 1) % count];
        let ax = current[0] - previous[0];
        let az = current[1] - previous[1];
        let bx = following[0] - current[0];
        let bz = following[1] - current[1];
        let a_len = ax.hypot(az);
        let b_len = bx.hypot(bz);
        let mean_length = (a_len + b_len) / 2.0;
        let value = if a_len > 0.0 && b_len > 0.0 && mean_length > 0.0 {
            let cosine = ((ax * bx + az * bz) / (a_len * b_len)).clamp(-1.0, 1.0);
            cosine.acos() / mean_length
        } else {
            0.0
        };
        curvature.push(value);
    }
    let window = 2 * CURVATURE_HALF_WINDOW + 1;
    let mut smoothed_curvature = Vec::with_capacity(count);
    for index in 0..count {
        let mut sum = 0.0;
        for step in 0..window {
            let sample = (index + count + step - CURVATURE_HALF_WINDOW) % count;
            sum += curvature[sample];
        }
        smoothed_curvature.push(sum / window as f64);
    }

    let top_speed_mps = top_speed_kmh / 3.6;
    let mut speed_mps: Vec<f64> = smoothed_curvature
        .iter()
        .map(|&value| {
            let corner_limit = (MAX_LATERAL_ACCEL_MPS2 / value.max(1e-9)).sqrt();
            corner_limit.min(top_speed_mps)
        })
        .collect();

    let mut step_distance = Vec::with_capacity(count);
    for index in 0..count {
        let next = (index + 1) % count;
        step_distance.push(
            (racing_points[next][0] - racing_points[index][0])
                .hypot(racing_points[next][1] - racing_points[index][1]),
        );
    }
    for _ in 0..CLOSED_LOOP_PASSES {
        for index in (0..count).rev() {
            let next = (index + 1) % count;
            let limit = (speed_mps[next] * speed_mps[next]
                + 2.0 * MAX_BRAKING_DECEL_MPS2 * step_distance[index])
                .sqrt();
            speed_mps[index] = speed_mps[index].min(limit);
        }
        for index in 0..count {
            let next = (index + 1) % count;
            let limit = (speed_mps[index] * speed_mps[index]
                + 2.0 * MAX_ACCEL_MPS2 * step_distance[index])
                .sqrt();
            speed_mps[next] = speed_mps[next].min(limit);
        }
    }

    let speed_kmh: Vec<f64> = speed_mps
        .iter()
        .map(|&value| round_to(value * 3.6, 2))
        .collect();
    let mut lap_time_s = 0.0;
    for index in 0..count {
        let next = (index + 1) % count;
        let v0 = speed_kmh[index] / 3.6;
        let v1 = speed_kmh[next] / 3.6;
        lap_time_s += step_distance[index] / ((v0 + v1) / 2.0);
    }

    RacingLine {
        method: "minimum-curvature elastic band (Laplacian smoothing clamped to the track width minus lateral_margin_m)".to_string(),
        source: "estimated: computed by track-author from the OpenStreetMap centreline and estimated widths; not telemetry".to_string(),
        lateral_margin_m: LATERAL_MARGIN_M,
        offset_m,
        speed_kmh,
        speed_model: SpeedModel {
            max_lateral_accel_mps2: MAX_LATERAL_ACCEL_MPS2,
            max_braking_decel_mps2: MAX_BRAKING_DECEL_MPS2,
            max_accel_mps2: MAX_ACCEL_MPS2,
            top_speed_kmh,
            estimated_lap_time_s: round_to(lap_time_s, 2),
        },
    }
}
