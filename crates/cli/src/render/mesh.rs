//! Procedural mesh builder shared by the car and circuit models.
//!
//! Every vertex carries a position, a normal, a fallback RGB colour and a
//! colour slot. Slot 0 uses the vertex colour (static scenery); slots 1..4 use
//! the per-car palette, and slots 5+ pick fixed materials in the shader.

use super::math::{Mat4, Vec3};

/// Fixed material slots resolved in the fragment shader.
pub const SLOT_STATIC: f32 = 0.0;
pub const SLOT_PRIMARY: f32 = 1.0;
pub const SLOT_SECONDARY: f32 = 2.0;
pub const SLOT_ACCENT: f32 = 3.0;
pub const SLOT_MARKER: f32 = 4.0;
pub const SLOT_CARBON: f32 = 5.0;
pub const SLOT_GLASS: f32 = 6.0;
pub const SLOT_WHITE: f32 = 7.0;
pub const SLOT_TYRE: f32 = 8.0;
pub const SLOT_METAL: f32 = 9.0;
pub const SLOT_RED_LIGHT: f32 = 10.0;
/// First of the five start-gantry lamp lens slots (11..=15). Bit `i` of the
/// per-frame lamp mask lights slot `SLOT_START_LAMP_BASE + i` in the shader.
pub const SLOT_START_LAMP_BASE: f32 = 11.0;
/// Number of lamps on the start gantry and bits in the lamp mask.
pub const START_LAMP_COUNT: u8 = 5;

/// One GPU vertex: 10 floats, 40 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub colour: [f32; 3],
    pub slot: f32,
}

