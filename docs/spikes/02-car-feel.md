# Spike 2 — Car feel prototype: findings and production recommendations

Status: prototype complete; automated evidence complete; **human playtest notes PENDING**.
Scope: ticket 03. Feeds tickets 08 (first full lap) and 10 (Advanced 2026 controls and MFD).

Everything labelled **measured** comes from `cargo run --release -p one30r-cli -- spike2`
on the Spike 2 branch. **Research** means the design research report
(`.devlocal/research/terminal-f1-game-design.md`, sections 3.2–3.5 and 4.1) or the
spec. **Tuned** means a value chosen in this spike against measured anchors, with the
reason in the constant's doc comment in `crates/one30r-core/src/car.rs` or
`input.rs`. **Suggestion** is a recommendation, not a measurement.

---

## 1. What was built and where it lives

| Part | Location | Fate |
|---|---|---|
| Spec car physics: four wheels, slip angle and ratio, simplified Magic Formula, load-sensitive peak, friction ellipse, load transfer, drag and downforce (Corner/Straight Mode), 8-speed gearbox and reverse, brakes with bias, shift cut, engine braking, basic battery/Boost/harvest | `crates/one30r-core/src/car.rs` | **Promoted**: production-ready core |
| Canonical per-tick actions, keyboard layer (ramps, speed-sensitive steer-in, grip-based lock curve, half pedals), Beginner and Advanced presets, steering calibrations X and Y | `crates/one30r-core/src/input.rs` | **Promoted**: production-ready core |
| Canonical input log (`130RLOG1`, 14 action bits per tick, two bytes per tick) and headless replay | `crates/one30r-core/src/log.rs` | **Promoted** (prototype encoding; compress for production) |
| Drive session: car + track + keyboard layer + lap timing + 500 Hz tick, integer-nanosecond `TickAccumulator`, state hash chain, replay | `crates/one30r-core/src/sim.rs` | **Promoted** |
| Flat stadium test track (two 500 m straights, two 120 m left corners, 12 m wide, arc-length/lateral coordinates, two Straight Mode zones) | `crates/one30r-core/src/track.rs` | **Throwaway**; replaced by the Track pack in tickets 04/07 |
| Scripted keyboard lap driver, determinism/frame-rate harness, convergence study, step responses and anchors | `crates/one30r-core/src/eval.rs` | **Throwaway measurement tooling**; keep tests, drop or replace the report generator when the spike closes |
| Interactive terminal view (`130r drive`) with text HUD and map | `crates/one30r-cli/src/drive.rs` | **Throwaway**; replaced by Textmode in ticket 08 |
| `130r replay <log>`, `130r spike2` | `crates/one30r-cli/src/main.rs` | Prototype commands |

The 500 Hz step in `crates/one30r-core` does no heap allocation, formats no strings
and reads no wall clock, terminal, renderer or randomness. Simulation maths is `f64`,
state advances in whole 2 ms ticks, and the app loop is the only place that converts
real time to tick counts.

### Driving it in the terminal

```sh
# Advanced, steering profile X, save the input log on exit:
cargo run --release -p one30r-cli -- drive --preset advanced --steer x --log /tmp/adv-x.bin

# Same session with steering profile Y, then replay the log headlessly:
cargo run --release -p one30r-cli -- drive --preset advanced --steer y --log /tmp/adv-y.bin
cargo run --release -p one30r-cli -- replay /tmp/adv-y.bin

# Beginner:
cargo run --release -p one30r-cli -- drive --preset beginner --steer x

# All automated evidence tables in this report:
cargo run --release -p one30r-cli -- spike2
```

Default keys (agreed spec layout, subset used by the prototype):

- **Advanced**: `W` throttle, `S` brake (hold at a standstill for 0.35 s to select reverse), `A`/`D` steer, `F`/`G` half throttle / half brake, `Q`/`E` shift down/up, `Space` Boost, `X` Active Aero toggle, `[`/`]` brake bias rearward/forward, `R` reset to track (adds 5 s to the lap), `1` switches steering profile X/Y live, `Esc` quits.
- **Beginner**: `W`, `A`, `S`, `D`, `Space` Boost only; gearbox, Active Aero, energy, traction control, ABS and slip-limited pedal help are automatic. `1` switches steering profile X/Y, `Esc` quits.
- Terminals with the Kitty keyboard protocol (Ghostty 1.4+, kitty) report key releases and the prototype enables event-type reporting. Elsewhere a held key stays active for 250 ms after the last press/repeat event (fallback risk named in the spec).

