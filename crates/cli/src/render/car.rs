//! Procedural low-poly 2026 Spec car built in code.
//!
//! Local frame: +x right, +y up, +z forward, origin on the ground under the
//! car centre. Parts: floor, monocoque and nose, sidepods, engine cover and
//! airbox, halo, helmet, front wing with separate flaps, rear wing with a
//! separate upper flap, four wheels (front pair steers, all spin), suspension
//! arms and a driver marker so the player's car stands out in a pack.

use super::Instance;
use super::math::{Mat4, Vec3};
use super::mesh::{
    LoftRing, Mesh, SLOT_ACCENT, SLOT_CARBON, SLOT_GLASS, SLOT_MARKER, SLOT_METAL, SLOT_PRIMARY,
    SLOT_RED_LIGHT, SLOT_SECONDARY, SLOT_TYRE, SLOT_WHITE,
};

/// Rolling radius of a Spec car wheel, metres (2026 18-inch tyre).
pub const WHEEL_RADIUS_M: f32 = 0.36;
/// Front-wing flap angle in Corner Mode, radians.
pub const FRONT_FLAP_CORNER_RAD: f32 = 0.42;
/// Front-wing flap angle in Straight Mode, radians.
pub const FRONT_FLAP_STRAIGHT_RAD: f32 = 0.08;
/// Rear-wing flap angle in Corner Mode, radians.
pub const REAR_FLAP_CORNER_RAD: f32 = 0.50;
/// Rear-wing flap angle in Straight Mode, radians.
pub const REAR_FLAP_STRAIGHT_RAD: f32 = 0.10;
/// Instances emitted per car: body, four wheels, front flaps, rear flap.
pub const INSTANCES_PER_CAR: usize = 7;
/// Wheel centres in car-local space: front-left, front-right, rear-left, rear-right.
pub(crate) const WHEEL_POSITIONS: [Vec3; 4] = [
    Vec3::new(-0.84, WHEEL_RADIUS_M, 1.72),
    Vec3::new(0.84, WHEEL_RADIUS_M, 1.72),
    Vec3::new(-0.86, WHEEL_RADIUS_M, -1.58),
    Vec3::new(0.86, WHEEL_RADIUS_M, -1.58),
];

/// Team colours: primary body, secondary trim and accent (helmet, rims).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeamPalette {
    pub primary: [f32; 3],
    pub secondary: [f32; 3],
    pub accent: [f32; 3],
    pub marker: [f32; 3],
}

/// Fictional team liveries for the ten teams (no real team colours or names).
pub const TEAM_PALETTES: [TeamPalette; 10] = [
    TeamPalette {
        primary: [0.86, 0.06, 0.05],
        secondary: [0.95, 0.95, 0.92],
        accent: [0.98, 0.82, 0.10],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.05, 0.16, 0.48],
        secondary: [0.00, 0.78, 0.86],
        accent: [0.95, 0.95, 0.95],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.96, 0.42, 0.04],
        secondary: [0.07, 0.10, 0.22],
        accent: [0.95, 0.92, 0.88],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.03, 0.36, 0.20],
        secondary: [0.90, 0.95, 0.20],
        accent: [0.95, 0.95, 0.95],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.95, 0.80, 0.06],
        secondary: [0.06, 0.06, 0.07],
        accent: [0.95, 0.95, 0.95],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.35, 0.10, 0.55],
        secondary: [0.95, 0.30, 0.65],
        accent: [0.95, 0.95, 0.95],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.00, 0.48, 0.55],
        secondary: [0.05, 0.08, 0.12],
        accent: [0.95, 0.95, 0.95],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.92, 0.92, 0.94],
        secondary: [0.80, 0.07, 0.10],
        accent: [0.07, 0.09, 0.16],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.55, 0.62, 0.70],
        secondary: [0.08, 0.25, 0.65],
        accent: [0.95, 0.95, 0.95],
        marker: [0.85, 0.85, 0.85],
    },
    TeamPalette {
        primary: [0.09, 0.09, 0.10],
        secondary: [0.85, 0.68, 0.20],
        accent: [0.90, 0.90, 0.90],
        marker: [0.85, 0.85, 0.85],
    },
];

/// Bright yellow driver marker so the player's car stands out in a pack.
pub const PLAYER_MARKER: [f32; 3] = [1.0, 0.90, 0.08];

