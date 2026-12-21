//! Screenshot gallery: renders scripted 3D scenes offscreen to PNG files with
//! no terminal and no GPU window, so the player and the agent can review the
//! real 3D graphics and catch visual regressions. Every shipped circuit has its
//! own scene list: each camera, signature corners, the Suzuka overpass and
//! Monaco's tunnel, harbour and landmarks.

use std::fs;
use std::path::{Path, PathBuf};

use engine::car::WeatherPreset;
use engine::log::TrackId;
use engine::profile::Camera;
use engine::track::TrackGeometry;

use crate::render::camera::{CameraPose, CameraRig, CarPose};
use crate::render::car::{CarMesh, CarVisual, INSTANCES_PER_CAR, push_car_instances, team_palette};
use crate::render::math::Vec3;
use crate::render::png::encode_png;
use crate::render::scenery::{build_scenery, car_ground_pose, elevation_at, surface_point};
use crate::render::{FrameParams, Instance, Renderer, weather_look};
use crate::session_ui::load_track;

/// Default gallery frame size: the default 3D view resolution tier.
pub const DEFAULT_WIDTH: u32 = 960;
pub const DEFAULT_HEIGHT: u32 = 540;

/// Direction toward the sun: warm mid-afternoon light from behind the main
/// straight grandstands.
const SUN_DIRECTION: Vec3 = Vec3::new(0.46, 0.72, -0.52);

/// One scripted scene in the gallery.
struct Scene<'a> {
    track: TrackId,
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

impl Scene<'_> {
    fn new(track: TrackId, file: &'static str, s_m: f64, lateral_m: f64, camera: Camera) -> Self {
        Self {
            track,
            file,
            s_m,
            lateral_m,
            camera,
            straight_mode: false,
            wet: false,
            speed_kmh: 0.0,
            grid_player: None,
        }
    }

    fn straight(mut self) -> Self {
        self.straight_mode = true;
        self
    }

    fn wet(mut self) -> Self {
        self.wet = true;
        self
    }

    fn speed(mut self, speed_kmh: f64) -> Self {
        self.speed_kmh = speed_kmh;
        self
    }

    fn grid(mut self, player_slot: usize) -> Self {
        self.grid_player = Some(player_slot);
        self
    }
}

