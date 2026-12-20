//! Headless tests of the pure audio crate's public API: no audio device is
//! opened anywhere in this file.

#![allow(
    clippy::unwrap_used,
    reason = "integration tests unwrap expected results"
)]

use std::f64::consts::TAU;

use audio::{
    MAX_OUTPUT, SoundSettings, SoundState, Synth, WeatherSound, engine_firing_hz, mguk_whine_hz,
};

const SR: u32 = 48_000;
const FULL: SoundSettings = SoundSettings {
    sound_on: true,
    volume_pct: 100,
};

fn rms(samples: &[f32]) -> f64 {
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn peak(samples: &[f32]) -> f64 {
    samples
        .iter()
        .map(|&s| f64::from(s).abs())
        .fold(0.0, f64::max)
}

/// Largest jump between consecutive samples.
fn max_step(samples: &[f32]) -> f64 {
    samples
        .windows(2)
        .map(|pair| (f64::from(pair[1]) - f64::from(pair[0])).abs())
        .fold(0.0, f64::max)
}

/// Magnitude of the discrete Fourier component at `freq_hz` (rectangular
/// window; integer frequencies give exact bins).
fn tone_magnitude(samples: &[f32], sample_rate: u32, freq_hz: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &s) in samples.iter().enumerate() {
        let angle = TAU * freq_hz * n as f64 / f64::from(sample_rate);
        re += f64::from(s) * angle.cos();
        im += f64::from(s) * angle.sin();
    }
    (re * re + im * im).sqrt() / samples.len() as f64
}

/// Renders `seconds` of audio after discarding `settle_seconds` so smoothed
/// gains and the master Volume have settled.
fn steady(
    synth: &mut Synth,
    sample_rate: u32,
    state: Option<&SoundState>,
    settings: SoundSettings,
    settle_seconds: f64,
    seconds: f64,
) -> Vec<f32> {
    let settle = (f64::from(sample_rate) * settle_seconds).round() as usize;
    let frames = (f64::from(sample_rate) * seconds).round() as usize;
    let mut discard = vec![0.0f32; settle];
    synth.render(state, settings, &mut discard);
    let mut out = vec![0.0f32; frames];
    synth.render(state, settings, &mut out);
    out
}

fn engine_only(rpm: f64, throttle: f64) -> SoundState {
    SoundState {
        rpm,
        throttle,
        gear: 7,
        ..SoundState::default()
    }
}

fn loud_state() -> SoundState {
    SoundState {
        rpm: 12_000.0,
        throttle: 1.0,
        gear: 7,
        speed_kmh: 300.0,
        wheelspin: true,
        front_lock: true,
        rear_lock: false,
        kerb_contact: 1.0,
        shift_cut: false,
        boost_active: true,
        overtake_active: true,
        weather: WeatherSound::HeavyRain,
        paused: false,
    }
}

fn render_timeline(
    sample_rate: u32,
    segments: &[(usize, Option<SoundState>, SoundSettings)],
    mut next_chunk: impl FnMut() -> usize,
) -> Vec<f32> {
    let mut synth = Synth::new(sample_rate);
    let mut out = Vec::new();
    let mut buffer = Vec::new();
    for &(frames, state, settings) in segments {
        let mut remaining = frames;
        while remaining > 0 {
            let chunk = next_chunk().clamp(1, remaining);
            buffer.clear();
            buffer.resize(chunk, 0.0);
            synth.render(state.as_ref(), settings, &mut buffer);
            out.extend_from_slice(&buffer);
            remaining -= chunk;
        }
    }
    out
}