---

## 2. Evidence

### 2.1 Replay determinism — measured

Recorded with the scripted keyboard driver: Advanced, calibration X, 4 substeps, seed 130, two laps, 36,003 ticks (72,006 ms). The state hash chain covers every tick's full car and session state. `130r spike2` and `crates/one30r-core/tests/car_feel.rs` both check this.

| Run | State history hash | Final state hash | Launch lap | Flying lap |
|---|---|---|---|---|
| Live scripted recording | `0x76280e0e4c575b0d` | `0xdd85052536cdc665` | 37,324 ms | 34,682 ms |
| Replay #1 (headless) | `0x76280e0e4c575b0d` | `0xdd85052536cdc665` | 37,324 ms | 34,682 ms |
| Replay #2 (headless) | `0x76280e0e4c575b0d` | `0xdd85052536cdc665` | — | — |
| Second fresh recording | `0x76280e0e4c575b0d` | `0xdd85052536cdc665` | — | — |

Same log, replay loop driven by the fixed-tick accumulator at different render frame rates (each frame reads a snapshot and the interpolation fraction; rendering never touches simulation state):

| Render rate | Frames rendered | State history hash | Flying lap | Identical to headless replay? |
|---|---|---|---|---|
| 30 fps | 2,161 | `0x76280e0e4c575b0d` | 34,682 ms | YES |
| 60 fps | 4,321 | `0x76280e0e4c575b0d` | 34,682 ms | YES |
| 144 fps | 10,369 | `0x76280e0e4c575b0d` | 34,682 ms | YES |
| 240 fps | 17,282 | `0x76280e0e4c575b0d` | 34,682 ms | YES |

`130r replay` run twice in separate processes on the same log file prints identical output (tested at the CLI seam). The simulation uses no random draw in this prototype; the seed is stored in the log header for the draws that arrive with the start lights and AI.

### 2.2 Step-halving convergence — measured

The simulation tick stays at 2 ms (500 Hz). Each tick splits the physics into `N`
substeps, so the internal integration step is 2 ms / N. The closed-loop study drives
the same scripted keyboard lap from a rolling start at each substep count.

Advanced, calibration X:

| Substeps | Internal step | Lap time | Change from previous halving | Off-track ticks |
|---|---|---|---|---|
| 1 | 2.0000 ms | 33,454 ms | — | 0 |
| 2 | 1.0000 ms | 33,424 ms | −30.0 ms | 0 |
| 4 | 0.5000 ms | 33,420 ms | −4.0 ms | 0 |
| 8 | 0.2500 ms | 33,428 ms | +8.0 ms | 0 |
| 16 | 0.1250 ms | 33,424 ms | −4.0 ms | 0 |
| 32 | 0.0625 ms | 33,416 ms | −8.0 ms | 0 |

Beginner, calibration X:

| Substeps | Internal step | Lap time | Change from previous halving | Off-track ticks |
|---|---|---|---|---|
| 1 | 2.0000 ms | 33,540 ms | — | 0 |
| 2 | 1.0000 ms | 33,506 ms | −34.0 ms | 0 |
| 4 | 0.5000 ms | 33,516 ms | +10.0 ms | 0 |
| 8 | 0.2500 ms | 33,496 ms | −20.0 ms | 0 |
| 16 | 0.1250 ms | 33,498 ms | +2.0 ms | 0 |
| 32 | 0.0625 ms | 33,508 ms | +10.0 ms | 0 |

The lap time is quantised by the 2 ms tick and by discrete key presses, so below
0.5 ms the remaining ±10 ms wobble is controller and timing noise, not drift. At
2 ms (one substep) the lap is 14–34 ms off the fine-step values.

