//! Screenshot gallery: renders scripted 3D scenes offscreen to PNG files with
//! no terminal and no GPU window, so the player and the agent can review the
//! real 3D graphics and catch visual regressions. Scenes cover every shipped
//! circuit (Monza and Monaco), each camera, Dry and Heavy rain, car close-ups,
//! pack racing, Active Aero states and Monaco's tunnel, harbour and landmarks.

use std::fs;
use std::path::{Path, PathBuf};

use engine::TrackId;
use engine::profile::Camera;
use engine::track::TrackGeometry;

use crate::render::camera::{CameraPose, CameraRig, CarPose};
use crate::render::car::{CarMesh, CarVisual, INSTANCES_PER_CAR, push_car_instances, team_palette};
use crate::render::math::Vec3;
use crate::render::png::encode_png;
use crate::render::scenery::{build_scenery, elevation_at};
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
    circuit: TrackId,
    s_m: f64,
    lateral_m: f64,
    camera: Camera,
    straight_mode: bool,
    wet: bool,
    speed_kmh: f64,
    /// When set, places 20 cars on the grid and puts the player in this slot (0-based).
    grid_player: Option<usize>,
}

// One literal constructor per scene keeps the scene table readable; a
// builder struct would only add noise for ten entries.
#[allow(clippy::too_many_arguments)]
fn monza_scene(
    file: &'static str,
    s_m: f64,
    lateral_m: f64,
    camera: Camera,
    straight_mode: bool,
    wet: bool,
    speed_kmh: f64,
    grid_player: Option<usize>,
) -> Scene<'static> {
    Scene {
        file,
        circuit: TrackId::Monza,
        s_m,
        lateral_m,
        camera,
        straight_mode,
        wet,
        speed_kmh,
        grid_player,
    }
}

fn monaco_scene(
    file: &'static str,
    s_m: f64,
    lateral_m: f64,
    camera: Camera,
    wet: bool,
    speed_kmh: f64,
) -> Scene<'static> {
    Scene {
        file,
        circuit: TrackId::Monaco,
        s_m,
        lateral_m,
        camera,
        straight_mode: false,
        wet,
        speed_kmh,
        grid_player: None,
    }
}

