# Quick Race, race start and AI drivers

This note documents **Quick Race**: the setup screen, the six-car grid, the
five-red-light start (Advanced manual launch and Beginner assisted launch),
jump-start detection, the five AI drivers with their four AI difficulty
presets, AI pit strategy, positions, race-end classification, track limits,
race penalties and the results screen. It works in both the **3D view** and
**Textmode**.

Rules come from the spec's Simulation contract and Sessions/rules sections and
the design research report (`.devlocal/research/terminal-f1-game-design.md`
§1.3 and §5.2: 5 s pre-start rev window, five red lights one per second,
seeded hold, jump start for moving after the third light, grid slots behind the
line). **Every number marked tuned below is game balance and is defined beside
its constant in `crates/engine/src/race.rs`, `crates/engine/src/ai.rs`,
`crates/engine/src/car.rs` or `crates/engine/src/session.rs`.** Measured
values come from the headless tests in `crates/engine/tests/race.rs` and the
same scripted probes on Monza, seed 130, 4 substeps (2 ms ticks), unless a row
says otherwise.

## Quick Race setup

Main menu → **Quick Race** opens one setup screen. Up/Down moves, Left/Right
changes the highlighted row (wrapping), Enter starts the race from any row and
Esc goes back. The Player profile name is shown on the setup, HUD and results.

| Row | Choices | Default |
| --- | --- | --- |
| Circuit | Monza, Buddh, COTA, Suzuka, Monaco | Monza |
| Scheme | Beginner, Advanced | Advanced |
| Race distance | Short (3 laps), Standard (5 laps), Full (official lap count) | Short |
| AI difficulty | Rookie, Pro, Expert, Legend | Pro |
| Weather preset | Dry, Light rain, Heavy rain | Dry |
| Starting Compound | Soft, Medium, Hard in Dry; forced Intermediate or Wet in rain | Medium |
| Grid slot | 1 (pole) to 6 (last) | 6 (last) |

Official lap counts for **Full** (`official_lap_count` in `race.rs`): Monza 53,
Suzuka 53, Monaco 78, COTA 56, Buddh 60.

- The player takes the chosen grid slot; the five AI cars fill the remaining
  slots by pace order (difficulty base pace plus the seeded per-driver pace
  offset ±0.2 % and a seeded grid variation ±0.3 %, `AI_GRID_VARIATION`). The
  grid order therefore changes with the session seed.
- Dry starting Compounds: **Short → Soft** for every AI car; **Standard and
  Full → Medium**. Light rain fits intermediates and Heavy rain fits wets for
  every car; the player's dry choice is ignored in rain. The player's dry
  Starting Compound is fitted as chosen.
- The session seed is `130R_RACE_SEED` when set (used by the terminal tests),
  otherwise 130. Identical seeds and inputs reproduce identical race state.

The five AI drivers are fictional (`AI_DRIVERS` in `ai.rs`): K. Vale (blue),
R. Mendez (orange), T. Okafor (green), L. Brandt (purple) and N. Castell
(teal). The player drives the red car with the bright yellow driver marker.

## Grid, timing and positions

- Cars start on the grid **behind** the start/finish line. The first crossing
  after lights out is the **roll-off** from the grid to the line: it does not
  complete a lap and does not set a lap time. Lap 1 is timed from lights out to
  the next full-lap crossing, so a 3-lap race is the roll-off plus three full
  laps (the roll-off adds about 2 s to the race clock).
- **Running order** during the race: cars that have finished sort first by
  finish time; unfinished cars sort by laps completed and then by progress from
  the grid (station along the lap plus one lap once the roll-off crossing has
  happened, so progress never jumps back at the line). Car index breaks ties.
- **Gap to the car ahead** on the HUD is displayed for the player from progress
  distance divided by the player's current speed (the leader shows `LEADER`;
  a lapped car shows `+N LAP`).
- **Overtake Mode** in the player's car receives its "car ahead" gap from live
  race positions: the nearest AI car ahead in progress, in seconds at the
  player's current speed.
- **Race end**: the race ends on the tick the player crosses the line on the
  final lap. AI cars that already crossed the line keep their finish time; AI
  cars still running are classified by current running order and shown with a
  lap gap (`+1 lap`, `+2 laps`, ...). The race state then freezes until the
  player leaves the results screen.
