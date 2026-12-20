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
        // Track data uses x east, z north, y up: with y up that is a
        // left-handed frame in which left of travel is (-tangent_z, tangent_x).
        // Screen right is therefore up × forward; the ordinary right-handed
        // forward × up would show every circuit mirrored left to right.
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
}

impl CameraRig {
    pub fn new(mode: Camera) -> Self {
        Self {
            mode,
            chase_yaw: None,
        }
    }

    pub fn mode(&self) -> Camera {
        self.mode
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
                let target =
                    pose.position + forward * 4.6 + Vec3::new(0.0, 0.95 + pose.slope * 4.6, 0.0);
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
}