#[test]
fn rpm_maps_to_engine_firing_pitch_and_the_note_tracks_it() {
    // 1.6 L V6 four-stroke: three firing events per crank revolution.
    assert!(
        (engine_firing_hz(4_000.0) - 200.0).abs() < 1e-9,
        "idle 200 Hz"
    );
    assert!((engine_firing_hz(9_000.0) - 450.0).abs() < 1e-9);
    assert!(
        (engine_firing_hz(15_000.0) - 750.0).abs() < 1e-9,
        "redline 750 Hz"
    );
    assert_eq!(engine_firing_hz(-100.0), 0.0);
    assert_eq!(engine_firing_hz(f64::NAN), 0.0);
    assert_eq!(
        engine_firing_hz(30_000.0),
        750.0,
        "clamped to the rev limit"
    );
    let low = engine_firing_hz(6_000.0);
    let high = engine_firing_hz(12_000.0);
    assert!((high / low - 2.0).abs() < 1e-9, "pitch doubles with rpm");

    // Render the engine alone at two rpm values and find the note in the
    // spectrum: the firing frequency dominates, not a sub- or other harmonic.
    for sample_rate in [SR, 44_100] {
        for rpm in [6_000.0, 12_000.0] {
            let expected = engine_firing_hz(rpm);
            let mut synth = Synth::new(sample_rate);
            let state = engine_only(rpm, 1.0);
            let samples = steady(&mut synth, sample_rate, Some(&state), FULL, 0.4, 1.0);
            let at_fundamental = tone_magnitude(&samples, sample_rate, expected);
            for other in [expected * 0.5, expected * 1.5, expected / 3.0] {
                let magnitude = tone_magnitude(&samples, sample_rate, other);
                assert!(
                    at_fundamental > 8.0 * magnitude,
                    "rpm {rpm} at {sample_rate} Hz: {expected} Hz magnitude {at_fundamental} vs {other} Hz {magnitude}"
                );
            }
            assert!(
                at_fundamental > 0.02,
                "the engine note at {rpm} rpm is audible: {at_fundamental}"
            );
        }
    }
}

#[test]
fn engine_harmonics_brighten_as_throttle_rises() {
    let mut quiet = Synth::new(SR);
    let quiet_state = engine_only(9_000.0, 0.05);
    let quiet_samples = steady(&mut quiet, SR, Some(&quiet_state), FULL, 0.4, 1.0);
    let mut loud = Synth::new(SR);
    let loud_state = engine_only(9_000.0, 1.0);
    let loud_samples = steady(&mut loud, SR, Some(&loud_state), FULL, 0.4, 1.0);
    let f = engine_firing_hz(9_000.0);
    let quiet_brightness =
        tone_magnitude(&quiet_samples, SR, 3.0 * f) / tone_magnitude(&quiet_samples, SR, f);
    let loud_brightness =
        tone_magnitude(&loud_samples, SR, 3.0 * f) / tone_magnitude(&loud_samples, SR, f);
    assert!(
        loud_brightness > 4.0 * quiet_brightness,
        "load brightness: quiet {quiet_brightness}, loud {loud_brightness}"
    );
    assert!(
        rms(&loud_samples) > rms(&quiet_samples),
        "more throttle is louder as well as brighter"
    );
}

#[test]
fn shift_cut_silences_the_engine_and_release_restores_it() {
    let open_state = engine_only(9_000.0, 1.0);
    let cut_state = SoundState {
        shift_cut: true,
        ..open_state
    };
    let mut open = Synth::new(SR);
    let open_rms = rms(&steady(&mut open, SR, Some(&open_state), FULL, 0.4, 0.3));
    let mut cut = Synth::new(SR);
    let cut_rms = rms(&steady(&mut cut, SR, Some(&cut_state), FULL, 0.3, 0.3));
    assert!(
        cut_rms < 0.02 * open_rms,
        "shift cut drops the engine note: cut rms {cut_rms}, open rms {open_rms}"
    );
    // Releasing the cut on the same synth restores the note.
    let recovered = steady(&mut cut, SR, Some(&open_state), FULL, 0.3, 0.3);
    assert!(
        rms(&recovered) > 0.9 * open_rms,
        "released shift cut restores the note"
    );
}

