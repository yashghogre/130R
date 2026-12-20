# Pit stops, the pit limiter and Aero damage

This note documents the pit lane from entry to exit, the pit speed limit and
limiter, Pit Assist (Beginner) and the manual limiter/box stop (Advanced),
Compound choice for a stop, and Aero damage from wall or car impacts. Pit lane
entry and exit stations, the lane centre path, the 20 pit boxes and the speed
limit come from each track pack's `pit_lane` section (80 km/h on every shipped
circuit).

Rules come from the design research report's pit stops section (§5.3: 80 km/h
pit limit, stop itself about 2 s, total pit loss 20–25 s; §7.1 lists Pit Assist
for Beginner and manual limiter, box braking and release for Advanced) and the
spec's simulation contract. **Every number marked tuned below is game balance
and is defined beside its constant in `crates/engine/src/car.rs`,
`crates/engine/src/sim.rs`, `crates/engine/src/session.rs` or
`crates/engine/src/track.rs`.** Measured columns come from the headless tests in
`crates/engine/tests/pit_damage.rs` (scripted driver on Monza, fixed seed 130,
4 substeps).

## Pit lane geometry and surfaces

- **Lane corridor:** each pack's `pit_lane.path` is an open polyline from the
  entry station to the exit station. `TrackGeometry` samples it by arc length
  (`PitLaneSamples`) and defines the drivable lane as within
  `PIT_LANE_HALF_WIDTH_M = 4.0` m of that centre path (tuned: lane centres sit
  11.5–13.5 m from the centreline and pit boxes are about 3 m long). The lane
  is asphalt: full grip, never counted as off-track, and never handed to
  Beginner's off-track recovery.
- **Entry and exit overlap:** the path starts and ends *on* the track ribbon
  (validated pack rule), so near entry/exit the lane and track share tarmac.
  A car is "on the pit lane" when it is off the track ribbon and inside the
  corridor, or when it is still on the ribbon but steering onto the entry path:
  inside the entry zone (`PIT_ENTRY_ZONE_M = 100` m of lane station) at or past
  the circuit's separation station (`PIT_ENTRY_CLEAR_M = 4.0` m lateral
  clearance from the pack racing line) and within
  `PIT_ENTRY_TOLERANCE_M = 1.5` m of the lane path. That commitment rule keeps
  cars following the racing line from triggering a pit visit where a racing
  line passes close to the lane path (for example Buddh). The separation lane
  station is precomputed per circuit: Monza 0.0 m, Suzuka 78.0 m, Monaco 0.0 m,
  COTA 20.1 m, Buddh 39.7 m (of lane lengths 588.7, 832.0, 318.0, 400.6 and
  554.2 m). The headless test `racing_lines_never_satisfy_the_pit_entry_trigger_on_any_circuit`
  checks the centreline, the 0.75-scaled racing line and the full racing line
  of all five shipped packs.
- **Pit boxes:** every pack carries 20 boxes on the lane centre, 7.5–11.5 m
  apart. The player's default box is slot 10 (`DEFAULT_PIT_BOX_SLOT`, mid pit
  lane) so there is braking room from racing speed; `Session::set_pit_box`
  selects another slot for teams and tests. A car counts as inside its own box
  when it is in the lane, within `PIT_BOX_HALF_LENGTH_M = 3.0` m of the box
  station along the lap and within `PIT_BOX_HALF_WIDTH_M = 1.5` m of the lane
  centre lateral (tuned to the 3 m × 2.4 m painted box rectangles).
- **Barriers:** `TrackGeometry::barrier_offsets` and `barrier_contact` read
  the active barrier span at the exact station `s` (piecewise constant, no
  centreline-frame lag), so inward jumps clamp immediately: COTA right at
  s = 420 m (30 → 12 m), COTA left at s = 700 m (23.5 → 13 m), Monza left at
  s = 5270 m (20 → 14 m) and s = 5330 m (14 → 8.4 m). Wall contact uses one
  shared helper for the player and every AI car (`crates/engine/src/wall.rs`,
  `resolve_wall_contact`): the car body is a 12-point convex footprint in
  car-local metres — front-wing corners ±0.946 m at +3.07 m, steered
  front-wheel envelope ±1.16 m between z = 1.469 m and 1.971 m, rim caps and
  rear tyres ±1.062 m (rear tyres at −1.58 m), rear-wing endplates ±0.538 m
  at −2.39 m. Each point is projected onto a local centreline window around
  the car and checked against the barrier at its own station; the deepest
  penetration moves the car off the wall (up to 8 passes) and removes the
  velocity into the wall. A damaging hit scrubs forward speed by dividing it
  by `1 + impact_speed_ms / WALL_IMPACT_SPEED_LOSS_MS` (`60` m/s tuned: a
  12 m/s hit keeps 83% of forward speed, a 30 m/s hit 67%) and applies Aero
  damage. Regression tests in `crates/engine/tests/wall.rs` keep every
  footprint point within 3 cm of the barrier line on straights, at 10° and
  20° angles, at the worst corners of all five circuits and across the COTA
  s = 420 m inward jump.
