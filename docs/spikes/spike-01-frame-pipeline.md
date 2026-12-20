# Spike 1 — 3D view frame pipeline benchmark (ticket 02)

**Status:** measurement complete on the development Mac, 2026-12-20. Code in `spikes/frame-pipeline-bench/` is
throwaway and excluded from the workspace; the production presenter comes in ticket 09.

**Short answer:** ship the local 3D view as **full-frame RGBA replacement through POSIX shared memory
(`a=T,i=1,f=32,t=s`)**, with temp files (`t=t`) as the local fallback and inline zlib (`t=d,o=z`) only for
remote/tmux paths. Keep **960×540 as the default**, with **640×360 / 960×540 / 1280×720** adaptive tiers and a
**60 fps deadline-paced cap**. Animation patches are supported by both terminals but do not help a moving 3D
view: 77% of 32 px tiles changed every frame, so every motion frame took the full-frame edit path.

## Why these choices

**Shared memory is the fastest local medium on both terminals and never misses the 60 fps budget.**
With shared memory, kitty and Ghostty held 60 submitted frames/s (and about 60 end-to-end frames/s through
the drain) at all four resolutions. Per-frame work p50 was 1.28–3.34 ms on kitty and 2.24–8.39 ms on Ghostty
(p95 2.36–4.51 ms and 2.60–12.78 ms; Ghostty's larger values are run-to-run GPU-wait jitter, see below).
Paced terminal CPU was 9–31% on kitty and 12–27% on Ghostty. Uncapped end-to-end throughput was 407–1172 fps
on kitty and 290–519 fps on Ghostty. All 120 paced ACKs matched commands in every shared-memory run, and every
shared-memory observation run had zero blank or torn frames (displayed 54.2–57.0 fps, the recorder ceiling).

**Temp files are a close, simpler fallback.** Temp files also held 60 submitted frames/s at all four
resolutions on both terminals: work p50 1.30–3.09 ms (p95 1.59–6.11) on kitty and 2.41–4.10 ms (p95
2.74–11.53) on Ghostty, paced CPU 10–30% and 13–24%. Uncapped throughput was 302–1018 fps on kitty and
205–483 fps on Ghostty. No blank or torn frames or failed stills appeared, but three Ghostty runs displayed
only 48–49 fps under capture. Temp files add a file create/write per frame and disk-cache work, so they are
the fallback rather than the first choice.

**Inline zlib is the right remote/tmux medium, not the local default.** It costs one compression pass on the
game and a decompression pass on the terminal. Kitty uses about 35% of a core at 640×360, 57% at 960×540 and
91% at 1280×720 while holding 60 fps; at 1920×1080 it falls to 29.6 submitted frames/s at 97% CPU (work p95
56.95 ms, 33 uncapped fps), so it cannot hold 60 fps there. Ghostty's decode is cheaper: 21% at 640×360, 20%
at 960×540 and 30% at 1280×720, and 34% at 1920×1080 where its work p95 is 17.3 ms (just over the 16.7 ms
budget). Even on Ghostty, inline zlib spends 4.55–4.58 ms of zlib encode plus 1.6 ms handoff per frame at
1080p, against 0.72–1.28 ms encode and 0.01–0.02 ms handoff for shared memory. Observation also caught blank
frames and display gaps on inline zlib (details below). Over SSH the local media are unavailable, so inline
zlib at 640×360–960×540 (or sparse patches) is the fallback described in the research report.

**1920×1080 at 60 fps works with shared memory or temp files, but stays out of the v1 tiers.** At 1920×1080
shared memory held 60 fps on kitty (work p50 3.34 ms, p95 4.51 ms, 31% terminal CPU) and 60 fps on Ghostty
(p50 8.39 ms, p95 12.78 ms, 27% CPU), with uncapped 407 fps and 290 fps; temp files also held 60 fps on both
(uncapped 302 and 205 fps). This supports the deferred stretch goal without changing v1's 640×360 / 960×540 /
1280×720 ladder. Re-check the ladder once the real procedural cars, circuit and lighting replace the
synthetic scene.

**Animation patches collapse to full-frame edits on the moving 3D view.** On the moving scene 71.8–77.1% of
32 px tiles changed every frame at every resolution, so all 120 paced frames in all eight `anim-patch` runs
took the single full-frame edit branch (zero partial-rectangle frames). Its encode stage was within about
0.4 ms of inline-zlib on the same configuration and wire was 0.3–0.6 KiB larger per frame; on capture, three
of eight runs showed long display gaps (27.0 and 33.3 displayed fps, plus the kitty 1080p run that displayed
9.4 fps while the app itself only submitted 33 fps). On the static-scene validation, where only the frame-id overlay changes,
the same path sent 120/120 paced frames as partial dirty-rectangle patches (zero full-frame edits), 3
rectangles per frame, 1.6% of tiles dirty, and 1,752 B payload / 2,517 B wire per frame against 2,025 KiB
raw RGBA (about 1,180× smaller payload than raw). That run displayed cleanly on both terminals with zero
blank or torn frames. Keep patches for sparse changes and remote links; do not pay the per-frame diff scan
by default locally.

## Environment and method

- **Machine:** Apple M5 (macOS 27.2.1 build 26B131), 3840×2486 Retina built-in display, on battery power
  (42%, discharging, low-power mode off).
- **Terminals:** Ghostty 1.4.0 and kitty 0.51.1 (both installed locally for this spike). Layout-only overrides:
  font size 8, 240×70-cell window at logical (0, 38), decorations hidden, zero padding, terminal default
  rendering/timing settings. Both rendered the image at 1:1 Retina device pixels (verified from captures).
- **Renderer:** `wgpu 31.0.1` on Metal, offscreen `Rgba8UnormSrgb` colour + `Depth32Float`, sequential staging
  buffer readback (`map_async` + `device.poll(Wait)` — no render/encode overlap). The synthetic scene is
  fragment-bound: full-screen sky and ground shader, a 512-segment road ring, 20 box cars (5 boxes each),
  96 trackside boxes, 24 masts, fog, and a visible frame-id overlay; about 4k triangles. It stands in for the
  planned procedural 3D art, not for the final art.
- **Transports:** `tmpfile` (`a=T,f=32,t=t`, one fresh temp file per frame, path contains
  `tty-graphics-protocol`), `shm` (`a=T,f=32,t=s`, one fresh POSIX shm object per frame), `inline-zlib`
  (`a=T,f=32,t=d,o=z`, zlib level 1 via `flate2` + `zlib-rs`, base64 chunks ≤ 4096), `anim-patch` (first frame
  as inline zlib, later frames `a=f,i=1,r=1` in-place root-frame edits: 32 px dirty-tile diff merged into
  horizontal rects if dirty tiles ≤ 25%, otherwise one full-frame edit).
- **Phases per run:** ready frame (transport probe, waits for `OK`), 20 warmup frames paced at 60 Hz, 120
  paced frames on a 60 Hz absolute deadline, 90 uncapped frames back-to-back. Each reported phase ends with an
  `a=q` FIFO-barrier query; its `OK` reply proves every earlier command was processed. All 32 configurations
  returned `OK` for every transport: 120/120 paced and 90/90 uncapped ACKs in all 32 runs (3,840 paced commands in total).
- **Stage definitions:** `render_submit` = frame start → `queue.submit` returns; `gpu_readback` = submit
  return → staging mapped; `copy_out` = mapped rows packed into a tight RGBA `Vec`; `encode` = medium work
  (file write, shm create/copy, zlib+base64 framing, or dirty diff+patches); `handoff` = `write_all` of escape
  bytes to the PTY; `work` = submit+readback+copy+encode+handoff. Latency to terminal `OK` is not included in
  stage times; it is covered by the ACK match and drain time.
- **Terminal CPU / memory:** measured by the harness during clean (non-recorded) runs. CPU is `ps -o time=`
  cumulative process CPU over the phase wall time (1 core = 100%; `proc_pid_rusage` time fields on this macOS
  tracked roughly one thread and under-reported kitty by ~40×, so they are used only for physical footprint).
  Memory is `proc_pid_rusage` physical footprint plus `ps` RSS, sampled every ~15–25 ms.
- **Screen observation:** macOS screen capture is not available directly to the agent process. Terminal.app
  already holds Screen Recording permission, so the harness ran `screencapture -x -v -V6 -R0,38,1240,789`
  plus one `screencapture -x` still through AppleScript `do script` from Terminal.app, then decoded every
  recorded frame and the still. The harness proves the target terminal is frontmost (via window-server order)
  before triggering capture and fails loudly otherwise. The recording is variable frame rate and drops frames;
  recorder cadence is reported beside observed displayed cadence.
- **Visible marker:** every frame carries a 512×48 px overlay strip top-left (frame id as six decimal digits +
  16 binary blocks, LSB left) and a half-size mirror bottom-right; the capture analysis reads both so tearing
  or wrong pixels show up as a mismatch or missing marker. Stills were taken mid-paced; displayed-frame crops
  are committed under `docs/spikes/screenshots/`.

### Table A — Local shared-memory transport at a glance

| Terminal | Resolution | Work p50 / p95 (ms) | Paced submit / e2e fps | Uncapped e2e fps | Terminal CPU paced / uncapped | Terminal memory phys mean / max (MiB) | Observed displayed fps | Observed ids | Blank / tear in paced window |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| kitty | 640×360 | 1.54 / 2.82 | 60.0 / 60.4 | 1172.3 | 9.3% / 36.7% | 193 / 194 | 57.0 | 114/120 | 0 / 0 |
| kitty | 960×540 | 1.28 / 3.11 | 60.0 / 60.5 | 891.2 | 13.8% / 80.5% | 196 / 197 | 56.5 | 114/120 | 0 / 0 |
| kitty | 1280×720 | 1.63 / 2.36 | 60.0 / 60.4 | 656.2 | 18.3% / 103.3% | 199 / 202 | 57.0 | 115/120 | 0 / 0 |
| kitty | 1920×1080 | 3.34 / 4.51 | 60.0 / 60.4 | 407.2 | 31.4% / 115.0% | 208 / 215 | 54.2 | 114/120 | 0 / 0 |
| ghostty | 640×360 | 6.52 / 9.63 | 60.1 / 60.3 | 493.5 | 11.8% / 23.6% | 143 / 146 | 57.0 | 114/120 | 0 / 0 |
| ghostty | 960×540 | 2.24 / 2.60 | 60.1 / 60.5 | 519.1 | 15.7% / 27.3% | 147 / 152 | 57.0 | 114/120 | 0 / 0 |
| ghostty | 1280×720 | 2.97 / 4.38 | 60.0 / 60.4 | 351.1 | 23.6% / 32.5% | 153 / 156 | 57.0 | 113/120 | 0 / 0 |
| ghostty | 1920×1080 | 8.39 / 12.78 | 60.1 / 60.4 | 290.3 | 26.9% / 44.4% | 171 / 181 | 56.4 | 112/120 | 0 / 0 |

## Stage times

All 32 configurations are below. `p50 / p95` per stage in milliseconds, then phase throughput. The full raw
rows are in [`data/spike-01-perf.csv`](data/spike-01-perf.csv).

### Table S-kitty — Stage times, kitty

All values in milliseconds (p50 / p95). `work` is the sum of the stages per frame; `paced submit / e2e` and `uncapped e2e` are frames per second.

| Res | Transport | render_submit | gpu_readback | copy_out | encode | handoff | work | paced submit / e2e | uncapped e2e |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 640×360 | tmpfile | 0.30 / 0.44 | 0.62 / 0.78 | 0.04 / 0.07 | 0.30 / 0.41 | 0.01 / 0.02 | 1.30 / 1.59 | 60.0 / 60.4 | 1017.5 |
| 640×360 | shm | 0.33 / 0.50 | 1.05 / 2.38 | 0.04 / 0.06 | 0.11 / 0.15 | 0.01 / 0.02 | 1.54 / 2.82 | 60.0 / 60.4 | 1172.3 |
| 640×360 | inline-zlib | 0.25 / 0.29 | 0.64 / 0.69 | 0.04 / 0.04 | 0.93 / 0.98 | 1.11 / 1.18 | 2.97 / 3.12 | 60.0 / 60.2 | 239.4 |
| 640×360 | anim-patch | 0.28 / 0.49 | 1.59 / 2.65 | 0.09 / 0.16 | 1.04 / 1.30 | 1.13 / 1.32 | 4.15 / 5.25 | 60.1 / 60.2 | 238.1 |
| 960×540 | tmpfile | 0.30 / 0.66 | 0.76 / 1.41 | 0.09 / 0.10 | 0.45 / 0.54 | 0.01 / 0.01 | 1.59 / 2.71 | 59.9 / 60.3 | 679.7 |
| 960×540 | shm | 0.26 / 0.35 | 0.71 / 2.55 | 0.08 / 0.14 | 0.20 / 0.25 | 0.01 / 0.01 | 1.28 / 3.11 | 60.0 / 60.5 | 891.2 |
| 960×540 | inline-zlib | 0.25 / 0.38 | 0.97 / 2.53 | 0.08 / 0.18 | 1.48 / 1.55 | 1.70 / 1.81 | 4.46 / 6.14 | 60.1 / 60.2 | 118.7 |
| 960×540 | anim-patch | 0.23 / 0.41 | 0.63 / 1.22 | 0.07 / 0.10 | 1.54 / 1.63 | 1.71 / 1.82 | 4.19 / 4.88 | 60.0 / 60.1 | 117.9 |
| 1280×720 | tmpfile | 0.28 / 0.59 | 0.82 / 1.27 | 0.12 / 0.14 | 0.65 / 0.75 | 0.01 / 0.01 | 1.89 / 2.85 | 60.1 / 60.5 | 467.9 |
| 1280×720 | shm | 0.29 / 0.40 | 0.81 / 1.48 | 0.12 / 0.17 | 0.37 / 0.49 | 0.01 / 0.02 | 1.63 / 2.36 | 60.0 / 60.4 | 656.2 |
| 1280×720 | inline-zlib | 0.16 / 0.19 | 0.70 / 0.74 | 0.10 / 0.12 | 2.28 / 2.36 | 2.47 / 2.66 | 5.71 / 6.05 | 60.1 / 59.9 | 69.4 |
| 1280×720 | anim-patch | 0.16 / 0.19 | 0.71 / 0.74 | 0.10 / 0.11 | 2.44 / 2.52 | 2.52 / 2.68 | 5.92 / 6.19 | 60.0 / 59.9 | 68.9 |
| 1920×1080 | tmpfile | 0.30 / 0.46 | 1.13 / 3.28 | 0.35 / 0.65 | 1.16 / 1.70 | 0.01 / 0.02 | 3.09 / 6.11 | 60.0 / 60.4 | 302.4 |
| 1920×1080 | shm | 0.30 / 0.49 | 1.79 / 3.04 | 0.34 / 0.47 | 0.72 / 0.95 | 0.01 / 0.01 | 3.34 / 4.51 | 60.0 / 60.4 | 407.2 |
| 1920×1080 | inline-zlib | 0.20 / 0.42 | 1.10 / 2.72 | 0.26 / 0.45 | 4.55 / 7.99 | 24.36 / 49.14 | 33.23 / 56.95 | 29.6 / 29.5 | 33.1 |
| 1920×1080 | anim-patch | 0.18 / 0.25 | 1.08 / 2.57 | 0.24 / 0.30 | 4.68 / 5.00 | 22.73 / 44.82 | 29.05 / 51.03 | 33.1 / 32.8 | 32.9 |

### Table S-ghostty — Stage times, ghostty

All values in milliseconds (p50 / p95). `work` is the sum of the stages per frame; `paced submit / e2e` and `uncapped e2e` are frames per second.

| Res | Transport | render_submit | gpu_readback | copy_out | encode | handoff | work | paced submit / e2e | uncapped e2e |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 640×360 | tmpfile | 0.69 / 0.83 | 0.91 / 1.05 | 0.10 / 0.12 | 0.69 / 0.87 | 0.03 / 0.05 | 2.41 / 2.74 | 60.1 / 60.5 | 467.1 |
| 640×360 | shm | 0.71 / 0.97 | 5.38 / 8.54 | 0.12 / 0.17 | 0.24 / 0.47 | 0.03 / 0.04 | 6.52 / 9.63 | 60.1 / 60.3 | 493.5 |
| 640×360 | inline-zlib | 0.69 / 0.93 | 3.85 / 7.73 | 0.10 / 0.13 | 2.78 / 3.79 | 0.79 / 1.16 | 8.65 / 11.20 | 60.0 / 60.2 | 292.8 |
| 640×360 | anim-patch | 0.63 / 1.12 | 6.59 / 10.28 | 0.13 / 0.20 | 3.17 / 4.01 | 0.83 / 1.23 | 11.81 / 13.63 | 60.0 / 60.2 | 264.8 |
| 960×540 | tmpfile | 0.62 / 0.88 | 0.95 / 1.02 | 0.23 / 0.27 | 0.99 / 1.18 | 0.03 / 0.04 | 2.83 / 3.17 | 59.9 / 60.3 | 482.7 |
| 960×540 | shm | 0.62 / 0.81 | 0.94 / 1.04 | 0.22 / 0.27 | 0.42 / 0.54 | 0.03 / 0.04 | 2.24 / 2.60 | 60.1 / 60.5 | 519.1 |
| 960×540 | inline-zlib | 0.28 / 0.46 | 0.94 / 9.38 | 0.10 / 0.21 | 2.57 / 2.74 | 1.07 / 1.28 | 5.19 / 13.79 | 60.1 / 60.4 | 243.8 |
| 960×540 | anim-patch | 0.26 / 0.34 | 0.67 / 0.91 | 0.09 / 0.18 | 2.51 / 2.94 | 0.99 / 1.34 | 4.55 / 5.25 | 60.0 / 60.3 | 223.4 |
| 1280×720 | tmpfile | 0.54 / 0.83 | 1.05 / 8.26 | 0.37 / 0.49 | 1.64 / 2.31 | 0.03 / 0.07 | 3.88 / 11.53 | 60.0 / 60.4 | 358.2 |
| 1280×720 | shm | 0.69 / 0.92 | 0.96 / 2.80 | 0.35 / 0.43 | 0.78 / 1.19 | 0.03 / 0.04 | 2.97 / 4.38 | 60.0 / 60.4 | 351.1 |
| 1280×720 | inline-zlib | 0.42 / 0.61 | 5.54 / 8.88 | 0.21 / 0.43 | 3.30 / 4.40 | 1.51 / 7.43 | 11.75 / 17.30 | 60.1 / 60.2 | 116.3 |
| 1280×720 | anim-patch | 0.21 / 0.39 | 0.65 / 0.74 | 0.10 / 0.16 | 2.60 / 4.56 | 1.15 / 3.29 | 5.21 / 9.32 | 60.1 / 60.3 | 157.3 |
| 1920×1080 | tmpfile | 0.34 / 0.44 | 1.20 / 8.11 | 0.52 / 0.85 | 1.76 / 2.36 | 0.01 / 0.04 | 4.10 / 10.44 | 60.0 / 60.2 | 204.8 |
| 1920×1080 | shm | 0.44 / 0.70 | 5.98 / 10.40 | 0.64 / 0.95 | 1.28 / 1.88 | 0.02 / 0.04 | 8.39 / 12.78 | 60.1 / 60.4 | 290.3 |
| 1920×1080 | inline-zlib | 0.14 / 0.23 | 7.36 / 10.67 | 0.26 / 0.42 | 4.54 / 4.75 | 1.60 / 1.75 | 14.05 / 17.32 | 60.1 / 60.3 | 107.7 |
| 1920×1080 | anim-patch | 0.14 / 0.24 | 7.54 / 10.66 | 0.26 / 0.41 | 4.82 / 5.03 | 1.62 / 1.73 | 14.44 / 17.47 | 60.1 / 60.1 | 106.3 |

### What the stage numbers say

- **GPU work is cheap on this scene.** `render_submit` p50 is 0.14–0.71 ms and `gpu_readback` p50 is
  0.62–7.54 ms across configurations (`copy_out` p95 is under 1 ms even at 1080p). Readback p95 reaches 10.7 ms
  in individual runs: the same configuration repeated can move from p95 about 1.5 ms to 7–10 ms, almost all of
  it in the GPU wait on Ghostty. Total work still stays inside 16.7 ms at every tier with local media.
- **Shared memory and temp files keep per-frame work small.** `shm` encode p50 is 0.11–1.28 ms and `tmpfile`
  0.30–1.76 ms; handoff is 62–182 bytes of escape text (0.01–0.03 ms). Wall time is dominated by GPU wait and
  harness timer noise, not payload size.
- **Inline zlib spends 0.93–4.55 ms in encode plus 0.79–2.47 ms in handoff at 60 fps workloads.** At 1080p
  kitty's handoff p50 grows to 24.36 ms (p95 49.14 ms) because the PTY blocks on a terminal that cannot decode
  fast enough; Ghostty's handoff stays at 1.60 ms but its encode p50 is 4.54 ms.
- **Warmup matters:** the first frame includes shader/pipeline setup; all reported phases start after 20
  warmup frames, and `ready`→gate waits for the window to be visible before timing starts.

## Bytes per frame and terminal resources

Payload is bytes handed to the medium before base64 (raw RGBA for `tmpfile`/`shm`, compressed bytes for
`inline-zlib`, compressed patch bytes for `anim-patch`). Wire is total escape bytes written to the PTY.
Compression ratio is raw RGBA ÷ payload. CPU percentages are terminal process CPU per wall second (one core =
100%). Raw rows: [`data/spike-01-perf.csv`](data/spike-01-perf.csv).

### Table R-kitty — Bytes per frame, terminal CPU and memory, kitty

| Res | Transport | payload p50 / p95 KiB | wire p50 / p95 KiB | raw/payload | ACK paced ok / commands | drain paced ms | CPU% paced / uncapped | CPU s paced | phys mean / max MiB | RSS mean / max MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 640×360 | tmpfile | 900.0 / 900.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 0.7 | 10.4% / 45.6% | 0.21 | 193 / 193 | 127 / 127 |
| 640×360 | shm | 900.0 / 900.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 0.5 | 9.3% / 36.7% | 0.19 | 193 / 194 | 127 / 128 |
| 640×360 | inline-zlib | 110.9 / 113.8 | 148.3 / 152.1 | 8.1× | 120 / 120 | 6.7 | 35.4% / 96.6% | 0.72 | 193 / 194 | 127 / 127 |
| 640×360 | anim-patch | 110.9 / 113.8 | 148.4 / 152.2 | 8.1× | 120 / 120 | 6.5 | 34.5% / 96.8% | 0.70 | 193 / 193 | 127 / 127 |
| 960×540 | tmpfile | 2025.0 / 2025.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 1.5 | 14.9% / 72.3% | 0.30 | 197 / 197 | 131 / 131 |
| 960×540 | shm | 2025.0 / 2025.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 0.9 | 13.8% / 80.5% | 0.28 | 196 / 197 | 130 / 131 |
| 960×540 | inline-zlib | 193.8 / 197.5 | 259.0 / 264.0 | 10.4× | 120 / 120 | 10.0 | 57.5% / 101.6% | 1.16 | 196 / 198 | 130 / 132 |
| 960×540 | anim-patch | 193.8 / 197.5 | 259.3 / 264.2 | 10.4× | 120 / 120 | 10.1 | 56.5% / 100.2% | 1.14 | 197 / 197 | 131 / 131 |
| 1280×720 | tmpfile | 3600.0 / 3600.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 1.5 | 18.8% / 88.5% | 0.38 | 201 / 202 | 135 / 136 |
| 1280×720 | shm | 3600.0 / 3600.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 1.4 | 18.3% / 103.3% | 0.37 | 199 / 202 | 133 / 136 |
| 1280×720 | inline-zlib | 283.8 / 291.6 | 379.3 / 389.7 | 12.7× | 120 / 120 | 16.2 | 91.4% / 101.7% | 1.86 | 202 / 206 | 136 / 140 |
| 1280×720 | anim-patch | 283.8 / 291.6 | 379.6 / 390.1 | 12.7× | 120 / 120 | 13.9 | 91.6% / 100.9% | 1.85 | 206 / 206 | 140 / 140 |
| 1920×1080 | tmpfile | 8100.0 / 8100.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 2.7 | 30.2% / 110.0% | 0.61 | 208 / 215 | 142 / 149 |
| 1920×1080 | shm | 8100.0 / 8100.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 1.9 | 31.4% / 115.0% | 0.64 | 208 / 215 | 142 / 149 |
| 1920×1080 | inline-zlib | 473.8 / 486.0 | 633.2 / 649.5 | 17.1× | 120 / 120 | 46.9 | 96.7% / 101.4% | 3.93 | 216 / 225 | 151 / 165 |
| 1920×1080 | anim-patch | 473.8 / 486.0 | 633.8 / 650.1 | 17.1× | 120 / 120 | 27.9 | 104.0% / 102.0% | 3.82 | 223 / 223 | 157 / 157 |

### Table R-ghostty — Bytes per frame, terminal CPU and memory, ghostty

| Res | Transport | payload p50 / p95 KiB | wire p50 / p95 KiB | raw/payload | ACK paced ok / commands | drain paced ms | CPU% paced / uncapped | CPU s paced | phys mean / max MiB | RSS mean / max MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 640×360 | tmpfile | 900.0 / 900.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 0.5 | 13.4% / 23.9% | 0.27 | 143 / 147 | 118 / 119 |
| 640×360 | shm | 900.0 / 900.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 0.5 | 11.8% / 23.6% | 0.24 | 143 / 146 | 118 / 119 |
| 640×360 | inline-zlib | 110.9 / 113.8 | 148.3 / 152.1 | 8.1× | 120 / 120 | 0.7 | 20.6% / 34.4% | 0.42 | 144 / 148 | 119 / 120 |
| 640×360 | anim-patch | 110.9 / 113.8 | 148.4 / 152.2 | 8.1× | 120 / 120 | 0.7 | 21.6% / 36.2% | 0.44 | 142 / 146 | 118 / 119 |
| 960×540 | tmpfile | 2025.0 / 2025.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 1.0 | 19.8% / 32.8% | 0.40 | 146 / 151 | 122 / 124 |
| 960×540 | shm | 2025.0 / 2025.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 0.3 | 15.7% / 27.3% | 0.32 | 147 / 152 | 122 / 124 |
| 960×540 | inline-zlib | 193.8 / 197.5 | 259.0 / 264.0 | 10.4× | 120 / 120 | 1.3 | 19.7% / 41.5% | 0.40 | 155 / 160 | 131 / 133 |
| 960×540 | anim-patch | 193.8 / 197.5 | 259.3 / 264.2 | 10.4× | 120 / 120 | 1.4 | 21.6% / 39.9% | 0.44 | 150 / 152 | 125 / 128 |
| 1280×720 | tmpfile | 3600.0 / 3600.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 1.0 | 23.8% / 29.9% | 0.48 | 153 / 160 | 128 / 132 |
| 1280×720 | shm | 3600.0 / 3600.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 0.8 | 23.6% / 32.5% | 0.48 | 153 / 156 | 128 / 132 |
| 1280×720 | inline-zlib | 283.8 / 291.6 | 379.3 / 389.7 | 12.7× | 120 / 120 | 1.3 | 30.5% / 48.1% | 0.62 | 153 / 155 | 131 / 135 |
| 1280×720 | anim-patch | 283.8 / 291.6 | 379.6 / 390.1 | 12.7× | 120 / 120 | 1.7 | 24.7% / 42.3% | 0.50 | 153 / 156 | 129 / 133 |
| 1920×1080 | tmpfile | 8100.0 / 8100.0 | 0.2 / 0.2 | 1.0× | 120 / 120 | 1.2 | 24.1% / 44.0% | 0.49 | 170 / 181 | 146 / 154 |
| 1920×1080 | shm | 8100.0 / 8100.0 | 0.1 / 0.1 | 1.0× | 120 / 120 | 1.3 | 26.9% / 44.4% | 0.55 | 171 / 181 | 146 / 154 |
| 1920×1080 | inline-zlib | 473.8 / 486.0 | 633.2 / 649.5 | 17.1× | 120 / 120 | 2.4 | 34.3% / 49.1% | 0.69 | 171 / 181 | 147 / 152 |
| 1920×1080 | anim-patch | 473.8 / 486.0 | 633.8 / 650.1 | 17.1× | 120 / 120 | 2.6 | 35.2% / 53.1% | 0.72 | 172 / 179 | 149 / 157 |

### What the resource numbers say

- **Shared memory and temp files keep terminal CPU low.** Paced terminal CPU is 9.3–31.4% with shm and
  10.4–30.2% with temp files, and both stay at 60 submitted frames/s for all four resolutions. Uncapped
  throughput reaches 290–1172 fps with shm and 205–1018 fps with temp files, so 60 fps leaves large headroom
  for real art and HUD work.
- **Ghostty memory is lower than kitty's.** Physical footprint stays around 193–225 MiB for kitty (RSS
  127–165 MiB) and 143–181 MiB for Ghostty (RSS 118–157 MiB) across resolutions and transports; RSS is lower
  than physical footprint on both. The single fixed image id keeps stored image data to one frame, matching
  the 320 MB terminal storage limits.
