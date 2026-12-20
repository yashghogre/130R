//! Audio output: a dedicated thread owns the cpal output stream and reads only
//! the latest `SessionSnapshot` through shared state. The simulation and
//! terminal loops publish snapshots and never wait on the audio device; when
//! no device or stream is available the session simply stays silent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use audio::{SoundSettings, SoundState, Synth, WeatherSound};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use engine::WeatherPreset;
use engine::profile::Settings;
use engine::session::SessionSnapshot;

/// Output buffer requested from the device, frames (spec: about 512-1024).
const REQUESTED_FRAMES: u32 = 512;
/// Sample rate used by the test sink, Hz.
const TEST_SINK_SAMPLE_RATE: u32 = 48_000;
/// Wait between test-sink renders, matching a 512-frame buffer at 48 kHz.
const TEST_SINK_PERIOD: Duration = Duration::from_millis(10);

/// Set once the default device, config or stream fails, so Settings reports
/// audio as unavailable after a failed stream.
static STREAM_FAILED: AtomicBool = AtomicBool::new(false);

/// Reads an environment flag: set and not empty or `"0"`.
fn env_flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty() && value != "0")
}

/// True when `130R_NO_AUDIO` disables audio (PTY and CI tests set it).
fn disabled_by_env() -> bool {
    env_flag("130R_NO_AUDIO")
}

/// True when `130R_AUDIO_TEST_SINK` runs the audio thread without a device.
fn test_sink_enabled() -> bool {
    env_flag("130R_AUDIO_TEST_SINK")
}

/// Whether sound can play on this machine: false when audio is disabled by
/// `130R_NO_AUDIO`, a stream has failed, or there is no default output device.
pub fn audio_available() -> bool {
    if test_sink_enabled() {
        return true;
    }
    if disabled_by_env() || STREAM_FAILED.load(Ordering::Relaxed) {
        return false;
    }
    cpal::default_host().default_output_device().is_some()
}

/// Shared slot holding the latest snapshot, written by the session loop and
/// read without blocking by the audio thread.
#[derive(Default)]
struct Shared {
    snapshot: Option<SessionSnapshot>,
}

/// Handle to the session's audio thread. Dropping it stops the stream and
/// joins the thread before returning.
pub struct AudioSession {
    shared: Arc<Mutex<Shared>>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioSession {
    /// Starts the audio thread with the Player's Sound and Volume settings.
    /// Never fails: unavailable or disabled audio leaves a silent session.
    pub fn start(settings: &Settings) -> Self {
        if !settings.sound_on || settings.volume == 0 || disabled_by_env() {
            return Self::inactive();
        }
        let mix = SoundSettings {
            sound_on: true,
            volume_pct: settings.volume,
        };
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (stop_sender, stop_receiver) = mpsc::channel();
        let thread_shared = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("130r-audio".to_string())
            .spawn(move || {
                if test_sink_enabled() {
                    run_test_sink(&thread_shared, &stop_receiver, mix);
                } else {
                    run_device(&thread_shared, &stop_receiver, mix);
                }
            });
        match spawned {
            Ok(thread) => Self {
                shared,
                stop: Some(stop_sender),
                thread: Some(thread),
            },
            Err(err) => {
                crate::debug_log::log(&format!("audio: could not start the audio thread: {err}"));
                STREAM_FAILED.store(true, Ordering::Relaxed);
                Self::inactive()
            }
        }
    }

    fn inactive() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared::default())),
            stop: None,
            thread: None,
        }
    }

    /// Publishes the latest snapshot for the audio thread. Does nothing when
    /// audio is not running.
    pub fn publish(&self, snapshot: SessionSnapshot) {
        if self.thread.is_none() {
            return;
        }
        if let Ok(mut shared) = self.shared.lock() {
            shared.snapshot = Some(snapshot);
        }
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Owns the cpal stream on the audio thread until the session asks it to stop.
fn run_device(shared: &Arc<Mutex<Shared>>, stop: &Receiver<()>, mix: SoundSettings) {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        fail("no default output device");
        return;
    };
    let supported = match device.default_output_config() {
        Ok(supported) => supported,
        Err(err) => {
            fail(&format!("no default output config: {err}"));
            return;
        }
    };
    let sample_format = supported.sample_format();
    let config = StreamConfig {
        channels: supported.channels(),
        sample_rate: supported.sample_rate(),
        buffer_size: choose_buffer_size(supported.buffer_size()),
    };
    let stream = match sample_format {
        SampleFormat::F32 => build_stream::<f32>(&device, config, shared, mix),
        SampleFormat::I16 => build_stream::<i16>(&device, config, shared, mix),
        SampleFormat::U16 => build_stream::<u16>(&device, config, shared, mix),
        other => Err(format!("unsupported sample format {other:?}")),
    };
    let stream = match stream {
        Ok(stream) => stream,
        Err(err) => {
            fail(&format!("could not open the output stream: {err}"));
            return;
        }
    };
    if let Err(err) = stream.play() {
        fail(&format!("could not start the output stream: {err}"));
        return;
    }
    crate::debug_log::log(&format!(
        "audio: playing at {} Hz, {} channel(s), buffer {:?}, format {sample_format:?}",
        config.sample_rate, config.channels, config.buffer_size
    ));
    // Keep the stream alive on this thread until the session ends or drops it.
    let _ = stop.recv();
    drop(stream);
}

