//! Seam 1: the Player profile store through its public API, using temporary
//! config directories with no terminal involved.

#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use engine::input::{Action, BindingConflict, Bindings, Key, Layout, Preset, SteeringCalibration};
use engine::profile::{
    Camera, DEFAULT_VOLUME, DisplayOverride, DrivingKeys, PROFILE_FILE_NAME,
    PROFILE_SCHEMA_VERSION, Profile, ProfileError, ResolutionTier, Settings, SteeringResponse,
    profile_path, validate_name,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let number = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("engine-{}-{label}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp config dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn default_bindings_match_the_agreed_beginner_advanced_and_arrow_layouts() {
    let bindings = Bindings::default();

    let advanced = [
        (Action::Throttle, Key::Char('W')),
        (Action::Brake, Key::Char('S')),
        (Action::SteerLeft, Key::Char('A')),
        (Action::SteerRight, Key::Char('D')),
        (Action::HalfThrottle, Key::Char('F')),
        (Action::HalfBrake, Key::Char('G')),
        (Action::GearDown, Key::Char('Q')),
        (Action::GearUp, Key::Char('E')),
        (Action::Boost, Key::Space),
        (Action::OvertakeMode, Key::Char('Z')),
        (Action::ActiveAero, Key::Char('X')),
        (Action::PitLimiter, Key::Char('\\')),
        (Action::Neutral, Key::Char('N')),
        (Action::BrakeBiasRearward, Key::Char('[')),
        (Action::BrakeBiasForward, Key::Char(']')),
        (Action::MfdOpen, Key::Char('O')),
        (Action::ResetToTrack, Key::Char('R')),
        (Action::HudDetail, Key::Char('H')),
        (Action::Radio, Key::Char('T')),
        (Action::Pause, Key::Esc),
        (Action::CameraCycle, Key::Char('C')),
        (Action::LookBack, Key::Char('B')),
    ];
    for (action, key) in advanced {
        assert_eq!(
            bindings.get(Layout::Advanced, action),
            Some(key),
            "Advanced {action:?}"
        );
    }
    for action in Action::ALL {
        assert!(
            bindings.get(Layout::Advanced, action).is_some(),
            "Advanced is missing {action:?}"
        );
        assert!(
            bindings.get(Layout::Arrows, action).is_some(),
            "Arrow layout is missing {action:?}"
        );
    }

    // Beginner drives with WASD plus Boost; Pause and Camera cycle work too.
    let beginner = [
        (Action::Throttle, Key::Char('W')),
        (Action::Brake, Key::Char('S')),
        (Action::SteerLeft, Key::Char('A')),
        (Action::SteerRight, Key::Char('D')),
        (Action::Boost, Key::Space),
        (Action::Pause, Key::Esc),
        (Action::CameraCycle, Key::Char('C')),
        (Action::LookBack, Key::Char('B')),
    ];
    for (action, key) in beginner {
        assert_eq!(
            bindings.get(Layout::Beginner, action),
            Some(key),
            "Beginner {action:?}"
        );
    }
    assert_eq!(
        bindings.beginner.len(),
        beginner.len(),
        "Beginner binds only its reduced key set"
    );
    let unbound_in_beginner = [
        Action::HalfThrottle,
        Action::HalfBrake,
        Action::GearUp,
        Action::GearDown,
        Action::OvertakeMode,
        Action::ActiveAero,
        Action::PitLimiter,
        Action::Neutral,
        Action::BrakeBiasRearward,
        Action::BrakeBiasForward,
        Action::MfdOpen,
        Action::MfdNextPage,
        Action::MfdAdjustDown,
        Action::MfdAdjustUp,
        Action::ResetToTrack,
        Action::HudDetail,
        Action::Radio,
    ];
    for action in unbound_in_beginner {
        assert_eq!(
            bindings.get(Layout::Beginner, action),
            None,
            "Beginner {action:?}"
        );
    }

    // The arrow layout drives with the arrow keys and keeps the Advanced keys.
    let arrows = [
        (Action::Throttle, Key::Up),
        (Action::Brake, Key::Down),
        (Action::SteerLeft, Key::Left),
        (Action::SteerRight, Key::Right),
    ];
    for (action, key) in arrows {
        assert_eq!(
            bindings.get(Layout::Arrows, action),
            Some(key),
            "Arrow layout {action:?}"
        );
    }
    for action in Action::ALL {
        if !matches!(
            action,
            Action::Throttle | Action::Brake | Action::SteerLeft | Action::SteerRight
        ) {
            assert_eq!(
                bindings.get(Layout::Arrows, action),
                bindings.get(Layout::Advanced, action),
                "Arrow layout {action:?}"
            );
        }
    }
}

#[test]
fn settings_choices_use_the_glossary_labels_and_cycle() {
    assert_eq!(
        Camera::ALL.map(Camera::label),
        ["Chase camera", "T-cam", "Cockpit camera"]
    );
    assert_eq!(Camera::default(), Camera::Chase);
    assert_eq!(Camera::Chase.next(), Camera::Tcam);
    assert_eq!(Camera::Tcam.next(), Camera::Cockpit);
    assert_eq!(Camera::Cockpit.next(), Camera::Chase);

    assert_eq!(
        DisplayOverride::ALL.map(DisplayOverride::label),
        ["Auto", "3D view", "Textmode"]
    );
    assert_eq!(DisplayOverride::default(), DisplayOverride::Auto);
    assert_eq!(DisplayOverride::Auto.next(), DisplayOverride::ThreeD);
    assert_eq!(DisplayOverride::ThreeD.next(), DisplayOverride::Textmode);
    assert_eq!(DisplayOverride::Textmode.next(), DisplayOverride::Auto);

    assert_eq!(
        ResolutionTier::ALL.map(ResolutionTier::label),
        ["640×360", "960×540", "1280×720"]
    );
    assert_eq!(ResolutionTier::default(), ResolutionTier::R540);
    assert_eq!(ResolutionTier::R360.next(), ResolutionTier::R540);
    assert_eq!(ResolutionTier::R540.next(), ResolutionTier::R720);
    assert_eq!(ResolutionTier::R720.next(), ResolutionTier::R360);

    assert_eq!(DrivingKeys::ALL.map(DrivingKeys::label), ["WASD", "Arrows"]);
    assert_eq!(DrivingKeys::default(), DrivingKeys::Wasd);
    assert_eq!(DrivingKeys::Wasd.next(), DrivingKeys::Arrows);
    assert_eq!(DrivingKeys::Arrows.next(), DrivingKeys::Wasd);
}

#[test]
fn driving_keys_default_to_wasd_and_arrows_round_trips_at_schema_three() {
    let temp = TempDir::new("driving-keys");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    assert_eq!(profile.settings.driving_keys, DrivingKeys::Wasd);
    profile.settings.driving_keys = DrivingKeys::Arrows;
    profile.save_to_dir(dir).unwrap();

    let raw = fs::read_to_string(profile_path(dir)).unwrap();
    assert!(
        raw.contains("\"schema_version\": 3"),
        "profile schema stays 3: {raw}"
    );
    assert!(
        raw.contains("\"driving_keys\": \"arrows\""),
        "profile file: {raw}"
    );
    let loaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");
    assert_eq!(loaded.settings.driving_keys, DrivingKeys::Arrows);
    assert_eq!(loaded, profile);
    assert_eq!(loaded.schema_version, PROFILE_SCHEMA_VERSION);
}

#[test]
fn an_older_profile_without_driving_keys_loads_with_wasd() {
    let temp = TempDir::new("older-driving-keys");
    let dir = temp.path();
    let legacy = "{\n  \"schema_version\": 3,\n  \"name\": \"Yash\",\n  \"settings\": {\"camera\": \"t_cam\", \"volume\": 70}\n}\n";
    fs::write(profile_path(dir), legacy).unwrap();

    let loaded = Profile::load_from_dir(dir)
        .unwrap()
        .expect("profile without driving_keys loads");
    assert_eq!(loaded.schema_version, 3);
    assert_eq!(loaded.settings.camera, Camera::Tcam);
    assert_eq!(loaded.settings.volume, 70);
    assert_eq!(loaded.settings.driving_keys, DrivingKeys::Wasd);
}

#[test]
fn steering_response_defaults_to_calm_and_round_trips_at_schema_three() {
    let temp = TempDir::new("steering-response");
    let dir = temp.path();
    assert_eq!(
        SteeringResponse::ALL.map(SteeringResponse::label),
        ["Normal", "Calm"]
    );
    assert_eq!(SteeringResponse::default(), SteeringResponse::Calm);
    assert_eq!(SteeringResponse::Calm.next(), SteeringResponse::Normal);
    assert_eq!(SteeringResponse::Normal.next(), SteeringResponse::Calm);
    assert_eq!(
        SteeringResponse::Normal.calibration(),
        SteeringCalibration::X
    );
    assert_eq!(SteeringResponse::Calm.calibration(), SteeringCalibration::Y);

    let mut profile = Profile::new("Yash").unwrap();
    assert_eq!(profile.settings.steering_response, SteeringResponse::Calm);
    profile.settings.steering_response = SteeringResponse::Normal;
    profile.save_to_dir(dir).unwrap();

    let raw = fs::read_to_string(profile_path(dir)).unwrap();
    assert!(
        raw.contains("\"schema_version\": 3"),
        "profile schema stays 3: {raw}"
    );
    assert!(
        raw.contains("\"steering_response\": \"normal\""),
        "profile file: {raw}"
    );
    let loaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");
    assert_eq!(loaded.settings.steering_response, SteeringResponse::Normal);
    assert_eq!(loaded, profile);
}

#[test]
fn an_older_profile_without_steering_response_loads_with_calm() {
    let temp = TempDir::new("older-steering-response");
    let dir = temp.path();
    let legacy = "{\n  \"schema_version\": 3,\n  \"name\": \"Yash\",\n  \"settings\": {\"driving_keys\": \"arrows\", \"volume\": 70}\n}\n";
    fs::write(profile_path(dir), legacy).unwrap();

    let loaded = Profile::load_from_dir(dir)
        .unwrap()
        .expect("profile without steering_response loads");
    assert_eq!(loaded.schema_version, 3);
    assert_eq!(loaded.settings.driving_keys, DrivingKeys::Arrows);
    assert_eq!(loaded.settings.volume, 70);
    assert_eq!(loaded.settings.steering_response, SteeringResponse::Calm);
}

#[test]
fn wasd_driving_uses_the_scheme_layouts() {
    let bindings = Bindings::default();

    for action in Action::ALL {
        assert_eq!(
            bindings.active_key(Preset::Beginner, DrivingKeys::Wasd, action),
            bindings.get(Layout::Beginner, action),
            "Beginner WASD {action:?}"
        );
        assert_eq!(
            bindings.active_key(Preset::Advanced, DrivingKeys::Wasd, action),
            bindings.get(Layout::Advanced, action),
            "Advanced WASD {action:?}"
        );
    }

    let beginner_keys = [
        (Key::Char('W'), Action::Throttle),
        (Key::Char('S'), Action::Brake),
        (Key::Char('A'), Action::SteerLeft),
        (Key::Char('D'), Action::SteerRight),
        (Key::Space, Action::Boost),
        (Key::Esc, Action::Pause),
        (Key::Char('C'), Action::CameraCycle),
        (Key::Char('B'), Action::LookBack),
    ];
    for (key, action) in beginner_keys {
        assert_eq!(
            bindings.active_action(Preset::Beginner, DrivingKeys::Wasd, key),
            Some(action),
            "Beginner WASD key {key:?}"
        );
    }
    for key in [Key::Up, Key::Down, Key::Left, Key::Right] {
        assert_eq!(
            bindings.active_action(Preset::Beginner, DrivingKeys::Wasd, key),
            None,
            "Beginner WASD does not use {key:?}"
        );
        assert_eq!(
            bindings.active_action(Preset::Advanced, DrivingKeys::Wasd, key),
            None,
            "Advanced WASD does not use {key:?}"
        );
    }
    assert_eq!(
        bindings.active_action(Preset::Beginner, DrivingKeys::Wasd, Key::Char('Q')),
        None
    );
    assert_eq!(
        bindings.active_action(Preset::Advanced, DrivingKeys::Wasd, Key::Char('Q')),
        Some(Action::GearDown)
    );
    assert_eq!(
        bindings.active_action(Preset::Advanced, DrivingKeys::Wasd, Key::Char('E')),
        Some(Action::GearUp)
    );
    assert_eq!(
        bindings.active_action(Preset::Advanced, DrivingKeys::Wasd, Key::Char('O')),
        Some(Action::MfdOpen)
    );
}

#[test]
fn beginner_arrow_driving_keeps_only_the_reduced_beginner_keys() {
    let bindings = Bindings::default();
    let beginner_actions = [
        (Action::Throttle, Key::Up),
        (Action::Brake, Key::Down),
        (Action::SteerLeft, Key::Left),
        (Action::SteerRight, Key::Right),
        (Action::Boost, Key::Space),
        (Action::Pause, Key::Esc),
        (Action::CameraCycle, Key::Char('C')),
        (Action::LookBack, Key::Char('B')),
    ];
    for action in Action::ALL {
        let expected = beginner_actions
            .iter()
            .find_map(|&(bound, key)| (bound == action).then_some(key));
        assert_eq!(
            bindings.active_key(Preset::Beginner, DrivingKeys::Arrows, action),
            expected,
            "Beginner Arrows {action:?}"
        );
    }
    for (action, key) in beginner_actions {
        assert_eq!(
            bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, key),
            Some(action),
            "Beginner Arrows key {key:?}"
        );
    }
    // Arrow layout Advanced-only controls must not leak into Beginner Arrows.
    let leaked = [
        (Key::Char('F'), Action::HalfThrottle),
        (Key::Char('G'), Action::HalfBrake),
        (Key::Char('Q'), Action::GearDown),
        (Key::Char('E'), Action::GearUp),
        (Key::Char('Z'), Action::OvertakeMode),
        (Key::Char('X'), Action::ActiveAero),
        (Key::Char('\\'), Action::PitLimiter),
        (Key::Char('N'), Action::Neutral),
        (Key::Char('['), Action::BrakeBiasRearward),
        (Key::Char(']'), Action::BrakeBiasForward),
        (Key::Char('O'), Action::MfdOpen),
        (Key::Tab, Action::MfdNextPage),
        (Key::Char('R'), Action::ResetToTrack),
    ];
    for (key, action) in leaked {
        assert_eq!(
            bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, key),
            None,
            "Beginner Arrows must ignore {action:?} on {key:?}"
        );
        assert_eq!(
            bindings.active_key(Preset::Beginner, DrivingKeys::Arrows, action),
            None,
            "Beginner Arrows must not bind {action:?}"
        );
    }
    for key in [
        Key::Char('W'),
        Key::Char('S'),
        Key::Char('A'),
        Key::Char('D'),
    ] {
        assert_eq!(
            bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, key),
            None,
            "Beginner Arrows does not use {key:?}"
        );
    }
}