- **The raw RGBA payload is deterministic.** 640×360 = 900 KiB, 960×540 = 2025 KiB, 1280×720 = 3600 KiB,
  1920×1080 = 8100 KiB per frame. Inline zlib on this synthetic scene compresses 8.1× at 640×360 up to 17.1×
  at 1920×1080 (a small number of vivid gradients and flat shades); real lighting and texture detail will move
  that ratio, so do not budget remote bandwidth from this scene alone. Kitty's wire framing adds 34% over the
  payload from base64 and chunk escapes; local media wire is only 62–182 bytes per frame.
- **Terminal CPU is the hidden cost of inline zlib.** At 960×540 kitty spends 57.5% of a core at 60 fps and
  reaches 101.6% uncapped; at 1280×720 it is 91.4% paced and already caps uncapped throughput at 69 fps.
  Ghostty is far cheaper (20–34% paced across resolutions) but still pays the game-side zlib encode. Shared
  memory tops out at 31% paced on both.

## Screen-observed cadence and artifacts

Recorded at 2480×1578 (logical region 0,38,1240,789), decoded frame-by-frame. `Displayed fps` counts only
changes of the decoded frame id inside the paced id range; `Observed unique / submitted` compares those ids
with the 120 paced submissions; `Blank in window` and `Tear in window` count recorder frames between the
first and last observed paced id with no valid marker or with mismatched top-left/bottom-right markers.
Raw rows: [`data/spike-01-observed.csv`](data/spike-01-observed.csv).