/// CPU-side triangle mesh with 32-bit indices.
#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl Mesh {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn vertex_count(&self) -> u32 {
        self.vertices.len() as u32
    }

    #[cfg(test)]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Appends a triangle whose winding is counter-clockwise from outside.
    pub fn push_triangle(&mut self, a: Vec3, b: Vec3, c: Vec3, colour: [f32; 3], slot: f32) {
        let normal = (b - a).cross(c - a).normalized();
        let base = self.vertex_count();
        for pos in [a, b, c] {
            self.vertices.push(Vertex {
                pos: pos.to_array(),
                normal: normal.to_array(),
                colour,
                slot,
            });
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    /// Appends a flat-shaded quad `a, b, c, d` listed counter-clockwise from outside.
    // The four corners plus colour and slot are the natural inputs here; a
    // wrapper struct would only add noise at every call site.
    #[allow(
        clippy::too_many_arguments,
        reason = "the four corners, colour and slot are the natural inputs for a flat quad"
    )]
    pub fn push_quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, colour: [f32; 3], slot: f32) {
        let normal = (b - a).cross(d - a).normalized();
        let base = self.vertex_count();
        for pos in [a, b, c, d] {
            self.vertices.push(Vertex {
                pos: pos.to_array(),
                normal: normal.to_array(),
                colour,
                slot,
            });
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Appends a flat quad facing `outward`; `points` are re-ordered if needed.
    // Geometry and material components are passed directly, as in `push_quad`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the four corners, outward normal, colour and slot are the natural inputs for a facing quad"
    )]
    pub fn push_quad_facing(
        &mut self,
        a: Vec3,
        b: Vec3,
        c: Vec3,
        d: Vec3,
        outward: Vec3,
        colour: [f32; 3],
        slot: f32,
    ) {
        let normal = (b - a).cross(d - a);
        if normal.dot(outward) < 0.0 {
            self.push_quad(a, d, c, b, colour, slot);
        } else {
            self.push_quad(a, b, c, d, colour, slot);
        }
    }

    /// Axis-aligned box given by its centre and half extents.
    pub fn push_box(&mut self, center: Vec3, half: Vec3, colour: [f32; 3], slot: f32) {
        let transform = Mat4::translation(center).mul(&Mat4::scaling(Vec3::new(
            half.x * 2.0,
            half.y * 2.0,
            half.z * 2.0,
        )));
        self.push_box_transformed(&transform, colour, slot);
    }

    /// Unit cube `[-0.5, 0.5]^3` transformed by `transform` (no mirroring).
    pub fn push_box_transformed(&mut self, transform: &Mat4, colour: [f32; 3], slot: f32) {
        const CORNERS: [Vec3; 8] = [
            Vec3::new(-0.5, -0.5, -0.5),
            Vec3::new(0.5, -0.5, -0.5),
            Vec3::new(0.5, 0.5, -0.5),
            Vec3::new(-0.5, 0.5, -0.5),
            Vec3::new(-0.5, -0.5, 0.5),
            Vec3::new(0.5, -0.5, 0.5),
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(-0.5, 0.5, 0.5),
        ];
        let faces: [[usize; 4]; 6] = [
            [4, 5, 6, 7], // +z
            [1, 0, 3, 2], // -z
            [5, 1, 2, 6], // +x
            [0, 4, 7, 3], // -x
            [7, 6, 2, 3], // +y
            [0, 1, 5, 4], // -y
        ];
        let p: [Vec3; 8] = std::array::from_fn(|i| transform.transform_point(CORNERS[i]));
        for face in faces {
            let normal = (p[face[1]] - p[face[0]])
                .cross(p[face[3]] - p[face[0]])
                .normalized();
            for &index in &face {
                self.vertices.push(Vertex {
                    pos: p[index].to_array(),
                    normal: normal.to_array(),
                    colour,
                    slot,
                });
            }
            let start = self.vertex_count() - 4;
            self.indices.extend_from_slice(&[
                start,
                start + 1,
                start + 2,
                start,
                start + 2,
                start + 3,
            ]);
        }
    }

    /// A square beam from `a` to `b` with half extents `half` across.
    pub fn push_beam(&mut self, a: Vec3, b: Vec3, half: f32, colour: [f32; 3], slot: f32) {
        let along = b - a;
        let length = along.length();
        if length < 1e-5 {
            return;
        }
        let forward = along * (1.0 / length);
        let hint = if forward.y.abs() > 0.9 {
            Vec3::new(1.0, 0.0, 0.0)
        } else {
            Vec3::UP
        };
        let right = forward.cross(hint).normalized();
        let up = right.cross(forward);
        let origin = (a + b) * 0.5;
        let model = Mat4::from_basis(
            right * (half * 2.0),
            up * (half * 2.0),
            forward * length,
            origin,
        );
        self.push_box_transformed(&model, colour, slot);
    }

    /// Octagonal ring loft along the z axis. Rings run front (+z) to back (-z).
    pub fn push_loft(&mut self, rings: &[LoftRing], colour: [f32; 3], slot: f32) {
        if rings.len() < 2 {
            return;
        }
        let points: Vec<[Vec3; 8]> = rings
            .iter()
            .map(|ring| {
                let hw = ring.half_w.max(1e-4);
                let hh = ring.half_h.max(1e-4);
                let cut = ring.chamfer.clamp(0.0, 0.95) * hw.min(hh);
                let x = ring.center_x;
                let y = ring.center_y;
                let z = ring.z;
                [
                    Vec3::new(x + hw, y - hh + cut, z),
                    Vec3::new(x + hw, y + hh - cut, z),
                    Vec3::new(x + hw - cut, y + hh, z),
                    Vec3::new(x - hw + cut, y + hh, z),
                    Vec3::new(x - hw, y + hh - cut, z),
                    Vec3::new(x - hw, y - hh + cut, z),
                    Vec3::new(x - hw + cut, y - hh, z),
                    Vec3::new(x + hw - cut, y - hh, z),
                ]
            })
            .collect();
        for k in 0..rings.len() - 1 {
            let front = &points[k];
            let back = &points[k + 1];
            let mid_y = 0.5 * (rings[k].center_y + rings[k + 1].center_y);
            for i in 0..8 {
                let j = (i + 1) % 8;
                let centroid = (front[i] + front[j] + back[i] + back[j]) * 0.25;
                let outward = Vec3::new(centroid.x - rings[0].center_x, centroid.y - mid_y, 0.0);
                let outward = if outward.length() < 1e-5 {
                    Vec3::new(0.0, 0.0, 1.0)
                } else {
                    outward
                };
                self.push_quad_facing(front[i], back[i], back[j], front[j], outward, colour, slot);
            }
        }
        // Caps.
        let front = &points[0];
        let center_front = Vec3::new(rings[0].center_x, rings[0].center_y, rings[0].z);
        for i in 0..8 {
            let j = (i + 1) % 8;
            self.push_triangle(center_front, front[i], front[j], colour, slot);
        }
        let last = rings.len() - 1;
        let back = &points[last];
        let center_back = Vec3::new(rings[last].center_x, rings[last].center_y, rings[last].z);
        for i in 0..8 {
            let j = (i + 1) % 8;
            self.push_triangle(center_back, back[j], back[i], colour, slot);
        }
    }

    /// Cylinder whose axis runs along x, centred on the origin.
    pub fn push_cylinder_x(
        &mut self,
        radius: f32,
        half_len: f32,
        segments: usize,
        color: [f32; 3],
        slot: f32,
    ) {
        let segments = segments.max(3);
        let ring = |x: f32, k: usize| -> Vec3 {
            let angle = k as f32 / segments as f32 * std::f32::consts::TAU;
            Vec3::new(x, radius * angle.cos(), radius * angle.sin())
        };
        let fx = half_len;
        let bx = -half_len;
        for k in 0..segments {
            let a0 = ring(fx, k);
            let a1 = ring(fx, k + 1);
            let b0 = ring(bx, k);
            let b1 = ring(bx, k + 1);
            let mid = (a0 + a1 + b0 + b1) * 0.25;
            let outward = Vec3::new(0.0, mid.y, mid.z);
            self.push_quad_facing(a0, b0, b1, a1, outward, color, slot);
            let front_center = Vec3::new(fx, 0.0, 0.0);
            self.push_triangle(front_center, a0, a1, color, slot);
            let back_center = Vec3::new(bx, 0.0, 0.0);
            self.push_triangle(back_center, b1, b0, color, slot);
        }
    }

    /// Low-poly UV sphere.
    pub fn push_sphere(
        &mut self,
        center: Vec3,
        scale: Vec3,
        color: [f32; 3],
        slot: f32,
        rings: usize,
        segments: usize,
    ) {
        let rings = rings.max(2);
        let segments = segments.max(3);
        let point = |lat: usize, lon: usize| -> Vec3 {
            let theta = lat as f32 / rings as f32 * std::f32::consts::PI;
            let phi = lon as f32 / segments as f32 * std::f32::consts::TAU;
            let p = Vec3::new(
                theta.sin() * phi.cos() * scale.x,
                theta.cos() * scale.y,
                theta.sin() * phi.sin() * scale.z,
            );
            center + p
        };
        for lat in 0..rings {
            for lon in 0..segments {
                let a = point(lat, lon);
                let b = point(lat + 1, lon);
                let c = point(lat + 1, lon + 1);
                let d = point(lat, lon + 1);
                let mid = (a + b + c + d) * 0.25;
                let outward = mid - center;
                if lat == 0 {
                    self.push_triangle_facing(a, b, c, outward, color, slot);
                } else if lat == rings - 1 {
                    self.push_triangle_facing(a, b, d, outward, color, slot);
                } else {
                    self.push_quad_facing(a, b, c, d, outward, color, slot);
                }
            }
        }
    }

    fn push_triangle_facing(
        &mut self,
        a: Vec3,
        b: Vec3,
        c: Vec3,
        outward: Vec3,
        color: [f32; 3],
        slot: f32,
    ) {
        if (b - a).cross(c - a).dot(outward) < 0.0 {
            self.push_triangle(a, c, b, color, slot);
        } else {
            self.push_triangle(a, b, c, color, slot);
        }
    }

    /// Appends `other` transformed by `transform`.
    pub fn append_transformed(&mut self, other: &Mesh, transform: &Mat4) {
        let base = self.vertex_count();
        for vertex in &other.vertices {
            let pos =
                transform.transform_point(Vec3::new(vertex.pos[0], vertex.pos[1], vertex.pos[2]));
            let normal = transform
                .transform_vector(Vec3::new(
                    vertex.normal[0],
                    vertex.normal[1],
                    vertex.normal[2],
                ))
                .normalized();
            self.vertices.push(Vertex {
                pos: pos.to_array(),
                normal: normal.to_array(),
                colour: vertex.colour,
                slot: vertex.slot,
            });
        }
        self.indices
            .extend(other.indices.iter().map(|index| index + base));
    }

    /// Transforms all vertices in place.
    #[cfg(test)]
    pub fn transform(&mut self, transform: &Mat4) {
        for vertex in &mut self.vertices {
            let pos =
                transform.transform_point(Vec3::new(vertex.pos[0], vertex.pos[1], vertex.pos[2]));
            let normal = transform
                .transform_vector(Vec3::new(
                    vertex.normal[0],
                    vertex.normal[1],
                    vertex.normal[2],
                ))
                .normalized();
            vertex.pos = pos.to_array();
            vertex.normal = normal.to_array();
        }
    }
}