#[test]
fn advanced_arrow_driving_uses_the_whole_arrow_layout() {
    let bindings = Bindings::default();
    for action in Action::ALL {
        assert_eq!(
            bindings.active_key(Preset::Advanced, DrivingKeys::Arrows, action),
            bindings.get(Layout::Arrows, action),
            "Advanced Arrows {action:?}"
        );
        let key = bindings
            .get(Layout::Arrows, action)
            .expect("Arrow layout binds every action");
        assert_eq!(
            bindings.active_action(Preset::Advanced, DrivingKeys::Arrows, key),
            Some(action),
            "Advanced Arrows key {key:?}"
        );
    }
    assert_eq!(
        bindings.active_key(Preset::Advanced, DrivingKeys::Arrows, Action::Throttle),
        Some(Key::Up)
    );
    assert_eq!(
        bindings.active_key(Preset::Advanced, DrivingKeys::Arrows, Action::MfdOpen),
        Some(Key::Char('O'))
    );
    assert_eq!(
        bindings.active_action(Preset::Advanced, DrivingKeys::Arrows, Key::Char('Q')),
        Some(Action::GearDown)
    );
    for key in [
        Key::Char('W'),
        Key::Char('S'),
        Key::Char('A'),
        Key::Char('D'),
    ] {
        assert_eq!(
            bindings.active_action(Preset::Advanced, DrivingKeys::Arrows, key),
            None,
            "Advanced Arrows does not use {key:?}"
        );
    }
}

