//! Showroom studio scene for the Paddock 3D hero: a clean slate studio floor
//! and navy backdrop, the procedural Spec car on a slowly turning turntable
//! with a soft shadow, and a slow key-light sweep.
//!
//! Pure scene math and mesh construction: nothing here touches the GPU or the
//! terminal, so the camera, turntable and light sweep are unit-tested
//! headlessly. `showroom.rs` at the crate root feeds these into the existing
//! offscreen renderer and Kitty presenter.

use std::f32::consts::TAU;

use super::camera::CameraPose;
use super::car::{CarMesh, CarVisual, INSTANCES_PER_CAR, push_car_instances, team_palette};
use super::math::Vec3;
use super::mesh::{Mesh, SLOT_STATIC};
use super::{FrameParams, Instance};

/// Time for one full turntable revolution, seconds (15 degrees per second).
pub const TURNTABLE_PERIOD_S: f32 = 24.0;
/// Time for one full back-and-forth key-light sweep, seconds.
pub const LIGHT_SWEEP_PERIOD_S: f32 = 20.0;
/// How far the key light swings either side of its base azimuth, radians.
pub const LIGHT_SWEEP_AMPLITUDE_RAD: f32 = 0.85;
/// Key-light elevation above the horizon, radians (about 41 degrees).
pub const LIGHT_ELEVATION_RAD: f32 = 0.72;
/// Key-light azimuth at the centre of the sweep, radians (front-left).
pub const LIGHT_BASE_AZIMUTH_RAD: f32 = -1.15;
/// Camera azimuth around the car, radians.
pub const CAMERA_AZIMUTH_RAD: f32 = -0.55;
/// Camera elevation above the horizon, radians (about 17 degrees).
pub const CAMERA_ELEVATION_RAD: f32 = 0.30;
/// Vertical field of view, radians (30 degrees).
pub const FOV_Y_RAD: f32 = std::f32::consts::FRAC_PI_6;
/// Half width the camera frames at the car's distance, metres: wide enough
/// for the 5.5 m car to turn through every angle with a small margin.
pub const FIT_HALF_WIDTH_M: f32 = 3.45;
/// Height the camera looks at, metres.
pub const TARGET_Y_M: f32 = 0.82;
/// Widest frame aspect whose horizontal fit still sets the camera distance.
/// Wider frames keep that distance, so the floor near the car stays inside
/// the view instead of being cropped at the bottom edge.
pub const CAMERA_WIDEST_FIT_ASPECT: f32 = 1.31;
/// Car yaw at t = 0, radians: a front three-quarter view toward the camera.
pub const CAR_START_YAW_RAD: f32 = CAMERA_AZIMUTH_RAD + 0.62;
/// Local z of the car's geometric centre (body spans about -2.39..3.07 m).
/// The turntable turns about this point, so it is shifted to world origin.
pub const CAR_CENTRE_Z_M: f32 = 0.34;
/// Studio floor radius, metres.
pub const STUDIO_RADIUS_M: f32 = 16.0;
/// Height of the studio backdrop wall, metres.
pub const STUDIO_WALL_HEIGHT_M: f32 = 10.0;
/// Height of the lighter lower band of the backdrop wall, metres.
pub const STUDIO_WALL_BAND_M: f32 = 1.1;
/// Radius of the raised turntable pad under the car, metres.
pub const TURNTABLE_PAD_RADIUS_M: f32 = 3.55;
/// Radius of the thin racing-red accent ring around the pad, metres.
pub const ACCENT_RING_RADIUS_M: f32 = 3.74;
/// Width of the red accent ring, metres.
pub const ACCENT_RING_WIDTH_M: f32 = 0.06;
/// Height of the raised pad and accent ring above the floor, metres.
const PAD_LIFT_M: f32 = 0.006;
const RING_LIFT_M: f32 = 0.012;
/// Shadow map focus point (the car's centre, metres).
const SHADOW_FOCUS: Vec3 = Vec3::new(0.0, 0.35, 0.0);