/// Palette for team `index`; the player's car gets the bright marker colour.
pub fn team_palette(index: usize, is_player: bool) -> TeamPalette {
    let mut palette = TEAM_PALETTES[index % TEAM_PALETTES.len()];
    if is_player {
        palette.marker = PLAYER_MARKER;
    }
    palette
}

/// Ghost car palette: pale icy-blue body with a bright cyan marker, distinct
/// from the player's team livery and every AI team palette.
pub fn ghost_palette() -> TeamPalette {
    TeamPalette {
        primary: [0.62, 0.84, 0.95],
        secondary: [0.10, 0.24, 0.34],
        accent: [0.88, 0.96, 1.0],
        marker: [0.40, 0.92, 1.0],
    }
}

/// The shared car meshes and node anchors.
pub struct CarMesh {
    pub body: Mesh,
    pub wheel: Mesh,
    pub front_flaps: Mesh,
    pub rear_flap: Mesh,
    /// Wheel centres in car-local space: front-left, front-right, rear-left, rear-right.
    pub wheel_positions: [Vec3; 4],
    pub front_hinge: Vec3,
    pub rear_hinge: Vec3,
}

impl CarMesh {
    #[cfg(test)]
    pub fn triangle_count(&self) -> usize {
        self.body.triangle_count()
            + 4 * self.wheel.triangle_count()
            + self.front_flaps.triangle_count()
            + self.rear_flap.triangle_count()
    }

    /// Builds the whole procedural car once.
    pub fn build() -> Self {
        let (body, front_hinge, rear_hinge) = build_body();
        let wheel = build_wheel();
        Self {
            body,
            wheel,
            front_flaps: build_front_flaps(),
            rear_flap: build_rear_flap(),
            wheel_positions: WHEEL_POSITIONS,
            front_hinge,
            rear_hinge,
        }
    }
}

/// A car as the renderer sees it: pose, moving parts and colours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarVisual {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: f32,
    /// Front-wheel steering angle in the car's local render frame, radians
    /// (visual only). Positive turns the front wheels toward local +x (the
    /// car's right); negative turns them toward the left. The simulation's
    /// `steer_angle` is positive-left, so `view3d::visual_steer_rad` flips the
    /// sign once at the snapshot-to-render boundary.
    pub steer_rad: f32,
    /// Wheel spin angle, radians (render-only accumulator).
    pub wheel_spin_rad: f32,
    /// Front-wing flap angle, radians.
    pub front_flap_rad: f32,
    /// Rear-wing flap angle, radians.
    pub rear_flap_rad: f32,
    /// Pitch from the road under the car, radians: positive raises the nose
    /// (uphill). Render-only.
    pub pitch_rad: f32,
    /// Roll from road banking under the car, radians: positive raises the
    /// left side. Render-only.
    pub roll_rad: f32,
    pub palette: TeamPalette,
}

impl CarVisual {
    /// Flap angles for an Active Aero mode (`straight` opens the flaps).
    pub fn flap_angles(straight: bool) -> (f32, f32) {
        if straight {
            (FRONT_FLAP_STRAIGHT_RAD, REAR_FLAP_STRAIGHT_RAD)
        } else {
            (FRONT_FLAP_CORNER_RAD, REAR_FLAP_CORNER_RAD)
        }
    }

    /// Model matrix that places a car-local point in the world: yaw, then
    /// roll about the forward axis (+roll raises the left side) and pitch
    /// about the right axis (+pitch raises the nose).
    pub fn model(&self) -> Mat4 {
        Mat4::translation(Vec3::new(self.x, self.y, self.z))
            .mul(&Mat4::rotation_y(std::f32::consts::FRAC_PI_2 - self.yaw))
            .mul(&Mat4::rotation_z(-self.roll_rad))
            .mul(&Mat4::rotation_x(-self.pitch_rad))
    }
}

fn palette_instance(palette: &TeamPalette) -> Instance {
    Instance {
        model: Mat4::IDENTITY.m,
        primary: [
            palette.primary[0],
            palette.primary[1],
            palette.primary[2],
            1.0,
        ],
        secondary: [
            palette.secondary[0],
            palette.secondary[1],
            palette.secondary[2],
            1.0,
        ],
        accent: [palette.accent[0], palette.accent[1], palette.accent[2], 1.0],
        marker: [palette.marker[0], palette.marker[1], palette.marker[2], 1.0],
    }
}