#[test]
fn edited_arrow_layout_keys_drive_in_both_arrow_modes() {
    let mut bindings = Bindings::default();
    bindings
        .rebind(Layout::Arrows, Action::Throttle, Key::Char('I'))
        .unwrap();
    bindings
        .rebind(Layout::Arrows, Action::MfdOpen, Key::Char('M'))
        .unwrap();

    for preset in [Preset::Beginner, Preset::Advanced] {
        assert_eq!(
            bindings.active_key(preset, DrivingKeys::Arrows, Action::Throttle),
            Some(Key::Char('I')),
            "{preset:?} uses the edited Arrow throttle"
        );
        assert_eq!(
            bindings.active_action(preset, DrivingKeys::Arrows, Key::Char('I')),
            Some(Action::Throttle)
        );
        assert_eq!(
            bindings.active_action(preset, DrivingKeys::Arrows, Key::Up),
            None,
            "the old Arrow throttle key stops driving"
        );
    }

    // Advanced Arrows also follows the edited non-driving Arrow key.
    assert_eq!(
        bindings.active_key(Preset::Advanced, DrivingKeys::Arrows, Action::MfdOpen),
        Some(Key::Char('M'))
    );
    assert_eq!(
        bindings.active_action(Preset::Advanced, DrivingKeys::Arrows, Key::Char('M')),
        Some(Action::MfdOpen)
    );
    assert_eq!(
        bindings.active_action(Preset::Advanced, DrivingKeys::Arrows, Key::Char('O')),
        None
    );

    // Beginner Arrows ignores the Arrow layout's non-driving edits.
    assert_eq!(
        bindings.active_key(Preset::Beginner, DrivingKeys::Arrows, Action::MfdOpen),
        None
    );
    assert_eq!(
        bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, Key::Char('M')),
        None
    );
}