- **Pit wall openings and side-aware skipping:** a pit wall is absent only
  inside openings computed from the geometry where the pit lane path crosses
  the wall line (within `PIT_WALL_OPENING_HALF_WIDTH_M` = 1.5 m of the lane
  centre, the widest steered car half-width plus a margin): Monza
  55.25–83.25 m and 5385.49–5427.74 m (crossings at 69.17 and 5406.24 m);
  Suzuka 502.75–544.25 m and 5655.23–5676.73 m (523.59, 5666.42 m); Buddh
  64.75–117.5 m and 4803.49–4835.22 m (91.17, 4819.30 m); COTA
  58.25–96.75 m and 5298.24–5333.49 m (77.53, 5315.88 m); Monaco
  132.5–154.0 m and 3189.23–3217.69 m (143.32, 3203.33 m). Wall collision is
  no longer switched off across the whole pit corridor: outside an opening a
  car on the track side is clamped at the pit wall as usual (Monza s = 41–116
  and Buddh s = 0–180 are solid again), while a car already on the pit side
  is kept on the pit side and is never snapped back to the track-side clamp.
  AI cars use the same rule; the corridor still grants full grip and counts
  as on track for off-track and pit rules.

## Pit visit state machine

`SessionSnapshot::pit_phase` shows one of four states:

| Phase | Meaning | HUD |
| --- | --- | --- |
| `OnTrack` | On the circuit, not in the pit lane | no pit prompt |
| `InLane` | In the pit lane, driving to (or past) the box | `STOP IN PIT BOX`, plus `PIT ASSIST` in Beginner |
| `Stopped` | Stationary in the player's box while the stop runs | `PIT STOP 1.9s` countdown (`pit_stop_remaining_ms`) |
| `Released` | Stop complete; leaving the box and driving to the exit | `PIT RELEASE` |

- `OnTrack → InLane` on entering the pit lane (above). `InLane → Stopped` when
  the car is in its own box at or below `PIT_STOP_MAX_SPEED_KMH = 1.0` km/h.
- **Stop time:** the stop lasts `PIT_STOP_TIME_S = 2.0` s (1000 ticks at 2 ms),
  matching the research report's ≈2 s stationary stop. While `Stopped` the pit
  crew holds the car: driver pedals are ignored for the physics step, so
  holding the brake for the 2 s stop does not select reverse gear (measured:
  the Advanced manual stop test releases forward through the pit exit). If
  the car moves faster than 1 km/h or leaves the box before the timer
  finishes, the stop aborts back to `InLane` with no tyres fitted.
- On completion the car **fits a fresh set of the selected Compound** (Tyre wear
  reset to 0.0), **repairs all Aero damage**, and switches to `Released` with no
  extra time added.
- `Released → OnTrack` when the car rejoins the track ribbon. Driving through
  the lane without stopping stays `InLane` until the exit.

**Measured (Beginner, Monza, starting Soft with heavy Aero damage, Pit
Assist):** entry into the lane at tick 57,551, stationary in box 10 from tick
63,973, released at tick 64,973 (exactly 1,000 ticks = 2.000 s later), back on
the track at tick 72,308; Tyre wear 17.31% before the stop and 0.00% when
released; the chosen Hard Compound is fitted and both front-wing and floor
damage are cleared. The recorded canonical actions replay to the same state
hash.

## Speed limit, limiter and Pit Assist

- **Speed limit:** every shipped pack sets `pit_lane.speed_limit_kmh = 80.0`.
  `pit_limit_kmh` in the snapshot exposes the circuit's value.