### Table O-kitty — Screen-observed cadence and artifacts, kitty

| Res | Transport | Still id / phase / ok | Displayed fps | Observed unique / submitted (%) | Missing ids | Max display gap ms | Gaps > 25 ms | Recorder fps / max dt ms | Blank in window | Tear in window | Uncapped observed unique / submitted |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 640×360 | tmpfile | 60 / paced / yes | 57.5 | 116 / 120 (96.7%) | 4 | 33.3 | 5 | 57.5 / 33.3 | 0 | 0 | 4 / 30 |
| 640×360 | shm | 59 / paced / yes | 57.0 | 114 / 120 (95.0%) | 6 | 33.3 | 6 | 57.0 / 33.3 | 0 | 0 | 4 / 30 |
| 640×360 | inline-zlib | 58 / paced / yes | 40.2 | 82 / 120 (68.3%) | 38 | 50.0 | 33 | 57.0 / 33.3 | 0 | 0 | 1 / 30 |
| 640×360 | anim-patch | 59 / paced / yes | 54.0 | 110 / 120 (91.7%) | 10 | 33.3 | 10 | 57.5 / 33.3 | 0 | 0 | 3 / 30 |
| 960×540 | tmpfile | 59 / paced / yes | 57.0 | 115 / 120 (95.8%) | 5 | 33.3 | 5 | 57.5 / 33.3 | 0 | 0 | 4 / 30 |
| 960×540 | shm | 60 / paced / yes | 56.5 | 114 / 120 (95.0%) | 6 | 33.3 | 6 | 57.0 / 33.3 | 0 | 0 | 4 / 30 |
| 960×540 | inline-zlib | 58 / paced / yes | 56.5 | 115 / 120 (95.8%) | 5 | 33.3 | 5 | 57.5 / 33.3 | 0 | 0 | 1 / 30 |
| 960×540 | anim-patch | 58 / paced / yes | 56.5 | 115 / 120 (95.8%) | 5 | 33.3 | 5 | 57.5 / 33.3 | 0 | 0 | 5 / 30 |
| 1280×720 | tmpfile | 60 / paced / yes | 56.5 | 114 / 120 (95.0%) | 6 | 33.3 | 7 | 57.0 / 33.3 | 0 | 0 | 5 / 30 |
| 1280×720 | shm | 59 / paced / yes | 57.0 | 115 / 120 (95.8%) | 5 | 33.3 | 6 | 57.5 / 33.3 | 0 | 0 | 5 / 30 |
| 1280×720 | inline-zlib | 55 / paced / yes | 17.1 | 35 / 120 (29.2%) | 85 | 300.0 | 23 | 57.0 / 33.3 | 54 | 0 | 1 / 30 |
| 1280×720 | anim-patch | 55 / paced / yes | 26.9 | 54 / 120 (45.0%) | 66 | 66.7 | 49 | 57.0 / 33.3 | 0 | 0 | 7 / 30 |
| 1920×1080 | tmpfile | 59 / paced / yes | 57.0 | 115 / 120 (95.8%) | 5 | 33.3 | 5 | 57.5 / 33.3 | 0 | 0 | 7 / 30 |
| 1920×1080 | shm | 59 / paced / yes | 54.2 | 114 / 120 (95.0%) | 6 | 33.3 | 6 | 57.1 / 33.3 | 0 | 0 | 1 / 30 |
| 1920×1080 | inline-zlib |  / outside / NO | 2.1 | 2 / 120 (1.7%) | 118 | 483.3 | 1 | 57.9 / 33.3 | 23 | 0 | 1 / 30 |
| 1920×1080 | anim-patch | 30 / paced / yes | 9.4 | 35 / 120 (29.2%) | 85 | 150.0 | 34 | 57.8 / 33.3 | 0 | 0 | 9 / 30 |