#[test]
fn beginner_arrow_mode_keeps_beginner_keys_and_driving_wins_on_conflict() {
    let mut bindings = Bindings::default();
    bindings
        .rebind(Layout::Beginner, Action::Boost, Key::Char('V'))
        .unwrap();
    assert_eq!(
        bindings.active_key(Preset::Beginner, DrivingKeys::Arrows, Action::Boost),
        Some(Key::Char('V'))
    );
    assert_eq!(
        bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, Key::Char('V')),
        Some(Action::Boost)
    );
    assert_eq!(
        bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, Key::Space),
        None
    );

    // Rebind a Beginner non-driving action to an arrow key: the driving key wins.
    bindings
        .rebind(Layout::Beginner, Action::Boost, Key::Left)
        .unwrap();
    assert_eq!(
        bindings.active_action(Preset::Beginner, DrivingKeys::Arrows, Key::Left),
        Some(Action::SteerLeft)
    );
}

#[test]
fn a_name_is_1_to_16_printable_characters() {
    assert_eq!(validate_name("Yash").unwrap(), "Yash");
    assert_eq!(validate_name("  Yash  ").unwrap(), "Yash");
    assert_eq!(validate_name("José").unwrap(), "José");
    assert_eq!(
        validate_name("1234567890123456").unwrap(),
        "1234567890123456"
    );

    assert!(matches!(validate_name(""), Err(ProfileError::InvalidName)));
    assert!(matches!(
        validate_name("   "),
        Err(ProfileError::InvalidName)
    ));
    assert!(matches!(
        validate_name("12345678901234567"),
        Err(ProfileError::InvalidName)
    ));
    assert!(matches!(
        validate_name("Ya\tash"),
        Err(ProfileError::InvalidName)
    ));
    assert!(matches!(
        validate_name("Ya\nash"),
        Err(ProfileError::InvalidName)
    ));
}

