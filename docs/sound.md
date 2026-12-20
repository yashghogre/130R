# Sound

130R synthesizes every sound in code at the output device's sample rate. The
pure `audio` crate holds the oscillators, filters, smoothing and mixing; the
`cli` crate owns the audio output stream. There are no sample files or audio
assets.

All sound-design and mix numbers below are **tuned values** with no measured
source; they live as named constants with doc comments in
`crates/audio/src/synth.rs`. The manual listening check (bottom of this note)
is what judges them by ear.

## Voices

| Voice | Snapshot input | How it is made |
| --- | --- | --- |
| Engine note | `rpm`, `throttle`, `shift_cut` | Four-stroke V6 firing frequency `rpm / 60 × 3` Hz (3 firing events per crank revolution: 200 Hz at 4000 rpm idle, 750 Hz at the 15000 rpm rev limit) with 8 harmonics. Load brightness raises the upper harmonics and the amplitude with throttle; idle keeps a 30% amplitude floor so the engine stays audible. |
| Shift cut | `shift_cut` | The engine gate closes within a few milliseconds while a gear shift torque cut is active (80 ms in the engine) and reopens on release. |
| Over-run crackle | `throttle`, `rpm`, `gear`, `shift_cut` | On lift-off below 8% throttle above 6500 rpm in gear, sparse decaying noise bursts (25–80 ms apart) pop into the engine note. |
| Rev limiter | `rpm` | In the top 120 rpm below the rev limit, a 25 Hz misfire gate removes up to 80% of the engine amplitude for 45% of each 40 ms cycle. |
| MGU-K whine | `boost_active`, `overtake_active`, `rpm` | A sine plus second harmonic tracking crank speed (14 cycles per crank revolution: about 0.9 kHz at idle to 3.5 kHz at the rev limit). Full level on Boost, 62% on Overtake Mode. |
| Tyre scrub | `wheelspin`, `front_lock`, `rear_lock` | Band-passed noise around 1.6 kHz for wheelspin and a lower 750 Hz chatter plus a 1.15 kHz squeal for lock-ups. |
| Wind and road | `speed_kmh` | Wind is band-passed noise around 700 Hz rising with speed squared; road rumble is around 90 Hz rising with speed. |
| Kerb rumble | `kerb_contact`, `speed_kmh` | Low band-passed noise around 110 Hz, hammered by ridge modulation (15 Hz plus 0.3 Hz per km/h) and scaled by kerb contact and speed. |
| Rain hiss | `weather` | Band-passed high noise around 5.2 kHz in Light rain (40% level) and Heavy rain (full level); silent in Dry. |

Each voice has its own smoothed level so snapshots changing at frame rate
never click. The mix passes through a soft limiter (`tanh`) and then the
master Volume, so every output sample is finite and strictly inside
`(-1, 1)`; Volume scales the output linearly.

### Snapshot fields added for sound

The engine still has no audio dependencies and its physics, seeds and state
hash are unchanged. Two read-only fields were added to `SessionSnapshot`
(computed in `Session::snapshot`):

- `shift_cut`: true while a gear shift torque cut is active (`shift_timer > 0`).
- `kerb_contact`: 0..1 from `TrackGeometry::kerb_contact(s_m, d_m)`, which
  looks up the track pack's kerbs at the current station and lateral offset,
  fading in over the last 0.25 m of tarmac before the kerb edge and out past
  the kerb's outer edge.

`SoundState` in the `audio` crate is the small `Copy` struct the synth reads;
`cli`'s `audio_out::sound_state` maps a `SessionSnapshot` into it (including
the Weather preset).

## Settings

Settings gains two rows after Resolution and before Back:

- **Sound**: On or Off (default On). Enter, Left or Right toggles it.
- **Volume**: 0–100% (default 50%, step 10%). Left lowers it, Right or Enter
  raises it.

Both are stored in the Player profile (`settings.sound_on`,
`settings.volume`). Older profiles without those fields load with the
defaults; a Volume above 100 is rejected as an invalid profile. Sound off or
Volume 0 makes `AudioSession::start` skip opening a device, and the synth
fades to exact zeros. Changes to Settings apply to the next session started
from the menu.

## Output thread and lifecycle

`crates/cli/src/audio_out.rs` starts one dedicated thread per session when
sound is on, volume is above 0 and audio is available. The thread opens the
default output device through `cpal` 0.18.2 (CoreAudio on macOS), requests a
512-frame buffer clamped to the device's supported range, starts the stream and
waits until the session ends. The stream callback calls `try_lock` on a shared
slot holding the latest `SessionSnapshot`; if the simulation loop happens to
hold the lock for the microsecond it takes to copy the snapshot, the callback
reuses its previous `SoundState` instead of waiting. The simulation and
terminal loops only write the shared slot and never touch the device.

Pausing (including the quit confirmation overlay) publishes a snapshot with
`paused: true`, so the synth fades the car and ambient voices to exact silence
in about 0.2 s; resuming fades them back in from zero. Quitting the session
(or Ctrl-C) drops `AudioSession`, which signals the thread, joins it and
releases the stream before the game returns to the menu or exits.