#[test]
fn rev_limiter_stutters_the_engine_note_near_the_limit() {
    let window = (SR / 200) as usize; // 5 ms windows
    let window_peaks = |samples: &[f32]| -> (f64, f64) {
        let peaks: Vec<f64> = samples.chunks_exact(window).map(peak).collect();
        let max = peaks.iter().copied().fold(0.0, f64::max);
        let min = peaks.iter().copied().fold(f64::MAX, f64::min);
        (min, max)
    };

    let mut limited = Synth::new(SR);
    let limit_state = engine_only(15_000.0, 1.0);
    let samples = steady(&mut limited, SR, Some(&limit_state), FULL, 0.4, 0.5);
    let (min_peak, max_peak) = window_peaks(&samples);
    assert!(
        min_peak < 0.6 * max_peak,
        "rev limiter dips the amplitude: min peak {min_peak}, max peak {max_peak}"
    );

    let mut normal = Synth::new(SR);
    let normal_state = engine_only(14_000.0, 1.0);
    let samples = steady(&mut normal, SR, Some(&normal_state), FULL, 0.4, 0.5);
    let (min_peak, max_peak) = window_peaks(&samples);
    assert!(
        min_peak > 0.9 * max_peak,
        "below the limiter band the note is steady: min peak {min_peak}, max peak {max_peak}"
    );
}

#[test]
fn engine_overrun_crackles_on_lift_off_in_gear() {
    let lifted_in_gear = SoundState {
        rpm: 11_000.0,
        throttle: 0.0,
        gear: 7,
        ..SoundState::default()
    };
    let lifted_neutral = SoundState {
        gear: 0,
        ..lifted_in_gear
    };
    let mut cracking = Synth::new(SR);
    let crackle = steady(&mut cracking, SR, Some(&lifted_in_gear), FULL, 0.4, 0.6);
    let mut silent = Synth::new(SR);
    let control = steady(&mut silent, SR, Some(&lifted_neutral), FULL, 0.4, 0.6);
    let roughness = |samples: &[f32]| -> f64 {
        let diffs: Vec<f32> = samples.windows(2).map(|pair| pair[1] - pair[0]).collect();
        rms(&diffs)
    };
    assert!(
        roughness(&crackle) > 1.25 * roughness(&control),
        "over-run adds crackle bursts: {} vs {}",
        roughness(&crackle),
        roughness(&control)
    );
    assert!(
        peak(&crackle) > 1.4 * peak(&control),
        "over-run crackles add peaks: {} vs {}",
        peak(&crackle),
        peak(&control)
    );
}

#[test]
fn wheelspin_and_lock_up_add_tyre_scrub() {
    let mut quiet = Synth::new(SR);
    let silent = steady(&mut quiet, SR, Some(&SoundState::default()), FULL, 0.2, 0.2);
    assert_eq!(peak(&silent), 0.0, "no rpm and no flags is silent");

    for state in [
        SoundState {
            wheelspin: true,
            ..SoundState::default()
        },
        SoundState {
            front_lock: true,
            ..SoundState::default()
        },
        SoundState {
            rear_lock: true,
            ..SoundState::default()
        },
    ] {
        let mut synth = Synth::new(SR);
        let samples = steady(&mut synth, SR, Some(&state), FULL, 0.25, 0.3);
        assert!(
            rms(&samples) > 0.02,
            "scrub voice is audible for {state:?}: rms {}",
            rms(&samples)
        );
        assert!(peak(&samples) < f64::from(MAX_OUTPUT));
    }
}