#[test]
fn saves_and_loads_a_profile_in_a_temporary_config_directory() {
    let temp = TempDir::new("roundtrip");
    let dir = temp.path().join("nested").join("config");
    let profile = Profile::new("Yash").unwrap();

    assert_eq!(profile.schema_version, PROFILE_SCHEMA_VERSION);
    assert_eq!(profile.schema_version, 3);
    assert_eq!(profile.name, "Yash");
    assert_eq!(profile.settings, Settings::default());
    assert!(profile.records.best.is_empty());
    assert!(profile.career.is_none());
    assert!(Profile::load_from_dir(&dir).unwrap().is_none());

    profile.save_to_dir(&dir).unwrap();
    let raw = fs::read_to_string(profile_path(&dir)).unwrap();
    assert!(raw.contains("\"schema_version\": 3"), "profile file: {raw}");
    assert!(raw.contains("\"records\""), "profile file: {raw}");
    assert!(raw.contains("\"career\": null"), "profile file: {raw}");

    let loaded = Profile::load_from_dir(&dir)
        .unwrap()
        .expect("profile loads");
    assert_eq!(loaded, profile);

    let entries: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(entries, vec![PROFILE_FILE_NAME.to_string()]);
}

#[test]
fn rename_and_settings_persist_across_reload() {
    let temp = TempDir::new("persist");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    profile.rename("NewName").unwrap();
    profile.settings.camera = Camera::Tcam;
    profile.settings.display_override = DisplayOverride::ThreeD;
    profile.settings.resolution_tier = ResolutionTier::R720;
    profile
        .settings
        .bindings
        .rebind(Layout::Advanced, Action::Throttle, Key::Char('K'))
        .unwrap();
    profile
        .settings
        .bindings
        .rebind(Layout::Beginner, Action::Throttle, Key::Char('I'))
        .unwrap();

    profile.save_to_dir(dir).unwrap();
    let loaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");

    assert_eq!(loaded.name, "NewName");
    assert_eq!(loaded.settings.camera, Camera::Tcam);
    assert_eq!(loaded.settings.display_override, DisplayOverride::ThreeD);
    assert_eq!(loaded.settings.resolution_tier, ResolutionTier::R720);
    assert_eq!(
        loaded
            .settings
            .bindings
            .get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('K'))
    );
    assert_eq!(
        loaded
            .settings
            .bindings
            .get(Layout::Beginner, Action::Throttle),
        Some(Key::Char('I'))
    );
    assert_eq!(loaded, profile);
}