/// Studio palette in linear RGB, matching the Paddock's dark slate and navy
/// with the racing-red selection colour as a thin accent ring.
const FLOOR_COLOUR: [f32; 3] = [0.042, 0.048, 0.062];
const PAD_COLOUR: [f32; 3] = [0.060, 0.069, 0.090];
const ACCENT_RED: [f32; 3] = [0.38, 0.010, 0.014];
const WALL_LOWER_COLOUR: [f32; 3] = [0.050, 0.060, 0.086];
const WALL_UPPER_COLOUR: [f32; 3] = [0.014, 0.020, 0.042];

/// Studio haze colour (linear RGB) and density: far floor and backdrop fade
/// into a dark navy while the car at about 9-12 m keeps its livery colour.
pub const FOG_COLOUR: [f32; 3] = [0.016, 0.024, 0.050];
pub const FOG_DENSITY: f32 = 0.026;
/// Studio lighting: soft fill plus a brighter key light.
pub const AMBIENT: f32 = 0.70;
pub const SUN_INTENSITY: f32 = 1.40;

/// Turntable yaw of the car at `time_s`, radians in `0..TAU`.
pub fn turntable_yaw_rad(time_s: f32) -> f32 {
    (CAR_START_YAW_RAD + TAU * time_s / TURNTABLE_PERIOD_S).rem_euclid(TAU)
}

/// Direction from the scene toward the sweeping key light at `time_s`.
pub fn light_sweep_dir(time_s: f32) -> Vec3 {
    let phase = TAU * time_s / LIGHT_SWEEP_PERIOD_S;
    let azimuth = LIGHT_BASE_AZIMUTH_RAD + LIGHT_SWEEP_AMPLITUDE_RAD * phase.sin();
    let (sin_el, cos_el) = LIGHT_ELEVATION_RAD.sin_cos();
    let (sin_az, cos_az) = azimuth.sin_cos();
    Vec3::new(cos_el * sin_az, sin_el, cos_el * cos_az)
}

/// Fixed showroom camera for a frame of `aspect` (width / height). The
/// distance grows as the frame gets narrower, so the turning car keeps the
/// same horizontal margin in every showroom rectangle; wider frames keep the
/// distance of the widest fit aspect.
pub fn camera_pose(aspect: f32) -> CameraPose {
    let aspect = aspect.max(0.25);
    let fit_aspect = aspect.min(CAMERA_WIDEST_FIT_ASPECT);
    let target = Vec3::new(0.0, TARGET_Y_M, 0.0);
    let distance = FIT_HALF_WIDTH_M / ((FOV_Y_RAD * 0.5).tan() * fit_aspect);
    let (sin_el, cos_el) = CAMERA_ELEVATION_RAD.sin_cos();
    let (sin_az, cos_az) = CAMERA_AZIMUTH_RAD.sin_cos();
    let eye = target + Vec3::new(cos_el * cos_az, sin_el, cos_el * sin_az) * distance;
    CameraPose::look_at(eye, target, FOV_Y_RAD, aspect)
}

/// Spec car visual on the turntable at `time_s` in the player's team livery
/// (with the bright player marker). The car turns about its geometric centre,
/// which is shifted to the world origin.
pub fn car_visual(team: u8, time_s: f32) -> CarVisual {
    let yaw = turntable_yaw_rad(time_s);
    let (front_flap_rad, rear_flap_rad) = CarVisual::flap_angles(true);
    let offset = -CAR_CENTRE_Z_M;
    CarVisual {
        x: offset * yaw.cos(),
        y: 0.0,
        z: offset * yaw.sin(),
        yaw,
        steer_rad: 0.0,
        wheel_spin_rad: 0.0,
        front_flap_rad,
        rear_flap_rad,
        pitch_rad: 0.0,
        roll_rad: 0.0,
        palette: team_palette(usize::from(team), true),
    }
}

/// Fills `out` with the static world dummy instance plus the showroom car.
pub fn build_instances(out: &mut Vec<Instance>, mesh: &CarMesh, team: u8, time_s: f32) {
    out.clear();
    out.push(Instance::default());
    push_car_instances(out, mesh, &car_visual(team, time_s));
    debug_assert_eq!(out.len(), 1 + INSTANCES_PER_CAR);
}

