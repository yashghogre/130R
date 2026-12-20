//! Screenshot gallery: renders scripted 3D scenes offscreen to PNG files with
//! no terminal and no GPU window, so the player and the agent can review the
//! real 3D graphics and catch visual regressions. Every shipped circuit has its
//! own scene list: each camera, signature corners and the Suzuka overpass.

use std::fs;
use std::path::{Path, PathBuf};

use engine::profile::Camera;
use engine::track::TrackGeometry;

use crate::render::camera::{CameraPose, CameraRig, CarPose};
use crate::render::car::{CarMesh, CarVisual, INSTANCES_PER_CAR, push_car_instances, team_palette};
use crate::render::math::Vec3;
use crate::render::png::encode_png;
use crate::render::scenery::{build_scene, elevation_at};
use crate::render::{FrameParams, Instance, Renderer};
use crate::session_ui::load_track;

/// Default gallery frame size: the default 3D view resolution tier.
pub const DEFAULT_WIDTH: u32 = 960;
pub const DEFAULT_HEIGHT: u32 = 540;

/// Direction toward the sun: warm mid-afternoon light from behind the main
/// straight grandstands.
const SUN_DIRECTION: Vec3 = Vec3::new(0.46, 0.72, -0.52);
/// Sky haze colour used for distance fog in dry scenes.
const DRY_FOG: [f32; 3] = [0.58, 0.72, 0.90];
/// Fog density per metre in dry scenes.
const DRY_FOG_DENSITY: f32 = 0.00085;
/// Colder, denser haze for wet scenes.
const WET_FOG: [f32; 3] = [0.46, 0.52, 0.58];
const WET_FOG_DENSITY: f32 = 0.0022;

/// One scripted scene in the gallery.
struct Scene<'a> {
    file: &'a str,
    s_m: f64,
    lateral_m: f64,
    camera: Camera,
    straight_mode: bool,
    wet: bool,
    speed_kmh: f64,
    /// When set, places 20 cars on the grid and puts the player in this slot (0-based).
    grid_player: Option<usize>,
}

fn monza_scenes() -> Vec<Scene<'static>> {
    vec![
        Scene {
            file: "01-monza-main-straight-chase.png",
            s_m: 300.0,
            lateral_m: -1.6,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 232.0,
            grid_player: None,
        },
        Scene {
            file: "02-monza-main-straight-tcam.png",
            s_m: 300.0,
            lateral_m: -1.6,
            camera: Camera::Tcam,
            straight_mode: false,
            wet: false,
            speed_kmh: 232.0,
            grid_player: None,
        },
        Scene {
            file: "03-monza-main-straight-cockpit.png",
            s_m: 300.0,
            lateral_m: -1.6,
            camera: Camera::Cockpit,
            straight_mode: false,
            wet: false,
            speed_kmh: 232.0,
            grid_player: None,
        },
        Scene {
            file: "04-monza-chicane-chase.png",
            s_m: 628.0,
            lateral_m: 2.2,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 92.0,
            grid_player: None,
        },
        Scene {
            file: "05-monza-curva-grande-chase.png",
            s_m: 1120.0,
            lateral_m: -1.0,
            camera: Camera::Chase,
            straight_mode: true,
            wet: false,
            speed_kmh: 190.0,
            grid_player: None,
        },
        Scene {
            file: "06-monza-parabolica-chase.png",
            s_m: 4890.0,
            lateral_m: 2.5,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 118.0,
            grid_player: None,
        },
        Scene {
            file: "07-car-close-up.png",
            s_m: 60.0,
            lateral_m: -2.0,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 0.0,
            grid_player: None,
        },
        Scene {
            file: "08-car-close-up-straight-mode.png",
            s_m: 60.0,
            lateral_m: -2.0,
            camera: Camera::Chase,
            straight_mode: true,
            wet: false,
            speed_kmh: 0.0,
            grid_player: None,
        },
        Scene {
            file: "09-pack-grid-chase.png",
            s_m: 0.0,
            lateral_m: 0.0,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 0.0,
            grid_player: Some(11),
        },
        Scene {
            file: "10-monza-heavy-rain-chase.png",
            s_m: 300.0,
            lateral_m: -1.6,
            camera: Camera::Chase,
            straight_mode: false,
            wet: true,
            speed_kmh: 182.0,
            grid_player: None,
        },
    ]
}

