# Grand Prix: Qualifying, the grid and the race

This note documents **Grand Prix**: the setup screen, **Qualifying** (one
out-lap and one timed flying lap for the player, seeded generated times for the
19 AI cars), the grid sorted by those times, and the race that follows from
that grid with the same Weather preset, starting Compounds, Race distance, AI
difficulty and team. It works in both the **3D view** and **Textmode**.

Rules come from the spec's Sessions/rules sections (Grand Prix, Track limits,
Quick Race, Race end) and the design research report. **Every number marked
tuned below is game balance and is defined beside its constant in
`crates/engine/src/qualifying.rs`, `crates/engine/src/race.rs`,
`crates/engine/src/ai.rs` or `crates/engine/src/session.rs`.** Measured values
come from the headless tests in `crates/engine/tests/grand_prix.rs` and
scripted probes on Monza, seed 130, 4 substeps (2 ms ticks), unless a row says
otherwise. Quick Race, the start sequence, penalties and the race results
screen are documented in [race.md](race.md). Live multiplayer races are not
part of Grand Prix; they are documented in [multiplayer.md](multiplayer.md).

## Grand Prix setup

Main menu → **Grand Prix** opens one setup screen with the same rows and
defaults as Quick Race except **Grid slot**: Qualifying sets the grid. Up/Down
moves, Left/Right changes the highlighted row (wrapping), Enter starts
Qualifying from any row and Esc goes back to the main menu. The Player profile
name is shown on the setup, the Qualifying and race HUD titles, both
classification screens and in the player's HUD title as `Yash (Team name)`.

| Row | Choices | Default |
| --- | --- | --- |
| Circuit | Monza, Buddh, COTA, Suzuka, Monaco | Monza |
| Scheme | Beginner, Advanced | Beginner |
| Race distance | Short (3 laps), Standard (5 laps), Full (official lap count) | Short |
| AI difficulty | Rookie, Pro, Expert, Legend | Pro |
| Weather preset | Dry, Light rain, Heavy rain | Dry |
| Starting Compound | Soft, Medium, Hard in Dry; forced Intermediate or Wet in rain | Medium |
| Team | the ten fictional teams; shows the team name and its AI teammate | Asterion Motorsport (teammate M. Quintero) |

The session seed is `130R_RACE_SEED` when set (used by the terminal tests),
otherwise 130. The same options drive Qualifying and the race that follows:
identical seeds, options and inputs reproduce the identical Qualifying grid and
race state.

## Qualifying

Qualifying is a single-lap shootout on the chosen circuit with the 20-car Grand
Prix field: the player plus the chosen team's 19 AI cars (`roster::ai_field`).

### Start and laps

- **Rolling start at the pit exit**: the player's car starts on the circuit
  centreline **25 m past the pit lane exit** (`QUALIFYING_START_PAST_EXIT_M`,
  tuned so the car is rolling on the track just after the pit exit), at the pit
  lane speed limit **80 km/h** (`QUALIFYING_START_SPEED_KMH`) in third gear
  (`QUALIFYING_START_GEAR`). No start lights and no launch sequence; the player
  just drives. Start stations (wrapped around the lap): Monza 145 m, Suzuka
  655 m, Monaco 190 m, COTA 175 m, Buddh 215 m. A headless test checks all five
  starts are on the track, not in the pit lane, rolling at 80 km/h, and
  accelerate on throttle.
- **Out-lap**: from the start to the first crossing of the start/finish line.
  It is timed by the timed-session clock (`last_lap_ms`), shown on the HUD as
  `OUT LAP`, and **never counts** toward the grid. The session uses normal
  timed-session Track limits rules: going off track sets `lap_invalid` for the
  current lap, but only the flying lap is counted, so an out-lap excursion does
  not matter as long as the car is back on track when it starts the flying lap
  (a car still off track at the line starts the new lap invalid, as in Time
  Trial).
- **Flying lap**: the full lap from the first crossing to the second. The lap
  clock restarts at zero on the line. Only this lap counts.
  - Clean flying lap (`player.lap_invalid == false`): its time in milliseconds
    (rounded to the 2 ms tick) is the player's **Qualifying time**.
  - Flying lap invalidated by Track limits (`lap_invalid` raised on any
    off-track tick, or the car off track at the line): `last_lap_invalid` is
    recorded, the player gets **no time** (`player_time_ms = None`), and is
    **last on the grid (P20)**. The lap time as driven stays available as
    `player_flying_lap_ms` for the classification screen but is not a time.
  - Reset to track (`R` in Advanced) adds its usual **+5 s** lap-time penalty
    (`RESET_PENALTY_MS`, the Time Trial rule), because Qualifying is a timed
    session. Beginner's automatic off-track recovery still returns the car to
    the track; the lap stays invalid.
  - **Measured** (scripted Beginner test driver on Monza, seed 130, Pro, Short,
    Dry, Medium): the out-lap from the pit exit takes **109.702 s** (sectors
    31.806 / 45.784 / 32.112 s) and is shown as `OUT LAP 1:49.702` but not
    counted; the flying lap takes **112.416 s** (sectors 33.132 / 46.614 /
    32.670 s) and puts the player on pole ahead of the fastest Pro AI time
    (117.296 s). The out-lap is shorter than the flying lap because it starts
    145 m into the lap (25 m past the pit exit) and so covers 145 m less than a
    full lap.
