//! Procedural sound for 130R: every voice is synthesized and mixed in real
//! time from a [`SoundState`] at the output device's sample rate. There are
//! no sample files, no audio asset files and no device I/O; the `cli` crate
//! owns the output stream and calls [`Synth::render`].
//!
//! The crate is pure and deterministic: noise comes from its own seeded
//! generator, so the simulation and replays are never touched.
//!
//! ```
//! use audio::{SoundSettings, SoundState, Synth};
//!
//! let mut synth = Synth::new(48_000);
//! let state = SoundState {
//!     rpm: 9_000.0,
//!     throttle: 1.0,
//!     ..SoundState::default()
//! };
//! let mut buffer = [0.0f32; 480];
//! synth.render(Some(&state), SoundSettings::default(), &mut buffer);
//! assert!(buffer.iter().all(|sample| sample.abs() < audio::MAX_OUTPUT));
//! ```

#![forbid(unsafe_code)]

mod state;
mod synth;

pub use state::{SoundSettings, SoundState, WeatherSound};
pub use synth::{MAX_OUTPUT, Synth, engine_firing_hz, mguk_whine_hz};
