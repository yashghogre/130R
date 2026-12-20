//! Helpers shared by the curated circuit modules.

use engine::track::{CenterlineSamples, TrackLimitBoundary, WidthProfile};

pub fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// World point at station `s_m` and signed lateral offset `lateral_m`.
pub fn point_at(samples: &CenterlineSamples, s_m: f64, lateral_m: f64) -> [f64; 2] {
    let frame = samples.at_s(s_m);
    [
        round_to(frame.x + frame.left_x * lateral_m, 3),
        round_to(frame.z + frame.left_z * lateral_m, 3),
    ]
}

pub fn signed_area(points: &[[f64; 2]]) -> f64 {
    let count = points.len();
    let mut sum = 0.0;
    for (index, a) in points.iter().enumerate() {
        let b = points[(index + 1) % count];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum / 2.0
}

/// Left and right track edges: centreline offset by `width_profile`.
pub fn build_boundary(
    samples: &CenterlineSamples,
    width_profile: &WidthProfile,
) -> TrackLimitBoundary {
    let length_m = samples.length_m();
    let mut left = Vec::with_capacity(samples.frames().len());
    let mut right = Vec::with_capacity(samples.frames().len());
    for frame in samples.frames() {
        let (left_width, right_width) = width_profile.sample(frame.s_m, length_m);
        left.push([
            round_to(frame.x + frame.left_x * left_width, 3),
            round_to(frame.z + frame.left_z * left_width, 3),
        ]);
        right.push([
            round_to(frame.x - frame.left_x * right_width, 3),
            round_to(frame.z - frame.left_z * right_width, 3),
        ]);
    }
    TrackLimitBoundary {
        definition: "left and right track edges: centreline offset by width_profile (left positive, right negative), one point per centreline point".to_string(),
        left,
        right,
    }
}