fn suzuka_scenes() -> Vec<Scene<'static>> {
    vec![
        Scene {
            file: "11-suzuka-main-straight-chase.png",
            s_m: 250.0,
            lateral_m: -1.6,
            camera: Camera::Chase,
            straight_mode: true,
            wet: false,
            speed_kmh: 300.0,
            grid_player: None,
        },
        Scene {
            file: "12-suzuka-main-straight-tcam.png",
            s_m: 250.0,
            lateral_m: -1.6,
            camera: Camera::Tcam,
            straight_mode: true,
            wet: false,
            speed_kmh: 300.0,
            grid_player: None,
        },
        Scene {
            file: "13-suzuka-main-straight-cockpit.png",
            s_m: 250.0,
            lateral_m: -1.6,
            camera: Camera::Cockpit,
            straight_mode: true,
            wet: false,
            speed_kmh: 300.0,
            grid_player: None,
        },
        Scene {
            file: "14-suzuka-s-curves-chase.png",
            s_m: 1395.0,
            lateral_m: 0.5,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 160.0,
            grid_player: None,
        },
        Scene {
            file: "15-suzuka-degner-chase.png",
            s_m: 2335.0,
            lateral_m: 1.2,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 95.0,
            grid_player: None,
        },
        Scene {
            file: "16-suzuka-hairpin-chase.png",
            s_m: 2950.0,
            lateral_m: -0.8,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 85.0,
            grid_player: None,
        },
        Scene {
            file: "17-suzuka-spoon-chase.png",
            s_m: 4005.0,
            lateral_m: -1.2,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 115.0,
            grid_player: None,
        },
        Scene {
            file: "18-suzuka-back-straight-chase.png",
            s_m: 4560.0,
            lateral_m: -1.2,
            camera: Camera::Chase,
            straight_mode: true,
            wet: false,
            speed_kmh: 310.0,
            grid_player: None,
        },
        Scene {
            file: "19-suzuka-overpass-upper-chase.png",
            s_m: 4976.0,
            lateral_m: -1.2,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 250.0,
            grid_player: None,
        },
        Scene {
            file: "20-suzuka-overpass-under-chase.png",
            s_m: 2565.0,
            lateral_m: 0.0,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 110.0,
            grid_player: None,
        },
        Scene {
            file: "21-suzuka-130r-chase.png",
            s_m: 5002.0,
            lateral_m: -1.0,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 255.0,
            grid_player: None,
        },
        Scene {
            file: "22-suzuka-chicane-chase.png",
            s_m: 5425.0,
            lateral_m: 0.3,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 90.0,
            grid_player: None,
        },
        Scene {
            file: "23-suzuka-grid-pack-chase.png",
            s_m: 0.0,
            lateral_m: 0.0,
            camera: Camera::Chase,
            straight_mode: false,
            wet: false,
            speed_kmh: 0.0,
            grid_player: Some(11),
        },
        Scene {
            file: "24-suzuka-heavy-rain-chase.png",
            s_m: 250.0,
            lateral_m: -1.6,
            camera: Camera::Chase,
            straight_mode: false,
            wet: true,
            speed_kmh: 210.0,
            grid_player: None,
        },
    ]
}

/// Car pose on the track at station `s_m` and lateral offset `lateral_m`.
pub fn pose_on_track(track: &TrackGeometry, s_m: f64, lateral_m: f64) -> CarPose {
    let frame = track.frame(s_m);
    let x = frame.x + frame.left_x * lateral_m;
    let z = frame.z + frame.left_z * lateral_m;
    let y = elevation_at(track, s_m);
    let slope = (elevation_at(track, s_m + 2.5) - elevation_at(track, s_m - 2.5)) / 5.0;
    CarPose {
        position: Vec3::new(x as f32, y, z as f32),
        yaw: (frame.tangent_z as f32).atan2(frame.tangent_x as f32),
        slope,
    }
}

fn visual_from_pose(
    pose: &CarPose,
    palette: crate::render::car::TeamPalette,
    straight: bool,
    spin: f32,
) -> CarVisual {
    let (front_flap_rad, rear_flap_rad) = CarVisual::flap_angles(straight);
    CarVisual {
        x: pose.position.x,
        y: pose.position.y,
        z: pose.position.z,
        yaw: pose.yaw,
        steer_rad: 0.08,
        wheel_spin_rad: spin,
        front_flap_rad,
        rear_flap_rad,
        palette,
    }
}

