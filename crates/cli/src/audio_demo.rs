//! `130r audio-demo --out <file.wav>`: renders a short scripted drive through
//! the procedural synth to a mono 16-bit PCM WAV for the manual listening
//! check. No audio device is touched; the player listens with `afplay`.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use audio::{SoundSettings, SoundState, Synth, WeatherSound};

/// Sample rate of the demo WAV, Hz.
pub const DEMO_SAMPLE_RATE: u32 = 48_000;

/// One stretch of the scripted drive. RPM and speed glide linearly from
/// `*_from` to `*_to` while the rest of the state stays fixed.
struct Segment {
    seconds: f64,
    rpm_from: f64,
    rpm_to: f64,
    speed_from: f64,
    speed_to: f64,
    state: SoundState,
}

fn segment(seconds: f64, rpm: (f64, f64), speed: (f64, f64), state: SoundState) -> Segment {
    Segment {
        seconds,
        rpm_from: rpm.0,
        rpm_to: rpm.1,
        speed_from: speed.0,
        speed_to: speed.1,
        state,
    }
}

fn driving(gear: i8, throttle: f64) -> SoundState {
    SoundState {
        gear,
        throttle,
        ..SoundState::default()
    }
}

/// The scripted drive: idle, a pull through the gears with a shift cut, the
/// rev limiter, Boost, Overtake Mode, over-run, wheelspin, lock-up, kerb,
/// Light rain, Heavy rain, pause and resume.
fn demo_segments() -> Vec<Segment> {
    let idle = driving(0, 0.0);
    let pull = driving(6, 1.0);
    let shift = SoundState {
        shift_cut: true,
        ..driving(7, 1.0)
    };
    let limiter = driving(7, 1.0);
    let boost = SoundState {
        boost_active: true,
        ..driving(7, 1.0)
    };
    let overtake = SoundState {
        overtake_active: true,
        ..driving(7, 0.8)
    };
    let overrun = driving(6, 0.0);
    let wheelspin = SoundState {
        wheelspin: true,
        ..driving(3, 1.0)
    };
    let lock_up = SoundState {
        front_lock: true,
        rear_lock: true,
        ..driving(5, 0.0)
    };
    let kerb = SoundState {
        kerb_contact: 1.0,
        ..driving(5, 0.6)
    };
    let light_rain = SoundState {
        weather: WeatherSound::LightRain,
        ..driving(6, 1.0)
    };
    let heavy_rain = SoundState {
        weather: WeatherSound::HeavyRain,
        ..driving(6, 0.9)
    };
    let paused = SoundState {
        paused: true,
        ..heavy_rain
    };
    vec![
        segment(0.70, (4_000.0, 4_000.0), (0.0, 0.0), idle),
        segment(0.90, (5_000.0, 13_000.0), (80.0, 240.0), pull),
        segment(0.08, (13_000.0, 12_900.0), (240.0, 241.0), shift),
        segment(0.70, (9_500.0, 14_700.0), (240.0, 300.0), pull),
        segment(0.45, (15_000.0, 15_000.0), (310.0, 315.0), limiter),
        segment(0.60, (13_000.0, 14_000.0), (300.0, 310.0), boost),
        segment(0.55, (13_000.0, 13_000.0), (300.0, 300.0), overtake),
        segment(0.65, (12_000.0, 9_000.0), (280.0, 220.0), overrun),
        segment(0.45, (10_000.0, 10_000.0), (150.0, 150.0), wheelspin),
        segment(0.45, (8_000.0, 6_500.0), (180.0, 160.0), lock_up),
        segment(0.55, (9_000.0, 9_000.0), (170.0, 170.0), kerb),
        segment(0.75, (10_000.0, 10_500.0), (230.0, 250.0), light_rain),
        segment(0.85, (10_500.0, 10_000.0), (220.0, 220.0), heavy_rain),
        segment(0.45, (10_000.0, 10_000.0), (200.0, 200.0), paused),
        segment(0.50, (10_000.0, 10_000.0), (200.0, 200.0), heavy_rain),
    ]
}

/// Renders the scripted drive to mono samples at 48 kHz, full Volume.
pub fn render_demo() -> Vec<f32> {
    let segments = demo_segments();
    let total_seconds: f64 = segments.iter().map(|segment| segment.seconds).sum();
    let total_frames = (total_seconds * f64::from(DEMO_SAMPLE_RATE)).round() as usize;
    let mut samples = vec![0.0f32; total_frames];
    let mut synth = Synth::new(DEMO_SAMPLE_RATE);
    let settings = SoundSettings {
        sound_on: true,
        volume_pct: 100,
    };
    let mut start = 0usize;
    for segment in &segments {
        let frames = (segment.seconds * f64::from(DEMO_SAMPLE_RATE)).round() as usize;
        let end = (start + frames).min(total_frames);
        let count = (end - start).max(1) as f64;
        for (offset, slot) in samples[start..end].iter_mut().enumerate() {
            let t = offset as f64 / count;
            let mut state = segment.state;
            state.rpm = segment.rpm_from + (segment.rpm_to - segment.rpm_from) * t;
            state.speed_kmh = segment.speed_from + (segment.speed_to - segment.speed_from) * t;
            synth.render(Some(&state), settings, std::slice::from_mut(slot));
        }
        start = end;
    }
    samples
}

/// Encodes mono `f32` samples as a 16-bit PCM WAV file.
pub fn wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Writes the scripted drive WAV to `path`.
pub fn write_demo(path: &Path) -> Result<(), String> {
    let samples = render_demo();
    let bytes = wav_bytes(&samples, DEMO_SAMPLE_RATE);
    let mut file =
        File::create(path).map_err(|err| format!("could not create {}: {err}", path.display()))?;
    file.write_all(&bytes)
        .map_err(|err| format!("could not write {}: {err}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DEMO_SAMPLE_RATE, render_demo, wav_bytes};

    #[test]
    fn the_demo_is_audible_bounded_and_encoded_as_a_pcm_wav() {
        let samples = render_demo();
        assert!(samples.len() > DEMO_SAMPLE_RATE as usize * 8);
        let peak = samples.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.3 && peak < 1.0, "demo peak was {peak}");
        let bytes = wav_bytes(&samples, DEMO_SAMPLE_RATE);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(bytes.len(), 44 + samples.len() * 2);
        let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
        assert_eq!(rate, DEMO_SAMPLE_RATE);
    }
}