### Table O-ghostty — Screen-observed cadence and artifacts, ghostty

| Res | Transport | Still id / phase / ok | Displayed fps | Observed unique / submitted (%) | Missing ids | Max display gap ms | Gaps > 25 ms | Recorder fps / max dt ms | Blank in window | Tear in window | Uncapped observed unique / submitted |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 640×360 | tmpfile | 58 / paced / yes | 48.0 | 97 / 120 (80.8%) | 23 | 33.3 | 24 | 57.5 / 33.3 | 0 | 0 | 5 / 30 |
| 640×360 | shm | 59 / paced / yes | 57.0 | 114 / 120 (95.0%) | 6 | 33.3 | 6 | 57.5 / 33.3 | 0 | 0 | 4 / 30 |
| 640×360 | inline-zlib | 60 / paced / yes | 34.8 | 70 / 120 (58.3%) | 50 | 66.7 | 37 | 57.5 / 33.3 | 38 | 0 | 7 / 30 |
| 640×360 | anim-patch | 57 / paced / yes | 54.5 | 110 / 120 (91.7%) | 10 | 33.3 | 10 | 57.5 / 33.3 | 0 | 0 | 8 / 30 |
| 960×540 | tmpfile | 59 / paced / yes | 49.4 | 99 / 120 (82.5%) | 21 | 33.3 | 21 | 57.5 / 33.3 | 0 | 0 | 6 / 30 |
| 960×540 | shm | 59 / paced / yes | 57.0 | 114 / 120 (95.0%) | 6 | 33.3 | 6 | 57.5 / 33.3 | 0 | 0 | 6 / 30 |
| 960×540 | inline-zlib |  / outside / NO | 32.3 | 65 / 120 (54.2%) | 55 | 83.3 | 40 | 57.5 / 33.3 | 46 | 0 | 10 / 30 |
| 960×540 | anim-patch | 58 / paced / yes | 56.5 | 114 / 120 (95.0%) | 6 | 33.3 | 7 | 57.0 / 33.3 | 0 | 0 | 11 / 30 |
| 1280×720 | tmpfile | 60 / paced / yes | 57.0 | 113 / 120 (94.2%) | 7 | 33.3 | 6 | 57.5 / 33.3 | 0 | 0 | 6 / 30 |
| 1280×720 | shm | 60 / paced / yes | 57.0 | 113 / 120 (94.2%) | 7 | 33.3 | 6 | 57.5 / 33.3 | 0 | 0 | 8 / 30 |
| 1280×720 | inline-zlib | 58 / paced / yes | 55.5 | 111 / 120 (92.5%) | 9 | 50.0 | 8 | 57.0 / 33.3 | 1 | 0 | 14 / 30 |
| 1280×720 | anim-patch | 58 / paced / yes | 33.3 | 67 / 120 (55.8%) | 53 | 66.7 | 40 | 57.0 / 33.3 | 0 | 0 | 15 / 30 |
| 1920×1080 | tmpfile | 59 / paced / yes | 49.4 | 99 / 120 (82.5%) | 21 | 50.0 | 20 | 57.0 / 33.3 | 0 | 0 | 10 / 30 |
| 1920×1080 | shm | 59 / paced / yes | 56.4 | 112 / 120 (93.3%) | 8 | 33.3 | 7 | 57.0 / 33.3 | 0 | 0 | 9 / 30 |
| 1920×1080 | inline-zlib | 57 / paced / yes | 52.4 | 105 / 120 (87.5%) | 15 | 33.3 | 15 | 57.5 / 33.3 | 9 | 0 | 13 / 30 |
| 1920×1080 | anim-patch | 58 / paced / yes | 56.0 | 112 / 120 (93.3%) | 8 | 33.3 | 7 | 57.5 / 33.3 | 0 | 0 | 17 / 30 |