/// Renderer inputs for one showroom frame at `time_s`.
pub fn frame_params<'a>(
    camera: &'a CameraPose,
    instances: &'a [Instance],
    time_s: f32,
) -> FrameParams<'a> {
    FrameParams {
        camera,
        instances,
        car_count: 1,
        shadow_focus: SHADOW_FOCUS,
        sun_dir: light_sweep_dir(time_s),
        fog_colour: FOG_COLOUR,
        fog_density: FOG_DENSITY,
        wetness: 0.0,
        ambient: AMBIENT,
        sun_intensity: SUN_INTENSITY,
        time: time_s,
        pit_highlight: None,
        start_lamps_lit: 0,
    }
}

/// Builds the static showroom studio: slate floor, raised turntable pad, thin
/// racing-red accent ring and a curved navy backdrop wall. The camera always
/// sits inside the wall, so the sky pass never shows through.
pub fn studio_mesh() -> Mesh {
    const SEGMENTS: usize = 64;
    let mut mesh = Mesh::new();

    // Floor disc as an annulus around a tiny centre hole hidden under the car.
    push_annulus(&mut mesh, 0.02, STUDIO_RADIUS_M, 0.0, FLOOR_COLOUR);
    // Raised turntable pad under the car.
    push_annulus(
        &mut mesh,
        0.02,
        TURNTABLE_PAD_RADIUS_M,
        PAD_LIFT_M,
        PAD_COLOUR,
    );
    // Thin racing-red accent ring around the pad.
    push_annulus(
        &mut mesh,
        ACCENT_RING_RADIUS_M - ACCENT_RING_WIDTH_M * 0.5,
        ACCENT_RING_RADIUS_M + ACCENT_RING_WIDTH_M * 0.5,
        RING_LIFT_M,
        ACCENT_RED,
    );

    // Backdrop wall in two bands: a lighter lower band and dark navy above.
    let wall = |mesh: &mut Mesh, y0: f32, y1: f32, colour: [f32; 3]| {
        for index in 0..SEGMENTS {
            let a0 = index as f32 / SEGMENTS as f32 * TAU;
            let a1 = (index + 1) as f32 / SEGMENTS as f32 * TAU;
            let mid = (a0 + a1) * 0.5;
            let r = STUDIO_RADIUS_M;
            let low_a = Vec3::new(r * a0.cos(), y0, r * a0.sin());
            let low_b = Vec3::new(r * a1.cos(), y0, r * a1.sin());
            let high_b = Vec3::new(r * a1.cos(), y1, r * a1.sin());
            let high_a = Vec3::new(r * a0.cos(), y1, r * a0.sin());
            let inward = Vec3::new(-mid.cos(), 0.0, -mid.sin());
            mesh.push_quad_facing(low_a, low_b, high_b, high_a, inward, colour, SLOT_STATIC);
        }
    };
    wall(&mut mesh, 0.0, STUDIO_WALL_BAND_M, WALL_LOWER_COLOUR);
    wall(
        &mut mesh,
        STUDIO_WALL_BAND_M,
        STUDIO_WALL_HEIGHT_M,
        WALL_UPPER_COLOUR,
    );
    mesh
}

