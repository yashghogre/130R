//! Geometry for the track importer: projection, resampling, spline fitting and
//! closure/crossing checks. All values are metres in a local tangent plane.

/// Mean Earth radius in metres (IUGG mean radius), used by [`haversine_m`].
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// WGS84 semi-major axis in metres (NGA.STND.0036, WGS84).
const WGS84_SEMI_MAJOR_AXIS_M: f64 = 6_378_137.0;
/// Square of the first eccentricity of the WGS84 ellipsoid (NGA.STND.0036, WGS84).
const WGS84_ECCENTRICITY_SQ: f64 = 0.006_694_379_990_14;

/// Target spacing of the draft centreline points (spec asks for 2–5 m).
pub const RESAMPLE_SPACING_M: f64 = 4.0;
/// Spacing used to pick control points before fitting the closed spline.
/// Chosen in Spike 3a: 10 m keeps all three draft lengths within 0.25 % of official.
pub const CONTROL_SPACING_M: f64 = 10.0;
/// Tighter control-point spacing used for Monaco (Spike 3b). Its 180° hairpins
/// and street chicanes lose about 5 m of measured length when sampled every
/// 10 m; 5 m keeps the closed spline inside the 0.5 % official-length target.
pub const MONACO_CONTROL_SPACING_M: f64 = 5.0;
/// Tighter resampling spacing used for Monaco (Spike 3b). At 4 m the chords
/// between resampled points cut the tight hairpins by 1.6 m, below the 0.5 %
/// official-length band; 2.5 m keeps the committed point list inside it.
pub const MONACO_RESAMPLE_SPACING_M: f64 = 2.5;
/// Spline samples per control-point segment. At 10 m control spacing, 24 samples
/// is dense enough (~0.4 m) to resample the spline at 4 m without losing shape.
pub const SPLINE_SUBSAMPLES: usize = 24;

/// Minimum allowed point spacing for the resampled centreline, in metres (spec).
pub const MIN_POINT_SPACING_M: f64 = 2.0;
/// Maximum allowed point spacing for the resampled centreline, in metres (spec).
pub const MAX_POINT_SPACING_M: f64 = 5.0;

/// Hard validation gate: lap length within 1 % of the official figure (spec).
pub const LENGTH_TOLERANCE_PCT: f64 = 1.0;
/// Tighter length target from the spec (0.5 %).
pub const LENGTH_TARGET_PCT: f64 = 0.5;

/// Points closer than this are treated as the same vertex. OpenStreetMap
/// coordinates are rounded to 7 decimals, about 1 cm on the ground.
pub const SAME_POINT_TOLERANCE_M: f64 = 0.05;

/// Smallest knot step in the centripetal spline when two control points coincide.
const KNOT_EPSILON: f64 = 1e-6;
/// Segments whose cross product is below this are parallel and never cross.
const PARALLEL_EPSILON: f64 = 1e-12;
/// A crossing must sit strictly inside both segments, not on a shared vertex.
const ENDPOINT_EPSILON: f64 = 1e-9;

/// A WGS84 latitude/longitude pair. Both fields are in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatLon {
    /// Latitude in degrees, north positive.
    pub lat: f64,
    /// Longitude in degrees, east positive.
    pub lon: f64,
}

/// Local tangent-plane metres: `x` east, `z` north.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Easting in metres from the projection origin.
    pub x: f64,
    /// Northing in metres from the projection origin.
    pub z: f64,
}

/// Straight-line distance between two local points, in metres.
pub fn distance(a: Point, b: Point) -> f64 {
    ((b.x - a.x).powi(2) + (b.z - a.z).powi(2)).sqrt()
}