## Silent fallback and test flags

Audio is unavailable and the game runs silently without an error exit when:

- there is no default output device (`cpal::default_host().default_output_device()` is `None`),
- the default output config, stream or `play()` fails (the failure is logged
  through `130R_DEBUG_LOG` when set), or
- `130R_NO_AUDIO` is set and not `0` (the flag PTY and CI tests set).

Settings shows `Sound: On (audio unavailable)` (or `Off (audio unavailable)`)
in those cases, including after a failed stream. The settings still persist so
the player can set them before attaching a device.

Two environment flags exist for tests and diagnostics:

- `130R_NO_AUDIO=1`: disables audio completely; no cpal host or device call is
  made. Every PTY test spawns `130r` with this flag.
- `130R_AUDIO_TEST_SINK=1`: runs the real audio thread, shared snapshot slot
  and synth rendering, paced like a 512-frame 48 kHz stream, but renders into
  a scratch buffer instead of opening a device. The PTY test
  `audio_thread_does_not_block_the_session_or_quit` uses it to show the session
  still drives, pauses and quits cleanly with the audio thread running.

## Tests

Headless tests in `crates/audio/tests/synth.rs` use only the public audio API
and open no device:

- RPM-to-pitch mapping (`engine_firing_hz`, the rendered fundamental at 48 kHz
  and 44.1 kHz, and load brightness of harmonics).
- Shift cut, over-run crackle and the rev limiter stutter.
- MGU-K whine on Boost and Overtake Mode, tyre scrub on wheelspin and lock-up,
  wind/road rising with speed, kerb rumble and rain hiss in Light rain and
  Heavy rain.
- Gain bounds with every voice at full level across 8–96 kHz: all samples
  finite and strictly inside `(-1, 1)`.
- Volume scaling (50% and 25% match 0.5 and 0.25 of the 100% output) and
  Volume 0 silence.
- Silence when muted, paused or without a snapshot; the pause fade adds no
  step larger than the note itself and reaches exact zeros; resuming restores
  the sound.
- Buffer boundaries: splitting the output into arbitrary chunk sizes gives
  bit-identical samples, and boundary steps in a dynamic scene are no larger
  than interior steps.
- Disabled audio (Sound off), out-of-range Volume and bad snapshot numbers
  render safely without a device.

PTY tests in `crates/cli/tests/terminal.rs` cover Settings Sound and Volume
persistence across relaunch, the `(audio unavailable)` note and a silently
running session with `130R_NO_AUDIO=1`, and a responsive session with the test
sink audio thread. `crates/cli/tests/cli.rs` checks `130r audio-demo` writes a
48 kHz PCM WAV.

## Manual listening check

Render (or use the committed file) and play it on the Mac:

```
cargo run -p cli -- audio-demo --out docs/sound/engine-check.wav
afplay docs/sound/engine-check.wav
```

The committed file is `docs/sound/engine-check.wav` (8.63 s, mono, 48 kHz,
16-bit PCM, generated by the command above). It is a scripted drive at full
Volume:

| Time, s | What the demo does | What to listen for |
| --- | --- | --- |
| 0.00–0.70 | Idle at 4000 rpm | Steady low engine note |
| 0.70–1.60 | Full throttle pull 5000 → 13000 rpm, 80 → 240 km/h | Note rises in pitch and gets brighter; wind and road noise grow |
| 1.60–1.68 | 80 ms shift cut | Brief engine silence |
| 1.68–2.38 | Second pull 9500 → 14700 rpm, 240 → 300 km/h | Pitch climbs toward the limiter |
| 2.38–2.83 | Rev limiter at 15000 rpm | Fast misfire stutter |
| 2.83–3.43 | Boost | High electric whine over the engine |
| 3.43–3.98 | Overtake Mode | Same whine, quieter |
| 3.98–4.63 | Lift-off, 12000 → 9000 rpm | Over-run crackle bursts as the note drops |
| 4.63–5.08 | Wheelspin at 10000 rpm | Harsh tyre scrub |
| 5.08–5.53 | Front and rear lock-up | Lower chatter and squeal |
| 5.53–6.08 | Kerb contact at 170 km/h, Dry | Hammering low rumble |
| 6.08–6.83 | Light rain | Light high hiss |
| 6.83–7.68 | Heavy rain | Clearly louder hiss |
| 7.68–8.13 | Pause | Fade to silence, no click |
| 8.13–8.63 | Resume | Fade back in |

**Status: pending the player's listening check.** The implementing agent
cannot judge the sound by ear. The automated tests and the WAV properties
(pitch, voices present, bounds, fades) are verified; how the mix sounds and
whether the real CoreAudio stream plays cleanly on this Mac are not yet
verified.

## Not built

- Menu ticks and five-light start beeps are optional in the spec. The session
  has no start-light sequence yet and menu sounds were not requested, so no
  hook was added.
- Recorded samples, voice, radio, music, surround and positional AI-car audio
  are out of scope for v1.