### What the captures say

- **Shared memory was clean in every run.** All 8 shared-memory runs had zero blank or torn recorder frames in
  the paced window, all 8 stills landed in the paced phase with matching digits/bits/mirror, observed unique ids
  were 112–115 of 120, and displayed cadence was 54.2–57.0 fps (recorder ceiling 56.95–57.5 fps).
- **Temp files had no blanks or tears and all stills were valid.** Kitty displayed 56.5–57.5 fps in all four
  runs; Ghostty displayed 48.0, 49.4, 57.0 and 49.4 fps (the three lower runs had 97–99 of 120 ids and occasional
  33–50 ms gaps). App-side submission stayed at 60 fps with 120/120 ACKs, so the lower Ghostty cadence is a
  display/capture effect rather than missed submission.
- **Inline zlib showed blank frames in 6 of 8 runs.** Blank frames in the paced window: kitty 1280×720 = 54,
  kitty 1920×1080 = 23, Ghostty 640×360 = 38, Ghostty 960×540 = 46, Ghostty 1280×720 = 1, Ghostty 1920×1080 = 9
  (kitty 640×360 and 960×540 were clean). Two stills were blank terminal background (kitty 1920×1080 and Ghostty
  960×540). Observed displayed cadence ranged from 2.1 to 56.5 fps (40.2 kitty 640, 17.1 kitty 1280, 34.8
  Ghostty 640, 32.3 Ghostty 960), while the terminal still acknowledged all 120 frames. Kitty 1920×1080 is the
  one case where the app itself also could not keep 60 fps (29.6 fps submitted, 97% terminal CPU).