- Qualifying ends on the tick the second line crossing completes the flying
  lap (valid or invalid); the session then freezes (`QualifyingPhase::Finished`,
  further ticks do nothing). There is no session time limit: the player can
  take as long as needed on either lap. Quitting from the pause menu abandons
  the Grand Prix and returns to the main menu.

### Generated AI times

Each AI car posts one seeded generated flying-lap time:

```
time_s = estimated_lap_time_s × AI_QUALIFYING_PACE_SCALE
         / (base_pace × (1 + pace_offset + form) × grip)
```

- `estimated_lap_time_s` is the track pack's validated ideal racing-line lap
  time at pace 1.0 and grip 1.0 (Monza 79.81 s, Suzuka 89.36 s, Monaco 71.78 s,
  COTA 97.26 s, Buddh 85.16 s; the validator checks it is within 0.5 s of the
  stored speed profile).
- `base_pace` and the lap form spread are the AI difficulty's constants from
  [race.md](race.md#ai-drivers): Rookie 0.655 / ±2.5 %, Pro 0.710 / ±1.2 %,
  Expert 0.745 / ±0.6 %, Legend 0.770 / ±0.15 %.
- `pace_offset` is the driver's seeded pace offset (±0.2 %,
  `AI_PACE_OFFSET_RANGE`) and `form` is a seeded draw within ± the difficulty's
  lap form spread. Both come from `ai_driver_rng(seed, driver_index)` in the
  same draw order as `AiDriver::new`, so an AI car's Qualifying pace equals the
  pace of its race lap 1 (pace offset and lap form) and the Qualifying order
  follows real race pace.
- `grip` is the AI starting Compound grip × Weather preset grip
  (`ai_starting_compound`: Dry Short → Soft, Dry Standard/Full → Medium; Light
  rain → Intermediate; Heavy rain → Wet).
- `AI_QUALIFYING_PACE_SCALE = 1.055` (tuned): calibrates the ideal lap time to
  what the AI cars actually lap in a race. The time is rounded to the nearest
  millisecond (minimum 1 ms).

**Measured (Pro, Short, Dry, seed 130 per circuit, Soft Compound):**

| Circuit | Ideal lap (`estimated_lap_time_s`) | Generated Pro AI Qualifying times |
| --- | ---: | ---: |
| Monza | 79.81 s | 117.296–119.586 s |
| Suzuka | 89.36 s | 131.332–133.895 s |
| Monaco | 71.78 s | 105.494–107.554 s (measured 20-car race best laps on Soft: 104.374–106.956 s) |
| COTA | 97.26 s | 142.942–145.732 s |
| Buddh | 85.16 s | 125.159–127.602 s |

**Measured (Monza, seed 130, generated AI times, 19 cars per difficulty):**

| AI difficulty | Short, Dry (Soft) | Standard, Dry (Medium) |
| --- | ---: | ---: |
| Rookie | 125.637–131.093 s | 129.523–135.147 s |
| Pro | 117.296–119.586 s | 120.924–123.284 s |
| Expert | 112.367–113.441 s | 115.843–116.949 s |
| Legend | 109.068–109.569 s | 112.441–112.957 s |

For comparison, the measured AI race best laps on Monza (Short, Dry, Soft, Pro,
seed 130, [race.md](race.md)) are 117.838–120.886 s for Pro (mean 119.587 s)
and 109.692–112.344 s for Legend. Wet Weather presets slow the generated times
through the forced Compound and grip: Light rain Pro Short (Intermediates) is
**162.370–165.539 s** and Heavy rain Pro Short (Wets) is **197.868–201.730 s**.

Seed 130, Monza, Pro, Short produces one exact tie: K. Vale and R. Mendez both
post **1:59.018** (119.018 s); the tie rule puts K. Vale (lower car index, P14)
ahead of R. Mendez (P15).

A headless test checks that every Rookie time is slower than every Pro time,
every Pro time slower than every Expert time and every Expert time slower than
every Legend time; that the Legend spread is under a third of the Rookie
spread; that Light rain and Heavy rain times are slower than Dry; that every
time sits within the pace offset and lap form spread of the difficulty's pace
centre; and that the same seed gives the identical grid while seed 131 gives
different AI times.