/// Great-circle distance on a sphere of mean Earth radius, in metres.
pub fn haversine_m(a: LatLon, b: LatLon) -> f64 {
    let lat1 = a.lat.to_radians();
    let lat2 = b.lat.to_radians();
    let dlat = lat2 - lat1;
    let dlon = (b.lon - a.lon).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

/// WGS84 local tangent plane anchored at an origin point.
///
/// `x` is east metres using the prime vertical radius of curvature at the
/// origin, `z` is north metres using the meridional radius. Over a circuit of a
/// few kilometres the error against true ground distance is negligible, and
/// the origin can be inverted to recover approximately the same latitude and
/// longitude.
#[derive(Debug, Clone, Copy)]
pub struct Projection {
    /// Anchor of the local frame; maps to `(0, 0)`.
    pub origin: LatLon,
    metres_per_rad_lon: f64,
    metres_per_rad_lat: f64,
}

impl Projection {
    /// Creates a tangent plane anchored at `origin`.
    pub fn new(origin: LatLon) -> Self {
        let phi = origin.lat.to_radians();
        let sin = phi.sin();
        let w = (1.0 - WGS84_ECCENTRICITY_SQ * sin * sin).sqrt();
        let prime_vertical = WGS84_SEMI_MAJOR_AXIS_M / w;
        let meridional = WGS84_SEMI_MAJOR_AXIS_M * (1.0 - WGS84_ECCENTRICITY_SQ) / (w * w * w);
        Self {
            origin,
            metres_per_rad_lon: prime_vertical * phi.cos(),
            metres_per_rad_lat: meridional,
        }
    }

    /// Projects a latitude/longitude point into local metres.
    pub fn project(&self, p: LatLon) -> Point {
        Point {
            x: (p.lon - self.origin.lon).to_radians() * self.metres_per_rad_lon,
            z: (p.lat - self.origin.lat).to_radians() * self.metres_per_rad_lat,
        }
    }

    /// Converts local metres back to latitude/longitude degrees.
    pub fn unproject(&self, p: Point) -> LatLon {
        LatLon {
            lat: self.origin.lat + (p.z / self.metres_per_rad_lat).to_degrees(),
            lon: self.origin.lon + (p.x / self.metres_per_rad_lon).to_degrees(),
        }
    }
}

/// Length of a closed polyline (the last point connects back to the first), in metres.
pub fn closed_length(points: &[Point]) -> f64 {
    if points.len() < 2 {
        return 0.0;
    }
    let mut total = 0.0;
    for i in 0..points.len() {
        total += distance(points[i], points[(i + 1) % points.len()]);
    }
    total
}

/// Resamples a closed polyline at uniform arc-length spacing, starting at the
/// first input point. Returns the new points and their closed length in metres.
/// The returned list does not repeat the first point at the end.
pub fn resample_closed(points: &[Point], spacing: f64) -> (Vec<Point>, f64) {
    let mut pts = points.to_vec();
    if pts.len() >= 2
        && let (Some(first), Some(last)) = (pts.first(), pts.last())
        && distance(*first, *last) < SAME_POINT_TOLERANCE_M
    {
        pts.pop();
    }
    let n_in = pts.len();
    if n_in < 2 || spacing <= 0.0 {
        return (pts, 0.0);
    }
    let mut cumulative = Vec::with_capacity(n_in + 1);
    cumulative.push(0.0);
    for i in 0..n_in {
        let step = distance(pts[i], pts[(i + 1) % n_in]);
        cumulative.push(cumulative[i] + step);
    }
    let total = cumulative[n_in];
    if total <= 0.0 {
        return (pts, 0.0);
    }
    let n_out = ((total / spacing).round() as usize).max(1);
    let step = total / n_out as f64;
    let mut out = Vec::with_capacity(n_out);
    let mut seg = 0usize;
    for k in 0..n_out {
        let target = k as f64 * step;
        // Segment `seg` runs from cum[seg] to cum[seg + 1]; the last segment
        // closes back to pts[0] and ends at cum[n_in] == total.
        while seg + 1 < n_in && cumulative[seg + 1] < target {
            seg += 1;
        }
        let a = pts[seg];
        let b = pts[(seg + 1) % n_in];
        let seg_len = cumulative[seg + 1] - cumulative[seg];
        let t = if seg_len <= 0.0 {
            0.0
        } else {
            ((target - cumulative[seg]) / seg_len).clamp(0.0, 1.0)
        };
        out.push(Point {
            x: a.x + (b.x - a.x) * t,
            z: a.z + (b.z - a.z) * t,
        });
    }
    (out, step * n_out as f64)
}

/// Closed centripetal Catmull-Rom spline through the control points.
///
/// Returns a dense closed polyline (no repeated end point) that passes through
/// every control point, starting at `control[0]`.
pub fn closed_centripetal_catmull_rom(control: &[Point], subsamples: usize) -> Vec<Point> {
    let n = control.len();
    if n < 3 || subsamples == 0 {
        return control.to_vec();
    }
    let mut out = Vec::with_capacity(n * subsamples);
    for i in 0..n {
        let p0 = control[(i + n - 1) % n];
        let p1 = control[i];
        let p2 = control[(i + 1) % n];
        let p3 = control[(i + 2) % n];
        let d01 = distance(p0, p1).sqrt().max(KNOT_EPSILON);
        let d12 = distance(p1, p2).sqrt().max(KNOT_EPSILON);
        let d23 = distance(p2, p3).sqrt().max(KNOT_EPSILON);
        let t0 = 0.0;
        let t1 = t0 + d01;
        let t2 = t1 + d12;
        let t3 = t2 + d23;
        for k in 0..subsamples {
            let t = t1 + (t2 - t1) * (k as f64 / subsamples as f64);
            let a1 = lerp_t(p0, p1, t, t0, t1);
            let a2 = lerp_t(p1, p2, t, t1, t2);
            let a3 = lerp_t(p2, p3, t, t2, t3);
            let b1 = lerp_t(a1, a2, t, t0, t2);
            let b2 = lerp_t(a2, a3, t, t1, t3);
            out.push(lerp_t(b1, b2, t, t1, t2));
        }
    }
    out
}

fn lerp_t(a: Point, b: Point, t: f64, ta: f64, tb: f64) -> Point {
    let f = (t - ta) / (tb - ta);
    Point {
        x: a.x + (b.x - a.x) * f,
        z: a.z + (b.z - a.z) * f,
    }
}

/// A crossing between two segments of the centreline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crossing {
    /// Index of the first segment (`points[i]` to `points[i + 1]`).
    pub segment_a: usize,
    /// Index of the second segment.
    pub segment_b: usize,
    /// Where the two segments cross, in local metres.
    pub point: Point,
}

