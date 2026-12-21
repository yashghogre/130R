# Quick Race, team roster, race start and AI drivers

This note documents **Quick Race**: the setup screen, the fictional team
roster, the 20-car grid (the player plus 19 AI cars), the five-red-light start
(Advanced manual launch and Beginner assisted launch), jump-start detection,
the AI drivers with their four AI difficulty presets, AI pit strategy,
positions, race-end classification, track limits, race penalties and the
results screen. It works in both the **3D view** and **Textmode**.

The same `RaceSession` engine also runs human-only live races
(`RaceSession::new_live`: 2–8 humans, zero AI cars, one production `Session`
per seat, distinct pit boxes, a 60 s finish grace cap and DNF classification).
Quick Race, Grand Prix and Career keep the solo 1-human + 19-AI composition
documented here; live race rules belong to the multiplayer documentation.

Rules come from the spec's Simulation contract and Sessions/rules sections and
the design research report (`.devlocal/research/terminal-f1-game-design.md`
§1.3 and §5.2: 5 s pre-start rev window, five red lights one per second,
seeded hold, jump start for moving after the third light, grid slots behind the
line). **Every number marked tuned below is game balance and is defined beside
its constant in `crates/engine/src/race.rs`, `crates/engine/src/ai.rs`,
`crates/engine/src/car.rs`, `crates/engine/src/roster.rs` or
`crates/engine/src/session.rs`.** Measured values come from the headless tests
in `crates/engine/tests/race.rs` and the same scripted probes on Monza, seed
130, 4 substeps (2 ms ticks), unless a row says otherwise. Career rounds run
this same 20-car race, Qualifying shootout, penalties and results table with
the Career's locked settings and drawn weather preset; see
[career.md](career.md).

## Quick Race setup

Main menu → **Quick Race** opens one setup screen. Up/Down moves, Left/Right
changes the highlighted row (wrapping), Enter starts the race from any row and
Esc goes back. The Player profile name is shown on the setup, race title,
results screen and in the player's HUD title as `Yash (Team name)`.

| Row | Choices | Default |
| --- | --- | --- |
| Circuit | Monza, Buddh, COTA, Suzuka, Monaco | Monza |
| Scheme | Beginner, Advanced | Beginner |
| Race distance | Short (3 laps), Standard (5 laps), Full (official lap count) | Short |
| AI difficulty | Rookie, Pro, Expert, Legend | Pro |
| Weather preset | Dry, Light rain, Heavy rain | Dry |
| Starting Compound | Soft, Medium, Hard in Dry; forced Intermediate or Wet in rain | Medium |
| Team | the ten fictional teams; shows the team name and its AI teammate | Asterion Motorsport (teammate M. Quintero) |
| Grid slot | 1 (pole) to 20 (last) | 20 (last) |

Official lap counts for **Full** (`official_lap_count` in `race.rs`): Monza 53,
Suzuka 53, Monaco 78, COTA 56, Buddh 60.