A cleaner open-loop check isolates integration error: the same 4 s action sequence
from a rolling 60 m/s start (accelerate, steer left, brake, steer left on half
throttle) run at each substep count against a 64-substep reference, scored as a
scaled state error (10 m position, 0.01 rad heading, 0.1 m/s velocity, 0.01 rad/s yaw
rate):

| Substeps | Internal step | Scaled state error | Improvement over previous halving |
|---|---|---|---|
| 1 | 2.0000 ms | 7.1400 | — |
| 2 | 1.0000 ms | 4.4856 | 1.59× |
| 4 | 0.5000 ms | 2.5833 | 1.74× |
| 8 | 0.2500 ms | 1.3493 | 1.91× |
| 16 | 0.1250 ms | 0.6181 | 2.18× |
| 32 | 0.0625 ms | 0.2137 | 2.89× |

**Recommendation (suggestion): tick 2 ms (500 Hz) with 4 substeps per tick (0.5 ms,
2 kHz for tyre forces).** The error falls roughly in half per halving (first-order,
as expected from semi-implicit Euler), and 4 substeps matches the research
recommendation (2–4 substeps) and LibreCorsa's 4 × 0.5 ms. Going to 8 substeps
changes the lap by 8 ms (0.02%) for twice the cost, so it is not worth it. The
substep count must be part of the replay/session config because changing it changes
the state hashes.

### 2.3 Blind A/B steering calibration and presets — quantitative part (measured)

Two candidate steering calibrations, labelled **X** and **Y** to the player:

| Parameter | X (reference) | Y (calmer) |
|---|---|---|
| Steer-in time (speed factor 1) | 0.22 s | 0.28 s |
| Steer-out (return to centre) time | 0.14 s | 0.16 s |
| Speed factor at 60 km/h → 200 km/h (smoothstep) | 1.30× → 0.80× | 1.15× → 0.70× |
| Advanced lock as a multiple of the grip-limited angle | 1.25× | 1.15× |
| Beginner steer-in time | 0.30 s | 0.36 s |
| Beginner lock as a fraction of the grip-limited angle | 0.92× | 0.90× |

Scripted two-lap runs (launch lap includes the standing start; flying lap is lap 2):

| Preset | Calibration | Launch lap | Flying lap | Off-track ticks | Max lateral g | Max speed |
|---|---|---|---|---|---|---|
| Advanced | X | 37,324 ms | 34,682 ms | 0 | 1.55 | 280.1 km/h |
| Advanced | Y | 37,326 ms | 34,688 ms | 0 | 1.55 | 280.1 km/h |
| Beginner | X | 36,386 ms | 34,764 ms | 0 | 1.55 | 280.4 km/h |
| Beginner | Y | 36,386 ms | 34,766 ms | 0 | 1.55 | 280.4 km/h |

The scripted driver stays at about 1.55 g, well under the limit, so the flying laps
are within 6–10 ms across calibrations: **the X/Y choice is about feel, not raw pace.**
The standing start costs Advanced about 2.6 s (no traction control, half-pedal launch)
versus Beginner about 1.6 s (full traction control, automatic gearbox).

Step response from a constant-speed straight: hold the left key for the stated time,
then release. Peak lateral g and time to 0.5 g:

