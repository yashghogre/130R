# THROWAWAY SPIKE — Spike 1: 3D view frame pipeline benchmark

**Ticket 02, Throwaway.** This directory is a standalone crate (its own `[workspace]`) under `spikes/`, so it is
not built by the main 130R workspace, CI or release binaries. Delete the whole directory once the production
3D view presenter exists. It measures the frame path only; it is not game code and has no gameplay rules.

Report: [`docs/spikes/spike-01-frame-pipeline.md`](../../docs/spikes/spike-01-frame-pipeline.md)

## What it measures

One real frame through the 3D view path:

1. **wgpu/Metal offscreen render** (`Rgba8UnormSrgb`, depth buffer, synthetic fragment-bound scene:
   full-screen sky/ground shader, 512-segment road ring, 20 box cars, 220 cube instances, fog, and a
   visible frame-id overlay). The scene stands in for the planned procedural 130R art; it is not that art.
2. **Readback** through one staging buffer: `map_async` + `device.poll(Wait)` (sequential, conservative;
   production should double-buffer and overlap render/readback with encode).
3. **Encode / handoff medium**: raw RGBA temp file (`t=t`), POSIX shared memory (`t=s`), inline zlib
   (`o=z,t=d`, base64 chunks ≤ 4096), or dirty-tile animation patches (`a=f,i=1,r=1`).
4. **Kitty graphics presenter** writing escape bytes to the PTY, with a fixed image id (`i=1`) and
   `C=1` placement at the top-left cell.
5. **Terminal side** (measured by the harness): CPU % and physical footprint of kitty 0.51.1 and
   Ghostty 1.4.0, protocol `OK` replies, an `a=q` FIFO-barrier query at the end of each phase, and —
   from real screen capture — observed displayed frame ids, cadence and artifacts.

Stage timings (ms, per frame):

| Stage | From → to |
| --- | --- |
| `render_submit` | start of frame → `queue.submit` returns (scene update, overlay bitmap, command encoding, submit) |
| `gpu_readback` | `queue.submit` returns → staging buffer mapped (GPU render + copy + map wait) |
| `copy_out` | mapped staging rows packed into a tight RGBA `Vec` |
| `encode` | transport work: temp-file write; shm open/ftruncate/mmap/copy; zlib + base64 + chunk framing; dirty-tile diff + zlib patches |
| `handoff` | `write_all` of escape bytes to the PTY (includes PTY backpressure) |
| `total_work` | start of frame → handoff done (`render_submit + gpu_readback + copy_out + encode + handoff` + timer overhead) |

Phases per run: warmup (20 frames paced, not reported), **paced** (120 frames on a 60 Hz deadline),
**uncapped** (90 frames back-to-back). Each reported phase ends with `a=q`; its reply proves the terminal
processed every earlier command (FIFO), and `acks_ok == commands_sent` checks reply counts. Replies were
left enabled for the benchmark; production should silence them with `q=1`/`q=2`.

## Visible frame marker

The bottom layer of every frame is a 512×48 px strip at the top-left and a half-size mirror at the
bottom-right. It shows the frame id as six decimal digits (human readable) and 16 binary blocks (LSB
left, 10×20 px white/dark; machine readable). The overlay is the only frame-id source the capture
analysis reads. On the 2880×1864 Retina panel the captured screen is 3840×2486 px and one image pixel is
one screen pixel, so captured image crops are native 640×360 … 1920×1080 frames.

## Files

- `Cargo.toml`, `src/` — benchmark binary (`spike-frame-bench`), also usable by hand inside Ghostty/kitty.
- `harness/run_spike.py` — launches the binary in kitty and Ghostty at 640×360, 960×540, 1280×720 and
  1920×1080 for all four transports:
  - **perf runs**: brings the target terminal to the front, samples the terminal process with
    `ps -o time=,rss=` plus `proc_pid_rusage` physical footprint, waits for the report (no screen capture).
  - **observe runs**: starts `screencapture -x -v -V6 -R0,38,1240,789` and one still through Terminal.app
    (which already holds macOS Screen Recording permission), releases the benchmark gate, then decodes
    the marker from the recording and still.
- Raw measurements live outside the repo; the consolidated CSVs under `docs/spikes/data/` and the report
  are generated from the harness output for the recorded run.

## Build and run

Requires macOS with Metal, Ghostty 1.4.0+ and kitty 0.51.x installed in `/Applications`. The harness
uses `/usr/bin/screencapture`, `ffmpeg`/`ffprobe`, `osascript` and `swiftc` (for a tiny window-list tool).

```sh
cd spikes/frame-pipeline-bench
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release

# one manual run inside Ghostty or kitty:
./target/release/spike-frame-bench --width 960 --height 540 --transport inline-zlib \
  --out /tmp/frame.json --frames-log /tmp/frames.jsonl --hold-ms 1000

# animation-patch partial-rectangle path on the static scene (overlay-only changes):
python3 harness/validate_static_patch.py \
  --bench-bin target/release/spike-frame-bench \
  --work-dir /tmp/spike1-static --out docs/spikes/data/spike-01-static-patch.json

# full benchmark matrix:
python3 harness/run_spike.py \
  --bench-bin target/release/spike-frame-bench \
  --work-dir /tmp/spike1-work --out-dir /tmp/spike1-out

# flatten the run JSON to the committed CSVs:
python3 harness/summarize.py \
  --out-dir /tmp/spike1-out --csv-dir ../../docs/spikes/data
```

Options: `--stage perf|observe|both`, `--terminals`, `--transports`, `--resolutions`,
`--skip-existing`. The harness writes `perf_results.json` and `obs_results.json` after every run.

## Terminal setup used by the harness

Both terminals render at logical position (0, 38) (below the menu bar) with default rendering/timing
settings and no decorations:

- kitty: `--config NONE -o font_size=8 -o remember_window_size=no -o initial_window_width=240c
  -o initial_window_height=70c -o hide_window_decorations=yes -o window_padding_width=0 --position 0x38`.
- Ghostty: `--font-size=8 --window-width=240 --window-height=70 --window-position-x=0 --window-position-y=0
  --window-decoration=none --window-save-state=never --confirm-close-surface=false` (the user's theme
  stays loaded; CLI layout keys override it).

Calibrated capture geometry on the development Mac: capture region logical `(0, 38, 1240, 789)` becomes
2480×1578 recorded pixels; within it the image origin is `(1, 1)` for kitty and `(20, 20)` for Ghostty.
The harness fails loudly if the window bounds are not the measured ones. `screencapture` recording is
variable frame rate and drops frames; per-run recorder cadence is reported next to the observed
displayed cadence so the numbers are read honestly.

## Known limits of the spike

- Synthetic scene, sequential readback, no HUD text rows, no input, no camera animation beyond the
  synthetic orbit. Not the production renderer.
- One benchmark process at a time on the whole machine; no other 3D or video workload is running, but
  macOS background activity still causes occasional readback jitter (reported in the run-to-run notes).
- Screen observation is limited by the recorder: about 57–58 recorded frames/s in the paced window even
  when the app submits 60 and the terminal acknowledges 60, so missing ids are recorder misses unless
  the recording shows a longer stale gap. Uncapped phases run faster than the recorder can sample.
- The frame-id marker is deliberately new; later gameplay changes must not depend on it.