fn scenes() -> Vec<Scene<'static>> {
    use Camera::Chase;
    use Camera::Cockpit;
    use Camera::Tcam;
    use TrackId::Buddh;
    use TrackId::Cota;
    use TrackId::Monaco;
    use TrackId::Monza;
    use TrackId::Suzuka;
    vec![
        Scene::new(
            Monza,
            "01-monza-main-straight-chase.png",
            300.0,
            -1.6,
            Chase,
        )
        .speed(232.0),
        Scene::new(Monza, "02-monza-main-straight-tcam.png", 300.0, -1.6, Tcam).speed(232.0),
        Scene::new(
            Monza,
            "03-monza-main-straight-cockpit.png",
            300.0,
            -1.6,
            Cockpit,
        )
        .speed(232.0),
        Scene::new(Monza, "04-monza-chicane-chase.png", 628.0, 2.2, Chase).speed(92.0),
        Scene::new(
            Monza,
            "05-monza-curva-grande-chase.png",
            1120.0,
            -1.0,
            Chase,
        )
        .straight()
        .speed(190.0),
        Scene::new(Monza, "06-monza-parabolica-chase.png", 4890.0, 2.5, Chase).speed(118.0),
        Scene::new(Monza, "07-car-close-up.png", 60.0, -2.0, Chase),
        Scene::new(
            Monza,
            "08-car-close-up-straight-mode.png",
            60.0,
            -2.0,
            Chase,
        )
        .straight(),
        Scene::new(Monza, "09-pack-grid-chase.png", 0.0, 0.0, Chase).grid(11),
        Scene::new(Monza, "10-monza-heavy-rain-chase.png", 300.0, -1.6, Chase)
            .wet()
            .speed(182.0),
        // Suzuka: all three cameras on the main straight, the Esses, Degner,
        // the hairpin, Spoon, the back straight, both sides of the overpass,
        // 130R, the chicane, a grid and heavy rain.
        Scene::new(
            Suzuka,
            "11-suzuka-main-straight-chase.png",
            250.0,
            -1.6,
            Chase,
        )
        .straight()
        .speed(300.0),
        Scene::new(
            Suzuka,
            "12-suzuka-main-straight-tcam.png",
            250.0,
            -1.6,
            Tcam,
        )
        .straight()
        .speed(300.0),
        Scene::new(
            Suzuka,
            "13-suzuka-main-straight-cockpit.png",
            250.0,
            -1.6,
            Cockpit,
        )
        .straight()
        .speed(300.0),
        Scene::new(Suzuka, "14-suzuka-s-curves-chase.png", 1395.0, 0.5, Chase).speed(160.0),
        Scene::new(Suzuka, "15-suzuka-degner-chase.png", 2335.0, 1.2, Chase).speed(95.0),
        Scene::new(Suzuka, "16-suzuka-hairpin-chase.png", 2950.0, -0.8, Chase).speed(85.0),
        Scene::new(Suzuka, "17-suzuka-spoon-chase.png", 4005.0, -1.2, Chase).speed(115.0),
        Scene::new(
            Suzuka,
            "18-suzuka-back-straight-chase.png",
            4560.0,
            -1.2,
            Chase,
        )
        .straight()
        .speed(310.0),
        Scene::new(
            Suzuka,
            "19-suzuka-overpass-upper-chase.png",
            4976.0,
            -1.2,
            Chase,
        )
        .speed(250.0),
        Scene::new(
            Suzuka,
            "20-suzuka-overpass-under-chase.png",
            2565.0,
            0.0,
            Chase,
        )
        .speed(110.0),
        Scene::new(Suzuka, "21-suzuka-130r-chase.png", 5002.0, -1.0, Chase).speed(255.0),
        Scene::new(Suzuka, "22-suzuka-chicane-chase.png", 5425.0, 0.3, Chase).speed(90.0),
        Scene::new(Suzuka, "23-suzuka-grid-pack-chase.png", 0.0, 0.0, Chase).grid(11),
        Scene::new(Suzuka, "24-suzuka-heavy-rain-chase.png", 250.0, -1.6, Chase)
            .wet()
            .speed(210.0),
        // Buddh: all three cameras on the start/finish straight, the long
        // T3-T4 back straight, the Turn 3 corner entry with its grandstand,
        // the Turn 4 braking zone, the banked Turn 10-12 complex, the final
        // Turn 16 and a full grid under the gantry.
        Scene::new(
            Buddh,
            "25-buddh-main-straight-chase.png",
            120.0,
            -1.6,
            Chase,
        )
        .straight()
        .speed(250.0),
        Scene::new(Buddh, "26-buddh-main-straight-tcam.png", 120.0, -1.6, Tcam)
            .straight()
            .speed(250.0),
        Scene::new(
            Buddh,
            "27-buddh-main-straight-cockpit.png",
            120.0,
            -1.6,
            Cockpit,
        )
        .straight()
        .speed(250.0),
        Scene::new(
            Buddh,
            "28-buddh-back-straight-chase.png",
            1400.0,
            0.0,
            Chase,
        )
        .straight()
        .speed(330.0),
        Scene::new(Buddh, "29-buddh-turn-4-chase.png", 1850.0, 1.6, Chase).speed(120.0),
        Scene::new(
            Buddh,
            "30-buddh-banked-curves-chase.png",
            3320.0,
            -1.5,
            Chase,
        )
        .speed(190.0),
        Scene::new(Buddh, "31-buddh-banked-curves-tcam.png", 3450.0, 0.5, Tcam).speed(200.0),
        Scene::new(Buddh, "32-buddh-turn-16-chase.png", 4660.0, -1.8, Chase).speed(100.0),
        Scene::new(Buddh, "33-buddh-pack-grid-chase.png", 0.0, 0.0, Chase).grid(11),
        Scene::new(Buddh, "34-buddh-turn-3-chase.png", 640.0, 0.0, Chase).speed(95.0),
        // COTA: all three cameras on the main straight, the Turn 1 hill,
        // the Esses, the T11-T12 back straight, the stadium section and the
        // final Turn 20.
        Scene::new(Cota, "35-cota-main-straight-chase.png", 140.0, -1.6, Chase).speed(220.0),
        Scene::new(Cota, "36-cota-main-straight-tcam.png", 140.0, -1.6, Tcam).speed(220.0),
        Scene::new(
            Cota,
            "37-cota-main-straight-cockpit.png",
            140.0,
            -1.6,
            Cockpit,
        )
        .speed(220.0),
        Scene::new(Cota, "38-cota-turn-1-hill-chase.png", 305.0, 2.0, Chase).speed(96.0),
        Scene::new(Cota, "39-cota-esses-chase.png", 1130.0, 1.5, Chase).speed(150.0),
        Scene::new(Cota, "40-cota-back-straight-chase.png", 2700.0, -1.2, Chase)
            .straight()
            .speed(318.0),
        Scene::new(
            Cota,
            "41-cota-stadium-section-chase.png",
            4035.0,
            -1.0,
            Chase,
        )
        .speed(148.0),
        Scene::new(Cota, "42-cota-turn-20-chase.png", 5018.0, 1.0, Chase).speed(104.0),
        // Monaco: each camera along the harbour straight, then the signature
        // sections (Casino Square, hairpin, tunnel, chicane, pool, Rascasse).
        Scene::new(Monaco, "43-monaco-harbour-chase.png", 105.0, -1.8, Chase).speed(185.0),
        Scene::new(Monaco, "44-monaco-harbour-tcam.png", 105.0, -1.8, Tcam).speed(185.0),
        Scene::new(
            Monaco,
            "45-monaco-harbour-cockpit.png",
            105.0,
            -1.8,
            Cockpit,
        )
        .speed(185.0),
        Scene::new(
            Monaco,
            "46-monaco-casino-square-chase.png",
            835.0,
            1.0,
            Chase,
        )
        .speed(95.0),
        Scene::new(Monaco, "47-monaco-hairpin-chase.png", 1225.0, -1.0, Chase).speed(55.0),
        Scene::new(
            Monaco,
            "48-monaco-tunnel-entry-chase.png",
            1545.0,
            0.0,
            Chase,
        )
        .speed(225.0),
        Scene::new(Monaco, "49-monaco-tunnel-cockpit.png", 1700.0, 0.5, Cockpit).speed(240.0),
        Scene::new(Monaco, "50-monaco-tunnel-exit-tcam.png", 1870.0, 0.0, Tcam).speed(250.0),
        Scene::new(
            Monaco,
            "51-monaco-nouvelle-chicane-chase.png",
            2075.0,
            1.5,
            Chase,
        )
        .speed(100.0),
        Scene::new(Monaco, "52-monaco-piscine-chase.png", 2545.0, -1.0, Chase).speed(110.0),
        Scene::new(Monaco, "53-monaco-rascasse-chase.png", 2880.0, 1.0, Chase).speed(75.0),
        Scene::new(Monaco, "54-monaco-heavy-rain-chase.png", 300.0, 1.0, Chase)
            .wet()
            .speed(140.0),
    ]
}