#[test]
fn wind_road_kerb_and_rain_voices_follow_their_inputs() {
    let at_speed = |speed_kmh: f64| SoundState {
        speed_kmh,
        ..SoundState::default()
    };
    let mut slow = Synth::new(SR);
    let slow_rms = rms(&steady(
        &mut slow,
        SR,
        Some(&at_speed(80.0)),
        FULL,
        0.5,
        0.3,
    ));
    let mut fast = Synth::new(SR);
    let fast_rms = rms(&steady(
        &mut fast,
        SR,
        Some(&at_speed(320.0)),
        FULL,
        0.5,
        0.3,
    ));
    assert!(slow_rms > 0.005, "wind and road are audible at speed");
    assert!(
        fast_rms > 2.5 * slow_rms,
        "wind and road rise with speed: {fast_rms} vs {slow_rms}"
    );

    // Kerb rumble needs both lateral kerb contact and speed.
    let no_kerb = at_speed(180.0);
    let on_kerb = SoundState {
        kerb_contact: 1.0,
        ..no_kerb
    };
    let mut plain = Synth::new(SR);
    let plain_rms = rms(&steady(&mut plain, SR, Some(&no_kerb), FULL, 0.5, 0.3));
    let mut rumbling = Synth::new(SR);
    let kerb_rms = rms(&steady(&mut rumbling, SR, Some(&on_kerb), FULL, 0.5, 0.3));
    assert!(
        kerb_rms > 1.25 * plain_rms,
        "kerb contact adds rumble: {kerb_rms} vs {plain_rms}"
    );
    let standing_on_kerb = SoundState {
        kerb_contact: 1.0,
        speed_kmh: 0.0,
        ..SoundState::default()
    };
    let mut standing = Synth::new(SR);
    let silent = steady(&mut standing, SR, Some(&standing_on_kerb), FULL, 0.2, 0.2);
    assert_eq!(peak(&silent), 0.0, "no kerb rumble at standstill");

    // Rain hiss: silent in Dry, light in Light rain, heavy in Heavy rain.
    let rain_rms = |weather: WeatherSound| -> f64 {
        let state = SoundState {
            weather,
            ..SoundState::default()
        };
        let mut synth = Synth::new(SR);
        rms(&steady(&mut synth, SR, Some(&state), FULL, 0.6, 0.4))
    };
    let dry = rain_rms(WeatherSound::Dry);
    let light = rain_rms(WeatherSound::LightRain);
    let heavy = rain_rms(WeatherSound::HeavyRain);
    assert_eq!(dry, 0.0, "Dry has no rain hiss");
    assert!(light > 0.01, "Light rain hiss is audible: {light}");
    assert!(
        heavy > 1.8 * light,
        "Heavy rain is louder than Light rain: {heavy} vs {light}"
    );
}

#[test]
fn boost_and_overtake_mode_add_the_mguk_whine() {
    assert!((mguk_whine_hz(9_000.0) - 2_100.0).abs() < 1e-9);
    assert!(mguk_whine_hz(15_000.0) > mguk_whine_hz(4_000.0));
    let base = SoundState {
        rpm: 9_000.0,
        throttle: 0.0,
        gear: 7,
        ..SoundState::default()
    };
    let measure = |state: SoundState| -> f64 {
        let mut synth = Synth::new(SR);
        let samples = steady(&mut synth, SR, Some(&state), FULL, 0.5, 1.0);
        tone_magnitude(&samples, SR, mguk_whine_hz(9_000.0))
    };
    let none = measure(base);
    let overtake = measure(SoundState {
        overtake_active: true,
        ..base
    });
    let boost = measure(SoundState {
        boost_active: true,
        ..base
    });
    assert!(
        none < 0.005,
        "no whine without Boost or Overtake Mode: {none}"
    );
    assert!(
        overtake > 0.02 && overtake > 3.0 * none,
        "Overtake Mode adds the whine: {overtake} vs {none}"
    );
    assert!(
        boost > 1.5 * overtake,
        "Boost whine is stronger than Overtake Mode: {boost} vs {overtake}"
    );
}

