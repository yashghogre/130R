# Career: a five-round Grand Prix season

This note documents **Career**: season setup (locked team, scheme, Race
distance, AI difficulty and dry starting Compound), the fixed five-round
calendar (Monza, Suzuka, Monaco, COTA, Buddh), the seeded round Weather preset
draw, points after penalties, countback ties, drivers' and teams' standings,
auto-save and locked results, the Player profile schema 3 Career save, and
every Career screen. It works in both the **3D view** and **Textmode**.

Rules come from the spec's Sessions/rules section (Career), Profile/saves and
Testing Decisions and the design research report. **Every number below is
defined beside its constant in `crates/engine/src/career.rs`,
`crates/engine/src/profile.rs`, `crates/engine/src/race.rs` or the CLI menus
(`crates/cli/src/main.rs`, `crates/cli/src/race_ui.rs`).** Measured values come
from the headless tests in `crates/engine/tests/career.rs`, `profile.rs` and
`time_trial.rs` and the PTY tests in `crates/cli/tests/terminal.rs` and
`view3d.rs`. Career is single-player only; live multiplayer races are
documented in [multiplayer.md](multiplayer.md) and never write Career
progress.

## Opening Career and season setup

Main menu → **Career** (the fourth row: Time Trial, Quick Race, Grand Prix,
Career, Records, Settings, Quit).

- No active Career: opens **New Career setup**.
- Active Career with rounds left: opens the **Career calendar** between rounds.
- Complete Career: opens the **season end screen** with final standings and the
  champion.

The setup screen shows the Player profile name and five rows; Up/Down moves,
Left/Right cycles the highlighted value (wrapping), Enter starts the Career
from any row and Esc backs out without creating or changing anything.

| Row | Choices | Default |
| --- | --- | --- |
| Team | the ten fictional teams; shows the team name and its AI teammate | Asterion Motorsport (teammate M. Quintero) |
| Scheme | Beginner, Advanced | Beginner |
| Race distance | Short (3 laps), Standard (5 laps), Full (official lap count per circuit) | Short |
| AI difficulty | Rookie, Pro, Expert, Legend | Pro |
| Starting Compound | Soft, Medium, Hard (the dry Compounds) | Medium |

**Locked for the season:** Team, Scheme, Race distance, AI difficulty and
Starting Compound are copied into the Career when setup is confirmed and never
change afterwards. The ticket left Scheme and the dry starting Compound as a
choice between per-round and locked; both are **locked for the season** here so
every Career round is fully determined by the Career save. Starting Compound is
the dry choice: Dry rounds fit it, Light rain forces Intermediate and Heavy
rain forces Wet for every car (the Grand Prix Compound rule). Full Race
distance uses each circuit's official lap count: Monza 53, Suzuka 53, Monaco
78, COTA 56, Buddh 60.

The Career seed is `130R_RACE_SEED` when set (used by the tests), otherwise
130. The Career stores the seed, team, difficulty, distance, scheme, compound,
the fixed calendar, completed round results, the pending round's revealed
weather and the standings.

**Starting a new Career asks before overwriting:** pressing `N` on the Career
calendar or season end screen opens `Start a new Career?`; `N` or Esc keeps
the active Career and `Y` opens the setup screen with a note that the new
Career replaces the active one. Backing out of setup with Esc still keeps the
active Career; the replacement is written only when setup is confirmed with
Enter and the saved Career validates. `Profile::start_career(career,
confirm_overwrite)` in the engine refuses to replace an active Career without
confirmation (`CareerError::ActiveCareerExists`).

## Calendar and round seed

The calendar is fixed in this order (`CAREER_CALENDAR`, `CAREER_ROUND_COUNT =
5`):

| Round | Circuit | Official laps (Full) |
| ---: | --- | ---: |
| 1 | Monza | 53 |
| 2 | Suzuka | 53 |
| 3 | Monaco | 78 |
| 4 | COTA | 56 |
| 5 | Buddh | 60 |

The per-round session seed is `round_seed(career_seed, round) =
career_seed + round × 0x9e37_79b9_7f4a_7c15` (wrapping 64-bit), with zero-based
`round`: Round 1 uses the Career seed itself and each later round adds the
SplitMix64 golden-ratio stride. Every round therefore has a distinct seeded
Qualifying classification, race start hold, AI form and grid variation.

## Weather draw

Each round draws its Weather preset **once at round start** from the Career
seed, independent of other rounds and of the app clock:

