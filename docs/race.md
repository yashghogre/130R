# Quick Race, team roster, race start and AI drivers

This note documents **Quick Race**: the setup screen, the fictional team
roster, the 20-car grid (the player plus 19 AI cars), the five-red-light start
(Advanced manual launch and Beginner assisted launch), jump-start detection,
the AI drivers with their four AI difficulty presets, AI pit strategy,
positions, race-end classification and the results screen. It works in both
the **3D view** and **Textmode**.

Rules come from the spec's Simulation contract and Sessions/rules sections and
the design research report (`.devlocal/research/terminal-f1-game-design.md`
§1.3 and §5.2: 5 s pre-start rev window, five red lights one per second,
seeded hold, jump start for moving after the third light, grid slots behind the
line). **Every number marked tuned below is game balance and is defined beside
its constant in `crates/engine/src/race.rs`, `crates/engine/src/ai.rs`,
`crates/engine/src/car.rs`, `crates/engine/src/roster.rs` or
`crates/engine/src/session.rs`.** Measured values come from the headless tests
in `crates/engine/tests/race.rs` and the same scripted probes on Monza, seed
130, 4 substeps (2 ms ticks), unless a row says otherwise.

## Quick Race setup

Main menu → **Quick Race** opens one setup screen. Up/Down moves, Left/Right
changes the highlighted row (wrapping), Enter starts the race from any row and
Esc goes back. The Player profile name is shown on the setup, race title,
results screen and in the player's HUD title as `Yash (Team name)`.

| Row | Choices | Default |
| --- | --- | --- |
| Circuit | Monza, Buddh, COTA, Suzuka, Monaco | Monza |
| Scheme | Beginner, Advanced | Advanced |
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
`selected_team(team)` and `clamp_team(team)` are public, so the Grand Prix
setup (ticket 18) can use the same team picker and field builder.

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
- **Overtake Mode** in the player's car receives its "car ahead" gap from live
  race positions: the nearest of the 19 AI cars ahead in progress, in seconds
  at the player's current speed.
- **Race end**: the race ends on the tick the player crosses the line on the
  final lap. AI cars that already crossed the line keep their finish time; AI
  cars still running are classified by current running order and shown with a
  lap gap (`+1 lap`, `+2 laps`, ...). All 20 cars are classified. The race
  state then freezes until the player leaves the results screen.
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
  3,500, the tick the third light switches on. Ticket 15 adds the +5 s
  penalty; this ticket only records the offence and resets the lap clock at
  lights out.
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

## Results screen

When the player crosses the line on the final lap the 3D view image is deleted
(if one was showing) and the results screen is drawn in terminal text. The
layout is compact (header 3 lines + 20 rows + 1 footer = 24 lines) so a whole
20-car classification fits a 24-row terminal without scrolling:

- Header line 1: `130R - Quick Race - Results   Player: Yash   Team: Asterion
  Motorsport`.
- Header line 2: `Circuit: Monza   Race distance: Short (3 laps)   AI
  difficulty: Pro   Weather: Dry`.
- Header line 3: columns `POS`, `DRIVER`, `TEAM`, `TIME / GAP`, `BEST LAP`,
  `TYRE`, `STOPS`. The winner shows total time; other finishers show the gap
  to the winner (`+0.812 s`); unfinished AI cars show `+1 lap`, `+2 laps`, ...
  and `-:--.---` for best lap; the player's row is marked with `>` and shows
  the Player profile name and chosen team name. Every AI row shows its driver
  and team name.
- Footer: `Fastest lap: <driver>  <time>   |   Press Enter to return to the
  main menu.` (with the driver's name).
- Enter, Esc or Q returns to the main menu (Ctrl-C quits the app).

## Display

- **Textmode**: the track map draws AI cars as heading arrows in their ten
  team colours (`team_ink`: red, blue, orange, green, yellow, purple, teal,
  white, silver, gold) and the player in bright yellow bold on top; the five
  HUD rows show title (with Player profile name and chosen team), telemetry,
  position out of 20 (`POS 12/20`), lap counter, race clock, last/best lap,
  gap, Tyres, battery, brake bias, Aero damage, weather, sectors, delta and
  flags (`LIGHTS OUT`, `JUMP START`, `FINAL LAP`, `BOGGED DOWN`, `OVER-REV
  SPIN`). During the pre-start window and lights a centred banner shows the
  countdown or lit-light count, five light glyphs (`●` red for lit, `○` dim
  for unlit), the scheme's launch guidance and the rev status (`OPTIMAL`,
  `OVER-REV`, `LOW REVS`).
- **3D view**: all 20 cars are rendered every frame (seven instances each:
  body, four wheels, front and rear wing flaps). The player's car uses the
  chosen team's palette with the bright yellow marker; each of the 19 AI cars
  uses its own team palette. Front wheels steer, wheels spin at each car's
  speed, and wing flaps ease between Corner Mode and Straight Mode per car.
  The top five HUD rows show the start HUD during the start sequence and the
  race HUD once the race is running; the bottom rows keep the camera/pause
  status and key hints. If the terminal is too small, has no GPU or refuses
  every frame medium, the same race runs in Textmode.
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
- Terminal boundary, Textmode (`crates/cli/tests/terminal.rs`):
  `quick_race_setup_lists_and_changes_every_option`,
  `quick_race_beginner_textmode_shows_lights_race_hud_and_results` and
  `quick_race_team_picker_sets_livery_teammate_and_excludes_the_players_seat_driver`
  (setup, team picker, pre-start banner, pause/resume, five lights, 20-car
  race HUD with names and team, final lap, results with all 20 rows).
- Terminal boundary, 3D view with the fake Kitty terminal
  (`crates/cli/tests/view3d.rs`):
  `three_d_view_quick_race_shows_grid_lights_twenty_cars_hud_and_results`
  (Advanced manual launch with clutch/half throttle through the red lights,
  `OPTIMAL` revs, race HUD `POS 20/20`, 20-car frames, image deletion, results
  screen with driver and team names), plus the ignored measured probe
  `measured_probe_twenty_car_frame_budget`.
- Diagnostic hooks (debug builds only): `130R_RACE_FINAL_LAP=1` starts every
  car on its final lap so the results screen appears a few seconds after
  lights out; `130R_RACE_SEED=<u64>` chooses the session seed.
  `130R_AUTOSTART_RACE=1` (release too) starts the default Monza Quick Race in
  the 3D view for the frame probe; pair it with `130R_BENCH_FRAMES` and
  `130R_FRAME_STATS`.

## Known limits in this version

- Jump starts are recorded in the snapshot but not penalised yet; track-limit
  strikes, pit-lane speeding and collision penalties arrive with race control
  (ticket 15).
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
- Team selection is in Quick Race only; Grand Prix (ticket 18) reuses the
  engine roster API, and Time Trial still uses team 0's livery.