#[test]
fn rebinding_refuses_a_key_already_used_in_the_same_layout() {
    let mut bindings = Bindings::default();

    let conflict = bindings
        .rebind(Layout::Advanced, Action::Throttle, Key::Char('S'))
        .unwrap_err();
    assert_eq!(
        conflict,
        BindingConflict {
            key: Key::Char('S'),
            action: Action::Brake,
        }
    );
    assert_eq!(
        bindings.get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('W'))
    );
    assert_eq!(
        bindings.get(Layout::Advanced, Action::Brake),
        Some(Key::Char('S'))
    );

    // Re-binding an action to the key it already has is allowed.
    bindings
        .rebind(Layout::Advanced, Action::Throttle, Key::Char('W'))
        .unwrap();
    // A free key is accepted and lowercase letters normalise to uppercase.
    bindings
        .rebind(Layout::Advanced, Action::Throttle, Key::from_char('k'))
        .unwrap();
    assert_eq!(
        bindings.get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('K'))
    );
    // The same key is free in another layout.
    bindings
        .rebind(Layout::Beginner, Action::Throttle, Key::Char('K'))
        .unwrap();
    // The arrow layout shares nothing with steering left/right.
    let conflict = bindings
        .rebind(Layout::Arrows, Action::Throttle, Key::Left)
        .unwrap_err();
    assert_eq!(conflict.action, Action::SteerLeft);
    // An action that is unbound in Beginner can be given a key there.
    bindings
        .rebind(Layout::Beginner, Action::HalfThrottle, Key::Char('H'))
        .unwrap();
    assert_eq!(
        bindings.get(Layout::Beginner, Action::HalfThrottle),
        Some(Key::Char('H'))
    );

    // Look back defaults to B in every layout and conflicts like any other key.
    for layout in Layout::ALL {
        assert_eq!(
            bindings.get(layout, Action::LookBack),
            Some(Key::Char('B')),
            "Look back default in {layout:?}"
        );
        let conflict = bindings
            .rebind(layout, Action::Throttle, Key::Char('B'))
            .unwrap_err();
        assert_eq!(
            conflict,
            BindingConflict {
                key: Key::Char('B'),
                action: Action::LookBack,
            },
            "Look back conflict in {layout:?}"
        );
    }
}