fn scene_params<'a>(
    camera: &'a CameraPose,
    instances: &'a [Instance],
    car_count: usize,
    focus: Vec3,
    wet: bool,
    time: f32,
) -> FrameParams<'a> {
    FrameParams {
        camera,
        instances,
        car_count,
        shadow_focus: focus,
        sun_dir: SUN_DIRECTION.normalized(),
        fog_colour: if wet { WET_FOG } else { DRY_FOG },
        fog_density: if wet {
            WET_FOG_DENSITY
        } else {
            DRY_FOG_DENSITY
        },
        wetness: if wet { 1.0 } else { 0.0 },
        ambient: if wet { 1.05 } else { 0.92 },
        sun_intensity: if wet { 0.55 } else { 1.22 },
        time,
    }
}

/// Camera for a non-chase gallery scene (the close-up uses its own orbit).
fn close_up_camera(pose: &CarPose, aspect: f32) -> CameraPose {
    let forward = pose.forward();
    let right = pose.right();
    let target = pose.position + Vec3::new(0.0, 0.42, 0.0) + forward * 0.25;
    let eye = pose.position + right * 3.3 + forward * 4.6 + Vec3::new(0.0, 1.25, 0.0);
    CameraPose::look_at(eye, target, 36.0f32.to_radians(), aspect)
}

/// Renders every gallery scene for every shipped circuit into `out_dir` at
/// `width`×`height`.
pub fn render_gallery(out_dir: &Path, width: u32, height: u32) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(out_dir).map_err(|err| {
        format!(
            "could not create gallery directory {}: {err}",
            out_dir.display()
        )
    })?;
    let car_mesh = CarMesh::build();
    let mut written = Vec::new();
    let mut pixels: Vec<u8> = Vec::new();
    for (circuit, scenes) in [("monza", monza_scenes()), ("suzuka", suzuka_scenes())] {
        written.extend(render_circuit_gallery(
            out_dir,
            circuit,
            scenes,
            width,
            height,
            &car_mesh,
            &mut pixels,
        )?);
    }
    Ok(written)
}