/// Appends the seven instances of one car to `out`.
pub fn push_car_instances(out: &mut Vec<Instance>, mesh: &CarMesh, car: &CarVisual) {
    let car_model = car.model();
    let base = palette_instance(&car.palette);
    let mut instance = |model: Mat4| {
        let mut item = base;
        item.model = model.m;
        out.push(item);
    };
    instance(car_model);
    for (index, &position) in mesh.wheel_positions.iter().enumerate() {
        let steer = if index < 2 { car.steer_rad } else { 0.0 };
        let local = Mat4::translation(position)
            .mul(&Mat4::rotation_y(steer))
            .mul(&Mat4::rotation_x(car.wheel_spin_rad));
        instance(car_model.mul(&local));
    }
    instance(
        car_model
            .mul(&Mat4::translation(mesh.front_hinge))
            .mul(&Mat4::rotation_x(car.front_flap_rad)),
    );
    instance(
        car_model
            .mul(&Mat4::translation(mesh.rear_hinge))
            .mul(&Mat4::rotation_x(car.rear_flap_rad)),
    );
}

fn build_body() -> (Mesh, Vec3, Vec3) {
    let mut m = Mesh::new();
    let white = [1.0, 1.0, 1.0];

    // Floor and plank.
    m.push_box(
        Vec3::new(0.0, 0.075, -0.15),
        Vec3::new(0.86, 0.035, 1.45),
        white,
        SLOT_CARBON,
    );
    m.push_box(
        Vec3::new(0.0, 0.06, 1.38),
        Vec3::new(0.92, 0.02, 0.24),
        white,
        SLOT_CARBON,
    );

    // Monocoque, cockpit sides and engine cover.
    let monocoque = [
        LoftRing::new(1.95, 0.0, 0.34, 0.13, 0.10).chamfer(0.4),
        LoftRing::new(1.55, 0.0, 0.40, 0.24, 0.17).chamfer(0.45),
        LoftRing::new(1.05, 0.0, 0.46, 0.36, 0.24).chamfer(0.5),
        LoftRing::new(0.45, 0.0, 0.50, 0.42, 0.29).chamfer(0.55),
        LoftRing::new(-0.25, 0.0, 0.52, 0.38, 0.30).chamfer(0.55),
        LoftRing::new(-0.95, 0.0, 0.44, 0.28, 0.24).chamfer(0.5),
        LoftRing::new(-1.65, 0.0, 0.34, 0.16, 0.14).chamfer(0.45),
        LoftRing::new(-2.05, 0.0, 0.28, 0.08, 0.07).chamfer(0.45),
    ];
    m.push_loft(&monocoque, white, SLOT_PRIMARY);

    // Nose cone.
    let nose = [
        LoftRing::new(2.92, 0.0, 0.17, 0.055, 0.045).chamfer(0.35),
        LoftRing::new(2.55, 0.0, 0.20, 0.10, 0.07).chamfer(0.4),
        LoftRing::new(2.20, 0.0, 0.25, 0.15, 0.095).chamfer(0.4),
        LoftRing::new(1.90, 0.0, 0.31, 0.19, 0.115).chamfer(0.4),
    ];
    m.push_loft(&nose, white, SLOT_PRIMARY);

    // Sidepods with dark inlets and secondary-coloured top strips.
    for side in [-1.0f32, 1.0] {
        let x = side * 0.56;
        let sidepod = [
            LoftRing::new(0.72, x, 0.36, 0.19, 0.15).chamfer(0.45),
            LoftRing::new(0.30, x, 0.36, 0.24, 0.21).chamfer(0.45),
            LoftRing::new(-0.50, x, 0.32, 0.23, 0.19).chamfer(0.45),
            LoftRing::new(-1.35, x, 0.26, 0.16, 0.13).chamfer(0.45),
            LoftRing::new(-1.75, x, 0.22, 0.07, 0.07).chamfer(0.4),
        ];
        m.push_loft(&sidepod, white, SLOT_PRIMARY);
        m.push_box(
            Vec3::new(x, 0.36, 0.728),
            Vec3::new(0.14, 0.10, 0.012),
            white,
            SLOT_GLASS,
        );
        m.push_box(
            Vec3::new(x, 0.555, -0.35),
            Vec3::new(0.16, 0.012, 0.55),
            white,
            SLOT_SECONDARY,
        );
    }

    // Airbox and roll hoop above the driver.
    let airbox = [
        LoftRing::new(0.04, 0.0, 0.80, 0.11, 0.10).chamfer(0.5),
        LoftRing::new(-0.18, 0.0, 0.86, 0.15, 0.15).chamfer(0.5),
        LoftRing::new(-0.55, 0.0, 0.80, 0.13, 0.12).chamfer(0.5),
        LoftRing::new(-0.95, 0.0, 0.68, 0.08, 0.06).chamfer(0.5),
    ];
    m.push_loft(&airbox, white, SLOT_PRIMARY);
    m.push_box(
        Vec3::new(0.0, 0.80, 0.048),
        Vec3::new(0.065, 0.055, 0.012),
        white,
        SLOT_GLASS,
    );
    // T-cam pod and engine-cover spine carry the driver marker colour.
    m.push_box(
        Vec3::new(0.0, 0.985, -0.18),
        Vec3::new(0.035, 0.03, 0.07),
        white,
        SLOT_MARKER,
    );
    m.push_box(
        Vec3::new(0.0, 0.78, -0.92),
        Vec3::new(0.022, 0.035, 0.5),
        white,
        SLOT_MARKER,
    );
    // Shark fin with the team's secondary colour.
    m.push_box(
        Vec3::new(0.0, 0.86, -1.05),
        Vec3::new(0.012, 0.14, 0.45),
        white,
        SLOT_SECONDARY,
    );

    // Cockpit opening and driver helmet with visor.
    m.push_box(
        Vec3::new(0.0, 0.735, 0.42),
        Vec3::new(0.23, 0.03, 0.32),
        white,
        SLOT_GLASS,
    );
    m.push_sphere(
        Vec3::new(0.0, 0.80, 0.30),
        Vec3::new(0.12, 0.115, 0.13),
        white,
        SLOT_ACCENT,
        5,
        8,
    );
    m.push_box(
        Vec3::new(0.0, 0.812, 0.412),
        Vec3::new(0.078, 0.03, 0.028),
        white,
        SLOT_GLASS,
    );
    // Shoulder headrest padding.
    m.push_box(
        Vec3::new(0.0, 0.73, 0.10),
        Vec3::new(0.20, 0.06, 0.06),
        white,
        SLOT_CARBON,
    );

    // Halo: centre pillar, curved hoop and a marker-coloured top cap.
    m.push_beam(
        Vec3::new(0.0, 0.69, 1.12),
        Vec3::new(0.0, 0.885, 1.04),
        0.022,
        white,
        SLOT_CARBON,
    );
    let hoop_right = [
        Vec3::new(0.34, 0.745, -0.16),
        Vec3::new(0.37, 0.85, 0.10),
        Vec3::new(0.33, 0.895, 0.52),
        Vec3::new(0.21, 0.905, 0.85),
        Vec3::new(0.0, 0.905, 1.04),
    ];
    for pair in hoop_right.windows(2) {
        m.push_beam(pair[0], pair[1], 0.021, white, SLOT_CARBON);
        let left_a = Vec3::new(-pair[0].x, pair[0].y, pair[0].z);
        let left_b = Vec3::new(-pair[1].x, pair[1].y, pair[1].z);
        m.push_beam(left_a, left_b, 0.021, white, SLOT_CARBON);
    }
    m.push_box(
        Vec3::new(0.0, 0.93, 0.99),
        Vec3::new(0.04, 0.012, 0.055),
        white,
        SLOT_MARKER,
    );

    // Front wing main plane and endplates (flaps are a separate node).
    m.push_box(
        Vec3::new(0.0, 0.085, 2.82),
        Vec3::new(0.93, 0.02, 0.20),
        white,
        SLOT_CARBON,
    );
    m.push_box(
        Vec3::new(0.0, 0.07, 2.60),
        Vec3::new(0.70, 0.015, 0.08),
        white,
        SLOT_PRIMARY,
    );
    for side in [-1.0f32, 1.0] {
        m.push_box(
            Vec3::new(side * 0.93, 0.17, 2.80),
            Vec3::new(0.016, 0.14, 0.27),
            white,
            SLOT_SECONDARY,
        );
    }
    let front_hinge = Vec3::new(0.0, 0.125, 2.68);

    // Rear wing: endplates, main plane, beam wing and rain light. The upper
    // flap is a separate node.
    for side in [-1.0f32, 1.0] {
        m.push_box(
            Vec3::new(side * 0.52, 0.86, -2.12),
            Vec3::new(0.018, 0.24, 0.27),
            white,
            SLOT_SECONDARY,
        );
    }
    m.push_box(
        Vec3::new(0.0, 0.78, -2.14),
        Vec3::new(0.52, 0.022, 0.17),
        white,
        SLOT_PRIMARY,
    );
    m.push_box(
        Vec3::new(0.0, 0.46, -2.08),
        Vec3::new(0.48, 0.018, 0.09),
        white,
        SLOT_CARBON,
    );
    m.push_box(
        Vec3::new(0.0, 0.56, -2.30),
        Vec3::new(0.05, 0.05, 0.02),
        white,
        SLOT_RED_LIGHT,
    );
    let rear_hinge = Vec3::new(0.0, 0.805, -1.99);

    // Suspension arms and pushrods to all four hubs.
    for (index, &hub) in WHEEL_POSITIONS.iter().enumerate() {
        let side = if hub.x < 0.0 { -1.0 } else { 1.0 };
        let inner_x = side * if index < 2 { 0.28 } else { 0.26 };
        let outer_x = side * (hub.x.abs() - 0.20);
        for (dz, y_in, y_out) in [(0.27, 0.30, 0.28), (-0.27, 0.40, 0.34)] {
            m.push_beam(
                Vec3::new(inner_x, y_in, hub.z + dz),
                Vec3::new(outer_x, y_out, hub.z + dz),
                0.017,
                white,
                SLOT_CARBON,
            );
        }
        m.push_beam(
            Vec3::new(inner_x, 0.52, hub.z - 0.06),
            Vec3::new(outer_x, 0.40, hub.z + 0.05),
            0.015,
            white,
            SLOT_CARBON,
        );
    }

    let _ = SLOT_WHITE;
    (m, front_hinge, rear_hinge)
}