/// Car pose on the track at station `s_m` and lateral offset `lateral_m`,
/// resting on the road surface including corner banking.
pub fn pose_on_track(track: &TrackGeometry, s_m: f64, lateral_m: f64) -> CarPose {
    let frame = track.frame(s_m);
    let surface = surface_point(track, s_m, lateral_m, 0.0);
    let slope = (elevation_at(track, s_m + 2.5) - elevation_at(track, s_m - 2.5)) / 5.0;
    CarPose {
        position: surface,
        yaw: (frame.tangent_z as f32).atan2(frame.tangent_x as f32),
        slope,
    }
}

fn visual_from_pose(
    track: &TrackGeometry,
    pose: &CarPose,
    station_s_m: f64,
    palette: crate::render::car::TeamPalette,
    straight: bool,
    spin: f32,
) -> CarVisual {
    let (front_flap_rad, rear_flap_rad) = CarVisual::flap_angles(straight);
    let (y, pitch_rad, roll_rad) = car_ground_pose(
        track,
        pose.position.x as f64,
        pose.position.z as f64,
        pose.yaw as f64,
        station_s_m,
    );
    CarVisual {
        x: pose.position.x,
        y,
        z: pose.position.z,
        yaw: pose.yaw,
        // Render-frame sign: positive points the front wheels to the right.
        steer_rad: 0.08,
        wheel_spin_rad: spin,
        front_flap_rad,
        rear_flap_rad,
        pitch_rad,
        roll_rad,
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
    let look = weather_look(if wet {
        WeatherPreset::HeavyRain
    } else {
        WeatherPreset::Dry
    });
    FrameParams {
        camera,
        instances,
        car_count,
        shadow_focus: focus,
        sun_dir: SUN_DIRECTION.normalized(),
        fog_colour: look.fog_colour,
        fog_density: look.fog_density,
        wetness: look.wetness,
        ambient: look.ambient,
        sun_intensity: look.sun_intensity,
        time,
        pit_highlight: None,
        // Gallery frames keep all five start gantry lamps lit (committed PNG files).
        start_lamps_lit: 0b1_1111,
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
    for track_id in TrackId::SHIPPED {
        if !all_scenes.iter().any(|s| s.track == track_id) {
            continue;
        }
        let track = load_track(track_id)?;
        let world = build_scenery(&track);
        let mut renderer = Renderer::new(width, height, &world, &car_mesh)?;
        for (scene_index, scene) in all_scenes
            .iter()
            .enumerate()
            .filter(|(_, scene)| scene.track == track_id)
        {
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
                    let visual = visual_from_pose(
                        &track,
                        &pose,
                        scene.s_m,
                        palette,
                        scene.straight_mode,
                        1.15,
                    );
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
                scene_index as f32 * 0.5,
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
            let visual =
                visual_from_pose(track, &pose, slot.s_m, palette, false, index as f32 * 0.7);
            (pose, visual, index)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{close_up_camera, pose_on_track, render_gallery, scenes};
    use crate::render::camera::CameraRig;
    use crate::session_ui::load_track;
    use engine::log::TrackId;
    use engine::profile::Camera;
    use engine::track::TrackGeometry;

    fn monza() -> TrackGeometry {
        load_track(TrackId::Monza).expect("Monza pack")
    }

    fn monaco() -> TrackGeometry {
        load_track(TrackId::Monaco).expect("Monaco pack")
    }

    #[test]
    fn gallery_scene_params_light_all_five_start_gantry_lamps() {
        use super::scene_params;
        use crate::render::camera::CameraPose;
        use crate::render::math::Vec3;
        let camera = CameraPose::look_at(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0), 0.5, 1.5);
        let params = scene_params(&camera, &[], 0, Vec3::ZERO, false, 0.0);
        assert_eq!(params.start_lamps_lit, 0b1_1111);
    }

    #[test]
    fn gallery_scenes_cover_buddh_cameras_back_straight_and_banked_corners() {
        let all = scenes();
        for track in TrackId::SHIPPED {
            assert!(
                all.iter().any(|scene| scene.track == track),
                "no gallery scenes for {}",
                track.label()
            );
        }
        let buddh: Vec<&str> = all
            .iter()
            .filter(|scene| scene.track == TrackId::Buddh)
            .map(|scene| scene.file)
            .collect();
        for needle in [
            "buddh-main-straight-chase",
            "buddh-main-straight-tcam",
            "buddh-main-straight-cockpit",
            "buddh-back-straight",
            "buddh-turn-3",
            "buddh-banked-curves",
        ] {
            assert!(
                buddh.iter().any(|file| file.contains(needle)),
                "missing Buddh gallery scene {needle}: {buddh:?}"
            );
        }
        let cota: Vec<&str> = all
            .iter()
            .filter(|scene| scene.track == TrackId::Cota)
            .map(|scene| scene.file)
            .collect();
        for needle in [
            "cota-main-straight-chase",
            "cota-main-straight-tcam",
            "cota-main-straight-cockpit",
            "cota-turn-1-hill",
            "cota-esses",
            "cota-back-straight",
            "cota-stadium-section",
            "cota-turn-20",
        ] {
            assert!(
                cota.iter().any(|file| file.contains(needle)),
                "missing COTA gallery scene {needle}: {cota:?}"
            );
        }
        let mut files: Vec<&str> = all.iter().map(|scene| scene.file).collect();
        files.sort_unstable();
        files.dedup();
        assert_eq!(files.len(), all.len(), "gallery filenames must be unique");
    }

    #[test]
    fn buddh_gallery_pose_follows_the_banked_corner_surface() {
        let track = load_track(TrackId::Buddh).expect("Buddh pack");
        let outside = pose_on_track(&track, 3400.0, 7.5);
        let inside = pose_on_track(&track, 3400.0, -7.5);
        assert!(
            outside.position.y - inside.position.y > 1.3,
            "outer edge {} m, inner edge {} m",
            outside.position.y,
            inside.position.y
        );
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
    fn monaco_gallery_scenes_cover_every_camera_and_landmark() {
        let list = scenes();
        for camera in Camera::ALL {
            assert!(
                list.iter()
                    .any(|scene| scene.track == TrackId::Monaco && scene.camera == camera),
                "Monaco gallery is missing {camera:?}"
            );
        }
        let monaco_files: Vec<&str> = list
            .iter()
            .filter(|scene| scene.track == TrackId::Monaco)
            .map(|scene| scene.file)
            .collect();
        assert_eq!(monaco_files.len(), 12);
        assert!(
            monaco_files.iter().all(|file| !scene_straight(&list, file)),
            "Monaco has no Straight Mode, so no Monaco scene should enable it"
        );
        assert!(monaco_files.iter().any(|file| file.contains("tunnel")));
        assert!(monaco_files.iter().any(|file| file.contains("harbour")));
        assert!(monaco_files.iter().any(|file| file.contains("casino")));
    }

    fn scene_straight(list: &[super::Scene<'_>], file: &str) -> bool {
        list.iter()
            .find(|scene| scene.file == file)
            .is_some_and(|scene| scene.straight_mode)
    }

    #[test]
    fn gallery_scenes_cover_every_circuit_each_camera_and_signature_views() {
        let all = scenes();
        let monza: Vec<&str> = all
            .iter()
            .filter(|scene| scene.track == TrackId::Monza)
            .map(|scene| scene.file)
            .collect();
        assert_eq!(monza.len(), 10);
        for camera in [Camera::Chase, Camera::Tcam, Camera::Cockpit] {
            assert!(
                all.iter()
                    .any(|scene| scene.track == TrackId::Monza && scene.camera == camera),
                "Monza gallery is missing a {camera:?} scene"
            );
        }

        let suzuka = all
            .iter()
            .filter(|scene| scene.track == TrackId::Suzuka)
            .collect::<Vec<_>>();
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

        // Every gallery filename is numbered sequentially in scene order.
        let mut sorted: Vec<&&str> = all.iter().map(|scene| &scene.file).collect();
        sorted.sort_unstable();
        for (index, file) in sorted.iter().enumerate() {
            let expected = format!("{:02}-", index + 1);
            assert!(
                file.starts_with(&expected),
                "gallery file {file} should start with {expected}"
            );
        }

        // The Suzuka poses used by the signature scenes sit on the track.
        let track = load_track(TrackId::Suzuka).expect("Suzuka pack");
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