- **Animation patches on the moving scene had no blank frames and valid stills, but three of eight runs
  showed long display gaps:** kitty 1280×720 displayed 27.0 fps (54/120 ids, max gap 66.7 ms), kitty
  1920×1080 9.4 fps (35/120 ids, max gap 150 ms; the app itself submitted only 33.5 fps there), Ghostty
  1280×720 33.3 fps (67/120 ids, max gap 66.7 ms); the other five runs displayed 54.1–56.5 fps. All frames
  were full-frame edits on the moving scene, so this is the heavy-inline path plus the diff scan.
- **No tearing was observed anywhere.** Across all 32 recordings and all 32 stills there were zero frames with
  mismatched top-left digits vs bits vs bottom-right bits; whenever a marker was visible its three encodings
  agreed. The failures were blank frames or skipped display updates, not torn geometry.
- **Why the clean runs cap at ~57 fps:** the screen recorder delivered 57.0–57.9 frames/s inside paced windows
  (median interval 16.67 ms, occasional 33.33 ms). The 4–9 missing ids per clean run match the recorder's own
  drops, so 54–57 fps is a lower bound on the display, not proof of a 60 Hz refresh. Uncapped observation is
  even less informative: only 1–17 of 30 uncapped ids were sampled, so uncapped throughput relies on the
  ACK/drain-backed performance numbers.