- The player takes seat 0 of the chosen team (the Player profile name replaces
  that seat's fictional driver in every result and HUD). The team's seat 1
  driver is the AI teammate and the other nine teams field both cars: 18 AI
  drivers, **19 AI cars** and a 20-car grid.
- The player takes the chosen grid slot; the 19 AI cars fill the remaining
  slots by pace order (difficulty base pace plus the seeded per-driver pace
  offset ±0.2 % and a seeded grid variation ±0.3 %, `AI_GRID_VARIATION`). The
  grid order therefore changes with the session seed and with the chosen team.
- Dry starting Compounds: **Short → Soft** for every AI car; **Standard and
  Full → Medium**. Light rain fits intermediates and Heavy rain fits wets for
  every car; the player's dry choice is ignored in rain. The player's dry
  Starting Compound is fitted as chosen.
- The session seed is `130R_RACE_SEED` when set (used by the terminal tests),
  otherwise 130. Identical seeds and inputs reproduce identical race state.

## Fictional team roster

`crates/engine/src/roster.rs` holds the ten teams and 20 named drivers. Names,
teams, sponsors and colours are invented for 130R: no real team, driver,
sponsor or F1/FIA mark appears. Every car is a Spec car; teams differ only in
name, driver names and livery colours. The roster is a reusable engine API:
`TEAMS`, `Team { name, drivers: [seat 0, seat 1], palette }`, `ai_field(team)`,
`selected_team(team)` and `clamp_team(team)` are public, and the Grand Prix
setup uses the same team picker and field builder ([grand-prix.md](grand-prix.md)).

| Team | Livery (palette index) | Seat 0 (player's seat) | Seat 1 (AI teammate) |
| --- | --- | --- | --- |
| Asterion Motorsport | red, white and gold (0) | A. Lindqvist | M. Quintero |
| Boreal Racing | blue, cyan and white (1) | D. Kowalski | K. Vale |
| Cinder Motorsport | orange, navy and white (2) | E. Ferreira | R. Mendez |
| Verdant Competition | green, lime and white (3) | J. Halvorsen | T. Okafor |
| Helios Racing | yellow, black and white (4) | P. Naidoo | C. Ibarra |
| Violet Aero Works | purple, pink and white (5) | B. Sorensen | L. Brandt |
| Tidewater Racing | teal, navy and white (6) | H. Tanabe | N. Castell |
| Alba Racing | white, red and navy (7) | O. Adeyemi | F. Kovac |
| Meridian Motori | silver, blue and white (8) | S. Varga | R. Delacroix |
| Onyx Competition | black, gold and silver (9) | Y. Takeda | T. Almeida |

The ten liveries are `TEAM_PALETTES` in `crates/cli/src/render/car.rs`
(primary, secondary, accent); each team's `palette` is 0–9 and every team has
a distinct primary/secondary/accent set. The player's car wears the chosen
team's livery plus the bright yellow driver marker; AI cars wear their own
team's livery in the 3D view and the ten matching inks (`team_ink`) in
Textmode, with the player's yellow arrow drawn on top.

## Grid, timing and positions

- Cars start on the grid **behind** the start/finish line on the packs' 20
  grid slots (8 m spacing and ±2.6 m lateral on Monza, Suzuka, COTA and Buddh;
  5 m spacing and ±2.0 m on Monaco). The first crossing after lights out is
  the **roll-off** from the grid to the line: it does not complete a lap and
  does not set a lap time. Lap 1 is timed from lights out to the next full-lap
  crossing, so a 3-lap race is the roll-off plus three full laps (the roll-off
  adds about 2 s to the race clock).
- **Running order** during the race: cars that have finished sort first by
  finish time; unfinished cars sort by laps completed and then by progress from
  the grid (station along the lap plus one lap once the roll-off crossing has
  happened, so progress never jumps back at the line). Car index breaks ties.
- **Gap to the car ahead** on the HUD is displayed for the player from progress
  distance divided by the player's current speed (the leader shows `LEADER`;
  a lapped car shows `+N LAP`).
- **Overtake Mode** in each human car receives its "car ahead" gap from live
  race positions: the nearest of the other cars ahead in progress (the 19 AI
  cars in a solo race, the other humans in a live race), in seconds at that
  car's current speed.
- **Race end**: in Quick Race, Grand Prix and Career the race ends on the tick
  the player crosses the line on the final lap. AI cars that already crossed
  the line keep their finish time; AI cars still running are classified by
  current running order and shown with a lap gap (`+1 lap`, `+2 laps`, ...).
  All 20 cars are classified. The race state then freezes until the player
  leaves the results screen. A live race instead ends when every human finishes
  or after the finish grace cap, with DNF cars classified last.
- Finish times and lap times are milliseconds from lights out (AI finish time =
  race tick of the final-lap crossing × 2 ms), so the sum of the player's lap
  times equals the player's finish time. The fastest lap is the lowest best lap
  across all 20 cars.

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
0–0.04 s spread per driver, then launch cleanly. With the 19-car field on
seed 130 Pro, every AI car is stationary on the lights-out tick and all 19 are
moving 2 s later (19–60 km/h; the staggered grid forms a short queue through
the first braking zone). The grid start trim keeps each follower at the 8.6 m
follow gap as the train stretches out.

## AI drivers

Each AI car is a Spec car stepped through the same `Car::step` physics as the
player. The controller chooses pedals, front-wheel steering angle (pure
pursuit, 0.45 s lookahead clamped to 7–24 m, clamped to the grip-limited
lock), gear shifts (automatic thresholds 12,500 rpm up / 7,000 rpm down, same
as the Beginner automatic gearbox) and the Active Aero mode. AI cars run with
traction control and ABS (ABS is cut for the 0.30 s lock-up mistake pulse).
Wall contact uses the same shared whole-car footprint resolver as the player
(`resolve_wall_contact` in `crates/engine/src/wall.rs`, 12 footprint points,
local centreline window), with no unconditional wall-off in the pit lane:
pit walls are skipped only at the computed pit-path openings or for a car
already on the pit side, so AI cars enter, stop, rejoin and serve pit stops
through the same openings as the player.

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

**Measured (Monza, Short, Dry, seed 130, 19 AI cars, player parked on the
grid; all 19 cars completed 3 laps on Soft tyres with 0 contacts, 0 off-track
ticks and 0 Aero damage):**

| AI difficulty | Mean best lap | Best-lap range | Lap-2 spread across 19 cars | Small mistakes (3 laps, 57 car-laps) | Tyre wear after 3 laps |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rookie | 129.592 s | 126.024–132.058 s | 5.706 s | 25 | 59.8–62.6 % |
| Pro | 119.587 s | 117.838–120.886 s | 2.908 s | 12 | 64.1–66.9 % |
| Expert | 114.285 s | 112.500–115.436 s | 2.936 s | 4 | 66.6–69.8 % |
| Legend | 111.240 s | 109.692–112.344 s | 2.652 s | 0 | 68.3–71.8 % |

Pace (mean best lap) and mistake count both order Rookie < Pro < Expert <
Legend clearly. On a 19-car grid the lap-2 spread is dominated by traffic
(Pro, Expert and Legend overlap at 2.65–2.94 s); Rookie's 5.71 s is still
clearly the least consistent, and the difficulty tests therefore assert pace
and mistakes for Pro/Expert and spread, pace and mistakes for Rookie/Legend.

### Full 20-car race (Monza, Short, Pro, seed 130, player parked)

All 19 AI cars finish 3 laps in **359.094–373.582 s** (P1 Y. Takeda, P2 B.
Sorensen, P3 R. Delacroix; the player is classified P20). Best laps
117.838–120.886 s; every lap lies in 117.838–129.776 s. Tyre wear after three
laps is 64.1–66.9 %; the 19 cars make 12 small mistakes across 57 car-laps;
all 19 use Straight Mode Active Aero on the Monza straights; the lowest
on-track speed after launch is 38.2 km/h (a lower-midfield car held up through
the Turn 1–2 braking zone); every car's worn third lap is more than 0.8 s
slower than its clean second lap; there are **0 contacts, 0 off-track ticks, 0
Aero damage and 0 pit stops**.

Other circuits under the same seed, Pro, Short, 19 AI parked-player run: all
19 cars finish in every case with 0 off-track ticks. Suzuka is clean (0
contact ticks). COTA records 4 contact ticks (4 cars with light Aero damage)
and Buddh 119 contact ticks (5 cars with light Aero damage) in isolated
mid-pack moments. Monaco records 2,950 contact ticks in the first four seconds
of the launch on its 5 m staggered grid (low-speed rubbing at 8–22 km/h, no
Aero damage, all 19 still finish 104.374–106.956 s best laps). These are
known limits of the 20-car start on the tightest grid and are listed at the
end of this note.

### No rubber-banding

- Controller check: the same AI car run for 1 s with no other car, with a
  player 80 m behind, and with a player 200 m ahead produces bit-identical
  position, speed, gear and target speed; only nearby cars (alongside or in
  the following window) enter the controller.
- Race check: with the same seed 130, all 19 AI cars' flying lap 2 differs by
  **at most 0.020 s** between a race where the player stays parked on P20 and
  a race where the player starts from pole and races ahead (no outliers above
  0.05 s; both races finish with 0 contacts). AI ahead of the player are not
  slowed down and AI behind are not sped up.

### Small mistakes

On each new lap the seeded RNG draws the lap form and, with the difficulty's
chance, at most one planned mistake at a corner entry:

- **Running wide** (3.0 s): pace × 0.93 and an extra 0.45 m towards the outside
  of the corner.
- **Lock-up** (2.5 s): for the first 0.30 s the AI applies full brake with ABS
  cut (front wheels lock), then runs at pace × 0.96 for the rest.

The run-wide offset is now part of the car's smoothed lateral offset and is
overridden by side-by-side avoidance, so a mistake never steers a car into a
car alongside. Mistakes never take a car off the track in the measured races
(0 off-track ticks for every difficulty and all 19 cars). The measured 3-lap
mistake totals are in the difficulty table above.

### Side-by-side, following and overtaking

Avoidance works in **lane space** (lateral offset from the racing line), so
two cars whose lanes stay separated keep a car's width apart along the whole
racing line, including through a chicane where the line itself sweeps across
the track.

- **Side by side**: within 5.6 m along the track and closer than **3.0 m**
  laterally (`CAR_KEEP_WIDTH_M`, raised from 2.2 m for the 20-car pack so
  yawed cars and staggered grid positions stay clear of the 2.0 m contact
  circle envelope), an AI steers to keep 3.0 m from the other car, staying on
  the side it is already on when there is room. The avoidance offset moves at
  up to 8 m/s. Measured: a car placed 1.0 m from a car pacing alongside moves
  away and settles at a lateral gap of at least 2.1 m (the test bound; the
  target is 3.0 m).
- **Following**: behind a car in the same lane within 40 m, the speed target
  is capped to the speed that can close the **8.6 m** centre-to-centre gap
  (`FOLLOW_GAP_M`, raised from 8.0 m so nose-to-tail cornering clearance holds
  on the 20-car pack) at 16 m/s². Inside the gap the cap eases off in
  proportion to the shortfall, matching the car ahead at exactly the gap (a
  grid slot is about a gap apart, so launches are not held back). On Monza
  this keeps the 20-car pack at 0 contacts through the first braking zone.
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

- **Light rain** (Pro, seed 130, intermediates for all 19 cars): every AI car
  completes 3 clean laps with 0 off-track ticks, 0 contact ticks and 0 Aero
  damage. Lap 1 160.7–175.0 s, lap 2 159.7–163.9 s, lap 3 161.9–166.2 s, best
  laps 159.7–163.4 s against 117.8–120.9 s in Dry; Tyre wear after three wet
  laps is 40.7–42.1 % (about 14 % per lap). The grip factor (Compound × weather
  × Tyre wear) is the only speed change.
- **Tyre wear lowers pace in a dry race**: on Soft tyres the worn third lap is
  slower than the clean second lap for every one of the 19 Pro cars (more than
  0.8 s slower: e.g. T. Okafor 117.978 s → 122.392 s), and all cars also use
  Straight Mode Active Aero on the Monza straights.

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
- **Boxes**: the player uses the default pit box 10; the 19 AI cars use every
  other box (`AI_PIT_BOX_SLOTS`: 1–9 and 11–20, 19 boxes). The first AI to
  start its approach takes the highest free box (20, the furthest down the
  lane), the next takes 19 and so on down to 1, so every later arrival stops
  before reaching an earlier car's box and nobody has to pass a stopped car in
  the narrow lane.
- **Stop**: stationary for 2.000 s (1,000 ticks; the hold brake is 0.45, below
  the 0.5 reverse-engagement threshold), then fits a fresh Compound and
  repairs Aero damage. Fresh Compound rule (`ai_fresh_compound`): in Dry,
  **Soft when two laps or fewer remain**, otherwise **Medium**; in Light rain
  or Heavy rain intermediates or wets (forced by the Weather preset).
- **Release**: follows the lane to its end at the 80 km/h limit and rejoins the
  circuit at the pit exit.

**Measured (Monza, Standard 5 laps, Pro, seed 130, 19 AI on Medium tyres):**
all 19 cars stop once on lap 4, entering the pit lane at 53.2–53.9 % Tyre
wear (above the 50 % threshold), each stationary for exactly 2.000 s (1,000
ticks), and leave on fresh Soft tyres. Lap 4 takes 145.290–147.402 s against
119.676–122.666 s on lap 2: a pit loss of **23.706–26.614 s** on the lap. After
the final lap Tyre wear is 22.2–24.8 %; all 19 finish, with 0 contacts, 0
off-track ticks and no Aero damage.

## Car-to-car contact

Each car is modelled for contact as three circles along its heading (radius
1.0 m, offsets −1.8, 0 and +1.8 m, so about 5.2 m long and 2.0 m wide). A
cheap centre-distance reject skips pairs farther apart than 5.6 m before the
circle test. For every overlapping pair on the circuit the race separates the
cars by the penetration depth, applies a near-inelastic impulse along the
contact normal (restitution 0.1, equal masses) and applies Aero damage above
the 3 m/s impact threshold to both cars. Cars in the pit lane are excluded.
`speed_kmh`/`contacts` counts each tick a car overlaps another car (so a
sustained rub adds many ticks). In the clean 20-car Monza and Suzuka races
above every car records **0 contacts**; the other circuits' counts are listed
in the 20-car race section.

## Track limits, penalties and race control

Every penalty is **race time added at the end**: each car carries a total
`penalty_ms`, its **final time** is `final_time_ms = finish_time_ms +
penalty_ms`, and the results order finished cars by final time. The player
and the 19 AI cars follow the same rules and receive the same penalties.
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
off the track ribbon, and a clean five-lap Pro race with all 19 AI cars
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

## Live multiplayer races

Live multiplayer races use the same race engine (`RaceSession::new_live`: 2 to
8 human seats, zero AI cars, lights, penalties, contacts, pits and
classification) and the same Textmode/3D race screens and results screen. The
player steps, lobby rules, host/join flow, Connection row, privacy notes and
measured numbers are in [multiplayer.md](multiplayer.md); the UI flow, live
HUD tag, leave confirmation and results mode `Multiplayer` are described in
[ui.md](ui.md#multiplayer-screens); live controls are in
[controls.md](controls.md#multiplayer-lobby-and-live-race-controls). The
shared frame source and transport seam are in `crates/cli/src/race_source.rs`
and `crates/cli/src/multiplayer.rs`.

On a client, own-car prediction draws and drives the viewer's own car from a
locally predicted `Session` while the host stays authoritative for every
other car, order, gaps, timing, penalties and results. On the host machine,
`HostInputDelay::Auto` delays the host's own input to match the clients'
measured lead. Live play never writes Records, Ghosts or Career progress;
there is no pause, a client who leaves or goes silent for 2 s is DNF, and the
host leaving ends the race for everyone.

## Results screen

When the player crosses the line on the final lap the 3D view image is deleted
(if one was showing) and the results screen is drawn in terminal text with the
Paddock shell (`crates/cli/src/race_ui.rs`, helpers in `paddock.rs`; see
[ui.md](ui.md#results-and-classification-screens)). The header carries the
`130R` wordmark, `Terminal Formula Racing`, the driver name, the session team
with its `■` colour swatch and `Sound: On` / `Sound: Off`. The panel title is
`Quick Race · Results · <Circuit>` (or `Grand Prix · Results · <Circuit>` /
`Career Round n/5 · Results · <Circuit>`).

- **Classification table:** columns `POS`, `DRIVER`, `TEAM`, `TIME / GAP`,
  `BEST LAP`, `TYRE`, `STOPS`, `PEN`. The winner shows final total time
  including penalties (`m:ss.mmm`); other finishers show the gap to the winner
  (`+0.812 s`); unfinished cars show `+1 lap`, `+2 laps`, ... and `-:--.---`
  when there is no best lap; `TYRE` is the Compound label; `PEN` shows the
  total penalty (`+5s`, `+10s` or `-`). The player's row shows the Player
  profile name and chosen team name, starts with `>` and is filled with the
  red Paddock selection highlight (bold white on deep red; xterm 160 in the
  256-colour fallback). Every AI row shows its driver and team name. Order,
  times, gaps and penalties come from the engine classification after
  penalties.
- **Summary card (wide, at least 108×22):** `RACE SUMMARY` beside the table
  with Circuit, Race distance + lap count, AI difficulty, Weather preset,
  `PODIUM` (top three with team colour swatches), `YOUR RACE` (Position, Gap,
  `Points: +N pts` in Career, `Tyre: <Compound> · N stops`, Penalty, Best lap)
  and `FASTEST LAP` (driver swatch, name and time). At 120×24 with wet tyres
  the full eight-column table and the 29-column card fit side by side; on a
  108-column terminal the table switches to `POS`, `DRIVER`, `TEAM`,
  `TIME / GAP`, `PEN` so the card keeps every line.
- **Narrow or short (including 80×24):** one open-bottom panel with the
  55-column table (`POS`, `DRIVER`, `TEAM`, `TIME / GAP`, `PEN`) and a
  21-column compact rail: `SUMMARY` (Race distance + laps, AI difficulty,
  Weather), `PODIUM`, `YOUR RACE` (Position, Gap, Tyre, Stops, Best lap,
  Penalty) and `FASTEST LAP`. Panel title, column header and all 20 rows fit
  the 22 body rows at 80×24 without scrolling; player name (up to 16
  characters) and 19-character team names are not truncated.
- **Footer:** `Press Enter to return to the main menu.   Esc/Q menu   Ctrl-C
  quit`. Enter, Esc or Q returns to the main menu (Ctrl-C quits the app).
- Resizing redraws the screen immediately (wide ↔ narrow, card ↔ rail); key
  release events are ignored. No Kitty graphics are sent from the results
  screen.

## Display

- **Textmode**: the track map draws the 19 AI cars as heading arrows in their
  ten team colours (`team_ink`: red, blue, orange, green, yellow, purple, teal,
  white, silver, gold) and the player in bright yellow bold on top; the five
  HUD rows show title (with Player profile name and chosen team), telemetry,
  position out of 20 (`POS 12/20`), lap counter, race clock, last/best lap,
  gap, Tyres, battery, brake bias, Aero damage, weather, sectors, delta and
  flags (`LIGHTS OUT`, `JUMP START`, `FINAL LAP`, `BOGGED DOWN`, `OVER-REV
  SPIN`, plus the shared `REVERSE` and Advanced `SHIFT UP` cues). During the
  pre-start window and lights a centred banner shows the countdown or
  lit-light count, five light glyphs (`●` red for lit, `○` dim for unlit), the
  scheme's launch guidance and the rev status (`OPTIMAL`, `OVER-REV`,
  `LOW REVS`).
- **3D view**: all 20 cars are rendered every frame (seven instances each:
  body, four wheels, front and rear wing flaps). The player's car uses the
  chosen team's palette with the bright yellow marker; each of the 19 AI cars
  uses its own team palette. Front wheels of every car (player and AI) steer
  toward the steering side (the simulation's positive-left angle is flipped
  once into the render frame's positive-right `CarVisual::steer_rad`), wheels
  spin at each car's speed, and wing flaps ease between Corner Mode and
  Straight Mode per car. The top five HUD rows show the start HUD during the
  start sequence and the race HUD once the race is running; the bottom rows
  keep the camera/pause status and key hints. If the terminal is too small,
  has no GPU or refuses every frame medium, the same race runs in Textmode.
- **Sound**: the audio thread reads the player's `SessionSnapshot` exactly as
  in Time Trial (engine note, whine, tyres, wind, kerbs, rain; Sound on/off
  and Volume from Settings).
- **Frame budget evidence**: measured with the release binary in the headless
  fake-Kitty PTY harness (`measured_probe_twenty_car_frame_budget` in
  `crates/cli/tests/view3d.rs`, `130R_AUTOSTART_RACE=1` running the default
  20-car Monza Quick Race): 230-frame runs held the default 960×540 tier at
  work p50/p95 0.66/2.53 ms and 1.47/3.25 ms (presented 60.2 fps); 900-frame
  runs covering lights out and the race start recorded p50/p95 0.75/1.30,
  2.56/3.45 and 2.91/5.43 ms, stepping up once from 960×540 to 1280×720
  (presented 60.0–60.1 fps; shared-memory transport). All p95 values are well
  inside the 16.7 ms budget; the worst single frame across runs was 10.04 ms.
  Real-terminal live 20-car 3D timing was not re-measured; see
  [3d-view.md](3d-view.md).

## Tests

- Headless session boundary (`crates/engine/tests/race.rs`, 18 tests):
  `five_red_lights_switch_on_one_per_second_with_a_seeded_hold_then_go_out`,
  `advanced_manual_launch_clean_revs_beat_over_rev_and_bogged_starts`,
  `beginner_launch_assist_and_jump_start_detection`,
  `quick_race_setup_rules_for_distances_compounds_grid_and_seed`,
  `fictional_roster_has_ten_teams_twenty_unique_drivers_and_distinct_colours`,
  `team_selection_fields_twenty_cars_in_the_chosen_team_livery`,
  `race_end_classifies_all_twenty_cars_with_driver_and_team_names`,
  `nineteen_ai_complete_a_clean_three_lap_monza_race_on_pro`,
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
  pre-start banner, pause/resume, five lights, race HUD, final lap, Paddock
  results with summary card, fastest lap and footer),
  `quick_race_advanced_reset_shows_penalty_notice_and_results_penalty`
  (Advanced reset key: `+5s RESET TO TRACK` HUD notice and `PEN +5s` +
  `Penalty: +5s` on the player's results row and summary),
  `quick_race_team_picker_sets_livery_teammate_and_excludes_the_players_seat_driver`
  (setup, team picker, pre-start banner, pause/resume, five lights, 20-car
  race HUD with names and team, final lap, results with all 20 rows and the
  chosen team swatch in the header),
  `narrow_80x24_race_results_show_all_twenty_rows_and_player_highlight`
  (whole 20-car classification and compact summary on 80×24, `>` marker and
  24-bit red highlight background, no Kitty graphics) and
  `narrow_256_colour_results_are_readable_and_use_the_colour_fallback`
  (256-colour fallback, xterm 160 highlight, no 24-bit escapes). Units in
  `race_ui.rs` cover layout, colours, long names, penalties, `-:--.---`, lap
  gaps, Career points and the 80×24 fit.
- Terminal boundary, 3D view with the fake Kitty terminal
  (`crates/cli/tests/view3d.rs`):
  `three_d_view_quick_race_shows_grid_lights_twenty_cars_hud_and_results`
  (Advanced manual launch with clutch/half throttle through the red lights,
  `OPTIMAL` revs, race HUD `POS 20/20`, 20-car frames, `+5s RESET TO TRACK`
  HUD notice after pressing R, image deletion, results screen with driver and
  team names and the `PEN` column), plus the ignored measured probe
  `measured_probe_twenty_car_frame_budget`.
- Diagnostic hooks (debug builds only): `130R_RACE_FINAL_LAP=1` starts every
  car on its final lap so the results screen appears a few seconds after
  lights out; `130R_RACE_SEED=<u64>` chooses the session seed.
  `130R_AUTOSTART_RACE=1` (release too) starts the default Monza Quick Race in
  the 3D view for the frame probe; pair it with `130R_BENCH_FRAMES` and
  `130R_FRAME_STATS`.

## Known limits in this version

- Penalties are added immediately to the penalty ledger and served as time
  added to the final race time; there is no separate penalty lap or in-race
  pit-box serving. `RaceSession::place_player` and `RaceSession::place_ai_car`
  are scenario setup helpers for tests and diagnostic hooks.
- Jump starts are recorded from the third red light and penalised at lights
  out. AI cars wait for their reaction delay and never jump start.
- On Monaco's tight 5 m staggered grid the 20-car launch produces low-speed
  contact ticks in the first seconds (2,950 contact ticks, no Aero damage, all
  19 finish); COTA (4) and Buddh (119) show a few isolated contact ticks while
  Monza and Suzuka record none. The AI does not yet hold grid lanes through a
  launch or brake for slower cars in adjacent lanes.
- AI drivers use automatic gears, Active Aero, traction control and ABS; they
  do not press Boost or Overtake Mode, and they do not defend a pass beyond
  keeping 3.0 m when alongside.
- There is no AI radio, blue flags, team orders or weather change during a
  race. Weather is fixed for the session.
- Real-terminal live 20-car 3D frame timing was not measured in kitty or
  Ghostty; only the headless fake-Kitty PTY frame-stat probe above and the
  Time Trial real-terminal baseline in [3d-view.md](3d-view.md) exist.
- Team selection is in Time Trial, Quick Race and Grand Prix; the Time Trial
  choice is saved in the Player profile and sets the player's livery
  ([time-trial.md](time-trial.md)). Grand Prix Qualifying and the race from
  the Qualifying grid are documented in [grand-prix.md](grand-prix.md).