```
roll = RaceRng::new(career_seed ^ 0x4341_5245_4552_0001
                    ^ round × 0x9e37_79b9_7f4a_7c15).unit()
roll < 0.60  -> Dry          (DRY_WEATHER_SHARE = 0.60)
roll < 0.80  -> Light rain   (LIGHT_RAIN_WEATHER_SHARE = 0.20)
otherwise    -> Heavy rain   (HEAVY_RAIN_WEATHER_SHARE = 0.20)
```

`Career::reveal_weather` draws once and stores `pending_weather`; later calls
return the stored preset. The round intro shows it **before Qualifying** and
the same preset is used for the Career Qualifying classification, the race and
the result. The pending weather is saved in the Player profile as soon as it is
revealed, and validation re-draws it from the seed: a saved pending weather or
completed round weather that does not match the seed draw is refused as an
invalid profile.

**Measured weather draws:**

- Over Career seeds 0..100,000 (round 1): **Dry 59,879 (59.879 %), Light rain
  20,147 (20.147 %), Heavy rain 19,974 (19.974 %)** — each within 1 % of
  60/20/20 (asserted by `weather_draw_is_seeded_60_20_20_and_kept_for_the_round`).
- Deterministic Round 1–5 sequences:

| Career seed | R1 | R2 | R3 | R4 | R5 |
| ---: | --- | --- | --- | --- | --- |
| 130 | Light rain | Dry | Dry | Light rain | Dry |
| 9 | Heavy rain | Dry | Dry | Heavy rain | Light rain |
| 1 | Dry | Dry | Heavy rain | Dry | Dry |
| 131 | Light rain | Light rain | Light rain | Dry | Heavy rain |

## Points, penalties and countback

When the player crosses the line on the final lap the race ends and the round
classification is the race's final running order (`RaceSnapshot::order`):
finished cars by `final_time_ms` (finish time plus race-control penalties) and
unfinished cars by running order. **Points go to the top ten of that
classification after penalties**, with **no fastest-lap point**:

| Position | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11–20 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Points | 25 | 18 | 15 | 12 | 10 | 8 | 6 | 4 | 2 | 1 | 0 |

`CAREER_POINTS` is `[25, 18, 15, 12, 10, 8, 6, 4, 2, 1]` and
`points_for_position` returns 0 outside the top ten. Each round awards exactly
101 points, so after `n` rounds each standings table totals `101 × n` points.

- **Drivers' standings:** all 20 drivers (the player in seat 0 of the chosen
  team and the 19 AI drivers) with points and a count of finishes in every
  position 1–20 (`finishes[0]` wins, `finishes[1]` second places, ...).
- **Teams' standings:** all 10 teams; a team's points are the **sum of both
  cars'** points, and its `finishes` counts both cars' finishing positions.
- **Tie-break (countback):** equal points are broken by wins (`finishes[0]`),
  then second places (`finishes[1]`), then thirds (`finishes[2]`), and so on
  through 20th places. If two drivers are still tied after every count, roster
  seat order (team index, then seat) orders them; for teams, team index orders
  them. Standings sort by points first, then countback, then that stable order.

**Measured (constructed round classifications in
`countback_ties_break_on_wins_then_second_places_then_thirds_and_so_on`):**

- Wins: A and B both score 25 points; A has one win and B none (B's 25 is
  18 + 4 + 2 + 1). A has the higher DriverId seat, yet countback puts A ahead.
- Second places: A and B both score 43 with one win each; A has one second
  place and B none (25 + 12 + 6). A ranks ahead.
- Third places: A and B both score 40 with one win each and no second places;
  A has one third place and B none (25 + 8 + 6 + 1). A ranks ahead.

**Measured (real headless Monza race,
`career_points_go_to_the_top_ten_after_penalties_with_no_fastest_lap_point`):**
a Short, Pro, Light rain Beginner race starting on the final lap from P20 with
five Track limits strikes on T. Okafor after it finishes (strikes 3, 4 and 5
add +15 s): the penalty raises Okafor's `final_time_ms` by 15,000 ms, drops
Okafor behind the player in the classification, and every round entry's
`points` equals `points_for_position(position)`. The round total is 101, the
fastest lap (`fastest_lap_ms` present) adds no point, and the drivers' and
teams' standings equal the round's points.

**Measured (full season fixture,
`full_five_round_season_completes_with_a_champion_and_auto_save`):** seed 9,
team Boreal Racing (team 1), Legend, Short, Beginner, Soft over five rounds
with the player winning and the teammate second each round ends with the
player champion on **125 points (5 wins)** and Boreal Racing team champion on
**215 points (5 wins, 5 second places)**; the other drivers' and teams' points
sum to `101 × 5 = 505` in each table. Weather sequence: Heavy rain, Dry, Dry,
Heavy rain, Light rain.