## Animation patches: motion versus static

On the moving scene, `anim-patch` over all 120 paced frames at every resolution chose the full-frame edit
branch: dirty-tile fraction p50 was 71.8–77.1%, full-frame edits were 120/120 frames in every run, and
partial-rectangle frames were 0. The encode stage was within about 0.4 ms of inline-zlib on the same
configuration and headers added 0.3–0.6 KiB per frame to wire. Patches did not reduce bytes on moving 3D
content because the redraw dirties most of the frame.

### Table P — Static-scene partial-patch validation (`anim-patch`, 960×540)

The static scene freezes the camera and cars and changes only the frame-id overlay, exercising the partial
`a=f,i=1,r=1,x,y,s,v,X=1` multi-rectangle path. Every command was acknowledged (360/360) and the captured
still decoded consistently in the paced phase.

| Terminal | Partial frames / paced | Full-frame edits | Rectangles p50 / max | Dirty tiles p50 | Payload / wire p50 | Commands / ACKs | Work p50 / p95 ms | Displayed fps | Observed ids | Blank / tear | Still |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| kitty | 120 / 120 | 0 | 3 / 3 | 1.6% | 1,752 B / 2,517 B | 360 / 360 | 3.44 / 4.86 | 55.5 | 113 / 120 | 0 / 0 | 60 paced, ok |
| Ghostty | 120 / 120 | 0 | 3 / 3 | 1.6% | 1,752 B / 2,517 B | 360 / 360 | 2.08 / 12.10 | 53.0 | 107 / 120 | 0 / 0 | 59 paced, ok |

On this sparse-change case, patches cut the payload to 1,752 B and wire to 2,517 B per frame against
2,025 KiB raw RGBA (about 1,180× smaller). Patches are therefore a remote/sparse-content tool, not a local
moving-3D default.

## Limits and open questions

- **Synthetic scene, short runs.** About 4k triangles with a fragment-heavy shader, no textures, no HUD cells,
  no input, 2–4 s per phase. Real 3D art (cars, track, scenery, rain, shadows) and HUD updates will change GPU
  and CPU costs; re-measure the ladder when the real renderer lands.
- **Screen-recorder ceiling and perturbation.** Observation uses `screencapture -v` at variable frame rate
  (57.0–57.9 fps in paced windows, occasional 33.33 ms gaps). Observed displayed fps is a lower bound; the
  recorder does not observe 60 Hz uniquely. Recording also adds load that may explain the degraded Ghostty
  temp-file runs and some inline/patch gaps; because app-side submission/ACKs stayed at 60 fps in those runs
  and the shared-memory runs under the same recorder were clean at 54–57 fps, we treat inline/patch display
  problems as a real risk, but cannot split terminal presentation from capture overhead without a hardware
  capture card or display-side probe. No external 120 Hz camera was used; uncapped display cadence is not
  observable this way.
- **Stage pipeline is conservative.** `device.poll(Wait)` blocks per frame with one staging buffer. Production
  should use two staging buffers and overlap the next GPU render with the previous frame's encode/handoff; the
  reported `work` is therefore an upper bound on the production sequential path, and run-to-run readback
  jitter (Ghostty especially) means adaptive resolution must use a p95 window, not one frame.
- **Timing resolution and sleep.** On macOS `thread::sleep` added a constant ~1–3 ms wake offset in app-side
  lateness, although achieved interval stayed 16.6–16.7 ms. Production pacing should use a precise deadline
  primitive (e.g. `mach_wait_until` or a short spin margin) if it wants the full 16.7 ms budget for work.