### Classification and grid order

- All 20 cars are classified: the player (car index 0) with the flying-lap
  time if valid, otherwise no time, and the 19 AI cars (car indices 1–19 in
  roster order) with their generated times.
- **Grid order**: fastest time first (P1), slowest last. **No time** (invalid
  player lap) is classified **last (P20)**.
- **Ties**: equal times to the millisecond go to the **lower car index**; the
  player is index 0, so the player wins a tie, and AI ties follow roster order.
- `QualifyingResult` holds `entries` (20 `QualifyingEntry` rows in grid order:
  `position`, `car`, `is_player`, `name`, `team`, `team_name`, `time_ms`),
  `grid` (car index at each slot, pole at index 0), `player_time_ms`,
  `player_lap_invalid` and `player_flying_lap_ms`. Before the flying lap is
  complete the classification is provisional: the player has no time yet and
  is P20.

### Qualifying HUD

Both Textmode and the 3D view's five top text rows show:

- Title: `130R | Monza | Grand Prix Qualifying | Beginner | Pro | Yash
  (Asterion Motorsport)`.
- Row 2: `PHASE OUT LAP` / `PHASE FLYING LAP` / `PHASE FINISHED`, `LAP 1/2`
  (out-lap) or `LAP 2/2` (flying lap), `TIME 0:12.345` (running clock of the
  current lap; red once the flying lap is invalid), `OUT LAP 0:00.000` (the
  completed out-lap; `-:--.---` until the line), `TYRE Medium 0%` and
  `WEATHER Dry`.
- Row 3: sector splits `S1`–`S3` of the current lap, `SECTOR n/3`, `BATTERY`,
  `BIAS` and `AERO DMG`.
- Flags row: `OUT LAP` or `FLYING LAP` in accent colour; `LAP INVALID - NO
  TIME` in red and bold when the flying lap has left the track; `OFF TRACK`
  while off; plus the usual wheelspin, lock-up, high Tyre wear, Aero damage,
  `REVERSE`, `SHIFT UP` and `RACING LINE ON` flags.
- Textmode draws the player's car only on the circuit map. The 3D view renders
  the player's car with the chosen team's livery and the yellow driver marker
  and falls back to the same Textmode Qualifying when the terminal or GPU
  cannot show the 3D view.
- Pause (Esc) freezes the Qualifying clock and shows `Qualifying clock
  frozen.`; `Q` asks `Quit session? Your Qualifying time will be lost.` and `Y`
  returns to the main menu.

### Qualifying classification screen

When the flying lap completes, the game leaves the Qualifying view (the 3D
view image is deleted) and draws the Paddock classification screen: the `130R`
header with `Terminal Formula Racing`, the Player profile name, the session
team swatch and Sound status; panel title `Grand Prix · Qualifying
classification · <Circuit>`; columns `GRID`, `DRIVER`, `TEAM`, `TIME` with 20
rows in grid order; and the `QUALIFYING SUMMARY` card beside (wide, ≥108×22)
or in a compact rail beside the table (80×24 and other narrow or short sizes).
The player's row shows the Player profile name and chosen team, starts with
`>` and carries the red selection highlight. A car with no valid time shows
`NO TIME`; an invalidated player flying lap shows `NO TIME` on the P20 row and
in the summary, with `Lap invalidated by Track limits`. The summary repeats
Circuit, Race distance + lap count, AI difficulty, Weather preset, the `POLE
SITTER`, the player's `Grid slot: P<n> of 20` and the next action. The footer
reads `Press Enter to start the race.   Esc/Q menu   Ctrl-C quit`; all 20 rows
and the column header fit the 22 body rows at 80×24 without scrolling.

- Enter starts the Grand Prix race from this grid.
- Esc or Q returns to the main menu; Ctrl-C quits the app.

## The Grand Prix race

The race is built with `RaceSession::new_from_qualifying(track, config,
&qualifying_result)` from the same options as Qualifying:

- **Grid**: every car starts on the grid slot of its Qualifying position
  (player at the earned slot; a headless test checks the player and all 19 AI
  cars' starting stations against the pack's grid slots). The pre-start
  window, five red lights, seeded hold, launch rules, jump start, AI reaction
  delays, 20-car field, compounds, pit stops, contact, Track limits strikes,
  penalties, race end and classification are the Quick Race rules in
  [race.md](race.md); the race HUD title reads `Grand Prix` instead of `Quick
  Race`.