#[test]
fn volume_scales_output_and_zero_is_silent() {
    let state = loud_state();
    let at = |volume_pct: u8| -> Vec<f32> {
        let mut synth = Synth::new(SR);
        let settings = SoundSettings {
            sound_on: true,
            volume_pct,
        };
        steady(&mut synth, SR, Some(&state), settings, 0.4, 0.4)
    };
    let full = at(100);
    let half = at(50);
    let quarter = at(25);
    assert!(peak(&full) > 0.2, "full volume is audible");
    for (scaled, factor) in [(&half, 0.5f32), (&quarter, 0.25f32)] {
        for (index, (&actual, &reference)) in scaled.iter().zip(&full).enumerate() {
            let expected = reference * factor;
            assert!(
                (actual - expected).abs() < 1e-4,
                "sample {index}: {actual} vs expected {expected}"
            );
        }
    }
    let silent = at(0);
    assert!(
        silent.iter().all(|&sample| sample == 0.0),
        "Volume 0 silences everything"
    );
}

#[test]
fn muting_pausing_and_missing_snapshots_render_silence() {
    let loud = loud_state();
    let muted = SoundSettings {
        sound_on: false,
        volume_pct: 100,
    };
    let mut synth = Synth::new(SR);
    let mut buffer = vec![0.0f32; SR as usize / 10];
    synth.render(Some(&loud), muted, &mut buffer);
    assert!(
        buffer.iter().all(|&sample| sample == 0.0),
        "Sound off is silent from the first sample"
    );
    let paused = SoundState {
        paused: true,
        ..loud
    };
    synth.render(Some(&paused), FULL, &mut buffer);
    assert!(
        buffer.iter().all(|&sample| sample == 0.0),
        "a paused session is silent"
    );
    let mut fresh = Synth::new(SR);
    fresh.render(None, FULL, &mut buffer);
    assert!(
        buffer.iter().all(|&sample| sample == 0.0),
        "no snapshot is silent"
    );
}

#[test]
fn pause_fades_to_exact_silence_and_resuming_restores_the_sound() {
    let loud = loud_state();
    let paused = SoundState {
        paused: true,
        ..loud
    };
    let mut synth = Synth::new(SR);
    let mut running = vec![0.0f32; SR as usize / 2];
    synth.render(Some(&loud), FULL, &mut running);
    // Pause: the fade is gradual (no jump at the switch) and reaches exact zero.
    let mut fade = vec![0.0f32; (SR as f64 * 0.3) as usize];
    synth.render(Some(&paused), FULL, &mut fade);
    let first_samples_rms = rms(&fade[..SR as usize / 200]);
    assert!(
        first_samples_rms > 0.005,
        "the pause fade starts from the live sound: {first_samples_rms}"
    );
    let tail = &fade[fade.len() - (SR as usize / 20)..];
    assert!(
        tail.iter().all(|&sample| sample == 0.0),
        "paused audio settles to exact zero"
    );
    // Resume: the sound returns without a jump and reaches its former level.
    let mut resumed = vec![0.0f32; SR as usize / 2];
    synth.render(Some(&loud), FULL, &mut resumed);
    assert!(
        peak(&resumed[..24]) < 0.03,
        "the resume fade starts from near silence: peak {}",
        peak(&resumed[..24])
    );
    assert!(
        rms(&resumed[resumed.len() - SR as usize / 10..]) > 0.1,
        "resuming restores the live sound"
    );

    // On a purely tonal note (no noise voices of its own), the pause and
    // resume fades add no step larger than the note itself: click-free.
    let tonal = engine_only(9_000.0, 1.0);
    let tonal_paused = SoundState {
        paused: true,
        ..tonal
    };
    let mut synth = Synth::new(SR);
    let steady_audio = steady(&mut synth, SR, Some(&tonal), FULL, 0.4, 0.3);
    let steady_step = max_step(&steady_audio);
    let mut fade = vec![0.0f32; (SR as f64 * 0.3) as usize];
    synth.render(Some(&tonal_paused), FULL, &mut fade);
    let mut previous = *steady_audio.last().unwrap();
    let mut pause_step = 0.0f64;
    for &sample in &fade {
        pause_step = pause_step.max((f64::from(sample) - f64::from(previous)).abs());
        previous = sample;
    }
    assert!(
        pause_step <= steady_step * 1.1,
        "pause fade adds no click: step {pause_step} vs note step {steady_step}"
    );
    let mut resume = vec![0.0f32; (SR as f64 * 0.3) as usize];
    synth.render(Some(&tonal), FULL, &mut resume);
    let resume_step = max_step(&resume);
    assert!(
        resume_step <= steady_step * 1.1,
        "resume fade adds no click: step {resume_step} vs note step {steady_step}"
    );
    assert!(rms(&resume[resume.len() - SR as usize / 10..]) > 0.05);

    // A snapshot disappearing fades out the same way.
    let mut synth = Synth::new(SR);
    let mut buffer = vec![0.0f32; SR as usize / 2];
    synth.render(Some(&loud), FULL, &mut buffer);
    let mut gone = vec![0.0f32; (SR as f64 * 0.3) as usize];
    synth.render(None, FULL, &mut gone);
    let tail = &gone[gone.len() - (SR as usize / 20)..];
    assert!(tail.iter().all(|&sample| sample == 0.0));
}