- **Limiter action:** `ActionState::PIT_LIMITER` (bit 21, default key `\`) is a
  canonical edge toggle, logged in the same 4-byte action word as every other
  2026 control. In Advanced it toggles the manual limiter on or off at any
  time; a reset to the track switches it off. In Beginner the limiter key is
  ignored and Pit Assist owns it.
- **What the limiter does:** while on, throttle is scaled to zero over the last
  `LIMITER_THROTTLE_BAND_MS = 1.0` m/s below the limit and cut completely above
  it. The limiter never applies the brakes, so a driver (or Pit Assist) still
  has to slow to the limit. With full throttle held on the Monza straight the
  limiter settles at 78.4–78.7 km/h; switching it off lets the car accelerate
  past 100 km/h again. In Advanced without the limiter the car passes 80 km/h
  under the same throttle. (Headless test
  `advanced_manual_pit_limiter_toggle_caps_speed_while_beginner_ignores_it`.)
- **Pit Assist (Beginner, `Assists::pit_assist`):** once the car is in the pit
  lane, Pit Assist ignores the player's throttle, brake and steering keys and
  drives the whole visit from the entry path:
  - engages the limiter automatically for the whole pit visit and releases it
    on rejoining the track;
  - steers along the lane path with pure-pursuit lookahead 0.45 s of travel
    clamped to 7–24 m and a 0.03 steering deadband;
  - caps target speed at the lane limit, then follows
    `sqrt(2 × 9.0 × distance_to_box)` (planning deceleration
    `PIT_ASSIST_DECEL_MS2 = 9.0` m/s², tuned below full-brake grip so the slow
    Beginner pedal ramps keep margin) to stop in the player's own box;
  - holds the brake for the 2 s stationary stop, then releases at the limit and
    follows the lane back onto the circuit.
  A clean Beginner entry slows to the lane limit on the approach before the
  entry line; Pit Assist also brakes for the box if the car arrives faster.
- **Pit speeding (race control, Quick Race only):** a race adds **+5 s**
  (`+5s PIT SPEEDING`, `PIT_SPEEDING_PENALTY_MS`) once per speeding episode
  when the car is in the pit lane, its centre is off the track ribbon on the
  dedicated lane tarmac inside the pit corridor (past the entry overlap, i.e.
  after the pit entry limiter line), and its speed is above the circuit's
  `pit_lane.speed_limit_kmh` (80 km/h) plus
  `PIT_SPEEDING_TOLERANCE_KMH = 1.0` km/h, so above 81.0 km/h. Measuring only
  on dedicated lane tarmac excludes the entry overlap where the car may still
  be braking from racing speed. Beginner's Pit Assist is exempt because it
  owns the throttle and brakes automatically in the lane; Advanced drivers
  and AI cars are penalised. The flag clears below the threshold or when the
  car leaves the lane, so a second speeding episode costs another +5 s. The
  penalty and notice rules are in [race.md](race.md).
  - Measured (headless Monza tests, 200 m from the lane entry): Advanced at
    110 km/h gets +5 s once (still 5,000 ms five ticks later); Advanced at 70 km/h gets nothing; Beginner Pit Assist entering at
    110 km/h gets nothing (exempt); an AI car at 110 km/h gets +5 s once. A
    clean Beginner Pit Assist stop peaks at or below 80.6 km/h off the track
    ribbon (inside the 81.0 km/h threshold), and clean five-lap Pro AI pit
    stops end with 0 penalties and 0 track-limit strikes.
- **Advanced manual stop:** the driver presses `\` to switch the limiter on
  before the entry line (the HUD shows `PIT LIMITER OFF` as a prompt while in
  the lane without it), steers along the lane, brakes for the box, waits for
  the 2 s stop and releases with throttle while keeping the limiter on until
  after rejoining the track, then presses `\` again to switch it off.
  (Headless test `advanced_manual_pit_limiter_braking_and_box_release_fits_fresh_tyres`:
  heavy damage applied before the stop is repaired, Hard Compound fitted, wear
  reset, car stopped inside box 10, stop exactly 1,000 ticks, lane speed held
  within 0.6 km/h of the 80 km/h limit, limiter off after the exit.)

## Choosing the Compound for the stop

The MFD has a fifth page, **Pit** (Brakes → Differential → Energy → Info →
Pit), selectable without pausing the session:

| Page | Rows | Adjustable? |
| --- | --- | --- |
| **Pit** | Pit Compound (Soft / Medium / Hard in Dry; forced Intermediate in Light rain or Wet in Heavy rain), Aero damage (read-only) | Pit Compound in Dry only |

- The page starts on the session's starting Compound and wraps through Soft,
  Medium, Hard with `,` / `.` (`MFD_ADJUST_DOWN` / `MFD_ADJUST_UP`).
- Wet Weather presets force intermediates or wets for every car, so the stop
  Compound follows the preset and adjusting does nothing.
- `Session::set_pit_compound` sets the same choice directly for AI cars and
  tests; `SessionSnapshot::pit_compound` exposes the current choice. The choice
  is part of the session's canonical state: adjusting it through the MFD is
  recorded in the input log, so replays reproduce the same stop.
- The MFD Info page also lists `Aero damage`.

## Total pit loss

**Measured (Beginner, Monza, Dry, Soft, two laps from rest, same scripted
driver):**

| Run | Ticks | Time | Pit loss |
| --- | ---: | ---: | ---: |
| Staying on track (clean two laps) | 111,071 | 222.142 s | — |
| Pitting at the end of lap 1 (Pit Assist, box 10, 2 s stop, Medium fitted) | 123,280 | 246.560 s | **24.418 s** |

The clean stop costs **24.418 s** against staying on track, inside the 20–25 s
target (research report §5.3). The loss is the pit lane at the 80 km/h limit
plus the 2 s stationary stop, the approach braking to the limit and the slower
acceleration after rejoining, minus the racing line through the same stretch.

## Aero damage

Wall contacts and car-to-car impacts apply Aero damage to `Car::aero_damage`
(also in `SessionSnapshot::aero_damage`, `downforce_n` and `drag_n`):

| Constant | Value | Meaning |
| --- | ---: | --- |
| `AERO_DAMAGE_MIN_IMPACT_MS` | 3.0 m/s (≈11 km/h) | Closing speed below which nothing is damaged |
| `AERO_DAMAGE_HEAVY_IMPACT_MS` | 12.0 m/s (≈43 km/h) | Closing speed at or above which the hit is heavy and also damages the floor |
| `FRONT_WING_DOWNFORCE_LOSS` | 15% | Downforce lost with a damaged front wing |
| `FRONT_WING_DRAG_ADD` | 10% | Drag added by a damaged front wing |
| `FLOOR_DOWNFORCE_LOSS` | 20% | Downforce lost with a damaged floor |
| `FLOOR_DRAG_ADD` | 6% | Drag added by a damaged floor |

- **Light impact** (3.0 to under 12.0 m/s): front wing only.
- **Heavy impact** (12.0 m/s or more): front wing and floor.
- Damage scales are additive: front wing only keeps 0.85× downforce with 1.10×
  drag; floor only keeps 0.80× with 1.06×; both keep **0.65× downforce** with
  **1.16× drag**. The loss of downforce also lowers the grip-limited steering
  lock (`steering_lock_angle`), so damaged cars corner and brake with less grip.
- **Car impacts:** `Session::apply_car_impact(closing_speed_ms)` applies an
  impact from another car and returns `Some(ImpactSeverity::Light | Heavy)` when
  damage was applied (or `None` below the threshold). Race collisions and
  collision penalties in later tickets call this from the session.
- **Wall impacts:** `DriveSim` checks the pack barriers every tick; a wall hit
  clamps the car inside the barrier line, removes the velocity into the wall,
  scrubs speed on a damaging hit and calls the same impact damage model with the
  closing speed into the wall.
- **Repair:** every pit stop, whichever scheme or Compound, clears both damage
  flags at release with no extra time. A reset to the track keeps the damage.

**Measured (headless Monza, Corner Mode, 250 km/h = 69.44 m/s):**

| State | Downforce | Drag | Grip-limited steering lock |
| --- | ---: | ---: | ---: |
| Clean | 10,706 N | 2,749 N | 0.0371 rad |
| Front wing damage | 9,100 N (−15%) | 3,024 N (+10%) | 0.0345 rad |
| Front wing + floor damage | 6,959 N (−35%) | 3,189 N (+16%) | 0.0308 rad |

Coasting from 250 km/h for 1 s on the straight, the clean car loses 16.375 km/h
and the heavily damaged car loses 17.930 km/h. A wall hit at 200 km/h and about
5° into the barrier (0.09 rad heading error) applies front-wing damage only; a
200 km/h-class hit turned about 26° into the barrier (0.45 rad) is heavy and
damages the front wing and floor, and both stay inside the barrier line. A wall
hit at 200 km/h and about 5° into the barrier (0.09 rad heading error) applies
front-wing damage only; a 180 km/h hit turned about 26° into the barrier
(0.45 rad) is heavy and damages the front wing and floor, and both stay inside
the barrier line.
`Session::apply_car_impact(2.99)` returns `None`, `3.0` is Light, `11.99` is
Light and `12.0` is Heavy.

## HUD and views

- **HUD row 3 (both schemes, both display paths):** `AERO DMG None` /
  `Front wing` / `Floor` / `Front+Floor`, always visible; damage turns it red.
- **HUD row 4 flags:** `AERO DAMAGE` while damaged; `TYRE WEAR HIGH` when Tyre
  wear reaches 50%; `PIT LIMITER ON` while the limiter is active; in the pit
  lane `STOP IN PIT BOX`, `PIT ASSIST` (Beginner), `PIT STOP 1.2s` countdown
  while stopped, `PIT RELEASE` after the stop; in Advanced without the limiter
  in the lane, `PIT LIMITER OFF`.
- **Hints:** the Advanced hint row adds the `\` limiter key; Beginner hints are
  unchanged (WASD plus Boost).
- **MFD:** the Pit page above, and `Aero damage` on the Info page.
- **Textmode map:** the pit lane path is drawn with `▓` in a lighter pit ink
  (170, 180, 195); the player's box is marked `▣` amber, turning red while
  stopped in the box and green when released. The car arrow follows the lane.
- **3D view:** the static scenery already draws the pit lane ribbon, edge lines
  and 20 painted boxes. While the car is in the pit lane a render-only ring and
  light beam highlight the player's box: amber while driving in, red while
  stopped and green after release. The HUD rows around the image show the same
  pit and damage prompts as Textmode.

## Log format and state hashing

The canonical input log stays `130RLOG4`: the pit limiter uses bit 21 of the
existing 4-byte `ActionState` word and no session config fields were added
(the stop Compound is chosen through logged MFD actions; the default box is a
constant). The simulation state hash includes both Aero damage flags, the
active limiter limit, Compound, Tyre wear and Weather preset. The test
`pit_stop_run_replays_deterministically_from_the_canonical_action_log` records
a Beginner run that visits the pit lane, round-trips the log bytes and checks
`replay_log` reproduces the same tick count, final state hash, history hash,
laps and last lap time.

## Tests

- Headless session boundary (`crates/engine/tests/pit_damage.rs`, 11 tests):
  `beginner_pit_assist_stops_in_box_fits_chosen_compound_resets_wear_and_repairs_damage`,
  `advanced_manual_pit_limiter_braking_and_box_release_fits_fresh_tyres`,
  `advanced_manual_pit_limiter_toggle_caps_speed_while_beginner_ignores_it`,
  `clean_pit_stop_costs_about_20_to_25_seconds_against_staying_on_track`,
  `car_impacts_apply_front_wing_and_heavy_impacts_also_damage_the_floor`,
  `aero_damage_lowers_downforce_adds_drag_and_slows_the_car`,
  `wall_impacts_apply_aero_damage_and_keep_the_car_inside_the_barrier`,
  `mfd_pit_page_and_weather_preset_choose_the_pit_stop_compound`,
  `pit_stop_run_replays_deterministically_from_the_canonical_action_log`,
  `beginner_pit_assist_run_helper_reports_stop_states`,
  `racing_lines_never_satisfy_the_pit_entry_trigger_on_any_circuit`, plus the
  existing `crates/engine/tests/controls.rs` MFD page test updated for the Pit
  page.
- Terminal boundary (`crates/cli/tests/terminal.rs`):
  `textmode_shows_pit_lane_box_stop_and_release_states_and_damage_repair`
  drives a debug-build diagnostic start (`130R_TEST_PIT_START`) on the pit lane
  just before box 10 and checks the HUD prompts, damage state, repair, Textmode
  pit lane ink and box marker. `monza_hud_shows_2026_controls_and_mfd_adjusts_without_pausing`
  covers the MFD Pit page.
- 3D view (`crates/cli/tests/view3d.rs`):
  `three_d_view_shows_pit_box_stop_release_hud_and_damage_repair` checks the
  same pit states in the HUD rows around the image and continued frames; unit
  tests cover the render-only box highlight colours in `src/view3d.rs` and the
  Textmode box marker phases in `src/textmode.rs`, and
  `hud_shows_damage_state_wear_warning_and_pit_prompts` in `src/session_ui.rs`
  covers the HUD damage state, `TYRE WEAR HIGH` and pit prompts.
- `docs/controls.md` lists the limiter key, MFD Pit page and updated HUD
  signals; `docs/tyres-weather.md` notes that a pit stop fits the fresh
  Compound. Pit-speeding penalties and their measured cases are covered by
  `crates/engine/tests/penalties.rs` (see [race.md](race.md)).