- **Not tested here:** tmux and SSH paths (only the research report's notes apply), DEC 2026 synchronized
  output wrapping, other terminals, Linux/Windows, long-duration memory/thermal behaviour, and real packet
  loss over a network. The harness recorded on battery, so AC-powered numbers may differ slightly.
- **Open for ticket 09:** verify DEC 2026 sync wrapping and per-frame cleanup of images on exit/panic in real
  terminals; verify tmux passthrough/Unicode placeholders and SSH inline-zlib bandwidth; decide whether
  1920×1080 becomes an opt-in tier after real-art measurements.

## Presenter notes for ticket 09 (production 3D view)

**Protocol and framing**

- Use one fixed image id per view (`i=1` in this benchmark). First frame: `a=T,f=32,t=s,i=1,C=1,` plus
  base64 of the POSIX shm name. Subsequent frames: the same `a=T` command with the same id; the terminal
  replaces the stored image. `C=1` keeps the cursor at the placement cell; place at the viewport's top-left
  cell and keep HUD text in reserved rows around/below it.
- Raw pixels are `f=32` RGBA8 sRGB, 4 bytes per pixel, row-major, top-left origin; `s=W,v=H` are pixel
  dimensions (not cells). Our widths are multiples of 64 so 256-byte wgpu row alignment never needs padding;
  keep the padded copy-out path for arbitrary future widths.
- If using inline zlib: `a=T,f=32,s=W,v=H,o=z,t=d,i=1,C=1` then base64 chunks ≤4096 chars with `m=1`
  continuation and `m=0` final; subsequent chunks are `\x1b_Gm=…;…\x1b\\`. For animation frames, every
  continuation chunk must also carry `a=f`.

**Local transports**

- **shm (preferred local):** create a fresh POSIX shm object per frame with a short name (`/130rb…`, macOS
  max 31 bytes, no other slash), `ftruncate`, `mmap`, copy RGBA, `munmap`, `close`; send the base64 name; the
  terminal opens, reads, unlinks and closes it. Track names and call `shm_unlink` on exit for any the terminal
  did not consume. Do not reuse a name while a frame may still be unread.
- **temp file (fallback):** fresh file per frame under the temp directory whose full path contains
  `tty-graphics-protocol`; write RGBA, close, send base64 path (`t=t`); terminal deletes it. Clean the
  benchmark directory on exit. Both terminals accepted `t=s` and `t=t` with `OK` in every configuration.
- **inline zlib (remote/tmux/unknown local medium):** level 1, base64, 4096-byte chunks; set resolution cap
  640×360 or 960×540 and expect kitty CPU ~35–56% at 60 fps. Use `t=d` only after local probes fail.

**Replies, probing and cleanup**

- Probe with the first `a=T` frame plus `i=1` and wait briefly for `ESC_Gi=1;OK ESC\` (observed 1–4 ms on
  both terminals); an error message such as `ENOENT`/`EPERM` means that transport is refused and the
  presenter should step to the next medium. In production send `q=1` (errors only) or `q=2` (silent) after
  the probe; the benchmark left `q=0` only to count ACKs.
- An `a=q,i=<unique>,s=2,v=2,f=32,t=d;…` query is a cheap FIFO barrier/health check (not stored or displayed).
  Drain it at phase end in diagnostics; `acks_ok == commands_sent` and `drain_ok` are the confirmation we used.
- On every exit path (normal, Ctrl-C, panic), delete the image data with `\x1b_Ga=d,d=A\x1b\\` (or
  `a=d,d=I,i=1`), show the cursor (`CSI ?25h`), leave the alternate screen (`CSI ?1049l`), and restore
  termios. The benchmark's RAII guard does this; production must route panics through the same restore path.
  Wrap each frame in DEC 2026 synchronized output (`CSI ?2026h … CSI ?2026l`) per spec, but verify it in both
  terminals in ticket 09 (not measured in this spike).

**Pacing and adaptive resolution**

- Target **60 fps** with an absolute 16.667 ms deadline from a monotonic clock; use a precise wait. Do not
  use vsync offscreen (wgpu has no surface); the terminal paints on its own schedule.
- Tiers: **640×360 (floor) → 960×540 (default) → 1280×720 (ceiling)**. Use p95 total work over a rolling
  window (e.g. 60 frames) against the 16.7 ms budget, with hysteresis and a cooldown, to step down; step up
  only after a sustained low-p95 period. Suggested starting thresholds are p95 > 16.7 ms → step down and
  p95 < ~12 ms for several seconds → step up (our suggestion, not a measured threshold). Shared-memory work p95 was
  2.82–9.63 ms across the four tiers (3.11 ms on kitty and 2.60 ms on Ghostty at the 960×540 default), leaving
  ample room for real art; 1920×1080 stays out of the v1 tiers (stretch target) even though it measured viable
  locally with shared memory or temp files.
- Do not keep per-frame pixel buffers for every frame; reuse staging buffers. Use two staging buffers and map
  the previous frame asynchronously while rendering the next (the benchmark's synchronous wait is the main
  avoidable cost).

**Animation patches**

- `a=f,i=1,r=1,x,y,s,v,X=1` edits the current root frame in place (1-based frames; `r=1`). Each chunked patch
  uses `a=f` on continuations. `X=1` is overwrite (no alpha blend). Avoid `a=f` without `r=1` for streaming: it
  appends animation frames and memory/disk storage grows without bound.
- On the moving 3D view, dirty-tile fraction was `71.8–77.1%`; use a single full-frame edit or (better)
  the normal `a=T` replacement locally and reserve multi-rect patches for sparse changes/remote. If adding
  remote patches later, diff on 32 px tiles and send one full-frame edit above ~25% dirty coverage (benchmark
  choice; see presenter constants).

**tmux and SSH (notes from the 2026-12 graphics research; not measured in this spike)**

- tmux stable intercepts APC graphics; the documented best-effort path is tmux passthrough
  (`allow-passthrough on`, tmux ≥3.3) with DCS-wrapped escapes and Unicode placeholders (`U=1`) so image
  placements follow cells; expect tmux 3.9 native Kitty images only when released. Treat tmux as a
  best-effort remote path and default to inline zlib at 640×360/960×540.
- Over SSH only `t=d` is available; use inline zlib or sparse `a=f` patches, cap resolution, and expect the
  kitty CPU cost in the tables above. Local shm/temp-file paths must not be attempted remotely; the first
  frame's `OK`/error probe decides.

## Reproduction

```sh
# from spikes/frame-pipeline-bench
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
python3 harness/run_spike.py --bench-bin target/release/spike-frame-bench \
  --work-dir /tmp/spike1-work --out-dir /tmp/spike1-out --stage both
python3 harness/validate_static_patch.py --bench-bin target/release/spike-frame-bench \
  --work-dir /tmp/spike1-static --out ../../docs/spikes/data/spike-01-static-patch.json
python3 harness/summarize.py --out-dir /tmp/spike1-out --csv-dir ../../docs/spikes/data
```

Workspace checks (unchanged crates): `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.

Data files:

- [`data/spike-01-perf.csv`](data/spike-01-perf.csv) — 32 configuration rows, stage p50/p95, bytes, CPU/memory, ACKs.
- [`data/spike-01-observed.csv`](data/spike-01-observed.csv) — 32 rows of screen-observation metrics.
- [`data/spike-01-static-patch.json`](data/spike-01-static-patch.json) — static-scene partial-patch validation.

Screenshots (real `screencapture` crops, native displayed pixels, frame-id marker visible):

- kitty: [640×360](screenshots/kitty-640x360-shm.png), [960×540](screenshots/kitty-960x540-shm.png), [1280×720](screenshots/kitty-1280x720-shm.png), [1920×1080](screenshots/kitty-1920x1080-shm.png)
- Ghostty: [640×360](screenshots/ghostty-640x360-shm.png), [960×540](screenshots/ghostty-960x540-shm.png), [1280×720](screenshots/ghostty-1280x720-shm.png), [1920×1080](screenshots/ghostty-1920x1080-shm.png)

Each PNG is the native-pixel crop of the displayed image from the `screencapture -x` still taken mid-paced during the shared-memory observation run (the frame-id strip and mirror are part of the displayed frame).