#[test]
fn buffer_boundaries_stay_click_free_and_identical() {
    let loud = loud_state();
    let paused = SoundState {
        paused: true,
        ..loud
    };
    let shifted = SoundState {
        shift_cut: true,
        ..loud
    };
    let quiet = engine_only(9_000.0, 0.2);
    let fill = *b"130R audio buffer boundary check";
    let segments = [
        (12_345usize, Some(loud), FULL),
        (9_000, Some(loud), FULL),
        (12_000, Some(paused), FULL),
        (12_000, Some(loud), FULL),
        (4_800, Some(shifted), FULL),
        (9_000, Some(quiet), FULL),
        (6_000, None, FULL),
        (12_000, Some(loud), FULL),
        (
            8_000,
            Some(loud),
            SoundSettings {
                sound_on: true,
                volume_pct: 35,
            },
        ),
    ];
    let single = render_timeline(SR, &segments, || usize::MAX);
    let mut index = 0usize;
    let chunked = render_timeline(SR, &segments, || {
        index += 1;
        usize::from(fill[index % fill.len()]) + index % 7 + 1
    });
    assert_eq!(single.len(), chunked.len());
    assert_eq!(
        single, chunked,
        "splitting the output into buffers of any size must give the same samples"
    );

    // In a busy dynamic scene, consecutive samples never jump: the largest
    // step across the whole render stays small, buffer boundaries included.
    let mut synth = Synth::new(SR);
    let mut rendered = Vec::new();
    let mut buffer = vec![0.0f32; 512];
    for frame in 0..120 {
        let t = f64::from(frame) / 60.0;
        let state = SoundState {
            rpm: 6_000.0 + 8_000.0 * (t * 1.7).sin().abs(),
            throttle: 0.5 + 0.5 * (t * 2.3).cos(),
            gear: 7,
            speed_kmh: 200.0 + 120.0 * (t * 1.1).sin(),
            wheelspin: (t * 3.0).fract() < 0.3,
            front_lock: (t * 2.0).fract() < 0.2,
            rear_lock: false,
            kerb_contact: (t * 1.3).sin().clamp(0.0, 1.0),
            shift_cut: (t * 4.0).fract() < 0.1,
            boost_active: (t * 0.9).sin() > 0.5,
            overtake_active: (t * 0.7).cos() > 0.6,
            weather: if t < 2.0 {
                WeatherSound::Dry
            } else {
                WeatherSound::HeavyRain
            },
            paused: false,
        };
        synth.render(Some(&state), FULL, &mut buffer);
        rendered.extend_from_slice(&buffer);
    }
    let mut interior_step = 0.0f64;
    let mut boundary_step = 0.0f64;
    for (index, pair) in rendered.windows(2).enumerate() {
        let step = (f64::from(pair[1]) - f64::from(pair[0])).abs();
        if (index + 1) % 512 == 0 {
            boundary_step = boundary_step.max(step);
        } else {
            interior_step = interior_step.max(step);
        }
    }
    assert!(
        boundary_step <= interior_step * 1.2 && boundary_step < 0.6,
        "buffer boundaries introduce no jump: boundary {boundary_step}, interior {interior_step}"
    );
    assert!(
        interior_step < 0.6,
        "dynamic scene stays continuous: max step {interior_step}"
    );
    assert!(
        rendered
            .iter()
            .all(|&s| s.is_finite() && s.abs() < MAX_OUTPUT),
        "output stays bounded"
    );
}