## Round flow and screens

1. **Round intro** (shown when a round starts, including straight after
   Career setup). It reveals and saves the round's weather and shows:
   - `130R - Career - Round n/5`, the Player profile name, `Circuit: <name>`,
     `Weather preset: <Dry|Light rain|Heavy rain> (drawn for this round)`,
     `Team: <team> (teammate <AI driver>)`, `Scheme: <Beginner|Advanced>`,
     `Race distance: <Short|Standard|Full> (<laps> laps)`, `AI difficulty:
     <Rookie|Pro|Expert|Legend>`, `Starting Compound: <Soft|Medium|Hard> (dry
     rounds; wet rounds force Intermediate or Wet)`.
   - Enter starts Qualifying; Esc returns to the Career calendar without
     starting the round. The revealed weather stays saved, so restarting shows
     the same weather.
2. **Qualifying** (the Grand Prix single-lap shootout, with the Career's
   locked settings and the drawn Weather preset). The HUD title reads
   `130R | <Circuit> | Career Qualifying | <Scheme> | <AI difficulty> | <Player
   name> (<Team>)`; both views and the HUD rows are the Qualifying rules in
   [grand-prix.md](grand-prix.md). In wet rounds the player and AI fit
   Intermediate (Light rain) or Wet (Heavy rain) tyres.
3. **Qualifying classification**: the shared Paddock classification with panel
   title `Career Round n/5 · Qualifying classification · <Circuit>` and the
   header (wordmark, tagline, driver name, session team swatch, Sound), the
   20-car grid with `GRID`, `DRIVER`, `TEAM`, `TIME` (`NO TIME` for an
   invalidated player flying lap, which starts P20 and shows `Lap invalidated
   by Track limits` in the summary), and the summary with Circuit, Race
   distance + lap count, AI difficulty, Weather preset, pole sitter, the
   player's grid slot and next action. Enter starts the race; Esc or Q
   abandons the round with nothing saved.
4. **Race**: the Grand Prix race from the Qualifying grid with the same
   Weather preset, starting Compounds and locked settings. The HUD title reads
   `130R | <Circuit> | Career | <Scheme> | <AI difficulty> | <Player name>
   (<Team>)`; rules, penalties and HUD rows are in [race.md](race.md) and
   [grand-prix.md](grand-prix.md). Pausing and quitting mid-race abandons the
   round: nothing is saved.
5. **Race results**: at the flag, before the results screen is drawn, the round
   is locked and auto-saved. The screen is the shared Paddock results table
   with panel title `Career Round n/5 · Results · <Circuit>`, the full table
   (`POS`, `DRIVER`, `TEAM`, `TIME / GAP`, `BEST LAP`, `TYRE`, `STOPS`, `PEN`
   where width allows), and a summary/card that adds the round context, podium
   swatches, the player's position and gap, the points earned
   (`points_for_position`: `Points: +25 pts` for a win, `+0 pts` below 10th,
   no fastest-lap point), Tyre, stops, best lap, penalty and fastest lap. The
   footer is `Press Enter for the standings.   Esc/Q menu   Ctrl-C quit`; Enter
   moves on to the calendar/standings. Esc or Q returns to the main menu (the
   completed round stays saved).
6. **Career calendar / standings between rounds**: three tabs cycled with
   Left/Right.
   - **Calendar** (default): Player, Round `n/5 next`, Team (with teammate),
     Scheme, Race distance, AI difficulty, Starting Compound, the fixed
     calendar order, five round rows (completed rounds show circuit, weather,
     `Complete`, winner and the player's position and points; the pending
     round shows its drawn weather; later rounds show `Upcoming`), the
     championship leader, the points and countback rules, and `Enter start
     Round n/5   N new Career   Esc back`.
   - **Drivers' standings**: `130R - Career - Drivers' standings`, columns
     `POS`, `DRIVER`, `TEAM`, `PTS`, `WINS`, all 20 drivers (the player's row
     marked `>`), fitting a 24-row terminal. Countback note in the footer.
   - **Teams' standings**: `130R - Career - Teams' standings`, columns `POS`,
     `TEAM`, `PTS`, `WINS`, all 10 teams (the player's team marked `>`).
   - Enter on any tab starts the next round (round intro).
7. **Season end screen** (after Round 5's results with Enter, and when Career is
   opened from the menu with a complete Career): title `130R - Career - Season
   complete   Champion: <driver> (<points> pts)   Teams' champion: <team>`,
   then the final drivers' standings (20 rows, the champion on row 1 with the
   `>` marker) or, with Right, the final teams' standings (10 rows). Left/Right
   switches standings; Enter or Esc returns to the main menu; `N` asks before
   starting a new Career.