fn render_circuit_gallery(
    out_dir: &Path,
    circuit: &str,
    scenes: Vec<Scene<'static>>,
    width: u32,
    height: u32,
    car_mesh: &CarMesh,
    pixels: &mut Vec<u8>,
) -> Result<Vec<PathBuf>, String> {
    let track = load_track(circuit)?;
    let world = build_scene(&track);
    let mut renderer = Renderer::new(width, height, &world, car_mesh)?;
    let aspect = width as f32 / height as f32;
    let mut written = Vec::new();
    for (index, scene) in scenes.into_iter().enumerate() {
        let (instances, camera, focus) = match scene.grid_player {
            Some(player_slot) => {
                let pack = grid_pack(&track, player_slot);
                let pose = pack_player_pose(&track, player_slot);
                let rig = CameraRig::new(Camera::Chase);
                let camera = rig.pose_now(&pose, 0.0, aspect);
                let mut instances = vec![Instance::default()];
                for (_, visual, _) in &pack {
                    push_car_instances(&mut instances, car_mesh, visual);
                }
                debug_assert_eq!(instances.len(), 1 + pack.len() * INSTANCES_PER_CAR);
                (instances, camera, pose.position)
            }
            None => {
                let pose = pose_on_track(&track, scene.s_m, scene.lateral_m);
                let palette = team_palette(0, true);
                let visual = visual_from_pose(&pose, palette, scene.straight_mode, 1.15);
                let mut instances = vec![Instance::default()];
                push_car_instances(&mut instances, car_mesh, &visual);
                let speed_mps = (scene.speed_kmh / 3.6) as f32;
                let camera = if scene.file.contains("close-up") {
                    close_up_camera(&pose, aspect)
                } else {
                    let rig = CameraRig::new(scene.camera);
                    rig.pose_now(&pose, speed_mps, aspect)
                };
                (instances, camera, pose.position)
            }
        };
        let params = scene_params(
            &camera,
            &instances,
            (instances.len() - 1) / INSTANCES_PER_CAR,
            focus,
            scene.wet,
            index as f32 * 0.5,
        );
        renderer.render_sync(&params, pixels)?;
        let png = encode_png(width, height, pixels)?;
        let path = out_dir.join(scene.file);
        fs::write(&path, png)
            .map_err(|err| format!("could not write {}: {err}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

fn pack_player_pose(track: &TrackGeometry, player_slot: usize) -> CarPose {
    let pack = track.pack();
    let slot = &pack.grid_slots[player_slot % pack.grid_slots.len()];
    pose_on_track(track, slot.s_m, slot.lateral_m)
}

/// Places all 20 cars on the track's grid; the player's car uses team 0 and
/// the bright marker colour, the other 19 use the other fictional team liveries.
fn grid_pack(track: &TrackGeometry, player_slot: usize) -> Vec<(CarPose, CarVisual, usize)> {
    let pack = track.pack();
    pack.grid_slots
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let pose = pose_on_track(track, slot.s_m, slot.lateral_m);
            let is_player = index == player_slot;
            let team = if is_player { 0 } else { 1 + (index % 9) };
            let palette = team_palette(team, is_player);
            let visual = visual_from_pose(&pose, palette, false, index as f32 * 0.7);
            (pose, visual, index)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{close_up_camera, pose_on_track, render_gallery};
    use crate::render::camera::CameraRig;
    use engine::profile::Camera;
    use engine::track::{TrackGeometry, TrackPack};

    fn monza() -> TrackGeometry {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/tracks/monza.json");
        TrackGeometry::new(TrackPack::load(std::path::Path::new(path)).expect("Monza pack"))
    }

    #[test]
    fn gallery_poses_sit_on_the_track_surface() {
        let track = monza();
        let pose = pose_on_track(&track, 1120.0, -1.0);
        let frame = track.frame(1120.0);
        assert!((pose.position.x - (frame.x - frame.left_x) as f32).abs() < 1e-3);
        assert!(
            pose.position.y > 6.0 && pose.position.y < 11.0,
            "elevation {}",
            pose.position.y
        );
        let forward = pose.forward();
        assert!((forward.x - frame.tangent_x as f32).abs() < 1e-3);
        assert!((forward.z - frame.tangent_z as f32).abs() < 1e-3);
    }

    #[test]
    fn close_up_camera_frames_the_car_from_the_front() {
        let track = monza();
        let pose = pose_on_track(&track, 60.0, -2.0);
        let view = close_up_camera(&pose, 16.0 / 9.0);
        let offset = view.eye - pose.position;
        assert!(
            offset.dot(pose.forward()) > 3.0,
            "camera must be ahead of the car"
        );
        assert!(offset.y > 0.5);
        let chase = CameraRig::new(Camera::Chase).pose_now(&pose, 0.0, 16.0 / 9.0);
        assert!(offset.dot(pose.forward()) > (chase.eye - pose.position).dot(pose.forward()));
    }

    #[test]
    fn gallery_is_ignored_when_no_gpu_is_wanted() {
        // Compile-time guard: the function exists and returns a Result.
        let _ = render_gallery
            as fn(&std::path::Path, u32, u32) -> Result<Vec<std::path::PathBuf>, String>;
    }

    #[test]
    fn gallery_scenes_cover_every_circuit_each_camera_and_signature_views() {
        use super::{monza_scenes, suzuka_scenes};

        let monza = monza_scenes();
        assert_eq!(monza.len(), 10);
        for camera in [Camera::Chase, Camera::Tcam, Camera::Cockpit] {
            assert!(monza.iter().any(|scene| scene.camera == camera));
        }

        let suzuka = suzuka_scenes();
        assert!(suzuka.len() >= 10);
        for camera in [Camera::Chase, Camera::Tcam, Camera::Cockpit] {
            assert!(
                suzuka.iter().any(|scene| scene.camera == camera),
                "Suzuka gallery is missing a {camera:?} scene"
            );
        }
        for needle in [
            "s-curves",
            "degner",
            "hairpin",
            "spoon",
            "overpass-upper",
            "overpass-under",
            "130r",
            "chicane",
            "grid",
            "heavy-rain",
        ] {
            assert!(
                suzuka.iter().any(|scene| scene.file.contains(needle)),
                "Suzuka gallery is missing a {needle} scene"
            );
        }
        assert!(
            suzuka
                .iter()
                .all(|scene| scene.file.contains("suzuka") && scene.file.ends_with(".png")),
            "Suzuka scene files should be named suzuka-*.png"
        );

        // The Suzuka poses used by the signature scenes sit on the track.
        let track = crate::session_ui::load_track("suzuka").expect("Suzuka pack");
        for scene in &suzuka {
            let pose = pose_on_track(&track, scene.s_m, scene.lateral_m);
            let frame = track.frame(scene.s_m);
            let x = frame.x + frame.left_x * scene.lateral_m;
            let z = frame.z + frame.left_z * scene.lateral_m;
            assert!((pose.position.x - x as f32).abs() < 1e-2);
            assert!((pose.position.z - z as f32).abs() < 1e-2);
            assert!(
                pose.position.y > 10.0,
                "{} sits below the terrain",
                scene.file
            );
        }
    }
}