| Preset | Cal | Speed | Hold | Peak lateral g | Time to 0.5 g | Max sideslip | Spun |
|---|---|---|---|---|---|---|---|
| Advanced | X | 100 km/h | 60 ms | 1.13 | 28 ms | 0.69° | no |
| Advanced | X | 100 km/h | 90 ms | 1.49 | 28 ms | 1.02° | no |
| Advanced | X | 100 km/h | 250 ms | 2.09 | 28 ms | 1.44° | no |
| Advanced | X | 220 km/h | 60 ms | 0.74 | 46 ms | 0.08° | no |
| Advanced | X | 220 km/h | 90 ms | 1.20 | 46 ms | 0.11° | no |
| Advanced | X | 220 km/h | 250 ms | 2.91 | 46 ms | 0.15° | no |
| Advanced | Y | 100 km/h | 60 ms | 0.77 | 40 ms | 0.47° | no |
| Advanced | Y | 100 km/h | 90 ms | 1.07 | 40 ms | 0.72° | no |
| Advanced | Y | 100 km/h | 250 ms | 2.00 | 40 ms | 1.43° | no |
| Advanced | Y | 220 km/h | 60 ms | 0.47 | > hold | 0.05° | no |
| Advanced | Y | 220 km/h | 90 ms | 0.78 | 66 ms | 0.07° | no |
| Advanced | Y | 220 km/h | 250 ms | 2.23 | 66 ms | 0.12° | no |
| Beginner | X | 100 km/h | 60 ms | 0.66 | 46 ms | 0.40° | no |
| Beginner | X | 100 km/h | 90 ms | 0.92 | 46 ms | 0.62° | no |
| Beginner | X | 100 km/h | 250 ms | 1.88 | 46 ms | 1.40° | no |
| Beginner | X | 220 km/h | 60 ms | 0.40 | > hold | 0.04° | no |
| Beginner | X | 220 km/h | 90 ms | 0.66 | 74 ms | 0.06° | no |
| Beginner | X | 220 km/h | 250 ms | 1.98 | 74 ms | 0.12° | no |
| Beginner | Y | 100 km/h | 60 ms | 0.48 | > hold | 0.29° | no |
| Beginner | Y | 100 km/h | 90 ms | 0.68 | 64 ms | 0.45° | no |
| Beginner | Y | 100 km/h | 250 ms | 1.56 | 64 ms | 1.21° | no |
| Beginner | Y | 220 km/h | 60 ms | 0.29 | > hold | 0.03° | no |
| Beginner | Y | 220 km/h | 90 ms | 0.47 | > hold | 0.05° | no |
| Beginner | Y | 220 km/h | 250 ms | 1.47 | 96 ms | 0.11° | no |

What the numbers say:

- At 220 km/h a 90 ms tap gives **1.20 g in Advanced X, 0.78 g in Advanced Y, 0.66 g
  in Beginner X and 0.47 g in Beginner Y**. Calibration X is about 50% sharper per tap
  than Y; Beginner is gentler than Advanced with the same label.
- At 100 km/h, 250 ms of left key is worth 2.09 g (Advanced X) versus 2.00 g
  (Advanced Y); Advanced X reaches full cornering grip faster.
- Stability: holding full left at 240 km/h for 1.5 s never spins in any
  preset/calibration. Maximum sideslip stays under 0.5° (Advanced X 0.45°, Y 0.36°;
  Beginner X 0.21°, Y 0.16°) and the car keeps 3.15–3.43 g. At this speed the
  steering lock curve is deliberately small (about 2.4° of front wheel at full
  input for Advanced X), so a held key gives strong, steady cornering rather than a
  spin. Oversteer in Advanced therefore has to come from throttle or brake, not from
  steering alone.

### 2.4 Physics anchors versus the research bands — measured

Straight-line acceleration (Beginner uses traction control and full throttle;
Advanced, with no traction control, uses the half-pedal key below 130 km/h and full
throttle above, as a keyboard driver must because 750 kW of deployment exceeds rear
grip below about 270 km/h):

| Preset | Aero | 0–100 km/h | 0–200 km/h | 0–300 km/h | Speed at 10 s | Speed at 30 s | Max rear slip |
|---|---|---|---|---|---|---|---|
| Advanced | Corner | 3,672 ms | 6,018 ms | 9,784 ms | 303 km/h | 306 km/h | 0.85 |
| Advanced | Straight | 3,680 ms | 5,976 ms | 9,098 ms | 316 km/h | 350 km/h | 0.84 |
| Beginner | Corner | 2,660 ms | 4,872 ms | 8,618 ms | 315 km/h | 305 km/h | 0.14 |
| Beginner | Straight | 2,676 ms | 4,882 ms | 7,994 ms | 329 km/h | 350 km/h | 0.14 |

Research anchors: standing start about 1.0 g to 100 km/h and 1.4 g over 100–200 km/h.
Beginner's clean launch is 0–100 km/h in 2.68 s (1.04 g average) and 100–200 km/h in
2.21 s (1.29 g average) — inside the anchors. Top speed is 350 km/h in Straight Mode
(rev limiter in 8th) and about 305 km/h in Corner Mode once the prototype battery is
empty and only the 400 kW engine drives; Straight Mode is worth about 45 km/h. The
prototype battery holds 4 MJ, so about 11 s of full deployment empties it, matching
the energy-management story ticket 10 will build on.