/// Proper crossings between non-adjacent segments of a closed polyline.
pub fn self_intersections(points: &[Point]) -> Vec<Crossing> {
    let m = points.len();
    let mut crossings = Vec::new();
    if m < 4 {
        return crossings;
    }
    for i in 0..m {
        let a = points[i];
        let b = points[(i + 1) % m];
        for j in (i + 2)..m {
            if i == 0 && j == m - 1 {
                continue;
            }
            let c = points[j];
            let d = points[(j + 1) % m];
            if let Some(point) = segment_crossing(a, b, c, d) {
                crossings.push(Crossing {
                    segment_a: i,
                    segment_b: j,
                    point,
                });
            }
        }
    }
    crossings
}

fn segment_crossing(p1: Point, p2: Point, p3: Point, p4: Point) -> Option<Point> {
    let cross = |a: Point, b: Point| a.x * b.z - a.z * b.x;
    let r = Point {
        x: p2.x - p1.x,
        z: p2.z - p1.z,
    };
    let s = Point {
        x: p4.x - p3.x,
        z: p4.z - p3.z,
    };
    let denom = cross(r, s);
    if denom.abs() < PARALLEL_EPSILON {
        return None;
    }
    let qp = Point {
        x: p3.x - p1.x,
        z: p3.z - p1.z,
    };
    let t = cross(qp, s) / denom;
    let u = cross(qp, r) / denom;
    if t > ENDPOINT_EPSILON
        && t < 1.0 - ENDPOINT_EPSILON
        && u > ENDPOINT_EPSILON
        && u < 1.0 - ENDPOINT_EPSILON
    {
        Some(Point {
            x: p1.x + t * r.x,
            z: p1.z + t * r.z,
        })
    } else {
        None
    }
}

/// Shortest distance from `p` to an open polyline, in metres.
pub fn distance_to_polyline(p: Point, line: &[Point]) -> f64 {
    let mut best = f64::INFINITY;
    for pair in line.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let dx = b.x - a.x;
        let dz = b.z - a.z;
        let len2 = dx * dx + dz * dz;
        let t = if len2 <= 0.0 {
            0.0
        } else {
            (((p.x - a.x) * dx + (p.z - a.z) * dz) / len2).clamp(0.0, 1.0)
        };
        let proj = Point {
            x: a.x + dx * t,
            z: a.z + dz * t,
        };
        best = best.min(distance(p, proj));
    }
    best
}

/// Percentage by which `measured` differs from `official` (positive is longer).
pub fn length_delta_pct(measured: f64, official: f64) -> f64 {
    (measured - official) / official * 100.0
}

/// True when the measured length is within `pct` percent of the official one.
pub fn length_within_pct(measured: f64, official: f64, pct: f64) -> bool {
    length_delta_pct(measured, official).abs() <= pct
}