/// One octagonal cross-section of a loft.
#[derive(Debug, Clone, Copy)]
pub struct LoftRing {
    pub z: f32,
    pub center_x: f32,
    pub center_y: f32,
    pub half_w: f32,
    pub half_h: f32,
    pub chamfer: f32,
}

impl LoftRing {
    pub fn new(z: f32, center_x: f32, center_y: f32, half_w: f32, half_h: f32) -> Self {
        Self {
            z,
            center_x,
            center_y,
            half_w,
            half_h,
            chamfer: 0.4,
        }
    }

    pub fn chamfer(mut self, chamfer: f32) -> Self {
        self.chamfer = chamfer;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{LoftRing, Mesh, SLOT_STATIC};
    use crate::render::math::Vec3;

    #[test]
    fn box_has_twelve_outward_triangles() {
        let mut mesh = Mesh::new();
        mesh.push_box(
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(0.5, 0.5, 0.5),
            [1.0, 0.0, 0.0],
            SLOT_STATIC,
        );
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.triangle_count(), 12);
        for vertex in &mesh.vertices {
            let pos = Vec3::new(vertex.pos[0], vertex.pos[1], vertex.pos[2]);
            let normal = Vec3::new(vertex.normal[0], vertex.normal[1], vertex.normal[2]);
            let outward = pos - Vec3::new(1.0, 2.0, 3.0);
            assert!(normal.dot(outward) > 0.0, "normal points inward");
        }
    }