Braking from 200 km/h in a straight line:

| Preset | Pedal | Stop distance | Average decel | Peak decel | Locked-wheel time | Max front slip |
|---|---|---|---|---|---|---|
| Advanced | full | 67.7 m | 2.32 g | 3.50 g | 92% | 1.00 |
| Advanced | half | 65.3 m | 2.41 g | 2.76 g | 37% | 1.00 |
| Beginner | full | 61.6 m | 2.55 g | 3.49 g | 0% | 0.29 |
| Beginner | half | 66.7 m | 2.36 g | 2.76 g | 0% | 0.28 |

Research: braking-zone averages 1.78–2.34 g, peaks higher; ABS stops shorter than a
locked-wheel stop. Advanced full brake locks the wheels for almost the whole stop and
averages 2.32 g; Beginner ABS stops 6 m shorter at 2.55 g average with no lock-up.
Advanced half brake is clean at high speed but still locks the front near the end of
a full stop as downforce falls. The 2.55 g Beginner average is slightly above the
quoted whole-zone racing band; this is a full straight-line stop from 200 km/h with
peak grip, not a trail-braked racing corner, so it is reported as an anchor rather
than a pass/fail.

Peak lateral g, full left held for 1.5 s, Advanced calibration X:

| Speed | Peak lateral g | Max sideslip | Spun |
|---|---|---|---|
| 60 km/h | 1.90 g | 4.8° | no |
| 120 km/h | 2.35 g | 0.9° | no |
| 180 km/h | 2.82 g | 0.3° | no |
| 240 km/h | 3.43 g | 0.4° | no |

Research plausibility band (LibreCorsa 2026 figures quoted in the research):
2.2–3.8 g at 120 km/h and 3.4–5.5 g at 240 km/h. The model sits near the lower half
of both bands (2.35 g at 120, 3.43 g at 240).

### 2.5 Blind A/B — human playtest notes

**PENDING. No human has driven this prototype yet.** Nothing in this section is
invented; it is a protocol for the player to fill in. The agent cannot judge feel.

Setup:

1. Use Ghostty 1.4+ or kitty so key releases are reported; use a terminal at least
   100 columns by 24 rows.
2. Advanced: run `cargo run --release -p one30r-cli -- drive --preset advanced --steer x`,
   then repeat with `--steer y` (or press `1` to toggle profiles during the session;
   the HUD shows only "steering profile X" or "Y").
3. Beginner: same two runs with `--preset beginner`.
4. The player should not read the X/Y parameter table in section 2.3 until after
   writing notes. The mapping is X = reference, Y = calmer.

Questions to answer for each preset (one or two sentences each):

- Which profile turned in more naturally at low speed (corners below 100 km/h)?
- Which profile felt calmer at high speed (above 200 km/h)? Did either feel twitchy
  or unresponsive?
- On release, did the car straighten when you expected?
- Any spins, off-track moments, or wheelspin you could not catch?
- Which profile would you choose as the default for this preset, and why?
- Advanced only: could you launch cleanly and brake for the corners with the keys
  available (half pedals, ramps)? What confused you?
- Beginner only: could you complete clean laps with `WASD` and Boost alone?

Tester notes (to be completed by the player):

```
Tester:
Date:
Terminal / version:
Preset tested:
Preferred profile (X or Y):
Notes:
```

---

## 3. Recommendations for production (tickets 08 and 10)

### 3.1 Simulation step and replay (ticket 08)

- Fixed tick 2 ms (500 Hz), **4 physics substeps per tick** (0.5 ms, 2 kHz). Keep the substep count in the session config and replay header. This is the measured convergence recommendation in section 2.2.
- Use the promoted `TickAccumulator` (integer nanoseconds) in the app loop; render interpolates with `alpha()`. Never feed real time or frame rate into the simulation.
- Log canonical actions per tick (14-bit `ActionState` in this prototype), with the session preset, steering calibration and seed in the header. Production format should switch to the compressed binary form from the spec; the replay semantics (same log, same state hash chain and lap times) stay.
- Keep the `DriveSim` public boundary: `DriveSim::new(SimConfig)`, `tick(ActionState)`, `snapshot()`, `replay_log(&InputLog)`. `Track::TestTrack` is replaced by the Track pack model; `DriveSim` should take a track reference then.