/// Flat upward-facing ring between `inner_radius` and `outer_radius` at `y`.
fn push_annulus(mesh: &mut Mesh, inner_radius: f32, outer_radius: f32, y: f32, colour: [f32; 3]) {
    const SEGMENTS: usize = 64;
    for index in 0..SEGMENTS {
        let a0 = index as f32 / SEGMENTS as f32 * TAU;
        let a1 = (index + 1) as f32 / SEGMENTS as f32 * TAU;
        let inner_a = Vec3::new(inner_radius * a0.cos(), y, inner_radius * a0.sin());
        let outer_a = Vec3::new(outer_radius * a0.cos(), y, outer_radius * a0.sin());
        let outer_b = Vec3::new(outer_radius * a1.cos(), y, outer_radius * a1.sin());
        let inner_b = Vec3::new(inner_radius * a1.cos(), y, inner_radius * a1.sin());
        mesh.push_quad_facing(
            inner_a,
            outer_a,
            outer_b,
            inner_b,
            Vec3::UP,
            colour,
            SLOT_STATIC,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACCENT_RED, AMBIENT, CAMERA_AZIMUTH_RAD, CAMERA_WIDEST_FIT_ASPECT, CAR_START_YAW_RAD,
        FIT_HALF_WIDTH_M, FOG_COLOUR, FOV_Y_RAD, LIGHT_BASE_AZIMUTH_RAD, LIGHT_ELEVATION_RAD,
        LIGHT_SWEEP_AMPLITUDE_RAD, LIGHT_SWEEP_PERIOD_S, STUDIO_RADIUS_M, STUDIO_WALL_HEIGHT_M,
        SUN_INTENSITY, TARGET_Y_M, TURNTABLE_PERIOD_S, build_instances, camera_pose, car_visual,
        frame_params, light_sweep_dir, studio_mesh, turntable_yaw_rad,
    };
    use crate::render::car::{CarMesh, INSTANCES_PER_CAR, PLAYER_MARKER, team_palette};
    use crate::render::math::Vec3;

    /// The car's local bounding box: half width (steered wheels), floor and
    /// top height, rear wing and nose tip.
    const CAR_HALF_WIDTH_M: f32 = 1.16;
    const CAR_MIN_Z_M: f32 = -2.39;
    const CAR_MAX_Z_M: f32 = 3.07;
    const CAR_TOP_M: f32 = 1.02;

    #[test]
    fn turntable_turns_once_per_period_at_a_steady_rate() {
        let start = turntable_yaw_rad(0.0);
        assert!((start - CAR_START_YAW_RAD.rem_euclid(std::f32::consts::TAU)).abs() < 1e-5);
        let quarter = turntable_yaw_rad(TURNTABLE_PERIOD_S / 4.0);
        let expected = (start + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU);
        assert!(
            (quarter - expected).abs() < 1e-5,
            "quarter turn {quarter} vs {expected}"
        );
        let full = turntable_yaw_rad(TURNTABLE_PERIOD_S);
        assert!(
            (full - start).abs() < 1e-4,
            "one period returns to the start yaw"
        );
        // Halfway round the car is broadside to where it started.
        let half = turntable_yaw_rad(TURNTABLE_PERIOD_S / 2.0);
        let delta = (half - start) - std::f32::consts::PI;
        assert!(delta.abs() < 1e-4, "half turn delta {delta}");
        // The pose and livery repeat every period.
        let a = car_visual(3, 1.7);
        let b = car_visual(3, 1.7 + TURNTABLE_PERIOD_S);
        assert!(
            (a.yaw - b.yaw).abs() < 1e-3 && (a.x - b.x).abs() < 1e-3 && (a.z - b.z).abs() < 1e-3
        );
    }

    #[test]
    fn car_turns_about_its_geometric_centre_and_wears_the_player_livery() {
        for time_s in [0.0, 1.0, 5.0, 11.0, 19.0] {
            let car = car_visual(4, time_s);
            assert_eq!(car.palette, team_palette(4, true));
            assert_eq!(car.palette.marker, PLAYER_MARKER);
            assert!(
                car.palette.marker[0] > 0.9
                    && car.palette.marker[1] > 0.8
                    && car.palette.marker[2] < 0.2,
                "player marker must stay bright yellow"
            );
            let model = car.model();
            // Local point (0, 0, CAR_CENTRE_Z_M) is the pivot and stays at the origin.
            let centre = model.transform_point(Vec3::new(0.0, 0.0, super::CAR_CENTRE_Z_M));
            assert!(
                centre.length() < 1e-4,
                "turntable centre drifted to {centre:?}"
            );
            // The car wheels stay on the showroom floor.
            let floor = model.transform_point(Vec3::new(0.0, 0.0, 0.0));
            assert!(floor.y.abs() < 1e-5, "car floor height {}", floor.y);
        }
    }

    #[test]
    fn light_sweep_swings_slowly_inside_its_arc_at_a_fixed_elevation() {
        let check_elevation = |dir: Vec3| {
            assert!(
                (dir.length() - 1.0).abs() < 1e-4,
                "light dir not unit: {dir:?}"
            );
            assert!(
                (dir.y - LIGHT_ELEVATION_RAD.sin()).abs() < 1e-4,
                "elevation changed: {}",
                dir.y
            );
        };
        let centre = light_sweep_dir(0.0);
        check_elevation(centre);
        assert!(
            centre.x < 0.0,
            "key light starts on the camera side of the car"
        );
        let peak = light_sweep_dir(LIGHT_SWEEP_PERIOD_S / 4.0);
        let trough = light_sweep_dir(LIGHT_SWEEP_PERIOD_S * 3.0 / 4.0);
        check_elevation(peak);
        check_elevation(trough);
        let azimuth = |dir: Vec3| dir.x.atan2(dir.z);
        assert!((azimuth(centre) - LIGHT_BASE_AZIMUTH_RAD).abs() < 1e-4);
        assert!(
            (azimuth(peak) - (LIGHT_BASE_AZIMUTH_RAD + LIGHT_SWEEP_AMPLITUDE_RAD)).abs() < 1e-4
        );
        assert!(
            (azimuth(trough) - (LIGHT_BASE_AZIMUTH_RAD - LIGHT_SWEEP_AMPLITUDE_RAD)).abs() < 1e-4
        );
        // Across a full minute the light never leaves its slow arc.
        for step in 0..=240 {
            let dir = light_sweep_dir(step as f32 / 4.0);
            check_elevation(dir);
            let offset = azimuth(dir) - LIGHT_BASE_AZIMUTH_RAD;
            assert!(offset.abs() <= LIGHT_SWEEP_AMPLITUDE_RAD + 1e-4);
        }
        // Different periods keep the light moving slowly: no full turn per second.
        let early = light_sweep_dir(0.5);
        let later = light_sweep_dir(1.0);
        assert!((azimuth(later) - azimuth(early)).abs() < 0.25);
    }

    #[test]
    fn camera_frames_the_turning_car_from_every_angle() {
        let local_corners = [
            Vec3::new(-CAR_HALF_WIDTH_M, 0.0, CAR_MIN_Z_M),
            Vec3::new(CAR_HALF_WIDTH_M, 0.0, CAR_MIN_Z_M),
            Vec3::new(-CAR_HALF_WIDTH_M, CAR_TOP_M, CAR_MIN_Z_M),
            Vec3::new(CAR_HALF_WIDTH_M, CAR_TOP_M, CAR_MIN_Z_M),
            Vec3::new(-CAR_HALF_WIDTH_M, 0.0, CAR_MAX_Z_M),
            Vec3::new(CAR_HALF_WIDTH_M, 0.0, CAR_MAX_Z_M),
            Vec3::new(-CAR_HALF_WIDTH_M, CAR_TOP_M, CAR_MAX_Z_M),
            Vec3::new(CAR_HALF_WIDTH_M, CAR_TOP_M, CAR_MAX_Z_M),
        ];
        for aspect in [0.9_f32, 1.0, 1.05, 1.31, 1.6, 1.78] {
            let camera = camera_pose(aspect);
            assert!(
                camera.eye.z < 0.0,
                "camera sits in front of the nose at yaw 0"
            );
            assert!(camera.eye.y > TARGET_Y_M);
            let mut widest: f32 = 0.0;
            for step in 0..48 {
                let time_s = TURNTABLE_PERIOD_S * step as f32 / 48.0;
                let car = car_visual(0, time_s);
                let model = car.model();
                for corner in local_corners {
                    let world = model.transform_point(corner);
                    let clip = camera
                        .view_proj
                        .transform_vec4([world.x, world.y, world.z, 1.0]);
                    assert!(clip[3] > 0.5, "car corner behind the camera");
                    let ndc_x = clip[0] / clip[3];
                    let ndc_y = clip[1] / clip[3];
                    widest = widest.max(ndc_x.abs());
                    assert!(
                        ndc_x.abs() <= 0.97 && ndc_y.abs() <= 0.97,
                        "car corner leaves the frame at aspect {aspect}, t={time_s}: ndc=({ndc_x:.3},{ndc_y:.3})"
                    );
                }
            }
            assert!(
                widest >= 0.55,
                "car should read clearly at aspect {aspect}: max |ndc x| {widest:.3}"
            );
        }
        // The framing half width and target height are the documented ones.
        let square = camera_pose(1.0);
        let distance = (square.eye - square.target).length();
        let half_width = distance * (FOV_Y_RAD * 0.5).tan();
        assert!(
            (half_width - FIT_HALF_WIDTH_M).abs() < 1e-3,
            "half width {half_width}"
        );
        assert!((square.target.y - TARGET_Y_M).abs() < 1e-5);
        // Wider frames keep the widest fit distance instead of moving closer.
        let widest = camera_pose(CAMERA_WIDEST_FIT_ASPECT);
        let wide = camera_pose(16.0 / 9.0);
        assert!((wide.eye - widest.eye).length() < 1e-4);
        const {
            assert!(CAMERA_WIDEST_FIT_ASPECT > 1.0);
            assert!(CAMERA_AZIMUTH_RAD < 0.0 && CAMERA_AZIMUTH_RAD > -1.0);
        }
    }

    #[test]
    fn studio_floor_and_backdrop_wall_cover_the_whole_camera_view() {
        let corners = [(-1.0_f32, 1.0_f32), (1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
        for aspect in [0.9_f32, 1.05, 1.31, 1.6, 1.78] {
            let camera = camera_pose(aspect);
            for (sx, sy) in corners {
                let dir = (camera.forward
                    + camera.right * (sx * camera.tan_half_x)
                    + camera.up * (sy * camera.tan_half_y))
                    .normalized();
                assert!(dir.y < 0.0, "no ray looks above the horizon past the wall");
                // First hit among the floor plane y = 0 and the backdrop wall.
                let floor_t = -camera.eye.y / dir.y;
                assert!(floor_t > 0.0);
                let a = dir.x * dir.x + dir.z * dir.z;
                let b = 2.0 * (camera.eye.x * dir.x + camera.eye.z * dir.z);
                let c = camera.eye.x * camera.eye.x + camera.eye.z * camera.eye.z
                    - super::STUDIO_RADIUS_M * super::STUDIO_RADIUS_M;
                let disc = b * b - 4.0 * a * c;
                let wall_t = if disc >= 0.0 && a > 0.0 {
                    let t = (-b + disc.sqrt()) / (2.0 * a);
                    (t > 0.0).then_some(t)
                } else {
                    None
                };
                let hit = match wall_t {
                    Some(t) if t < floor_t => camera.eye + dir * t,
                    _ => camera.eye + dir * floor_t,
                };
                let radius = (hit.x * hit.x + hit.z * hit.z).sqrt();
                assert!(
                    radius <= super::STUDIO_RADIUS_M + 1e-3,
                    "ray at aspect {aspect} escapes the studio at radius {radius:.2}"
                );
                assert!(
                    hit.y >= -1e-3 && hit.y <= STUDIO_WALL_HEIGHT_M,
                    "ray at aspect {aspect} leaves the studio vertically at y {:.2}",
                    hit.y
                );
            }
        }
        const {
            assert!(
                super::STUDIO_WALL_BAND_M > 0.0 && super::STUDIO_WALL_BAND_M < STUDIO_WALL_HEIGHT_M
            );
        }
    }

    #[test]
    fn studio_mesh_has_floor_wall_and_red_accent_with_sane_normals() {
        let mesh = studio_mesh();
        assert!(
            mesh.triangle_count() > 300,
            "studio too simple: {} triangles",
            mesh.triangle_count()
        );
        let mut floor_up = 0usize;
        let mut wall_inward = 0usize;
        let mut accent = 0usize;
        for vertex in &mesh.vertices {
            let pos = Vec3::new(vertex.pos[0], vertex.pos[1], vertex.pos[2]);
            let normal = Vec3::new(vertex.normal[0], vertex.normal[1], vertex.normal[2]);
            if vertex.colour == ACCENT_RED {
                accent += 1;
                assert!((normal.y - 1.0).abs() < 1e-4, "accent ring must face up");
            }
            if normal.y > 0.99 {
                floor_up += 1;
            } else if pos.y > 0.0 && (pos.x * normal.x + pos.z * normal.z) < 0.0 {
                wall_inward += 1;
            }
        }
        assert!(accent > 0, "red accent ring missing");
        assert!(floor_up > accent, "floor and pad missing");
        assert!(wall_inward > 100, "backdrop wall missing");
        // The wall is taller than the car and the floor extends past the pad.
        const {
            assert!(STUDIO_WALL_HEIGHT_M > 4.0 && STUDIO_RADIUS_M > super::ACCENT_RING_RADIUS_M);
        }
    }

    #[test]
    #[ignore = "renders preview PNG images to the temp directory with a GPU"]
    fn showroom_preview_pngs() {
        use crate::render::Renderer;
        use crate::render::png::encode_png;
        let mesh = CarMesh::build();
        let studio = studio_mesh();
        let dir = std::env::temp_dir().join("130r-showroom-preview");
        std::fs::create_dir_all(&dir).expect("preview dir");
        for (team, time_s, name, (width, height)) in [
            (0u8, 0.0f32, "team0-t0.png", (680u32, 520u32)),
            (0, 6.0, "team0-t6.png", (680, 520)),
            (0, 12.0, "team0-t12.png", (680, 520)),
            (1, 0.0, "team1-t0.png", (680, 520)),
            (0, 0.0, "firstrun-team0.png", (540, 520)),
            (0, 0.0, "wide-team0.png", (739, 720)),
        ] {
            let mut renderer = Renderer::new(width, height, &studio, &mesh).expect("renderer");
            let camera = camera_pose(width as f32 / height as f32);
            let mut instances = Vec::new();
            build_instances(&mut instances, &mesh, team, time_s);
            let params = frame_params(&camera, &instances, time_s);
            let mut pixels = Vec::new();
            renderer.render_sync(&params, &mut pixels).expect("render");
            let png = encode_png(width, height, &pixels).expect("png");
            std::fs::write(dir.join(name), png).expect("write png");
        }
        println!("{}", dir.display());
    }

    #[test]
    fn frame_look_is_a_dry_dark_studio_and_uses_the_player_livery() {
        let camera = camera_pose(1.31);
        let mesh = CarMesh::build();
        let mut instances = Vec::new();
        build_instances(&mut instances, &mesh, 2, 3.0);
        assert_eq!(instances.len(), 1 + INSTANCES_PER_CAR);
        let car_instance = &instances[1];
        let palette = team_palette(2, true);
        assert_eq!(car_instance.primary[..3], palette.primary[..]);
        assert_eq!(car_instance.marker[..3], PLAYER_MARKER);
        let params = frame_params(&camera, &instances, 3.0);
        assert_eq!(params.car_count, 1);
        assert!(params.wetness.abs() < 1e-6, "showroom is always dry");
        assert!(params.pit_highlight.is_none());
        assert_eq!(params.start_lamps_lit, 0, "showroom has no start gantry");
        const {
            assert!(FOG_COLOUR[2] > FOG_COLOUR[0], "studio haze is navy");
        }
        assert!(params.fog_colour[0] + params.fog_colour[1] + params.fog_colour[2] < 0.2);
        const {
            assert!(AMBIENT > 0.4 && SUN_INTENSITY > 0.8);
        }
        assert_eq!(params.shadow_focus.y, 0.35);
        // The key light sweeps between frames while the camera stays put.
        let later = frame_params(&camera, &instances, 3.0 + LIGHT_SWEEP_PERIOD_S / 4.0);
        assert!(params.sun_dir.x != later.sun_dir.x || params.sun_dir.z != later.sun_dir.z);
    }
}