    #[test]
    fn loft_triangles_face_outward() {
        let rings = [
            LoftRing::new(2.0, 0.0, 0.5, 0.3, 0.2),
            LoftRing::new(0.0, 0.0, 0.5, 0.6, 0.4),
        ];
        let mut mesh = Mesh::new();
        mesh.push_loft(&rings, [1.0, 1.0, 1.0], SLOT_STATIC);
        assert!(mesh.triangle_count() > 8);
        for vertex in &mesh.vertices {
            let pos = Vec3::new(vertex.pos[0], vertex.pos[1], vertex.pos[2]);
            let normal = Vec3::new(vertex.normal[0], vertex.normal[1], vertex.normal[2]);
            let axis = Vec3::new(0.0, 0.5, pos.z.clamp(0.0, 2.0));
            let outward = pos - axis;
            assert!(
                normal.dot(outward) >= -1e-3,
                "loft normal {normal:?} points inward at {pos:?}"
            );
        }
    }

    #[test]
    fn cylinder_triangles_face_away_from_the_axis() {
        let mut mesh = Mesh::new();
        mesh.push_cylinder_x(0.4, 0.2, 12, [0.1, 0.1, 0.1], super::SLOT_TYRE);
        for vertex in &mesh.vertices {
            let normal = Vec3::new(vertex.normal[0], vertex.normal[1], vertex.normal[2]);
            let pos = Vec3::new(vertex.pos[0], vertex.pos[1], vertex.pos[2]);
            let radial = Vec3::new(0.0, pos.y, pos.z);
            if radial.length() > 0.05 && normal.x.abs() < 0.9 {
                assert!(normal.dot(radial) > 0.0, "cylinder normal points inward");
            }
        }
    }

    #[test]
    fn transform_moves_vertices_and_normals() {
        let mut mesh = Mesh::new();
        mesh.push_box(
            Vec3::ZERO,
            Vec3::new(0.5, 0.5, 0.5),
            [1.0, 1.0, 1.0],
            SLOT_STATIC,
        );
        mesh.transform(&crate::render::math::Mat4::translation(Vec3::new(
            0.0, 0.0, 5.0,
        )));
        assert!(mesh.vertices.iter().all(|v| v.pos[2] >= 4.0));
    }
}