### 3.2 Recommended physics constants (tickets 08 and 10)

All are named constants with sources in `crates/one30r-core/src/car.rs` and reproduced in `CarParams::spec_2026()`.

| Group | Constant | Value | Source |
|---|---|---|---|
| Mass and geometry | Mass | 768 kg | Research §3.5 (2026 minimum including driver and tyres) |
| | Wheelbase | 3.4 m | Research §3.5 |
| | Front weight share | 46% | Tuned (typical 2026 balance) |
| | Track width front/rear | 1.60 / 1.55 m | Tuned within 1900 mm 2026 width |
| | CG height | 0.30 m | Tuned |
| | Yaw inertia | 1050 kg·m² | Tuned |
| | Wheel radius / inertia | 0.36 m / 0.9 kg·m² | Tuned (18-inch tyre) |
| | Roll split front | 0.52 | Tuned balance |
| Tyres | Peak friction at nominal load | 2.0 | Tuned to the 120/240 km/h lateral-g bands |
| | Load sensitivity | 0.08 per nominal load | Research §3.2; tuned (LibreCorsa 1.83 at 4 kN) |
| | Lateral Magic Formula B, C, E | 71.0, 1.3, 0.8 | Research §3.2 (C = 1.3, peak near 6°); tuned |
| | Longitudinal B, C, E | 26.0, 1.65, 0.9 | Research §3.2 (C = 1.65); tuned (peak near 11% slip, locked wheel about 81% of peak) |
| Aero | Air density | 1.2 kg/m³ | Research §3.2 |
| | Drag area CdA Corner / Straight | 0.95 / 0.58 m² | Tuned; Straight at the 2026 −55% drag target |
| | Downforce area ClA Corner / Straight | 3.7 / 2.9 m² | Tuned to lateral-g bands; Straight slightly lower per 2026 Active Aero |
| | Downforce front share | 40% | Research §3.2 (about 40/60) |
| | Rolling resistance | 0.014 | Tuned |
| Brakes | Total brake torque at full pedal | 12,000 N·m | Tuned: full brake locks, half brake about 2.4 g from 200 km/h |
| | Default brake bias (front) | 0.60 | Tuned: half brake locks the front before the rear; adjustment range 0.45–0.72 in the prototype |
| Drivetrain | 8 gear ratios | 17.0, 14.58, 12.50, 10.72, 9.20, 7.89, 6.77, 5.80 | Tuned: 8th at 15,000 rpm ≈ 350 km/h |
| | Reverse ratio | 14.0 | Tuned |
| | Efficiency | 0.92 | Research §3.2 (about 0.9) |
| | ICE / MGU-K power | 400 / 350 kW | Research §3.2 (2026 rules) |
| | Boost | +150 kW | Spec (capped at +150 kW) |
| | Torque cap | 800 N·m | Tuned for launch feel |
| | Low-rpm torque floor / full rpm | 0.2 below 9,000 rpm | Tuned (clutch/boost lag; makes half-throttle launch traction-safe) |
| | Rev limit | 15,000 rpm | Research §3.5 |
| | Shift cut | 80 ms | Research §4.1 (60–100 ms; FIA max 200 up / 300 down) |
| | Engine braking | 1.0 × (25 N·m + 0.03 N·m·s/rad × engine rad/s) | Tuned |
| Energy (prototype; ticket 10 owns the real rules) | Battery capacity | 4.0 MJ | Spike assumption |
| | Deployment taper | full 350 kW to 290 km/h, linear to 0 at 350 km/h | Spec for the 290 km/h start; 350 km/h end is a prototype assumption (spec's Overtake Mode full-power limit is 337 km/h) |
| | Brake harvest | 60% of 350 kW scaled by brake pedal | Prototype assumption |

Not modelled in this spike (ticket 10 or later): Overtake Mode, superclip/lift-off harvest, differential settings, brake migration, engine maps/fuel, tyre wear/Compounds/Weather presets, aero damage, car-to-car contact.

### 3.3 Keyboard layer and steering lock curve (tickets 08 and 10)

**Steering (Advanced default, calibration X — suggestion: ship X as default until the human playtest says otherwise):**

- The key target is −1, 0 or +1. The ramped steering input moves toward it linearly.
- **Steer-in rate** = speed factor / 0.22 s. Moving away from centre or building magnitude in the same direction uses steer-in. **Steer-out** (toward centre or opposite direction) uses fixed 1 / 0.14 s and is not speed scaled, so the car straightens quickly.
- **Speed factor**: 1.3 below 60 km/h, 0.8 above 200 km/h, smoothstep in between (1.05 at 130 km/h). This matches the research (LibreCorsa) numbers and makes taps at 220 km/h worth about half to two thirds of the cornering of a 250 ms hold.
- **Steering lock curve** (radians at the front wheels):

  ```
  downforce      = 0.5 * rho * ClA(mode) * v^2
  total_load     = m * g + downforce
  mu_eff         = peak_mu(total_load / 4) * grip_scale * surface_grip
  a_lat_max      = mu_eff * total_load / m
  grip_angle     = atan(wheelbase * a_lat_max / max(v^2, 1.0))
  lock_angle     = min(0.35 rad, lock_multiple * grip_angle)
  steer_angle    = ramped_steer_input * lock_angle
  ```

  `lock_multiple` is **1.25 for Advanced** (25% above the grip-limited angle, so the front can be over-driven into understeer and the tyres can scrub) and **0.92 for Beginner** (a margin below the limit; held keys reach about 92% of available grip and steady-state sideslip stays under 0.5° at 240 km/h). The 0.35 rad cap binds below roughly 50–60 km/h; at 120 km/h the lock is about 0.071 rad (Beginner) / 0.097 rad (Advanced); at 240 km/h about 0.029 / 0.039 rad (1.6° / 2.2°). This is the "steering lock curve" the ticket asks for; it replaces a fixed lock angle.
- **Calibration Y** (calmer blind candidate): 0.28 s in, 0.16 s out, speed factor 1.15 → 0.70, Advanced lock 1.15×, Beginner 0.36 s / 0.90×. Keep it switchable so the playtest can pick it without code changes.

**Pedals:**

| Setting | Advanced | Beginner |
|---|---|---|
| Throttle rise / fall | 0.12 s / 0.10 s | 0.25 s / 0.15 s |
| Brake rise / fall | 0.08 s / 0.08 s | 0.18 s / 0.12 s |
| Half-pedal keys | 50% target (full key overrides to 100%) | Not exposed (WASD + Boost only) |

**Gearbox:** Advanced is manual with `Q`/`E`, over-rev rejected on downshift (if the lower gear would exceed 15,000 rpm the request is ignored), 80 ms torque cut on each accepted shift, engine braking off throttle, reverse by holding brake at a standstill for 0.35 s. Beginner shifts automatically at 12,500 rpm up and 7,000 rpm down (never downshifting above 11,500 rpm). Neutral is reachable from first with a downshift; reverse also via neutral at a standstill.

### 3.4 Assist settings (tickets 08 and 10)

| Assist | Beginner | Advanced | Mechanism and thresholds |
|---|---|---|---|
| Steering | Grip-limited lock (0.92×), 0.30 s ramp, fast self-centring | Lock 1.25× grip, 0.22/0.14 s ramps with speed factor | Input layer, section 3.3 |
| Traction control | On | Off | Cuts rear drive torque from 0.10 rear slip ratio, zero by 0.16 |
| ABS | On | Off | Reduces a wheel's brake torque from 0.10 lock slip, floor 5% |
| Slip-limited pedal help | On | Off | Cuts pedal at 28/s when rear slip > 0.12 (throttle) or lock slip > 0.10 (brake), recovers 3/s; throttle floor 0.48 below 130 km/h rising to 0.72 above 160 km/h, brake floor 0.15 |
| Gearbox | Automatic | Manual 8-speed + reverse | Input layer slaved to `ActionState` |
| Active Aero | Automatic: opens in a Straight Mode zone on full throttle, closes on braking, lifting or zone end | Manual `X` toggle: only inside a Straight Mode zone, closes on braking, lifting or zone end | `DriveSim::tick`; zones per track |
| Energy / Boost | Deployment automatic; Boost on `Space` | Deployment automatic in this spike (ticket 10 adds manual Boost/Overtake/energy) | Physics motor model |
| Brake bias | Fixed 0.60 | `[` / `]` ±0.01, range 0.45–0.72 | Physics |
| Reset to track | `R` (both presets in the prototype) | `R`, adds 5 s to the current lap | `DriveSim::tick` |

Not implemented in this spike because they are session or track features, not car
feel; ticket 11 owns them: braking assist, racing line, off-track recovery, launch
assist, Pit Assist, automatic Overtake Mode and full energy management, automatic
gearbox for reverse in Beginner beyond the shared standstill rule, and full 2026 MFD
pages. Pedal help omits LibreCorsa's 0.045 s look-ahead; adding it is a ticket 11
tuning option.

### 3.5 Launch and braking behaviour to design around (measured)

- **Advanced launch:** full throttle from rest spins the rear wheels within a few
  hundred milliseconds (power deployment beats rear grip below about 270 km/h). The
  half-pedal key is the keyboard launch tool: half throttle below 130 km/h gives
  0–100 km/h in 3.68 s with maximum rear slip 0.84; above 130 km/h full throttle is
  fine. Hold `F` to launch, switch to `W` when the HUD stops showing wheelspin. The
  scripted driver follows this rule (half throttle below 130 km/h, and it lifts off
  when rear slip passes 0.30). Ticket 11's assisted launch and ticket 10's energy
  deployment should keep this in mind.
- **Advanced braking:** full brake (`S`) locks the wheels (92% of the stop from
  200 km/h); half brake (`G`) is clean at high speed but locks near the end. The
  player should use half brake first and add full brake briefly, or use brake bias.
  ABS in Beginner removes lock-up without needing modulation.
- **Active Aero:** Straight Mode is worth about 45 km/h top speed and less drag on
  the straights (0.95 → 0.58 m² CdA). The prototype makes Advanced open it with `X`
  on the straights and close it automatically on the next brake application.

---

## 4. What remains uncertain or open

- **Human playtest is pending** (section 2.5). The X/Y default, Beginner ramp feel
  and whether Advanced's no-traction-control launch is fun with only two pedal levels
  are open until a person drives it.
- **Key-hold fallback:** the 250 ms timeout after the last auto-repeat press is untested
  in a terminal without Kitty release events; Ghostty 1.4+/kitty is the intended path.
  Terminal risk from the spec remains.
- **Braking average** (Beginner ABS 2.55 g from 200 km/h to rest) sits just above the
  research whole-zone band (1.78–2.34 g). If production wants lower braking peaks,
  reduce `BRAKE_TORQUE_TOTAL_NM` or `SPEC_MU_NOMINAL`, but re-check the lateral-g bands
  and the 240 km/h anchor.
- **Oversteer on demand:** steering alone does not spin the car even in Advanced;
  throttle and brake inputs are the remaining levers. Ticket 10's differential and
  brake-bias controls should be checked for their ability to rotate the car.
- **Test track only:** the flat stadium is not a real circuit; corner shapes,
  elevation and kerbs are out of scope here and arrive with tickets 04/07.
- **Prototype-only simplifications:** 4 MJ battery assumption, harvest from braking
  only, no Overtake Mode, no differential, no brake migration, no tyre wear or
  Compounds, no Weather preset grip scaling (a single `grip_scale` exists for grass).
  These are deliberate; ticket 10 defines the real rules.
- **Error handling:** `DriveSim` never panics on player input; the CLI reports bad
  options, missing logs and corrupt logs with a message and non-zero exit. No
  `unwrap()` on I/O or user input remains in the new code.

## 5. Verification commands run on this branch

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p one30r-cli -- spike2
```

The first three are the CI commands; the last regenerates every measured number in
section 2.
