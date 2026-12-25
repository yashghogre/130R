//! Chase camera, T-cam and Cockpit camera poses computed from a car pose.
//!
//! Camera state lives only in the renderer: it reads the interpolated pose and
//! speed and never writes anything back into the simulation.

use engine::profile::Camera;

use super::math::{Mat4, Vec3, lerp_angle};

/// Chase camera base vertical field of view, degrees.
const CHASE_FOV_DEG: f32 = 58.0;
/// T-cam vertical field of view, degrees.
const TCAM_FOV_DEG: f32 = 66.0;
/// Cockpit camera vertical field of view, degrees.
const COCKPIT_FOV_DEG: f32 = 72.0;
/// Extra field of view at top speed, degrees (mild speed effect).
const SPEED_FOV_GAIN_DEG: f32 = 9.0;
/// Speed at which the speed field-of-view effect is at full strength, m/s (~300 km/h).
const SPEED_FOV_FULL_MPS: f32 = 83.0;
/// Chase camera follow rate for yaw smoothing, 1/s.
const CHASE_YAW_RATE: f32 = 5.5;
/// Chase camera distance behind the car, metres.
const CHASE_DISTANCE_M: f32 = 5.8;
/// Chase camera height above the car origin, metres.
const CHASE_HEIGHT_M: f32 = 2.15;
/// Chase camera target distance ahead of the car, metres.
const CHASE_TARGET_DISTANCE_M: f32 = 4.6;
/// Chase camera target height above the car origin, metres.
const CHASE_TARGET_HEIGHT_M: f32 = 0.95;
/// Height of the T-cam above the car origin (just above the airbox), metres.
const TCAM_HEIGHT_M: f32 = 1.26;
/// Cockpit camera height (driver's eye), metres.
const COCKPIT_EYE_HEIGHT_M: f32 = 0.86;
/// Near and far planes, metres.
const NEAR_M: f32 = 0.12;
const FAR_M: f32 = 3500.0;

/// The car pose the cameras look at; `y` is the track elevation at the car.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarPose {
    pub position: Vec3,
    pub yaw: f32,
    /// Track slope at the car (rise over run), for pitching the view.
    pub slope: f32,
}

impl CarPose {
    pub fn forward(&self) -> Vec3 {
        Vec3::new(self.yaw.cos(), 0.0, self.yaw.sin())
    }

    pub fn right(&self) -> Vec3 {
        Vec3::new(self.yaw.sin(), 0.0, -self.yaw.cos())
    }

    /// Forward direction pitched along the track slope.
    pub fn forward_pitched(&self) -> Vec3 {
        Vec3::new(self.yaw.cos(), self.slope, self.yaw.sin()).normalized()
    }
}

/// A resolved camera: position, basis, field of view and view-projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraPose {
    pub eye: Vec3,
    pub target: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub fov_y_rad: f32,
    pub tan_half_x: f32,
    pub tan_half_y: f32,
    pub view_proj: Mat4,
}

impl CameraPose {
    pub fn look_at(eye: Vec3, target: Vec3, fov_y_rad: f32, aspect: f32) -> Self {
        let forward = (target - eye).normalized();
        // x east, y up, z north: facing north (+z), east (+x) is screen right.
        // Track data left is (-tangent_z, tangent_x), so screen right is
        // up x forward; forward x up would mirror every circuit.
        let right = Vec3::UP.cross(forward).normalized();
        let up = forward.cross(right);
        let tan_half_y = (fov_y_rad * 0.5).tan();
        let tan_half_x = tan_half_y * aspect;
        let proj = Mat4::perspective(fov_y_rad, aspect, NEAR_M, FAR_M);
        // Same layout as `Mat4::look_at`, with right = up × forward.
        let view = Mat4::from_cols(
            [right.x, up.x, -forward.x, 0.0],
            [right.y, up.y, -forward.y, 0.0],
            [right.z, up.z, -forward.z, 0.0],
            [-right.dot(eye), -up.dot(eye), forward.dot(eye), 1.0],
        );
        Self {
            eye,
            target,
            forward,
            right,
            up,
            fov_y_rad,
            tan_half_x,
            tan_half_y,
            view_proj: proj.mul(&view),
        }
    }
}

/// Holds the chosen camera and its render-only smoothing state.
#[derive(Debug, Clone)]
pub struct CameraRig {
    mode: Camera,
    chase_yaw: Option<f32>,
    look_back: bool,
}

impl CameraRig {
    pub fn new(mode: Camera) -> Self {
        Self {
            mode,
            chase_yaw: None,
            look_back: false,
        }
    }