## Saving, locked results and schema 3

One active Career lives in the Player profile (`profile.career`, nullable).
`PROFILE_SCHEMA_VERSION` is now **3**; a new profile writes
`"schema_version": 3` and `"career": null`. A Career save has its own
`schema_version` (1) and this shape:

```json
"career": {
  "schema_version": 1,
  "seed": 130,
  "team": 0,
  "difficulty": "pro",
  "distance": "short",
  "preset": "beginner",
  "compound": "medium",
  "calendar": ["monza", "suzuka", "monaco", "cota", "buddh"],
  "rounds": [
    {
      "round": 0,
      "circuit": "monza",
      "weather": "light_rain",
      "classification": [
        {"position": 1, "driver": {"team": 0, "seat": 0},
         "final_time_ms": 123456, "penalty_ms": 0, "points": 25}
      ]
    }
  ],
  "pending_weather": "dry",
  "standings": {
    "drivers": [{"driver": {"team": 0, "seat": 0}, "points": 25,
                 "finishes": [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]}],
    "teams": [{"team": 0, "points": 25, "finishes": [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]}]
  }
}
```

`pending_weather` is omitted once a round completes (`None`); `rounds` holds
the locked results in order (at most five).

- **Auto-save and locked results:** the CLI calls `Career::record_round(&
  snapshot)` at the flag and saves the Player profile atomically (temporary
  file, flush/sync, rename over `profile.json`) before the results screen is
  shown. Each completed round is appended in calendar order and cannot be
  replaced: the API only records the current round, and validation checks
  every round's index, circuit, seeded weather, 20 unique drivers at positions
  1–20, and the points table. Any later change to a locked result is detected
  and refused on load and save.
- **Quitting mid-round saves nothing:** the only save before the flag is the
  revealed pending weather at round start. Pausing and quitting during
  Qualifying or the race (or Ctrl-C) leaves the profile unchanged: the round
  still has no result, `current_round()` is unchanged, and restarting the
  round uses the same `pending_weather`, the same round seed and the same
  locked settings. The PTY tests confirm the saved profile file bytes are
  identical after quitting mid-Qualifying and mid-race, and restarting shows
  the same drawn weather.
- **Validation also checks the standings:** `Career::standings` must equal the
  standings recomputed from the completed rounds; `calendar` must equal the
  fixed five-round order; `team` must be one of the ten fictional teams;
  `compound` must be a dry Compound. A tampered Career (for example changed
  points or weather) makes `Profile::load_from_dir` fail with
  `ProfileError::Invalid` and leaves the file untouched.
- **Older profiles:** schema 1 and 2 profiles (no `career` field) load with
  `career: None`, are upgraded to schema 3 in memory, and the next save writes
  schema 3 with `"career": null`. Schema 2 records and Ghosts are kept.