- Finish times and lap times are milliseconds from lights out (AI finish time =
  race tick of the final-lap crossing × 2 ms), so the sum of the player's lap
  times equals the player's finish time. The fastest lap is the lowest best lap
  across all six cars.

## Start sequence

| Phase | Timing | What happens |
| --- | --- | --- |
| Pre-start | 5.000 s (2,500 ticks) before the first light | Free-revving launch window. Banner shows `PRE-START 4.9s`, five unlit lights and the scheme's launch guidance |
| Red lights | Lights 1 to 5 switch on at 5.000, 6.000, 7.000, 8.000 and 9.000 s (500 ticks apart) | `RED LIGHTS n OF 5`; the five glyphs light red one per second |
| Hold | Seeded 0.5–2.5 s after the fifth light (`LIGHTS_HOLD_MIN_S`..`MAX_S`) | All five lights stay red; hold length comes from the session seed |
| Lights out | 9.5–11.5 s after the session starts | Race clock starts at zero; HUD flashes `LIGHTS OUT` for 2 s |

Measured (seed 130): lights on at ticks 2,500 / 3,000 / 3,500 / 4,000 / 4,500
(5.000–9.000 s), lights out at tick 4,831 (9.662 s, hold 331 ticks = 0.662 s).
Seeds 130–137 give holds between 0.5 and 2.5 s and differ from each other.

### Advanced manual launch

The Brake key is the clutch and the Throttle / Half throttle keys set the
revs while the clutch is held. The engine revs freely from idle 4,000 rpm
towards 13,800 rpm on full throttle, 9,500 rpm on half throttle, or back to
idle with no throttle (`LAUNCH_REV_TAU_S = 0.35` s). The clean launch window is
**8,500–11,800 rpm** (`LAUNCH_OPTIMAL_LOW_RPM`..`HIGH_RPM`).

- Hold Brake (clutch in) during the pre-start window and lights; throttle revs
  the engine. Releasing Brake releases the clutch and launches the car. If
  Brake is never pressed, the clutch releases automatically at lights out with
  the revs reached so far.