#[test]
fn an_older_profile_without_look_back_bindings_loads_with_defaults_and_keeps_custom_keys() {
    let temp = TempDir::new("older-look-back");
    let dir = temp.path();

    // A schema 3 profile saved before Look back existed has no look_back entry
    // in any layout; it also keeps a custom Advanced Throttle key.
    let mut bindings = Bindings::default();
    bindings
        .rebind(Layout::Advanced, Action::Throttle, Key::Char('K'))
        .unwrap();
    let mut value = serde_json::to_value(&bindings).unwrap();
    for layout in ["beginner", "advanced", "arrows"] {
        let map = value[layout]
            .as_object_mut()
            .expect("layout serializes as an object");
        assert!(
            map.remove("look_back").is_some(),
            "test fixture starts from a build with Look back"
        );
    }
    let legacy = format!(
        "{{\n  \"schema_version\": 3,\n  \"name\": \"Yash\",\n  \"settings\": {{\"bindings\": {}}}\n}}\n",
        serde_json::to_string(&value).unwrap()
    );
    fs::write(profile_path(dir), legacy).unwrap();

    let loaded = Profile::load_from_dir(dir)
        .unwrap()
        .expect("legacy profile without look_back loads");
    assert_eq!(loaded.schema_version, 3, "profile schema stays 3");
    for layout in Layout::ALL {
        assert_eq!(
            loaded.settings.bindings.get(layout, Action::LookBack),
            Some(Key::Char('B')),
            "migrated Look back default in {layout:?}"
        );
    }
    assert_eq!(
        loaded
            .settings
            .bindings
            .get(Layout::Advanced, Action::Throttle),
        Some(Key::Char('K')),
        "migration keeps custom keys"
    );
    assert_eq!(
        loaded.settings.bindings.beginner.len(),
        8,
        "migration must not add unbound Advanced actions to Beginner"
    );
    for action in [
        Action::HalfThrottle,
        Action::HalfBrake,
        Action::GearUp,
        Action::GearDown,
        Action::OvertakeMode,
        Action::ActiveAero,
        Action::MfdOpen,
    ] {
        assert_eq!(
            loaded.settings.bindings.get(Layout::Beginner, action),
            None,
            "Beginner must stay without {action:?}"
        );
    }

    // A rebound Look back key is preserved on the next load.
    let mut saved = loaded;
    saved
        .settings
        .bindings
        .rebind(Layout::Advanced, Action::LookBack, Key::Char('V'))
        .unwrap();
    saved.save_to_dir(dir).unwrap();
    let reloaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");
    assert_eq!(
        reloaded
            .settings
            .bindings
            .get(Layout::Advanced, Action::LookBack),
        Some(Key::Char('V'))
    );
    assert_eq!(reloaded.schema_version, 3);
}