fn build_wheel() -> Mesh {
    let mut m = Mesh::new();
    let white = [1.0, 1.0, 1.0];
    m.push_cylinder_x(WHEEL_RADIUS_M, 0.19, 16, white, SLOT_TYRE);
    m.push_cylinder_x(WHEEL_RADIUS_M * 0.60, 0.197, 14, white, SLOT_METAL);
    m.push_cylinder_x(WHEEL_RADIUS_M * 0.30, 0.202, 10, white, SLOT_ACCENT);
    m
}

fn build_front_flaps() -> Mesh {
    let mut m = Mesh::new();
    let white = [1.0, 1.0, 1.0];
    for side in [-1.0f32, 1.0] {
        m.push_box(
            Vec3::new(side * 0.47, 0.0, -0.15),
            Vec3::new(0.42, 0.012, 0.14),
            white,
            SLOT_SECONDARY,
        );
        m.push_box(
            Vec3::new(side * 0.45, 0.022, -0.36),
            Vec3::new(0.40, 0.010, 0.095),
            white,
            SLOT_PRIMARY,
        );
    }
    m
}

fn build_rear_flap() -> Mesh {
    let mut m = Mesh::new();
    let white = [1.0, 1.0, 1.0];
    m.push_box(
        Vec3::new(0.0, 0.0, -0.17),
        Vec3::new(0.50, 0.014, 0.15),
        white,
        SLOT_SECONDARY,
    );
    m
}