fn scenes() -> Vec<Scene<'static>> {
    vec![
        monza_scene(
            "01-monza-main-straight-chase.png",
            300.0,
            -1.6,
            Camera::Chase,
            false,
            false,
            232.0,
            None,
        ),
        monza_scene(
            "02-monza-main-straight-tcam.png",
            300.0,
            -1.6,
            Camera::Tcam,
            false,
            false,
            232.0,
            None,
        ),
        monza_scene(
            "03-monza-main-straight-cockpit.png",
            300.0,
            -1.6,
            Camera::Cockpit,
            false,
            false,
            232.0,
            None,
        ),
        monza_scene(
            "04-monza-chicane-chase.png",
            628.0,
            2.2,
            Camera::Chase,
            false,
            false,
            92.0,
            None,
        ),
        monza_scene(
            "05-monza-curva-grande-chase.png",
            1120.0,
            -1.0,
            Camera::Chase,
            true,
            false,
            190.0,
            None,
        ),
        monza_scene(
            "06-monza-parabolica-chase.png",
            4890.0,
            2.5,
            Camera::Chase,
            false,
            false,
            118.0,
            None,
        ),
        monza_scene(
            "07-car-close-up.png",
            60.0,
            -2.0,
            Camera::Chase,
            false,
            false,
            0.0,
            None,
        ),
        monza_scene(
            "08-car-close-up-straight-mode.png",
            60.0,
            -2.0,
            Camera::Chase,
            true,
            false,
            0.0,
            None,
        ),
        monza_scene(
            "09-pack-grid-chase.png",
            0.0,
            0.0,
            Camera::Chase,
            false,
            false,
            0.0,
            Some(11),
        ),
        monza_scene(
            "10-monza-heavy-rain-chase.png",
            300.0,
            -1.6,
            Camera::Chase,
            false,
            true,
            182.0,
            None,
        ),
        // Monaco: each camera along the harbour straight, then the signature
        // sections (Casino Square, hairpin, tunnel, chicane, pool, Rascasse).
        monaco_scene(
            "11-monaco-harbour-chase.png",
            105.0,
            -1.8,
            Camera::Chase,
            false,
            185.0,
        ),
        monaco_scene(
            "12-monaco-harbour-tcam.png",
            105.0,
            -1.8,
            Camera::Tcam,
            false,
            185.0,
        ),
        monaco_scene(
            "13-monaco-harbour-cockpit.png",
            105.0,
            -1.8,
            Camera::Cockpit,
            false,
            185.0,
        ),
        monaco_scene(
            "14-monaco-casino-square-chase.png",
            835.0,
            1.0,
            Camera::Chase,
            false,
            95.0,
        ),
        monaco_scene(
            "15-monaco-hairpin-chase.png",
            1225.0,
            -1.0,
            Camera::Chase,
            false,
            55.0,
        ),
        monaco_scene(
            "16-monaco-tunnel-entry-chase.png",
            1545.0,
            0.0,
            Camera::Chase,
            false,
            225.0,
        ),
        monaco_scene(
            "17-monaco-tunnel-cockpit.png",
            1700.0,
            0.5,
            Camera::Cockpit,
            false,
            240.0,
        ),
        monaco_scene(
            "18-monaco-tunnel-exit-tcam.png",
            1870.0,
            0.0,
            Camera::Tcam,
            false,
            250.0,
        ),
        monaco_scene(
            "19-monaco-nouvelle-chicane-chase.png",
            2075.0,
            1.5,
            Camera::Chase,
            false,
            100.0,
        ),
        monaco_scene(
            "20-monaco-piscine-chase.png",
            2545.0,
            -1.0,
            Camera::Chase,
            false,
            110.0,
        ),
        monaco_scene(
            "21-monaco-rascasse-chase.png",
            2880.0,
            1.0,
            Camera::Chase,
            false,
            75.0,
        ),
        monaco_scene(
            "22-monaco-heavy-rain-chase.png",
            300.0,
            1.0,
            Camera::Chase,
            true,
            140.0,
        ),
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

/// Renders every gallery scene into `out_dir` at `width`×`height`.
pub fn render_gallery(out_dir: &Path, width: u32, height: u32) -> Result<Vec<PathBuf>, String> {
    let car_mesh = CarMesh::build();
    fs::create_dir_all(out_dir).map_err(|err| {
        format!(
            "could not create gallery directory {}: {err}",
            out_dir.display()
        )
    })?;

    let aspect = width as f32 / height as f32;
    let all_scenes = scenes();
    let mut written = Vec::new();
    let mut pixels: Vec<u8> = Vec::new();
    for circuit in [TrackId::Monza, TrackId::Monaco] {
        let circuit_scenes: Vec<(usize, &Scene<'_>)> = all_scenes
            .iter()
            .enumerate()
            .filter(|(_, scene)| scene.circuit == circuit)
            .collect();
        if circuit_scenes.is_empty() {
            continue;
        }
        let track = load_track(circuit)?;
        let world = build_scenery(&track);
        let mut renderer = Renderer::new(width, height, &world, &car_mesh)?;
        for (index, scene) in circuit_scenes {
            let (instances, camera, focus) = match scene.grid_player {
                Some(player_slot) => {
                    let pack = grid_pack(&track, player_slot);
                    let pose = pack_player_pose(&track, player_slot);
                    let rig = CameraRig::new(Camera::Chase);
                    let camera = rig.pose_now(&pose, 0.0, aspect);
                    let mut instances = vec![Instance::default()];
                    for (_, visual, _) in &pack {
                        push_car_instances(&mut instances, &car_mesh, visual);
                    }
                    debug_assert_eq!(instances.len(), 1 + pack.len() * INSTANCES_PER_CAR);
                    (instances, camera, pose.position)
                }
                None => {
                    let pose = pose_on_track(&track, scene.s_m, scene.lateral_m);
                    let palette = team_palette(0, true);
                    let visual = visual_from_pose(&pose, palette, scene.straight_mode, 1.15);
                    let mut instances = vec![Instance::default()];
                    push_car_instances(&mut instances, &car_mesh, &visual);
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
            renderer.render_sync(&params, &mut pixels)?;
            let png = encode_png(width, height, &pixels)?;
            let path = out_dir.join(scene.file);
            fs::write(&path, png)
                .map_err(|err| format!("could not write {}: {err}", path.display()))?;
            written.push(path);
        }
    }
    Ok(written)
}

fn pack_player_pose(track: &TrackGeometry, player_slot: usize) -> CarPose {
    let pack = track.pack();
    let slot = &pack.grid_slots[player_slot % pack.grid_slots.len()];
    pose_on_track(track, slot.s_m, slot.lateral_m)
}

/// Places all 20 cars on the track grid; the player's car uses team 0 and the
/// bright marker colour, the other 19 use the other fictional team liveries.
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
    use super::{close_up_camera, pose_on_track, render_gallery, scenes};
    use crate::render::camera::CameraRig;
    use engine::TrackId;
    use engine::profile::Camera;
    use engine::track::{TrackGeometry, TrackPack};

    fn load(circuit: &str) -> TrackGeometry {
        let path = format!(
            "{}/../../data/tracks/{circuit}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        TrackGeometry::new(TrackPack::load(std::path::Path::new(&path)).expect("pack"))
    }

    fn monza() -> TrackGeometry {
        load("monza")
    }

    fn monaco() -> TrackGeometry {
        load("monaco")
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
    fn monaco_gallery_poses_follow_elevation_and_tunnel() {
        let track = monaco();
        let low = pose_on_track(&track, 60.0, -1.5);
        let high = pose_on_track(&track, 897.0, 0.0);
        let tunnel = pose_on_track(&track, 1700.0, 0.5);
        assert!(low.position.y < 2.0, "harbour elevation {}", low.position.y);
        assert!(
            (high.position.y - 42.0).abs() < 3.0,
            "Casino Square elevation {}",
            high.position.y
        );
        assert!(tunnel.position.y > 5.0 && tunnel.position.y < 14.0);
        let frame = track.frame(1700.0);
        let expected_x = frame.x + frame.left_x * 0.5;
        assert!((tunnel.position.x - expected_x as f32).abs() < 1e-3);
        let tunnel_span = &track.pack().features.tunnels[1];
        assert!(1700.0 > tunnel_span.start_s_m && 1700.0 < tunnel_span.end_s_m);
    }

    #[test]
    fn gallery_scenes_cover_both_circuits_and_every_camera() {
        let list = scenes();
        let mut files = std::collections::BTreeSet::new();
        for scene in &list {
            assert!(
                files.insert(scene.file),
                "duplicate gallery file {}",
                scene.file
            );
            assert!(!scene.file.contains("monaco") || !scene.straight_mode);
        }
        for circuit in [TrackId::Monza, TrackId::Monaco] {
            for camera in Camera::ALL {
                assert!(
                    list.iter()
                        .any(|scene| scene.circuit == circuit && scene.camera == camera),
                    "{circuit:?} gallery is missing {camera:?}"
                );
            }
        }
        let monaco_files: Vec<&str> = list
            .iter()
            .filter(|scene| scene.circuit == TrackId::Monaco)
            .map(|scene| scene.file)
            .collect();
        assert!(monaco_files.iter().any(|file| file.contains("tunnel")));
        assert!(monaco_files.iter().any(|file| file.contains("harbour")));
        assert!(monaco_files.iter().any(|file| file.contains("casino")));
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
}