#[test]
fn a_newer_schema_version_fails_and_is_never_overwritten() {
    let temp = TempDir::new("newer");
    let dir = temp.path();
    let path = profile_path(dir);
    let future = "{\n  \"schema_version\": 4,\n  \"name\": \"Future\",\n  \"settings\": {}\n}\n";
    fs::write(&path, future).unwrap();

    let err = Profile::load_from_dir(dir).unwrap_err();
    match &err {
        ProfileError::NewerSchema {
            found, supported, ..
        } => {
            assert_eq!(*found, 4);
            assert_eq!(*supported, PROFILE_SCHEMA_VERSION);
        }
        other => panic!("expected NewerSchema, got {other:?}"),
    }
    let message = err.to_string();
    assert!(message.contains("schema version 4"), "{message}");
    assert!(message.contains("newer"), "{message}");
    assert!(message.contains("left unchanged"), "{message}");

    let profile = Profile::new("Yash").unwrap();
    let err = profile.save_to_dir(dir).unwrap_err();
    assert!(
        matches!(err, ProfileError::NewerSchema { found: 4, .. }),
        "got {err:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), future);

    // A profile object carrying a newer version cannot be written either.
    let fresh = TempDir::new("newer-object");
    let mut future_profile = Profile::new("Yash").unwrap();
    future_profile.schema_version = PROFILE_SCHEMA_VERSION + 1;
    assert!(matches!(
        future_profile.save_to_dir(fresh.path()),
        Err(ProfileError::NewerSchema { .. })
    ));
    assert!(!profile_path(fresh.path()).exists());
}

#[test]
fn a_corrupt_profile_fails_with_a_clear_error_and_is_not_overwritten() {
    let temp = TempDir::new("corrupt");
    let dir = temp.path();
    let path = profile_path(dir);
    let garbage = "not a Player profile\n";
    fs::write(&path, garbage).unwrap();

    let err = Profile::load_from_dir(dir).unwrap_err();
    assert!(matches!(err, ProfileError::Invalid { .. }), "got {err:?}");
    assert!(err.to_string().contains("not valid"), "{err}");

    let profile = Profile::new("Yash").unwrap();
    let err = profile.save_to_dir(dir).unwrap_err();
    assert!(matches!(err, ProfileError::Invalid { .. }), "got {err:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), garbage);
}

#[test]
fn saving_replaces_the_profile_without_leaving_a_temporary_file() {
    let temp = TempDir::new("atomic");
    let dir = temp.path();
    let mut profile = Profile::new("First").unwrap();
    profile.save_to_dir(dir).unwrap();

    let stale_temp = dir.join(format!("{PROFILE_FILE_NAME}.tmp"));
    fs::write(&stale_temp, "stale temporary file").unwrap();
    profile.rename("Second").unwrap();
    profile.save_to_dir(dir).unwrap();

    let loaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");
    assert_eq!(loaded.name, "Second");
    assert!(!stale_temp.exists());
    let mut entries: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    entries.sort();
    assert_eq!(entries, vec![PROFILE_FILE_NAME.to_string()]);
}

#[test]
fn sound_settings_default_to_on_at_moderate_volume_and_persist() {
    let temp = TempDir::new("sound-settings");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    assert!(profile.settings.sound_on, "Sound is on by default");
    assert_eq!(profile.settings.volume, DEFAULT_VOLUME);
    assert_eq!(DEFAULT_VOLUME, 50, "default Volume is moderate");

    profile.settings.sound_on = false;
    profile.settings.volume = 30;
    profile.save_to_dir(dir).unwrap();
    let loaded = Profile::load_from_dir(dir).unwrap().expect("profile loads");
    assert!(!loaded.settings.sound_on);
    assert_eq!(loaded.settings.volume, 30);
    let raw = fs::read_to_string(profile_path(dir)).unwrap();
    assert!(raw.contains("\"sound_on\": false"), "profile file: {raw}");
    assert!(raw.contains("\"volume\": 30"), "profile file: {raw}");
}

#[test]
fn an_older_profile_without_sound_settings_loads_with_defaults() {
    let temp = TempDir::new("older-sound-settings");
    let dir = temp.path();
    let legacy = "{\n  \"schema_version\": 1,\n  \"name\": \"Yash\",\n  \"settings\": {\"camera\": \"t_cam\"}\n}\n";
    fs::write(profile_path(dir), legacy).unwrap();

    let loaded = Profile::load_from_dir(dir)
        .unwrap()
        .expect("older profile loads");
    assert_eq!(loaded.settings.camera, Camera::Tcam);
    assert!(loaded.settings.sound_on);
    assert_eq!(loaded.settings.volume, DEFAULT_VOLUME);
}

#[test]
fn a_volume_above_one_hundred_is_refused_on_load_and_save() {
    let temp = TempDir::new("volume-range");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    profile.settings.volume = 101;
    assert!(matches!(
        profile.save_to_dir(dir),
        Err(ProfileError::Invalid { .. })
    ));
    assert!(!profile_path(dir).exists());

    let too_loud = "{\n  \"schema_version\": 1,\n  \"name\": \"Yash\",\n  \"settings\": {\"volume\": 150}\n}\n";
    fs::write(profile_path(dir), too_loud).unwrap();
    assert!(matches!(
        Profile::load_from_dir(dir),
        Err(ProfileError::Invalid { .. })
    ));
}

#[test]
fn an_invalid_name_is_refused_on_rename_and_on_save() {
    let temp = TempDir::new("invalid-name");
    let dir = temp.path();
    let mut profile = Profile::new("Yash").unwrap();
    assert!(profile.rename("   ").is_err());
    assert_eq!(profile.name, "Yash");
    assert!(profile.rename("12345678901234567").is_err());
    assert_eq!(profile.name, "Yash");

    profile.name = "bad\nname".to_string();
    assert!(matches!(
        profile.save_to_dir(dir),
        Err(ProfileError::InvalidName)
    ));
    assert!(!profile_path(dir).exists());
}