#[cfg(test)]
mod tests {
    use super::{
        CarMesh, CarVisual, INSTANCES_PER_CAR, TEAM_PALETTES, push_car_instances, team_palette,
    };
    use crate::render::Instance;
    use crate::render::math::Vec3;

    #[test]
    fn car_mesh_has_all_required_parts_within_the_triangle_budget() {
        let mesh = CarMesh::build();
        assert!(mesh.body.triangle_count() > 300, "body too simple");
        assert!(mesh.front_flaps.triangle_count() >= 4);
        assert!(mesh.rear_flap.triangle_count() >= 2);
        let total = mesh.triangle_count();
        assert!(
            (1000..4000).contains(&total),
            "expected a few thousand triangles per car, got {total}"
        );
        assert_eq!(mesh.wheel_positions.len(), 4);
    }

    #[test]
    fn car_dimensions_fit_a_2026_formula_car() {
        let mesh = CarMesh::build();
        let mut min = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for v in mesh
            .body
            .vertices
            .iter()
            .chain(mesh.front_flaps.vertices.iter())
        {
            assert!(v.pos.iter().all(|c| c.is_finite()));
            min.x = min.x.min(v.pos[0]);
            max.x = max.x.max(v.pos[0]);
            min.y = min.y.min(v.pos[1]);
            max.y = max.y.max(v.pos[1]);
            min.z = min.z.min(v.pos[2]);
            max.z = max.z.max(v.pos[2]);
        }
        // Wheels stick out past the body at their hub positions.
        let widest = [min.x, max.x]
            .iter()
            .map(|x| x.abs())
            .fold(0.0f32, f32::max)
            .max(0.86 + 0.19);
        let width = widest * 2.0;
        let length = max.z - min.z;
        assert!(length > 4.9 && length < 5.9, "length {length} m");
        assert!(
            (1.85..=2.1).contains(&width),
            "width {width} m not a formula car"
        );
        assert!(max.y > 0.9 && max.y < 1.2, "height {} m", max.y - min.y);
    }