- **Same Weather preset and Compounds**: the Weather preset is unchanged for
  Qualifying and the race. The player's dry Starting Compound is fitted for
  Qualifying and the race (in wet presets every car runs Intermediates or
  Wets); the AI cars use the starting Compound rule for both (Dry: Short →
  Soft, Standard/Full → Medium). The player's Tyre wear, fuel and battery start
  fresh for the race; Qualifying does not carry over.
- **Same options**: Race distance (Short 3 laps, Standard 5 laps, Full the
  circuit's official lap count), AI difficulty, team, scheme and seed.

### Results: both classifications

The Grand Prix results flow shows both Paddock classifications, each with the
shared header (wordmark, tagline, driver, team swatch, Sound) and footer key
hints:

1. After the race, the race results screen: panel title `Grand Prix · Results
   · <Circuit>`, the same table as Quick Race (`POS`, `DRIVER`, `TEAM`,
   `TIME / GAP`, `BEST LAP`, `TYRE`, `STOPS`, `PEN`), 20 rows, the `RACE
   SUMMARY` card or compact rail (Circuit, Race distance + laps, AI difficulty,
   Weather preset, podium swatches, your position and gap, Tyre, stops, best
   lap, penalty, fastest lap) and the footer `Press Enter for the Qualifying
   classification.   Esc/Q menu   Ctrl-C quit`.
2. Pressing Enter draws the Qualifying classification screen again, with the
   next action and footer `Press Enter to return to the main menu.` Enter, Esc
   or Q then returns to the main menu (Esc or Q on the race results returns
   straight to the main menu); Ctrl-C quits the app. The 80×24 PTY tests check
   all 20 rows, the compact summary and the red player highlight in 24-bit and
   256-colour modes.

## Tests and diagnostic hooks

- Headless session boundary (`crates/engine/tests/grand_prix.rs`, 9 tests):
  `qualifying_starts_on_track_past_the_pit_exit_on_every_circuit`,
  `qualifying_full_out_lap_and_flying_lap_times_only_the_flying_lap`,
  `invalidated_flying_lap_gives_no_time_and_last_on_grid`,
  `out_lap_excursion_does_not_invalidate_a_clean_flying_lap`,
  `valid_flying_lap_sets_the_grid_slot_and_both_schemes_finish_qualifying`,
  `identical_seeds_reproduce_identical_grids_and_other_seeds_differ`,
  `grid_sorts_all_twenty_cars_by_qualifying_time`,
  `ai_times_follow_difficulty_pace_form_spread_compounds_and_weather`,
  `grand_prix_race_starts_from_the_qualifying_grid_with_same_weather_and_compounds`.
- Terminal boundary, Textmode (`crates/cli/tests/terminal.rs`):
  `grand_prix_setup_lists_quick_race_options_without_grid_slot_and_changes_them`,
  `grand_prix_qualifying_pause_freezes_the_clock_and_quit_abandons_the_grand_prix`,
  `grand_prix_textmode_runs_qualifying_out_lap_flying_lap_results_grid_race_and_both_classifications`,
  `grand_prix_invalidated_flying_lap_shows_warning_no_time_and_starts_last`.
- Terminal boundary, 3D view with the fake Kitty terminal
  (`crates/cli/tests/view3d.rs`):
  `three_d_view_grand_prix_shows_qualifying_out_lap_flying_lap_and_results_from_the_grid`.
- Diagnostic hooks (debug builds only; production behaviour never depends on
  them): `130R_QUALIFY_SHORT=1` places the player 70 m before the line at
  80 km/h for the out-lap and again when the flying lap starts, so the PTY
  tests run a whole Grand Prix in a few seconds; with `130R_QUALIFY_INVALID=1`
  the flying-lap start is 9.5 m right of the Monza main straight (off the
  track, clear of the barrier) so Track limits invalidate the lap. The Quick
  Race hooks `130R_RACE_FINAL_LAP=1` and `130R_RACE_SEED=<u64>` also apply to
  the Grand Prix race. The public engine helpers `QualifyingSession::place_player`
  and `RaceSession::place_ai_car` / `start_on_final_lap` are scenario setup for
  tests.

## Known limits in this version

- AI Qualifying times are generated from the AI pace model, not simulated
  laps: the 19 AI cars do not drive on track during Qualifying. Their times use
  the same seeded pace offset and lap form as their race lap 1, so the grid
  matches race pace closely but is not a simulated flying lap.
- Qualifying is a single-lap shootout (no Q1/Q2/Q3 knockout) with no session
  clock limit; an invalidated flying lap is completed before Qualifying ends.
- The player's car rolls off the pit exit (no pit-lane drive out and no pit
  crew); `130R_QUALIFY_INVALID=1` assumes Monza's main straight geometry.
- Tyre wear from the out-lap and flying lap does not carry into the race; the
  race starts on fresh tyres like Quick Race.