- **Newer profiles fail:** a profile with schema version 4 or newer is refused
  with `ProfileError::NewerSchema` ("uses schema version 4, newer than the
  supported version 3 ... left unchanged") and is never overwritten; saving a
  profile object carrying a newer version is refused too.

## Display, keys and Textmode/3D view

- **3D view:** the same Qualifying and race views as Grand Prix, with the HUD
  titles `130R | <Circuit> | Career Qualifying | ...` and `130R | <Circuit> |
  Career | ...`. The 3D view image is deleted when Qualifying ends for the
  classification, and the results, calendar and standings screens are drawn in
  terminal text. Small terminals, missing GPUs or refused transports fall back
  to the same Textmode flow.
- **Textmode:** the same HUD rows and screens; the Career race draws all 20
  cars (the player's yellow arrow and the 19 AI cars in team colours) and the
  Qualifying map draws the player's car only, exactly like Grand Prix.
- **Keys:**

| Screen | Keys |
| --- | --- |
| Career setup | Up/Down row, Left/Right value, Enter start Career, Esc back |
| Round intro | Enter start Qualifying, Esc back to the Career calendar |
| Qualifying / race | Session controls (Esc pause, Q then Y quit; Ctrl-C quits the app) |
| Qualifying classification / race results | Enter next, Esc or Q main menu (results are already saved), Ctrl-C quit |
| Career calendar/standings | Left/Right tab, Enter start next round, N new Career, Esc main menu |
| Season end | Left/Right standings, Enter or Esc main menu, N new Career |
| New Career confirmation | Y open setup, N or Esc keep the active Career |

Main menu `q` still quits the app; a Career roster/standings uses the
fictional names from [race.md](race.md) and never real teams or drivers. The
Player profile name is used for the player's seat on setup, round intro,
calendar, Qualifying classification, race results and both standings; renaming
the Player profile in Settings changes the displayed name without changing the
saved Career.

## Tests and diagnostic hooks

- Headless session/profile boundary (`crates/engine/tests/career.rs`, 11
  tests): `career_calendar_runs_five_grand_prix_rounds_in_fixed_order`,
  `career_locks_team_scheme_distance_difficulty_and_dry_compound_for_the_season`,
  `weather_draw_is_seeded_60_20_20_and_kept_for_the_round`,
  `career_points_go_to_the_top_ten_after_penalties_with_no_fastest_lap_point`,
  `countback_ties_break_on_wins_then_second_places_then_thirds_and_so_on`,
  `drivers_and_teams_standings_sum_both_cars_and_accumulate_both_tables`,
  `completed_rounds_are_locked_and_tampered_results_are_refused`,
  `profile_schema_3_round_trips_the_career_and_upgrades_older_schemas`,
  `new_career_asks_for_confirmation_before_overwriting_the_active_one`,
  `mid_round_quit_saves_nothing_and_restart_keeps_the_same_weather_and_seed`
  and `full_five_round_season_completes_with_a_champion_and_auto_save`.
  `crates/engine/tests/profile.rs` and `crates/engine/tests/time_trial.rs`
  check schema 3, the schema 1/2 upgrade and the newer-schema refusal.
- Terminal boundary, Textmode (`crates/cli/tests/terminal.rs`):
  `career_setup_offers_all_teams_difficulties_and_distances_and_esc_returns_to_the_menu`,
  `career_textmode_runs_setup_intro_weather_qualifying_classification_race_results_and_standings`,
  `career_quit_mid_round_saves_nothing_and_restart_keeps_weather_and_seed`,
  `career_new_career_asks_before_overwriting_the_active_career` and
  `career_full_short_season_completes_five_rounds_with_a_champion` (five Short
  rounds, seed 9, weather Heavy rain, Dry, Dry, Heavy rain, Light rain, ending
  with champion Yash on 125 points). The Career classification and round
  results assertions check the Paddock titles, summary points (`Points: +25
  pts`), weather lines and footers; `narrow_80x24_race_results_show_all_twenty_rows_and_player_highlight`
  and `narrow_256_colour_results_are_readable_and_use_the_colour_fallback`
  check the 80×24 fit and both colour modes. The Career unit test
  `career_results_show_round_context_and_points_for_position` in `race_ui.rs`
  checks `+25 pts` for a win, `+0 pts` for 11th, and the narrow career card.
- Terminal boundary, 3D view with the fake Kitty terminal
  (`crates/cli/tests/view3d.rs`):
  `three_d_view_career_runs_round_intro_qualifying_race_results_and_standings`.
- Diagnostic hooks (debug builds only; production behaviour never depends on
  them): `130R_RACE_SEED=<u64>` picks the Career seed (default 130);
  `130R_QUALIFY_SHORT=1` places the player 70 m before the line for the
  Qualifying out-lap and flying lap; `130R_QUALIFY_SPRINT=1` does the same
  15 m before the line so a Career round's Qualifying finishes in about a
  second; `130R_RACE_FINAL_LAP=1` starts the race on its final lap;
  `130R_RACE_FAST_START=1` additionally shortens the start sequence to nothing
  and places the player 20 m before the line at 30 m/s on the final lap, so a
  Career round finishes under a second (used by the full-season PTY test).
- Measured test runtimes on the development Mac (debug binary, PTY harness):
  one full Textmode Career round with `130R_QUALIFY_SHORT=1` and
  `130R_RACE_FINAL_LAP=1` took about 16 s including the real five-red-light
  start; the full five-round Short season with `130R_QUALIFY_SPRINT=1` and
  `130R_RACE_FAST_START=1` took about 11 s; the 3D view Career round took about
  14 s.

## Known limits in this version

- One Career season only (five rounds); there is no second season, contracts,
  team switching, car development, practice or sprint rounds (deferred in
  `docs/deferred.md`). Starting a new Career overwrites the active one after
  confirmation.
- AI points follow the classified running order when the race ends at the
  player's final-lap crossing (unfinished AI cars are classified by running
  order and can score if in the top ten); there is no separate retirement
  model.