    pub fn mode(&self) -> Camera {
        self.mode
    }

    /// Whether the temporary Look back camera is active.
    pub fn look_back(&self) -> bool {
        self.look_back
    }

    /// Switches the temporary Look back camera on or off. It never changes the
    /// underlying camera mode.
    pub fn set_look_back(&mut self, active: bool) {
        self.look_back = active;
    }

    pub fn set_mode(&mut self, mode: Camera) {
        self.mode = mode;
        self.chase_yaw = None;
    }

    /// Advances to the next camera in Chase → T-cam → Cockpit → Chase order.
    pub fn cycle(&mut self) -> Camera {
        self.set_mode(self.mode.next());
        self.mode
    }

    /// Advances the chase smoothing by `dt` seconds and returns the pose.
    pub fn update(&mut self, pose: &CarPose, speed_mps: f32, dt: f32, aspect: f32) -> CameraPose {
        let yaw = match self.chase_yaw {
            Some(previous) => lerp_angle(previous, pose.yaw, (dt * CHASE_YAW_RATE).clamp(0.0, 1.0)),
            None => pose.yaw,
        };
        self.chase_yaw = Some(yaw);
        self.pose_for(pose, yaw, speed_mps, aspect)
    }

    /// Camera pose without advancing the smoothing (gallery and first frame).
    pub fn pose_now(&self, pose: &CarPose, speed_mps: f32, aspect: f32) -> CameraPose {
        let yaw = self.chase_yaw.unwrap_or(pose.yaw);
        self.pose_for(pose, yaw, speed_mps, aspect)
    }

