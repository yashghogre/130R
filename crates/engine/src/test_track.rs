//! Flat stadium test track for the car-feel prototype.
//!
//! Prototype-only geometry: two 500 m straights joined by two 120 m left-hand
//! semicircles, 12 m wide, counter-clockwise. It is deliberately analytic so
//! the spike has no dependency on the track pack loader (tickets 04 and 07).
//! Replace with the Track pack model in production.

use std::f64::consts::PI;

use crate::track::TrackModel;
pub use crate::track::TrackPoint;

/// Radius of the two semicircular corners, m (prototype geometry).
pub const TEST_TRACK_RADIUS_M: f64 = 120.0;
/// Length of each straight, m (prototype geometry).
pub const TEST_TRACK_STRAIGHT_M: f64 = 500.0;
/// Half of the tarmac width, m (prototype geometry: 12 m wide track).
pub const TEST_TRACK_HALF_WIDTH_M: f64 = 6.0;
/// Trim at each end of the straights where Straight Mode zones start and end, m (prototype).
pub const STRAIGHT_ZONE_MARGIN_M: f64 = 15.0;

/// Stadium-shaped flat test track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TestTrack {
    pub radius: f64,
    pub straight: f64,
    pub half_width: f64,
    /// Arc length at the end of the first corner.
    pub s_corner1_end: f64,
    /// Arc length at the end of the second straight.
    pub s_straight2_end: f64,
    /// Total lap length.
    pub length: f64,
}

impl Default for TestTrack {
    fn default() -> Self {
        Self::new()
    }
}

impl TestTrack {
    pub fn new() -> Self {
        let radius = TEST_TRACK_RADIUS_M;
        let straight = TEST_TRACK_STRAIGHT_M;
        let s_corner1_end = straight + PI * radius;
        let s_straight2_end = s_corner1_end + straight;
        let length = s_straight2_end + PI * radius;
        Self {
            radius,
            straight,
            half_width: TEST_TRACK_HALF_WIDTH_M,
            s_corner1_end,
            s_straight2_end,
            length,
        }
    }

    /// Wraps an arc length into [0, length).
    pub fn wrap_s(&self, s: f64) -> f64 {
        s.rem_euclid(self.length)
    }

    /// World position and heading of the centerline at arc length `s`.
    pub fn centerline(&self, s: f64) -> (f64, f64, f64) {
        let s = self.wrap_s(s);
        let r = self.radius;
        let straight = self.straight;
        if s < straight {
            (s, 0.0, 0.0)
        } else if s < self.s_corner1_end {
            let phi = (s - straight) / r;
            (straight + r * phi.sin(), r - r * phi.cos(), phi)
        } else if s < self.s_straight2_end {
            let t = s - self.s_corner1_end;
            (straight - t, 2.0 * r, PI)
        } else {
            let phi = (s - self.s_straight2_end) / r;
            (-r * phi.sin(), r + r * phi.cos(), PI + phi)
        }
    }

    /// Projects a world point onto the track, returning `(s, d)`.
    pub fn project(&self, x: f64, y: f64) -> TrackPoint {
        let r = self.radius;
        let straight = self.straight;

        // Straight 1: (0,0) to (straight,0), heading +x.
        let t1 = x.clamp(0.0, straight);
        let d1 = y;

        // Corner 1: centre (straight, r).
        let rx = x - straight;
        let ry = y - r;
        let phi1 = rx.atan2(-ry).clamp(0.0, PI);
        let cx1 = straight + r * phi1.sin();
        let cy1 = r - r * phi1.cos();
        let d2 = (x - cx1) * (-phi1.sin()) + (y - cy1) * phi1.cos();
        let s2 = straight + r * phi1;

        // Straight 2: (straight,2r) to (0,2r), heading -x.
        let t2 = (straight - x).clamp(0.0, straight);
        let d3 = 2.0 * r - y;
        let s3 = self.s_corner1_end + t2;

        // Corner 2: centre (0, r).
        let phi2 = (-x).atan2(y - r).clamp(0.0, PI);
        let cx2 = -r * phi2.sin();
        let cy2 = r + r * phi2.cos();
        let d4 = (x - cx2) * phi2.sin() - (y - cy2) * phi2.cos();
        let s4 = self.s_straight2_end + r * phi2;

        let candidates = [(t1, d1), (s2, d2), (s3, d3), (s4, d4)];
        let mut best = candidates[0];
        for candidate in candidates.iter().skip(1) {
            if candidate.1.abs() < best.1.abs() {
                best = *candidate;
            }
        }
        TrackPoint {
            s: self.wrap_s(best.0),
            d: best.1,
        }
    }

    /// True when lateral offset `d` is on the tarmac.
    pub fn is_on_track(&self, d: f64) -> bool {
        d.abs() <= self.half_width
    }

    /// Straight Mode zones: the two straights, trimmed 15 m at each end.
    pub fn in_straight_zone(&self, s: f64) -> bool {
        let s = self.wrap_s(s);
        let margin = STRAIGHT_ZONE_MARGIN_M;
        (s >= margin && s <= self.straight - margin)
            || (s >= self.s_corner1_end + margin && s <= self.s_straight2_end - margin)
    }

    /// True when `s` is inside one of the two banked corner sections.
    pub fn in_corner(&self, s: f64) -> bool {
        let s = self.wrap_s(s);
        (s >= self.straight && s < self.s_corner1_end)
            || (s >= self.s_straight2_end && s < self.length)
    }
}

impl TrackModel for TestTrack {
    fn length_m(&self) -> f64 {
        self.length
    }

    fn centerline(&self, s_m: f64) -> (f64, f64, f64) {
        TestTrack::centerline(self, s_m)
    }

    fn project(&self, x: f64, y: f64) -> TrackPoint {
        TestTrack::project(self, x, y)
    }

    fn is_on_track(&self, _s_m: f64, d_m: f64) -> bool {
        TestTrack::is_on_track(self, d_m)
    }

    fn tarmac_width(&self, _s_m: f64) -> Option<(f64, f64)> {
        Some((self.half_width, self.half_width))
    }

    fn in_straight_zone(&self, s_m: f64) -> bool {
        TestTrack::in_straight_zone(self, s_m)
    }
}