    #[test]
    fn rear_flap_is_a_separate_part_that_moves_with_aero_mode() {
        let mesh = CarMesh::build();
        let mut corner = Vec::new();
        let mut straight = Vec::new();
        let (front_c, rear_c) = CarVisual::flap_angles(false);
        let (front_s, rear_s) = CarVisual::flap_angles(true);
        assert!(
            front_c > front_s && rear_c > rear_s,
            "Straight Mode opens the flaps"
        );
        let a = car_with(front_c, rear_c);
        let b = car_with(front_s, rear_s);
        push_car_instances(&mut corner, &mesh, &a);
        push_car_instances(&mut straight, &mesh, &b);
        assert_eq!(corner.len(), INSTANCES_PER_CAR);
        assert_ne!(corner[5].model, straight[5].model, "front flaps must move");
        assert_ne!(corner[6].model, straight[6].model, "rear flap must move");
        assert_eq!(corner[0].model, straight[0].model, "body stays put");
    }

    #[test]
    fn car_visual_positive_steer_points_front_wheels_right() {
        use super::super::math::Mat4;
        let mesh = CarMesh::build();
        let neutral = car_with(0.0, 0.0);
        let right = CarVisual {
            steer_rad: 0.25,
            ..neutral
        };
        let left = CarVisual {
            steer_rad: -0.25,
            ..neutral
        };
        let (mut right_out, mut left_out) = (Vec::new(), Vec::new());
        push_car_instances(&mut right_out, &mesh, &right);
        push_car_instances(&mut left_out, &mesh, &left);
        let right_axis = right.model().transform_vector(Vec3::new(1.0, 0.0, 0.0));
        let forward = Vec3::new(0.0, 0.0, 1.0);
        let right_wheel = Mat4 {
            m: right_out[1].model,
        }
        .transform_vector(forward);
        let left_wheel = Mat4 {
            m: left_out[1].model,
        }
        .transform_vector(forward);
        assert!(
            right_wheel.dot(right_axis) > 0.0,
            "positive CarVisual::steer_rad turns the front wheels right: {right_wheel:?}"
        );
        assert!(
            left_wheel.dot(right_axis) < 0.0,
            "negative CarVisual::steer_rad turns the front wheels left: {left_wheel:?}"
        );
    }

    #[test]
    fn front_wheels_steer_and_all_wheels_spin() {
        let mesh = CarMesh::build();
        let neutral = car_with(0.0, 0.0);
        let steered = CarVisual {
            steer_rad: 0.3,
            ..neutral
        };
        let spun = CarVisual {
            wheel_spin_rad: 1.0,
            ..neutral
        };
        let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
        push_car_instances(&mut a, &mesh, &neutral);
        push_car_instances(&mut b, &mesh, &steered);
        push_car_instances(&mut c, &mesh, &spun);
        assert_ne!(a[1].model, b[1].model, "front-left wheel steers");
        assert_ne!(a[2].model, b[2].model, "front-right wheel steers");
        assert_eq!(a[3].model, b[3].model, "rear-left wheel does not steer");
        assert_eq!(a[4].model, b[4].model, "rear-right wheel does not steer");
        for wheel in 1..=4 {
            assert_ne!(a[wheel].model, c[wheel].model, "wheel {wheel} spins");
        }
    }

