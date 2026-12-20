//! Small 3D vector and matrix helpers for the renderer boundary (f32).
//!
//! The simulation stays in f64; poses and snapshots are converted to f32 once
//! when they enter the scene. Column-major 4x4 matrices match WGSL `mat4x4f`
//! and wgpu clip space (depth 0..1, right-handed world viewed down -z).

use std::ops::{Add, Mul, Sub};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const UP: Vec3 = Vec3 {
        x: 0.0,
        y: 1.0,
        z: 0.0,
    };

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    pub fn dot(self, other: Vec3) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Vec3) -> Vec3 {
        Vec3::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn normalized(self) -> Vec3 {
        let length = self.length();
        if length > 1e-8 {
            self * (1.0 / length)
        } else {
            Vec3::ZERO
        }
    }
}

impl Add for Vec3 {
    type Output = Vec3;

    fn add(self, other: Vec3) -> Vec3 {
        Vec3::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;

    fn sub(self, other: Vec3) -> Vec3 {
        Vec3::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

impl Mul<f32> for Vec3 {
    type Output = Vec3;

    fn mul(self, scale: f32) -> Vec3 {
        Vec3::new(self.x * scale, self.y * scale, self.z * scale)
    }
}

/// Column-major 4x4 matrix: `m[column][row]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4 {
    pub m: [[f32; 4]; 4],
}

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4 {
        m: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub fn from_cols(c0: [f32; 4], c1: [f32; 4], c2: [f32; 4], c3: [f32; 4]) -> Mat4 {
        Mat4 {
            m: [c0, c1, c2, c3],
        }
    }

    pub fn translation(t: Vec3) -> Mat4 {
        let mut out = Mat4::IDENTITY;
        out.m[3][0] = t.x;
        out.m[3][1] = t.y;
        out.m[3][2] = t.z;
        out
    }

    pub fn scaling(s: Vec3) -> Mat4 {
        let mut out = Mat4::IDENTITY;
        out.m[0][0] = s.x;
        out.m[1][1] = s.y;
        out.m[2][2] = s.z;
        out
    }

    pub fn rotation_x(angle: f32) -> Mat4 {
        let (s, c) = angle.sin_cos();
        Mat4::from_cols(
            [1.0, 0.0, 0.0, 0.0],
            [0.0, c, s, 0.0],
            [0.0, -s, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        )
    }

    /// Right-handed rotation about local +z (car forward) by `angle`: +x
    /// (right) turns toward +y, +y toward -x.
    pub fn rotation_z(angle: f32) -> Mat4 {
        let (s, c) = angle.sin_cos();
        Mat4::from_cols(
            [c, s, 0.0, 0.0],
            [-s, c, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        )
    }

    pub fn rotation_y(angle: f32) -> Mat4 {
        let (s, c) = angle.sin_cos();
        Mat4::from_cols(
            [c, 0.0, -s, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [s, 0.0, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        )
    }

    /// Model matrix whose local +x, +y, +z axes map to `right`, `up`, `forward`
    /// and whose origin sits at `origin`.
    pub fn from_basis(right: Vec3, up: Vec3, forward: Vec3, origin: Vec3) -> Mat4 {
        Mat4::from_cols(
            [right.x, right.y, right.z, 0.0],
            [up.x, up.y, up.z, 0.0],
            [forward.x, forward.y, forward.z, 0.0],
            [origin.x, origin.y, origin.z, 1.0],
        )
    }

    /// Right-handed perspective projection with wgpu depth range 0..1.
    pub fn perspective(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let f = 1.0 / (fov_y_rad * 0.5).tan();
        let mut out = Mat4::from_cols(
            [f / aspect, 0.0, 0.0, 0.0],
            [0.0, f, 0.0, 0.0],
            [0.0, 0.0, far / (near - far), -1.0],
            [0.0, 0.0, far * near / (near - far), 0.0],
        );
        out.m[3][3] = 0.0;
        out
    }

    /// Right-handed orthographic projection with depth range 0..1.
    pub fn orthographic(half_width: f32, half_height: f32, near: f32, far: f32) -> Mat4 {
        let depth = far - near;
        Mat4::from_cols(
            [1.0 / half_width, 0.0, 0.0, 0.0],
            [0.0, 1.0 / half_height, 0.0, 0.0],
            [0.0, 0.0, -1.0 / depth, 0.0],
            [0.0, 0.0, -near / depth, 1.0],
        )
    }

    /// Right-handed look-at view matrix (camera looks down its own -z).
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
        let forward = (target - eye).normalized();
        // World x is east, y is up and z is north: facing +z (north), +x
        // (east) is on the right, so screen right is up x forward.
        let right = up.cross(forward).normalized();
        let real_up = forward.cross(right);
        Mat4::from_cols(
            [right.x, real_up.x, -forward.x, 0.0],
            [right.y, real_up.y, -forward.y, 0.0],
            [right.z, real_up.z, -forward.z, 0.0],
            [-right.dot(eye), -real_up.dot(eye), forward.dot(eye), 1.0],
        )
    }

    pub fn mul(&self, other: &Mat4) -> Mat4 {
        let mut out = [[0.0f32; 4]; 4];
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0;
                for k in 0..4 {
                    sum += self.m[k][row] * other.m[col][k];
                }
                out[col][row] = sum;
            }
        }
        Mat4 { m: out }
    }

    pub fn transform_point(&self, point: Vec3) -> Vec3 {
        let v = self.transform_vec4([point.x, point.y, point.z, 1.0]);
        Vec3::new(v[0] / v[3], v[1] / v[3], v[2] / v[3])
    }

    pub fn transform_vector(&self, vector: Vec3) -> Vec3 {
        let v = self.transform_vec4([vector.x, vector.y, vector.z, 0.0]);
        Vec3::new(v[0], v[1], v[2])
    }

    pub fn transform_vec4(&self, v: [f32; 4]) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for (row, slot) in out.iter_mut().enumerate() {
            *slot = self.m[0][row] * v[0]
                + self.m[1][row] * v[1]
                + self.m[2][row] * v[2]
                + self.m[3][row] * v[3];
        }
        out
    }
}

/// Interpolates between two yaw angles along the shortest arc.
pub fn lerp_angle(from: f32, to: f32, t: f32) -> f32 {
    let mut delta = to - from;
    while delta > std::f32::consts::PI {
        delta -= std::f32::consts::TAU;
    }
    while delta < -std::f32::consts::PI {
        delta += std::f32::consts::TAU;
    }
    from + delta * t
}

#[cfg(test)]
mod tests {
    use super::{Mat4, Vec3, lerp_angle};

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn perspective_maps_near_to_zero_and_far_to_one() {
        let view_proj = Mat4::perspective(1.0, 16.0 / 9.0, 0.5, 500.0);
        let near = view_proj.transform_vec4([0.0, 0.0, -0.5, 1.0]);
        assert_close(near[2] / near[3], 0.0);
        let far = view_proj.transform_vec4([0.0, 0.0, -500.0, 1.0]);
        assert_close(far[2] / far[3], 1.0);
        let clamped = view_proj.transform_vec4([0.5, 0.0, -0.5, 1.0]);
        let expected = 0.5 / (0.5 * 16.0 / 9.0 * (0.5f32).tan());
        assert_close(clamped[0] / clamped[3], expected);
    }

    #[test]
    fn look_at_puts_the_target_on_the_forward_axis() {
        let eye = Vec3::new(0.0, 5.0, -10.0);
        let target = Vec3::new(0.0, 1.0, 0.0);
        let view = Mat4::look_at(eye, target, Vec3::UP);
        let local = view.transform_point(target);
        assert_close(local.x, 0.0);
        assert_close(local.y, 0.0);
        assert_close(local.z, -(target - eye).length());
        let eye_local = view.transform_point(eye);
        assert_close(eye_local.z, 0.0);
    }

    #[test]
    fn orthographic_light_view_puts_points_inside_the_unit_cube() {
        let view = Mat4::look_at(
            Vec3::new(0.0, 60.0, 0.0),
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 1.0),
        );
        let proj = Mat4::orthographic(40.0, 40.0, 1.0, 200.0).mul(&view);
        let clip = proj.transform_vec4([10.0, 0.0, 0.0, 1.0]);
        let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
        // With up = +z the light camera's right axis is +x, so +x maps to +0.25.
        assert_close(ndc[0], 0.25);
        assert_close(ndc[1], 0.0);
        assert!(
            ndc[2] > 0.0 && ndc[2] < 1.0,
            "depth {} outside 0..1",
            ndc[2]
        );
    }

    #[test]
    fn car_basis_maps_local_forward_to_the_heading() {
        let yaw = 0.7f32;
        let forward = Vec3::new(yaw.cos(), 0.0, yaw.sin());
        let right = Vec3::new(yaw.sin(), 0.0, -yaw.cos());
        let model = Mat4::from_basis(right, Vec3::UP, forward, Vec3::new(3.0, 1.0, 5.0));
        let nose = model.transform_point(Vec3::new(0.0, 0.0, 2.0));
        assert_close(nose.x, 3.0 + 2.0 * yaw.cos());
        assert_close(nose.z, 5.0 + 2.0 * yaw.sin());
        let side = model.transform_point(Vec3::new(1.0, 0.0, 0.0));
        assert_close((side - Vec3::new(3.0, 1.0, 5.0)).dot(right), 1.0);
    }

    #[test]
    fn rotation_x_spins_the_wheel_around_its_axle() {
        let rot = Mat4::rotation_x(std::f32::consts::FRAC_PI_2);
        let top = rot.transform_point(Vec3::new(0.0, 1.0, 0.0));
        assert_close(top.y, 0.0);
        assert_close(top.z, 1.0);
    }

    #[test]
    fn lerp_angle_takes_the_short_way_across_pi() {
        let a = lerp_angle(3.0, -3.0, 0.5);
        assert!(a.abs() > 3.0, "expected wrap through pi, got {a}");
    }
}