- Releasing Brake **after the third red light and before lights out** launches
  early: the car moves, and the move is recorded as a **jump start**
  (`RaceSnapshot::jump_start`, `jump_start_tick`). Moving before the third
  light is not flagged until the third light is on; the test releases the
  clutch just after the first light (tick 2,561): the car is moving for almost
  a second before the third light, and the jump start is recorded at tick
  3,500, the tick the third light switches on. The start HUD shows
  `JUMP START - +5s penalty at lights out.` once it is recorded. Race control
  serves the **+5 s jump-start penalty at lights out** (see
  [Track limits, penalties and race control](#track-limits-penalties-and-race-control))
  and resets the lap clock at lights out.
- Launch outcome from the revs at clutch release:

| Revs at release | Outcome | Effect | Measured speed at 1 / 2 / 3 / 5 s after lights out |
| --- | --- | --- | --- |
| 8,500–11,800 rpm (half throttle holds 9,500) | Clean | None | 25.9 / 54.4 / 92.9 / 120.1 km/h |
| Above 11,800 rpm (full throttle revs to 13,800) | Over-rev | Rear grip × 0.70 for 0.8 s (`LAUNCH_WHEELSPIN_TIME_S`), `launch_wheelspin` flag | 16.6 / 42.5 / 76.7 / 120.1 km/h |
| Below 8,500 rpm (no throttle: 4,000) | Bog | Engine torque × 0.55 for 0.7 s (`LAUNCH_BOG_TIME_S`), `launch_bog` flag | 17.6 / 44.6 / 79.5 / 120.1 km/h |

The bog lasts 349 flagged ticks and the over-rev grip loss 400 ticks; both
clear before 5 s, when all three launches reach about 120 km/h under full
throttle. Advanced has no traction control, so a full-throttle getaway still
spins the rear tyres normally (the `WHEELSPIN` flag) even after a clean launch.

### Beginner assisted launch

Beginner's `launch_assist` holds the car, holds optimal launch revs (10,500
rpm) and releases the clutch automatically at lights out. The player only
holds throttle (W); Brake is ignored during the start and a Beginner can never
jump start. Measured: 10,500 rpm in the optimal band before lights out, speed
0 km/h for the whole start, then 27.6 / 70.3 / 108.8 / 200.5 km/h at 1 / 2 / 3 /
5 s after lights out with zero bog or over-rev ticks.

### AI start

AI cars wait for a reaction delay after lights out before releasing the
clutch: Rookie 0.36 s, Pro 0.24 s, Expert 0.17 s, Legend 0.11 s plus a seeded
0–0.04 s spread per driver, then launch cleanly. In the frozen 130 seed Pro
race cars are still stationary on the lights-out tick and all are moving more
than 25 km/h two seconds later.

## AI drivers

Each AI car is a Spec car stepped through the same `Car::step` physics as the
player. The controller chooses pedals, front-wheel steering angle (pure
pursuit, 0.45 s lookahead clamped to 7–24 m, clamped to the grip-limited
lock), gear shifts (automatic thresholds 12,500 rpm up / 7,000 rpm down, same
as the Beginner automatic gearbox) and the Active Aero mode. AI cars run with
traction control and ABS (ABS is cut for the 0.30 s lock-up mistake pulse).

- **Line**: the track pack racing line offset scaled by 0.85 (`AI_LINE_USAGE`,
  tuned inside the full line so a clean lap never clips the edge), clamped to
  the tarmac edge minus 0.6 m and at least 2.0 m from barriers
  (`AI_BARRIER_CLEARANCE_M`, which only clamps Monaco's narrow sections; the
  other four circuits' lines are unchanged).
- **Speed target**: the track pack racing-line speed profile at the current
  station (with 0.05 s of braking lookahead) multiplied by the car's real grip
  factor (Compound × Weather preset × Tyre wear × surface) and the driver's
  pace. Active Aero opens Straight Mode automatically on full throttle inside a
  Straight Mode zone and closes on braking, lifting or leaving the zone.
- **Pace**: difficulty base pace × (1 + per-driver seeded offset + seeded lap
  form) × any active mistake penalty. Nothing in the controller reads the
  player's position or gap: there is **no rubber-banding**.

| AI difficulty | Base pace (share of pack profile) | Lap form spread (±) | Mistake chance per car per lap | Reaction delay (s) |
| --- | ---: | ---: | ---: | ---: |
| Rookie | 0.655 | 2.5 % | 32 % | 0.36 |
| Pro | 0.710 | 1.2 % | 18 % | 0.24 |
| Expert | 0.745 | 0.6 % | 8 % | 0.17 |
| Legend | 0.770 | 0.15 % | 1 % | 0.11 |

**Measured (Monza, Short, Dry, seed 130, five AI cars, player parked on the
grid; all five cars completed 3 laps on Soft tyres):**

| AI difficulty | Mean best lap | Lap-2 spread across the five cars | Small mistakes (3 laps) | Fastest lap | Tyre wear after 3 laps |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rookie | 127.972 s | 3.812 s | 5 | 126.752 s | 60.1–61.2 % |
| Pro | 118.933 s | 1.626 s | 2 | 118.136 s | 64.1–66.0 % |
| Expert | 113.570 s | 0.946 s | 2 | 113.132 s | 66.8–68.4 % |
| Legend | 110.306 s | 0.810 s | 0 | 109.906 s | 68.6–70.2 % |

Pace (mean best lap) and consistency (lap-2 spread and mistake count) both
order Rookie < Pro < Expert < Legend.

### No rubber-banding

- Controller check: the same AI car run for 1 s with no other car, with a
  player 80 m behind, and with a player 200 m ahead produces bit-identical
  position, speed, gear and target speed; only nearby cars (alongside or in
  the following window) enter the controller.
- Race check: with the same seed 130, the five AI cars' flying lap 2 differs
  by **4–8 ms** between a race where the player stays parked on the grid and a
  race where the player starts from pole and races ahead at the front (Castell
  118.372 vs 118.376 s, Vale 118.136 vs 118.140 s, Brandt 119.762 vs 119.766 s,
  Okafor 118.882 vs 118.888 s, Mendez 119.514 vs 119.522 s). AI ahead of the
  player are not slowed down and AI behind are not sped up.

### Small mistakes

On each new lap the seeded RNG draws the lap form and, with the difficulty's
chance, at most one planned mistake at a corner entry:

- **Running wide** (3.0 s): pace × 0.93 and an extra 0.45 m towards the outside
  of the corner.
- **Lock-up** (2.5 s): for the first 0.30 s the AI applies full brake with ABS
  cut (front wheels lock), then runs at pace × 0.96 for the rest.

Mistakes never take the car off the track in the measured races (0 off-track
ticks for every difficulty).

### Side-by-side, following and overtaking

Avoidance works in **lane space** (lateral offset from the racing line), so
two cars whose lanes are 2.2 m apart stay a car's width apart along the whole
racing line, including through a chicane where the line itself sweeps across
the track.

- **Side by side**: within 5.6 m along the track and closer than 2.2 m
  laterally (`CAR_KEEP_WIDTH_M`), an AI steers to keep 2.2 m from the other
  car, staying on the side it is already on when there is room. The avoidance
  offset moves at up to 8 m/s. Measured: a car placed 1.0 m from a car pacing
  alongside moves away and settles at a lateral gap of at least 2.1 m.
- **Following**: behind a car in the same lane within 40 m, the speed target
  is capped to the speed that can close the 8 m centre-to-centre gap at
  16 m/s². This keeps the pack clean through heavy braking zones.
- **Overtaking on straights**: when within 45 m of a slower car in the same
  lane and faster by more than 1.5 m/s, the AI picks the side with more room
  and holds it while the pass fits before the next corner entry (estimated
  closing distance `speed × (gap + 25 m) / speed difference` must be less than
  the distance to the next corner). A started pass that is not yet alongside
  is abandoned 150 m before the corner, so cars tuck back in behind rather
  than arriving side by side at a chicane. Measured: on the Monza start
  straight a car 30 m behind a slower car completes the pass with at least
  2.0 m lateral gap alongside; 30 m before Turn 1 it stays on the racing line
  (less than 1.0 m lateral offset) and holds behind the slower car.

### Wet pace and Tyre wear

- **Light rain** (Pro, seed 130, intermediates for all cars): every AI car
  completes 3 clean laps with 0 off-track ticks, no contacts and no Aero
  damage. Lap 1 162.4–164.6 s, lap 2 160.8–163.1 s, lap 3 162.6–165.7 s, best
  laps 160.8–162.8 s against 118.1–119.8 s in Dry; Tyre wear after three wet
  laps is 40.5–41.4 % (about 14 % per lap). The grip factor (Compound × weather
  × Tyre wear) is the only speed change.
- **Tyre wear lowers pace in a dry race**: on Soft tyres the worn third lap is
  slower than the clean second lap for every Pro car (1.16–3.41 s slower:
  e.g. K. Vale 118.136 s → 120.870 s), and all cars also use Straight Mode
  Active Aero on the Monza straights.

## AI pit stops

- **Request**: an AI car requests a pit stop as soon as its Tyre wear reaches
  the high-wear threshold (**50 %**, `HIGH_WEAR_THRESHOLD`). It does not pit
  on its final lap (`laps_completed + 1 < total_laps` at pit entry), so a
  3-lap Short race never has a pointless last-lap stop.
- **Approach and lane**: from 140 m before the pit entry the AI steers for the
  pit lane path, slowing on a `sqrt(limit² + 2 × 9.0 × distance)` profile to
  the circuit limit (80 km/h), then follows the lane centre with 0.45 s
  lookahead and brakes for its box on `sqrt(2 × 8.0 × distance_to_box)`,
  capped at the limit.
- **Boxes**: AI cars use pit boxes 11–15 (the player's default box is 10).
  The first AI to start its approach takes the highest free box (15, the
  furthest down the lane), the next takes 14 and so on, so every later arrival
  stops before reaching an earlier car's box and nobody has to pass a stopped
  car in the narrow lane.
- **Stop**: stationary for 2.000 s (1,000 ticks; the hold brake is 0.45, below
  the 0.5 reverse-engagement threshold), then fits a fresh Compound and
  repairs Aero damage. Fresh Compound rule (`ai_fresh_compound`): in Dry,
  **Soft when two laps or fewer remain**, otherwise **Medium**; in Light rain
  or Heavy rain intermediates or wets (forced by the Weather preset).
- **Release**: follows the lane to its end at the 80 km/h limit and rejoins the
  circuit at the pit exit.

**Measured (Monza, Standard 5 laps, Pro, seed 130, AI on Medium tyres):** all
five cars enter the pit lane on lap 4 at 53.2–53.5 % Tyre wear (race clock
483.6–487.8 s), stop in boxes 15, 14, 13, 12 and 11 in arrival order, each for
exactly 2.000 s, leave with fresh Soft tyres at 0.0 % wear and rejoin at
79 km/h at the exit station (s = 119 m). Lap 4 takes 144.6–146.0 s against
119.9–121.6 s on lap 2: a pit loss of **23.3–26.0 s** on the lap. After the
final lap Tyre wear is 21.9–23.8 %; 0 contacts, 0 off-track ticks and no Aero
damage.

## Car-to-car contact

Each car is modelled for contact as three circles along its heading (radius
1.0 m, offsets −1.8, 0 and +1.8 m, so about 5.2 m long and 2.0 m wide). For
every overlapping pair on the circuit the race separates the cars by the
penetration depth, applies a near-inelastic impulse along the contact normal
(restitution 0.1, equal masses) and applies Aero damage above the 3 m/s impact
threshold to both cars. Cars in the pit lane are excluded. In the clean races
above every car records **0 contacts**. The player never leaves their car
unsteered into an AI in those tests; the model only pushes cars apart and
never changes grip or power.

## Track limits, penalties and race control

Every penalty is **race time added at the end**: each car carries a total
`penalty_ms`, its **final time** is `final_time_ms = finish_time_ms +
penalty_ms`, and the results order finished cars by final time. The player
and the five AI cars follow the same rules and receive the same penalties.
The penalty amounts and notice length are constants beside their definitions
in `crates/engine/src/race.rs`; the standard amounts come from the spec's
Penalties rules.

### Out-of-track detection and the track-limit boundary

A car is out of track when **no part of the car touches the track-limit
boundary or the track inside it** (`TrackModel::car_touches_track` in
`crates/engine/src/track.rs`). The car body is the same three circles used
for car-to-car contact: radius 1.0 m (`TRACK_LIMIT_CAR_RADIUS_M`) at 1.8 m
ahead, at and 1.8 m behind the car centre (`TRACK_LIMIT_CAR_OFFSET_M`), so
about 5.2 m long and 2.0 m wide. Each circle is projected onto the centreline
and touches the track when its lateral gap past the `track_limit_boundary`
edge (the pack width profile, validated to within 0.05 m of the stored
boundary points) is 1.0 m or less. A car in the pit lane corridor is never
off track.

Measured on Monza (headless test, station s = 300 m, left and right
half-widths about 7.25 m, car aligned with the track):

| Car centre lateral offset | `off_track` | Meaning |
| --- | --- | --- |
| Centreline, or 0.5 m inside the edge | false | On track |
| 0.99 m past the left edge | false | Part of the car still overlaps the boundary |
| 1.00 m past the left edge | false | Car just touches the boundary (counts as on track) |
| 1.01 m past the left edge | true | No part of the car touches the track or boundary |
| 1.00 m past the right edge | false | Car just touches the right boundary |
| 1.02 m past the right edge | true | Fully outside the right boundary |
| Sideways car, centre 2.75 m past the left edge | false | Tail still touches the boundary |
| Sideways car, centre 2.90 m past the left edge | true | Whole body outside |

### Timed sessions: lap invalidation

In timed sessions (Time Trial, and Qualifying later) any out-of-track tick
invalidates the current lap. `SessionSnapshot::lap_invalid` is true from the
first off-track tick until the lap ends; on the line the lap is recorded as
`last_lap_ms` with `last_lap_invalid = true`, but it **never** becomes
`best_lap_ms`, never sets a best sector time and never updates the live-delta
best-lap trace. A record or Ghost can therefore only come from a lap with
`last_lap_invalid == false`. The Time Trial HUD flags row shows
`LAP INVALID` while the current lap is invalid and `LAST LAP INVALID` after an
invalidated lap (the last-lap time turns red). In a race lap invalidation is
off: excursions become track-limit strikes instead.

Measured (headless Monza test): a clean scenario lap (30 m before the line)
becomes the best lap; a faster scenario lap (10 m before the line) that
leaves the right edge before the line and crosses it off track reports
`last_lap_invalid = true`, keeps `best_lap_ms` equal to the earlier valid lap
and keeps `lap_invalid = true` on the new lap while the car is still outside
the boundary.

### Race track limits: warning, then +5 s from the third strike

In a race each new excursion from on track to out of track is one **strike**
(a rising edge; staying off track for many ticks is still one strike, and the
car must return on track before another strike counts):

| Strike | What happens | HUD notice |
| --- | --- | --- |
| 1st | Warning only, 0 s | `TRACK LIMITS WARNING` |
| 2nd | No time added | none |
| 3rd and every later strike | +5 s (`TRACK_LIMITS_PENALTY_MS`) | `+5s TRACK LIMITS` |

`RaceCarSnapshot::track_limit_strikes` exposes each car's strike count. The
rule applies to the player and AI cars alike.

### Pit-lane speeding: +5 s on dedicated lane tarmac

Pit speeding is measured only while the car is **in the pit lane**
(`pit_phase != OnTrack`, or an AI car in `InLane`/`Stopped`/`Released`), its
centre is **off the track ribbon** inside the pit corridor (the dedicated pit
lane tarmac past the entry overlap, i.e. after the pit entry limiter line),
and its speed is above the circuit's `pit_lane.speed_limit_kmh` (80 km/h on
every shipped pack) plus `PIT_SPEEDING_TOLERANCE_KMH = 1.0` km/h, so above
81.0 km/h. The entry-overlap exclusion keeps a car that is still braking on
shared track tarmac from counting. **Beginner's Pit Assist is exempt**: it
owns the throttle and brakes automatically in the lane, so a Beginner is
never penalised for Pit Assist's speed settling. Advanced drivers and AI cars
are penalised. One speeding episode adds **+5 s**
(`PIT_SPEEDING_PENALTY_MS`) once; the flag clears when the car comes back to
or below the threshold or leaves the lane, so a second later episode adds
another +5 s.

Measured (headless Monza tests, lane station 200 m): Advanced at 110 km/h on
dedicated lane tarmac gets `+5s PIT SPEEDING` once and keeps 5,000 ms over
the next 5 ticks; Advanced at 70 km/h gets nothing; Beginner Pit Assist
entering at 110 km/h gets nothing (exempt); an AI car at 110 km/h gets the
same +5 s once. A clean Beginner Pit Assist stop peaks at or below 80.6 km/h
off the track ribbon, and a clean five-lap Pro race with all five AI cars
pitting ends with 0 penalties and 0 track-limit strikes for every AI car.

### Collisions: +5 s, or +10 s for a heavy hit

Every new contact episode between a pair of cars on the circuit (the first
tick two bodies overlap after not overlapping, with a 1.0 s
`CONTACT_PENALTY_COOLDOWN_TICKS` cooldown between penalised episodes for the
same pair) is a collision:

- The **car at fault** is the one with the larger speed towards the other at
  impact (`approach = velocity · contact normal`); a tie goes to the higher
  car index. Being hit does not add time to the innocent car.
- **+5 s** (`COLLISION_PENALTY_MS`, `+5s COLLISION`) for a normal hit.
- **+10 s** (`HEAVY_COLLISION_PENALTY_MS`, `+10s HEAVY COLLISION`) when the
  closing speed is at least 12.0 m/s (`AERO_DAMAGE_HEAVY_IMPACT_MS`, the same
  heavy-impact threshold as Aero damage).

Measured (headless Monza): a player closing at 5 m/s gets +5 s and at 20 m/s
gets +10 s while the struck AI car gets nothing; an AI car closing at 5 m/s
on the stationary player gets +5 s and at 20 m/s gets +10 s while the player
gets nothing.

### Jump start and reset to track

- **Jump start +5 s** (`JUMP_START_PENALTY_MS`): recorded as before after the
  third red light, served at lights out with the notice ticked at lights out.
- **Reset to track +5 s** (`RESET_TO_TRACK_PENALTY_MS`): pressing the reset
  key (`R` in Advanced) during a race adds +5 s of race time with a
  `+5s RESET TO TRACK` notice. Race cars do not also add the 5 s to the lap
  time (Time Trial keeps its lap-time reset penalty).

Measured: a jump start from pole adds 5,000 ms at lights out with a
`JUMP START` notice whose tick equals the lights-out tick and expires from
the HUD after 4.0 s while the 5,000 ms stays; a reset adds 5,000 ms race
time without adding 5 s to the player's lap clock.

### HUD notices and results

- Race control posts a `PenaltyNotice { kind, car, time_ms, tick }` for every
  warning or penalty. `RaceSnapshot::current_notice()` returns it for
  `PENALTY_NOTICE_MS = 4.0 s`. Both Textmode and the 3D view's race HUD draw
  the notice first in the flags row: `TRACK LIMITS WARNING`, `+5s TRACK
  LIMITS`, `+5s PIT SPEEDING`, `+5s JUMP START`, `+5s COLLISION`,
  `+10s HEAVY COLLISION`, `+5s RESET TO TRACK`. An AI car's notice carries
  its driver name, for example `+5s K. Vale PIT SPEEDING`.
- The results screen uses `final_time_ms` for the winner's total time and the
  gaps to the winner, and has a `PEN` column showing each car's total time
  added (`+5s`, `+10s`, or `-`). Unfinished cars still show their lap gap;
  their penalty total is still shown in `PEN`.
- Fastest lap and lap times stay raw lap times; penalties are added to the
  final race time only.

Measured (headless final-lap diagnostic race, Beginner from last): T. Okafor
finishes before the player; three track-limit strikes add +5 s to T. Okafor,
so its final time moves behind the player and the player is classified ahead
of it. The results order equals the order of `final_time_ms`.

## Results screen

When the player crosses the line on the final lap the 3D view image is deleted
(if one was showing) and the results screen is drawn in terminal text:

- Header: `130R - Quick Race - Results`, the Player profile name, circuit,
  Race distance with lap count, AI difficulty and Weather preset.
- Columns: `POS`, `DRIVER`, `TIME / GAP`, `BEST LAP`, `TYRE`, `STOPS`, `PEN`.
  The winner shows final total time including penalties; other finishers show
  the gap to the winner (`+0.812 s`); unfinished AI cars show `+1 lap`,
  `+2 laps`, ... and `-:--.---` for best lap; `PEN` shows the total penalty
  (`+5s`, `+10s` or `-`); the player's row is marked with `>`.
- Fastest lap line with the driver name and time.
- Enter, Esc or Q returns to the main menu (Ctrl-C quits the app).

## Display

- **Textmode**: the track map draws AI cars as heading arrows in their team
  colours (blue, orange, green, purple, teal) and the player in bright yellow
  bold on top; the five HUD rows show title, telemetry, position, lap counter,
  race clock, last/best lap, gap, Tyres, battery, brake bias, Aero damage,
  weather, sectors, delta and flags (`LIGHTS OUT`, `JUMP START`, `FINAL LAP`,
  `BOGGED DOWN`, `OVER-REV SPIN`, plus the shared `REVERSE` and Advanced
  `SHIFT UP` cues). During the pre-start window and lights a
  centred banner shows the countdown or lit-light count, five light glyphs
  (`●` red for lit, `○` dim for unlit), the scheme's launch guidance and the
  rev status (`OPTIMAL`, `OVER-REV`, `LOW REVS`).
- **3D view**: all six cars are rendered every frame (seven instances each:
  body, four wheels, front and rear wing flaps). The player's car uses team
  palette 0 with the bright yellow marker; each AI car uses its team palette.
  Front wheels of every car (player and AI) steer toward the steering side
  (the simulation's positive-left angle is flipped once into the render
  frame's positive-right `CarVisual::steer_rad`), wheels spin at each car's
  speed, and wing flaps ease between Corner Mode and Straight Mode per car.
  The top five HUD rows show
  the start HUD during the start sequence and the race HUD once the race is
  running; the bottom rows keep the camera/pause status and key hints. If the
  terminal is too small, has no GPU or refuses every frame medium, the same
  race runs in Textmode.
- **Sound**: the audio thread reads the player's `SessionSnapshot` exactly as
  in Time Trial (engine note, whine, tyres, wind, kerbs, rain; Sound on/off
  and Volume from Settings).

## Tests

- Headless session boundary (`crates/engine/tests/race.rs`, 15 tests):
  `five_red_lights_switch_on_one_per_second_with_a_seeded_hold_then_go_out`,
  `advanced_manual_launch_clean_revs_beat_over_rev_and_bogged_starts`,
  `beginner_launch_assist_and_jump_start_detection`,
  `quick_race_setup_rules_for_distances_compounds_grid_and_seed`,
  `five_ai_complete_a_clean_three_lap_monza_race_on_pro`,
  `ai_pace_respects_wet_weather_and_forced_intermediate_compounds`,
  `difficulty_orders_rookie_and_legend_pace_and_consistency`,
  `difficulty_orders_pro_and_expert_pace_and_consistency`,
  `ai_tyre_wear_passes_the_threshold_then_pits_for_fresh_soft_compounds`,
  `ai_racing_is_never_adjusted_to_the_players_position`,
  `identical_seeds_reproduce_identical_ai_behaviour`,
  `positions_race_end_and_classification_follow_the_rules`,
  `ai_keeps_a_cars_width_when_side_by_side`,
  `ai_overtakes_a_slower_car_on_the_straight_and_holds_back_into_a_corner`,
  `ai_pace_does_not_depend_on_the_players_position_along_the_track`.
- Headless track limits and penalties (`crates/engine/tests/penalties.rs`,
  9 tests): `out_of_track_fires_only_when_no_part_of_the_car_touches_boundary_or_track`,
  `timed_session_invalidates_out_of_track_laps_and_never_makes_them_best`,
  `race_track_limits_warn_on_the_first_strike_and_penalise_from_the_third`,
  `pit_speeding_adds_five_seconds_once_per_overspeed_episode_and_exempts_pit_assist`,
  `jump_start_adds_five_seconds_at_lights_out_with_a_notice`,
  `collisions_add_five_seconds_or_ten_for_a_heavy_hit_to_the_car_at_fault`,
  `reset_to_track_key_adds_five_seconds_of_race_time_and_a_notice`,
  `ai_cars_receive_track_limit_strikes_and_time_penalties_like_the_player`,
  `penalties_are_added_to_final_times_and_reorder_the_results`.
- Terminal boundary, Textmode (`crates/cli/tests/terminal.rs`):
  `quick_race_setup_lists_and_changes_every_option`,
  `quick_race_beginner_textmode_shows_lights_race_hud_and_results` (setup,
  pre-start banner, pause/resume, five lights, race HUD, final lap, results)
  and `quick_race_advanced_reset_shows_penalty_notice_and_results_penalty`
  (Advanced reset key: `+5s RESET TO TRACK` HUD notice and `PEN +5s` on the
  player's results row).
- Terminal boundary, 3D view with the fake Kitty terminal
  (`crates/cli/tests/view3d.rs`):
  `three_d_view_quick_race_shows_grid_lights_six_cars_hud_and_results`
  (Advanced manual launch with clutch/half throttle through the red lights,
  `OPTIMAL` revs, race HUD, six-car frames, `+5s RESET TO TRACK` HUD notice
  after pressing R, image deletion, results screen with the `PEN` column).
- Diagnostic hooks (debug builds only): `130R_RACE_FINAL_LAP=1` starts every
  car on its final lap so the results screen appears a few seconds after
  lights out; `130R_RACE_SEED=<u64>` chooses the session seed.

## Known limits in this version

- Penalties are added immediately to the penalty ledger and served as time
  added to the final race time; there is no separate penalty lap or in-race
  pit-box serving. `RaceSession::place_player` and `RaceSession::place_ai_car`
  are scenario setup helpers for tests and diagnostic hooks.
- Jump starts are recorded from the third red light and penalised at lights
  out. AI cars wait for their reaction delay and never jump start.
- AI drivers use automatic gears, Active Aero, traction control and ABS; they
  do not press Boost or Overtake Mode, and they do not defend a pass beyond
  keeping a car's width when alongside.
- There is no AI radio, blue flags, team orders or weather change during a
  race. Weather is fixed for the session.
- The AI line keeps a 2.0 m barrier clearance (which only changes the Monaco
  line); the other four circuits' full lines are used at 85 %.