#[test]
fn every_voice_at_full_level_stays_bounded_and_does_not_clip() {
    let worst = SoundState {
        rpm: 15_000.0,
        throttle: 1.0,
        gear: 8,
        speed_kmh: 340.0,
        wheelspin: true,
        front_lock: true,
        rear_lock: true,
        kerb_contact: 1.0,
        shift_cut: false,
        boost_active: true,
        overtake_active: true,
        weather: WeatherSound::HeavyRain,
        paused: false,
    };
    let overrun = SoundState {
        throttle: 0.0,
        gear: 8,
        ..worst
    };
    for sample_rate in [8_000, 44_100, 48_000, 96_000] {
        for state in [worst, overrun] {
            let mut synth = Synth::new(sample_rate);
            for seconds in [0.05, 0.2, 0.5] {
                let frames = (f64::from(sample_rate) * seconds) as usize;
                let mut buffer = vec![0.0f32; frames];
                synth.render(Some(&state), FULL, &mut buffer);
                for (index, &sample) in buffer.iter().enumerate() {
                    assert!(
                        sample.is_finite() && sample.abs() < MAX_OUTPUT,
                        "sample {index} at {sample_rate} Hz was {sample}"
                    );
                }
            }
            let mut synth = Synth::new(sample_rate);
            let samples = steady(&mut synth, sample_rate, Some(&state), FULL, 0.4, 0.4);
            assert!(
                peak(&samples) > 0.2,
                "the full mix is audible at {sample_rate} Hz"
            );
        }
    }
}

#[test]
fn disabled_audio_or_bad_input_renders_safely_without_a_device() {
    let mut synth = Synth::new(SR);
    let mut buffer = vec![0.0f32; 4_800];
    // Sound off is the player-facing "disabled" state; no device exists here.
    synth.render(
        Some(&loud_state()),
        SoundSettings {
            sound_on: false,
            volume_pct: 100,
        },
        &mut buffer,
    );
    assert!(buffer.iter().all(|&s| s == 0.0));
    // Out-of-range Volume percentages clamp instead of clipping.
    synth.render(
        Some(&loud_state()),
        SoundSettings {
            sound_on: true,
            volume_pct: 250,
        },
        &mut buffer,
    );
    assert!(
        buffer
            .iter()
            .all(|&s| s.is_finite() && s.abs() < MAX_OUTPUT)
    );

    // Bad snapshot numbers never panic or leave the output range.
    let bad = SoundState {
        rpm: f64::NAN,
        throttle: f64::INFINITY,
        speed_kmh: f64::NEG_INFINITY,
        kerb_contact: f64::NAN,
        gear: 7,
        wheelspin: true,
        weather: WeatherSound::HeavyRain,
        ..SoundState::default()
    };
    let mut synth = Synth::new(0);
    let mut buffer = vec![0.0f32; 2_000];
    synth.render(Some(&bad), FULL, &mut buffer);
    assert!(
        buffer
            .iter()
            .all(|&s| s.is_finite() && s.abs() < MAX_OUTPUT)
    );
}