fn fail(message: &str) {
    crate::debug_log::log(&format!("audio: {message}; staying silent"));
    STREAM_FAILED.store(true, Ordering::Relaxed);
}

/// Fixed 512-frame buffer when the device allows it, clamped to its supported
/// range; the platform default when the range is unknown.
fn choose_buffer_size(supported: &SupportedBufferSize) -> BufferSize {
    match *supported {
        SupportedBufferSize::Range { min, max } => {
            BufferSize::Fixed(REQUESTED_FRAMES.clamp(min, max))
        }
        SupportedBufferSize::Unknown => BufferSize::Default,
    }
}

/// Builds the output stream for sample type `T`; the callback renders the
/// synth from the latest published snapshot without blocking.
fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: &Arc<Mutex<Shared>>,
    mix: SoundSettings,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let mut synth = Synth::new(config.sample_rate);
    let mut mono = [0.0f32; 1024];
    let mut last: Option<SoundState> = None;
    let callback_shared = Arc::clone(shared);
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if let Ok(guard) = callback_shared.try_lock()
                    && let Some(snapshot) = guard.snapshot
                {
                    last = Some(sound_state(&snapshot));
                }
                for chunk in data.chunks_mut(mono.len() * channels) {
                    let frames = (chunk.len() / channels).min(mono.len());
                    synth.render(last.as_ref(), mix, &mut mono[..frames]);
                    for (frame, &sample) in chunk.chunks_mut(channels).zip(&mono[..frames]) {
                        let value = T::from_sample(sample);
                        for slot in frame {
                            *slot = value;
                        }
                    }
                }
            },
            move |err| {
                crate::debug_log::log(&format!("audio: output stream error: {err}"));
                STREAM_FAILED.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|err| err.to_string())
}

/// Test sink: runs the same audio thread, shared snapshot reads and synth
/// rendering as the device path, paced like a 512-frame 48 kHz stream, but
/// never opens an audio device. PTY tests use it via `130R_AUDIO_TEST_SINK`.
fn run_test_sink(shared: &Arc<Mutex<Shared>>, stop: &Receiver<()>, mix: SoundSettings) {
    let mut synth = Synth::new(TEST_SINK_SAMPLE_RATE);
    let mut buffer = [0.0f32; REQUESTED_FRAMES as usize];
    let mut last: Option<SoundState> = None;
    loop {
        match stop.recv_timeout(TEST_SINK_PERIOD) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Ok(guard) = shared.try_lock()
            && let Some(snapshot) = guard.snapshot
        {
            last = Some(sound_state(&snapshot));
        }
        synth.render(last.as_ref(), mix, &mut buffer);
    }
}

/// Picks only the snapshot fields the sound voices read.
pub(crate) fn sound_state(snapshot: &SessionSnapshot) -> SoundState {
    SoundState {
        rpm: snapshot.rpm,
        throttle: snapshot.throttle,
        gear: snapshot.gear,
        speed_kmh: snapshot.speed_kmh,
        wheelspin: snapshot.wheelspin,
        front_lock: snapshot.front_lock,
        rear_lock: snapshot.rear_lock,
        kerb_contact: snapshot.kerb_contact,
        shift_cut: snapshot.shift_cut,
        boost_active: snapshot.boost_active,
        overtake_active: snapshot.overtake_active,
        weather: match snapshot.weather {
            WeatherPreset::Dry => WeatherSound::Dry,
            WeatherPreset::LightRain => WeatherSound::LightRain,
            WeatherPreset::HeavyRain => WeatherSound::HeavyRain,
        },
        paused: snapshot.paused,
    }
}