    #[test]
    fn player_car_has_a_distinct_marker_colour() {
        let player = team_palette(0, true);
        let rival = team_palette(0, false);
        assert_ne!(player.marker, rival.marker);
        assert_eq!(player.primary, rival.primary, "same team colours");
        assert!(TEAM_PALETTES.len() == 10);
        for palette in TEAM_PALETTES {
            for c in [palette.primary, palette.secondary, palette.accent] {
                assert!(c.iter().all(|v| (0.0..=1.0).contains(v)));
            }
        }
        let mut instances: Vec<Instance> = Vec::new();
        push_car_instances(
            &mut instances,
            &CarMesh::build(),
            &CarVisual {
                palette: player,
                ..car_with(0.0, 0.0)
            },
        );
        assert_eq!(instances[0].marker[0], super::PLAYER_MARKER[0]);
    }

    #[test]
    fn car_model_places_the_nose_along_the_heading() {
        // yaw 0 points along +x (simulation heading convention).
        let car = CarVisual {
            x: 10.0,
            y: 2.0,
            z: -4.0,
            yaw: 0.0,
            ..car_with(0.0, 0.0)
        };
        let model = car.model();
        let nose = model.transform_point(Vec3::new(0.0, 0.0, 2.5));
        assert!((nose.x - 12.5).abs() < 1e-4);
        assert!((nose.z + 4.0).abs() < 1e-4);
        assert!((nose.y - 2.0).abs() < 1e-4);
        let side = model.transform_point(Vec3::new(1.0, 0.0, 0.0));
        assert!(
            (side.z + 5.0).abs() < 1e-4,
            "right side of a +x car points to -z"
        );
    }

    #[test]
    fn ten_team_liveries_are_distinct_and_match_the_engine_roster() {
        assert_eq!(TEAM_PALETTES.len(), engine::roster::TEAM_COUNT);
        let mut palettes: std::collections::BTreeSet<([u32; 3], [u32; 3], [u32; 3])> =
            std::collections::BTreeSet::new();
        for palette in TEAM_PALETTES {
            let quantise = |c: [f32; 3]| {
                [
                    (c[0] * 1000.0).round() as u32,
                    (c[1] * 1000.0).round() as u32,
                    (c[2] * 1000.0).round() as u32,
                ]
            };
            let key = (
                quantise(palette.primary),
                quantise(palette.secondary),
                quantise(palette.accent),
            );
            assert!(palettes.insert(key), "each team has its own livery");
        }
        let roster_palettes: std::collections::BTreeSet<u8> = engine::roster::TEAMS
            .iter()
            .map(|team| team.palette)
            .collect();
        assert_eq!(
            roster_palettes,
            (0..engine::roster::TEAM_COUNT as u8).collect(),
            "every roster team maps to its own palette"
        );
    }

    #[test]
    fn car_model_pitch_raises_the_nose_and_roll_raises_the_left_side() {
        let level = car_with(0.0, 0.0);
        let pitched = CarVisual {
            pitch_rad: 0.12,
            ..level
        };
        let rolled = CarVisual {
            roll_rad: 0.15,
            ..level
        };
        let nose = Vec3::new(0.0, 0.0, 2.5);
        let tail = Vec3::new(0.0, 0.0, -2.5);
        let left = Vec3::new(-1.0, 0.0, 0.0);
        let right = Vec3::new(1.0, 0.0, 0.0);
        let pitched_model = pitched.model();
        assert!(
            pitched_model.transform_point(nose).y > 0.1,
            "uphill pitch must raise the nose"
        );
        assert!(
            pitched_model.transform_point(tail).y < -0.1,
            "uphill pitch must lower the tail"
        );
        let rolled_model = rolled.model();
        assert!(
            rolled_model.transform_point(left).y > 0.1,
            "positive roll must raise the left side"
        );
        assert!(
            rolled_model.transform_point(right).y < -0.1,
            "positive roll must lower the right side"
        );
        // Pitch and roll leave the car centre at its placed height.
        let centre = pitched_model.transform_point(Vec3::ZERO);
        assert!(centre.x.abs() < 1e-5 && centre.y.abs() < 1e-5 && centre.z.abs() < 1e-5);
    }

    fn car_with(front_flap_rad: f32, rear_flap_rad: f32) -> CarVisual {
        CarVisual {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            steer_rad: 0.0,
            wheel_spin_rad: 0.0,
            front_flap_rad,
            rear_flap_rad,
            pitch_rad: 0.0,
            roll_rad: 0.0,
            palette: team_palette(0, true),
        }
    }
}