    fn pose_for(&self, pose: &CarPose, chase_yaw: f32, speed_mps: f32, aspect: f32) -> CameraPose {
        let speed = (speed_mps / SPEED_FOV_FULL_MPS).clamp(0.0, 1.0);
        if self.look_back {
            // Mirror the Chase camera: eye ahead looking back at the car using
            // the car yaw directly, with the Chase FOV and speed gain.
            let forward = Vec3::new(pose.yaw.cos(), 0.0, pose.yaw.sin());
            let fov_deg = CHASE_FOV_DEG + SPEED_FOV_GAIN_DEG * speed;
            let fov = fov_deg.to_radians();
            let eye =
                pose.position + forward * CHASE_DISTANCE_M + Vec3::new(0.0, CHASE_HEIGHT_M, 0.0);
            let target = pose.position - forward * CHASE_TARGET_DISTANCE_M
                + Vec3::new(
                    0.0,
                    CHASE_TARGET_HEIGHT_M - pose.slope * CHASE_TARGET_DISTANCE_M,
                    0.0,
                );
            return CameraPose::look_at(eye, target, fov, aspect);
        }
        let base = match self.mode {
            Camera::Chase => CHASE_FOV_DEG,
            Camera::Tcam => TCAM_FOV_DEG,
            Camera::Cockpit => COCKPIT_FOV_DEG,
        };
        let fov_deg = base + SPEED_FOV_GAIN_DEG * speed;
        let fov = fov_deg.to_radians();
        match self.mode {
            Camera::Chase => {
                let forward = Vec3::new(chase_yaw.cos(), 0.0, chase_yaw.sin());
                let eye = pose.position - forward * CHASE_DISTANCE_M
                    + Vec3::new(0.0, CHASE_HEIGHT_M, 0.0);
                let target = pose.position
                    + forward * CHASE_TARGET_DISTANCE_M
                    + Vec3::new(
                        0.0,
                        CHASE_TARGET_HEIGHT_M + pose.slope * CHASE_TARGET_DISTANCE_M,
                        0.0,
                    );
                CameraPose::look_at(eye, target, fov, aspect)
            }
            Camera::Tcam => {
                let forward = pose.forward_pitched();
                let horizontal = pose.forward();
                let eye = pose.position + Vec3::new(0.0, TCAM_HEIGHT_M, 0.0) - horizontal * 0.05;
                let target = eye + forward * 30.0 - Vec3::new(0.0, 2.0, 0.0);
                CameraPose::look_at(eye, target, fov, aspect)
            }
            Camera::Cockpit => {
                let forward = pose.forward_pitched();
                let horizontal = pose.forward();
                // The driver's eye sits just ahead of the helmet so the
                // driver's own helmet never blocks the view; the halo frames it.
                let eye =
                    pose.position + Vec3::new(0.0, COCKPIT_EYE_HEIGHT_M, 0.0) + horizontal * 0.47;
                let target = eye + forward * 30.0 - Vec3::new(0.0, 0.9, 0.0);
                CameraPose::look_at(eye, target, fov, aspect)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CameraRig, CarPose};
    use crate::render::math::Vec3;
    use engine::profile::Camera;

    fn pose() -> CarPose {
        CarPose {
            position: Vec3::new(10.0, 4.0, -20.0),
            yaw: 0.0,
            slope: 0.0,
        }
    }

    #[test]
    fn cameras_cycle_in_glossary_order() {
        let mut rig = CameraRig::new(Camera::Chase);
        assert_eq!(rig.cycle(), Camera::Tcam);
        assert_eq!(rig.cycle(), Camera::Cockpit);
        assert_eq!(rig.cycle(), Camera::Chase);
    }

    #[test]
    fn chase_camera_sits_behind_and_above_the_car() {
        let rig = CameraRig::new(Camera::Chase);
        let view = rig.pose_now(&pose(), 0.0, 16.0 / 9.0);
        let forward = pose().forward();
        let offset = view.eye - pose().position;
        assert!(
            offset.dot(forward) < -5.0,
            "chase camera must be behind the car"
        );
        assert!(view.eye.y > pose().position.y + 1.8);
        let target_offset = view.target - pose().position;
        assert!(target_offset.dot(forward) > 3.0, "chase camera looks ahead");
    }

    #[test]
    fn tcam_sits_above_the_airbox_and_cockpit_at_the_driver_eye() {
        let base = pose();
        let tcam = CameraRig::new(Camera::Tcam).pose_now(&base, 0.0, 16.0 / 9.0);
        let cockpit = CameraRig::new(Camera::Cockpit).pose_now(&base, 0.0, 16.0 / 9.0);
        let tcam_height = tcam.eye.y - base.position.y;
        let cockpit_height = cockpit.eye.y - base.position.y;
        assert!(
            (tcam_height - 1.26).abs() < 1e-3,
            "T-cam height {tcam_height}"
        );
        assert!(
            (cockpit_height - 0.86).abs() < 1e-3,
            "Cockpit height {cockpit_height}"
        );
        assert!(tcam.eye.y > cockpit.eye.y);
        assert!(tcam.forward.dot(base.forward()) > 0.9);
        assert!(cockpit.forward.dot(base.forward()) > 0.9);
    }

    #[test]
    fn camera_yaw_follows_the_car_heading() {
        let base = CarPose {
            yaw: std::f32::consts::FRAC_PI_2,
            ..pose()
        };
        let rig = CameraRig::new(Camera::Chase);
        let view = rig.pose_now(&base, 0.0, 16.0 / 9.0);
        let offset = view.eye - base.position;
        assert!(
            offset.z < -5.0,
            "camera sits behind a car heading +z, offset {offset:?}"
        );
        assert!(offset.x.abs() < 0.5);
    }

    #[test]
    fn speed_widens_the_field_of_view_mildly_and_stays_bounded() {
        for mode in [Camera::Chase, Camera::Tcam, Camera::Cockpit] {
            let rig = CameraRig::new(mode);
            let slow = rig.pose_now(&pose(), 0.0, 16.0 / 9.0).fov_y_rad;
            let fast = rig.pose_now(&pose(), 83.0, 16.0 / 9.0).fov_y_rad;
            let overspeed = rig.pose_now(&pose(), 500.0, 16.0 / 9.0).fov_y_rad;
            assert!(fast > slow, "speed should widen the FOV");
            assert!(
                (fast - slow).to_degrees() < 10.0,
                "FOV effect must stay mild"
            );
            assert!((overspeed - fast).abs() < 1e-6, "FOV effect is clamped");
        }
    }

    #[test]
    fn chase_smoothing_follows_turns_gradually() {
        let rig = CameraRig::new(Camera::Chase);
        let mut live = rig.clone();
        let base = pose();
        let first = live.update(&base, 40.0, 1.0 / 60.0, 16.0 / 9.0);
        let initial = rig.pose_now(&base, 40.0, 16.0 / 9.0);
        assert_eq!(first.eye, initial.eye);
        let turned = CarPose { yaw: 1.0, ..base };
        let eased = live.update(&turned, 40.0, 1.0 / 60.0, 16.0 / 9.0);
        let snapped = rig.pose_now(&turned, 40.0, 16.0 / 9.0);
        assert_ne!(
            eased.eye, snapped.eye,
            "chase yaw should ease toward the new heading"
        );
        // The car pose is read-only: camera math never mutates it.
        assert_eq!(turned.yaw, 1.0);
    }

    #[test]
    fn a_point_on_the_tracks_right_projects_to_the_right_of_the_screen() {
        // Heading +x: the track's left normal (-tangent_z, tangent_x) is +z,
        // so the track's right is -z and must land on the right of the screen.
        let rig = CameraRig::new(Camera::Chase);
        let view = rig.pose_now(&pose(), 0.0, 16.0 / 9.0);
        let right_point = view.view_proj.transform_vec4([10.0, 4.5, -21.0, 1.0]);
        let left_point = view.view_proj.transform_vec4([10.0, 4.5, -19.0, 1.0]);
        let right_ndc_x = right_point[0] / right_point[3];
        let left_ndc_x = left_point[0] / left_point[3];
        assert!(
            right_ndc_x > 0.0,
            "a point on the track's right projected to ndc x {right_ndc_x}"
        );
        assert!(
            left_ndc_x < 0.0,
            "a point on the track's left projected to ndc x {left_ndc_x}"
        );
        assert!(view.right.z < -0.9, "camera right vector {:?}", view.right);
    }

    #[test]
    fn view_projection_puts_the_car_in_front_of_the_camera() {
        let rig = CameraRig::new(Camera::Chase);
        let view = rig.pose_now(&pose(), 0.0, 16.0 / 9.0);
        let clip = view.view_proj.transform_vec4([10.0, 4.5, -19.0, 1.0]);
        assert!(clip[3] > 0.0, "target must be in front of the camera");
        let ndc_x = clip[0] / clip[3];
        let ndc_y = clip[1] / clip[3];
        let ndc_z = clip[2] / clip[3];
        assert!(ndc_x.abs() < 1.0 && ndc_y.abs() < 1.0);
        assert!(
            (0.0..=1.0).contains(&ndc_z),
            "depth {ndc_z} outside wgpu range"
        );
    }

    #[test]
    fn look_back_eye_is_ahead_and_target_behind_and_shows_own_car_and_pursuer() {
        let base = pose();
        let forward = base.forward();
        let aspect = 16.0 / 9.0;
        let mut rig = CameraRig::new(Camera::Chase);
        rig.set_look_back(true);
        assert!(rig.look_back());
        let view = rig.pose_now(&base, 0.0, aspect);

        let eye_offset = view.eye - base.position;
        assert!(
            (eye_offset.dot(forward) - 5.8).abs() < 1e-3,
            "look-back eye offset along forward {eye_offset:?}"
        );
        assert!(
            (eye_offset.y - 2.15).abs() < 1e-3,
            "eye height {eye_offset:?}"
        );
        let target_offset = view.target - base.position;
        assert!(
            (target_offset.dot(forward) + 4.6).abs() < 1e-3,
            "look-back target offset along forward {target_offset:?}"
        );
        assert!(
            (target_offset.y - 0.95).abs() < 1e-3,
            "target height {target_offset:?}"
        );
        assert!(
            view.forward.dot(forward) < -0.9,
            "look-back camera must look backward, forward {:?}",
            view.forward
        );

        // The player's own car and a pursuer 8 m behind both project in front
        // of the camera and inside the frame.
        let own_car = base.position + Vec3::new(0.0, 0.6, 0.0);
        let pursuer = base.position - forward * 8.0 + Vec3::new(0.0, 0.6, 0.0);
        for point in [own_car, pursuer] {
            let clip = view
                .view_proj
                .transform_vec4([point.x, point.y, point.z, 1.0]);
            assert!(
                clip[3] > 0.0,
                "point {point:?} must be in front of look-back camera"
            );
            let ndc_x = clip[0] / clip[3];
            let ndc_y = clip[1] / clip[3];
            let ndc_z = clip[2] / clip[3];
            assert!(
                ndc_x.abs() < 1.0 && ndc_y.abs() < 1.0,
                "point {point:?} projects outside the frame at ndc ({ndc_x}, {ndc_y})"
            );
            assert!((0.0..=1.0).contains(&ndc_z), "depth {ndc_z} outside range");
        }

        // The mirrored target follows the road slope behind the car.
        let sloped = CarPose {
            slope: 0.04,
            ..base
        };
        let sloped_target = rig.pose_now(&sloped, 0.0, aspect).target - sloped.position;
        assert!(
            (sloped_target.y - (0.95 - 0.04 * 4.6)).abs() < 1e-3,
            "sloped look-back target offset {sloped_target:?}"
        );
    }

    #[test]
    fn look_back_works_from_all_three_camera_modes_with_the_chase_fov() {
        let base = pose();
        let aspect = 16.0 / 9.0;
        let reference = {
            let mut rig = CameraRig::new(Camera::Chase);
            rig.set_look_back(true);
            rig.pose_now(&base, 83.0, aspect)
        };
        for mode in [Camera::Chase, Camera::Tcam, Camera::Cockpit] {
            let mut rig = CameraRig::new(mode);
            rig.set_look_back(true);
            let fast = rig.pose_now(&base, 83.0, aspect);
            assert_eq!(fast.eye, reference.eye, "{mode:?} look-back eye");
            assert_eq!(fast.target, reference.target, "{mode:?} look-back target");
            assert!(
                (fast.fov_y_rad - reference.fov_y_rad).abs() < 1e-6,
                "{mode:?} look-back FOV"
            );
            assert!(
                (fast.fov_y_rad.to_degrees() - 67.0).abs() < 1e-3,
                "Chase FOV plus full speed gain, got {}",
                fast.fov_y_rad.to_degrees()
            );
            let slow = rig.pose_now(&base, 0.0, aspect);
            assert!((slow.fov_y_rad.to_degrees() - 58.0).abs() < 1e-3);
            let over = rig.pose_now(&base, 500.0, aspect);
            assert!(
                (over.fov_y_rad - fast.fov_y_rad).abs() < 1e-6,
                "speed FOV gain stays bounded"
            );
        }
    }

    #[test]
    fn look_back_survives_mode_changes_and_release_returns_to_the_underlying_mode() {
        let base = pose();
        let aspect = 16.0 / 9.0;
        let mut rig = CameraRig::new(Camera::Chase);
        assert!(!rig.look_back(), "look back defaults off");
        let normal_chase = rig.pose_now(&base, 30.0, aspect);
        rig.set_look_back(true);
        let look = rig.pose_now(&base, 30.0, aspect);
        assert_ne!(look.eye, normal_chase.eye);

        assert_eq!(rig.cycle(), Camera::Tcam);
        assert!(rig.look_back(), "cycling the camera keeps look back active");
        assert_eq!(
            rig.pose_now(&base, 30.0, aspect).eye,
            look.eye,
            "cycling while held keeps the look-back pose"
        );
        rig.set_mode(Camera::Cockpit);
        assert!(rig.look_back(), "setting the camera keeps look back active");
        rig.set_look_back(false);
        assert!(!rig.look_back());
        let restored = rig.pose_now(&base, 30.0, aspect);
        let expected = CameraRig::new(Camera::Cockpit).pose_now(&base, 30.0, aspect);
        assert_eq!(
            restored.eye, expected.eye,
            "release restores Cockpit camera"
        );
        assert_eq!(restored.target, expected.target);
        assert!((restored.fov_y_rad - expected.fov_y_rad).abs() < 1e-6);
    }

    #[test]
    fn look_back_update_keeps_chase_yaw_smoothed_for_release() {
        let base = pose();
        let turned = CarPose { yaw: 1.0, ..base };
        let dt = 1.0 / 60.0;
        let aspect = 16.0 / 9.0;
        let mut expected_rig = CameraRig::new(Camera::Chase);
        expected_rig.update(&base, 30.0, dt, aspect);
        let expected = expected_rig.update(&turned, 30.0, dt, aspect);

        let mut rig = CameraRig::new(Camera::Chase);
        rig.update(&base, 30.0, dt, aspect);
        rig.set_look_back(true);
        let look = rig.update(&turned, 30.0, dt, aspect);
        let offset = look.eye - turned.position;
        assert!(
            (offset.dot(turned.forward()) - 5.8).abs() < 1e-3,
            "look back ignores smoothed yaw and uses the car yaw directly: {offset:?}"
        );
        rig.set_look_back(false);
        let released = rig.pose_now(&turned, 30.0, aspect);
        for (name, got, want) in [
            ("eye", released.eye, expected.eye),
            ("target", released.target, expected.target),
        ] {
            assert!(
                (got.x - want.x).abs() < 1e-4
                    && (got.y - want.y).abs() < 1e-4
                    && (got.z - want.z).abs() < 1e-4,
                "released {name} {got:?} should equal the continuously smoothed {want:?}"
            );
        }
        let snapped = CameraRig::new(Camera::Chase).pose_now(&turned, 30.0, aspect);
        assert!(
            (released.eye.x - snapped.eye.x).abs() > 0.1,
            "release must return to the smoothed forward view, not snap to the car yaw"
        );
    }
}
