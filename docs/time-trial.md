# Time Trial, Ghost and records

This note documents **Time Trial** setup, the best-lap **records** and
**Ghosts** stored in the **Player profile**, the **records screen**, and how the
Ghost is drawn in **Textmode** and the **3D view**. Every number marked
**measured** comes from the headless tests in `crates/engine/tests/time_trial.rs`
or the PTY tests in `crates/cli/tests/terminal.rs` and `crates/cli/tests/view3d.rs`
on Monza, seed 130, 4 substeps (2 ms ticks).

## Time Trial setup

Main menu → **Time Trial** keeps the existing step-by-step setup and adds the
team choice to the scheme screen:

| Step | Choices | Keys | Default |
| --- | --- | --- | --- |
| Select circuit | Monza, Buddh, COTA, Suzuka, Monaco | Up/Down, Enter | Monza |
| Select scheme | Scheme: Beginner or Advanced; Team: the ten fictional teams | Up/Down scheme, Left/Right team, Enter next | Beginner, team 0 (Asterion Motorsport) |
| Select weather | Dry, Light rain, Heavy rain | Up/Down, Enter next | Dry |
| Select starting Compound (Dry only) | Soft, Medium, Hard | Up/Down, Enter start | Medium |

- **Team**: `Left`/`Right` on the scheme screen cycles the ten fictional teams
  from the canonical roster (`crate::teams::TEAM_NAMES`, backed by
  `crate::roster::TEAMS`: Asterion Motorsport, Boreal Racing, Cinder
  Motorsport, Verdant Competition, Helios Racing, Violet Aero Works, Tidewater
  Racing, Alba Racing, Meridian Motori, Onyx Competition). The chosen index is
  saved in `settings.team` in the Player profile, shown on the weather and
  Compound pickers and in the Time Trial HUD title
  (`130R | Monza | Time Trial | Advanced | Asterion Motorsport`), and sets the
  player's car livery in the 3D view (`team_palette(team, true)`). The Ghost
  keeps its own distinct palette.
- **Solo, unlimited laps**: Time Trial starts the player alone on the start
  line at 500 Hz with no opponents; laps continue until the player pauses
  (`Esc`), quits (`Q` then `Y`) or presses `Ctrl-C`. The session clock freezes
  while paused.
- **Weather and Compound**: Light rain fits intermediates and Heavy rain fits
  wets, skipping the Compound picker; Dry offers Soft, Medium and Hard.

## Records: best valid lap per circuit and Weather preset

The Player profile stores one record for each shipped circuit and each Weather
preset (5 circuits × 3 presets = 15 slots):

```rust
pub struct Records {
    pub schema_version: u32,              // RECORDS_SCHEMA_VERSION = 1
    pub best: BTreeMap<String, LapRecord>, // key "<track as u8>:<weather as u8>", e.g. "1:0"
}
pub struct LapRecord {
    pub lap_ms: u64,                       // best valid lap, milliseconds
    pub sector_ms: [u64; 3],               // sector times; they sum to lap_ms
    pub ghost: Ghost,                      // compressed canonical input log
}
```

- **When a record is set**: in the Time Trial loop after every simulation tick,
  the record keeper compares the session's `best_lap_ms` with the previous
  tick's value. Only when a new session best appears on the tick a **valid** lap
  crosses the line (`last_lap_invalid == false` and `last_lap_ms == best_lap_ms`)
  and it is strictly faster than the stored record does the lap replace the
  record and Ghost.
- **Invalid laps never overwrite**: a lap that leaves the track is invalidated
  by the session (`lap_invalid` / `last_lap_invalid`); the session never lowers
  `best_lap_ms` for it, and `Records::submit_lap` also takes an explicit `valid`
  flag and returns `Ok(false)` for an invalid or slower lap without touching the
  stored record or Ghost.
- **Slower or equal valid laps** return `Ok(false)` immediately; the stored
  Ghost bytes are never rewritten.
- **Mismatches and bad sectors**: a log recorded on another circuit or Weather
  preset returns `GhostTrackMismatch` / `GhostWeatherMismatch`; sector times
  that do not add up to the lap time return `SectorSumMismatch`. In every error
  case the existing record is unchanged.

## Ghost storage and replay

- **What a Ghost is**: a `Ghost` holds one canonical `130RLOG4` input log,
  compressed with zlib (flate2 default level, deterministic) and stored as a
  base64 string in the JSON profile (`ghost.zlib`). The log is the prefix of
  the Time Trial session from its first tick through the tick the record lap
  crossed the line, so it includes the launch and any earlier laps of that
  session. Its header keeps the preset, steering calibration, substeps, seed,
  circuit, Weather preset and starting Compound, plus four action bytes per
  tick (`ActionState` bits, not physical keys).
- **Measured (Monza, Advanced, Dry, Soft, scripted clean lap)**: lap time
  **114.626 s** (114,626 ms), 57,313 recorded ticks, raw `InputLog` **229,281
  bytes**, compressed Ghost **8,306 bytes** (27.6× smaller, base64 about 11 kB in
  the profile JSON). Sector times are stored with the lap and sum to 114,626 ms.
- **Replay**: `Ghost::to_log` decompresses and parses the same log;
  `engine::replay_log` / `Session::replay_result` give the same lap time, final
  state hash and history hash as live driving. `Records::validate` rejects a
  Ghost that does not decompress, exceeds `MAX_GHOST_LOG_BYTES` (64 MiB
  decompressed) or was recorded on a different circuit or Weather preset.
- **In a session**: `Session::attach_ghost(&log)` validates the circuit and
  Weather preset, builds a second deterministic `Session` from the log's own
  header and steps it with the logged action for each tick, alongside the
  player's session. The Ghost has no interaction with the player's car or
  timing: there is no contact model between them, no shared state and no effect
  on the player's state hash, history hash, lap times or sectors.
- **Snapshot**: `SessionSnapshot::ghost: Option<GhostSnapshot>` carries the
  Ghost's position, heading, station `s_m`/`d_m`, speed, steering angle, Aero
  mode, lap, current/last/best lap times and `finished`. The Ghost starts at
  tick 0 on the line with the player's first lap, replays the recorded actions
  and freezes at its final state once `finished` is true. Its `last_lap_ms` and
  `best_lap_ms` equal the recorded lap time. In the later session the stored
  Ghost is loaded from the profile before the first tick.
- **Non-colliding measured check**: with the player parked on the grid for the
  whole Ghost log (57,313 ticks) and with a scripted driving player for 12,000
  ticks, the session with the Ghost and the same session without it have equal
  `state_hash` and `history_hash` at every checked tick; the parked player
  stays at 0 km/h and the Ghost reaches the recorded lap time.

## Profile schema and atomic writes

- **Profile schema version 3** (`PROFILE_SCHEMA_VERSION` in
  `crates/engine/src/profile.rs`): the profile JSON holds `schema_version`,
  `name`, `settings` (including `team`), `records` (records schema version 1)
  and `career` (`null` or the active Career save with its own schema version 1;
  see [career.md](career.md)). A new profile writes `"schema_version": 3`.
- **Older profiles load**: schema version 1 and 2 profiles without `career`
  (and schema version 1 without `records` or `team`) load with empty records,
  `career: None` and default settings; they are upgraded to version 3 in
  memory and the next save writes version 3. Missing record Ghosts default to
  an empty table.
- **Newer versions fail clearly**: a profile with a newer profile schema
  (for example 4) fails with `ProfileError::NewerSchema` ("uses schema version
  4, newer than the supported version 3 ... left unchanged"), and a records
  table with a newer records schema fails as an invalid profile; neither is
  overwritten. A corrupt Ghost (bad base64 or non-decompressing zlib) or a
  tampered Career (changed points, weather or standings) likewise fails on load
  and is left untouched.
- **Atomic writes**: saving writes the JSON to `profile.json.tmp` in the same
  config directory, flushes and syncs it, then renames it over `profile.json`.
  A failed write removes the temporary file; a successful save leaves only
  `profile.json`. A new record is saved as soon as the valid lap completes
  (measured in the PTY hook test: a 0.682 s rolling lap wrote the record and
  Ghost to the profile before the player quit, and the next launch's Records
  screen and Time Trial showed them).
- **Location**: the OS config directory plus `130r` (or `130R_CONFIG_DIR` for
  tests), one Player profile per installation.

## Records screen

Main menu → **Records** (the fifth row: Time Trial, Quick Race, Grand Prix,
Career, Records, Settings, Quit) opens a Textmode table with one row for every
circuit and Weather preset:

```
  130R - Records
  Player profile: Yash

  Circuit    Weather preset   Best lap         S1         S2         S3
  Monza      Dry              1:42.345     34.123     38.456     29.766
  Monza      Light rain       -:--.---     --.---     --.---     --.---
  Monza      Heavy rain       -:--.---     --.---     --.---     --.---
  ...
  Monaco     Heavy rain       1:32.500     30.100     32.200     30.200

  Esc or Enter back to the main menu
```

Every circuit (Monza, Buddh, COTA, Suzuka, Monaco) has Dry, Light rain and
Heavy rain rows. A stored record shows its best lap as `m:ss.mmm` and sectors as
`s.mmm`; an empty slot shows dashes (`-:--.---` for the lap, `--.---` for each
sector). `Esc` or `Enter` returns to the main menu with Records still
highlighted.

## Display

- **Textmode**: the Time Trial map draws the Ghost car beneath the player's
  car with the heading arrow in `INK_GHOST` (pale icy blue, 170/225/240 RGB;
  xterm-256 index 153), distinct from the player's yellow arrow and every AI
  team colour. The flags row shows `GHOST` while a Ghost is attached.
- **3D view**: `build_solo_instances` emits the player's car in the chosen
  team livery (with the bright yellow driver marker) and, when a Ghost is
  attached, a second car with `ghost_palette()` (pale icy-blue body, dark blue
  trim, cyan marker) and from the Ghost's interpolated snapshot; its wheels
  spin and wing flaps move from the Ghost's own speed and Aero mode, and both
  stop animating once the Ghost finishes. `car_count` is 2 for a Time Trial
  with a Ghost (15 instances: 1 world + 2 × 7 car parts). The top HUD rows are
  the same `View::draw_hud` text and show `GHOST` in the flags row.
- **Quick Race**: unchanged; Time Trial's Ghost and records never touch race
  sessions.

## Tests

- Headless engine boundary (`crates/engine/tests/time_trial.rs`, 7 tests):
  `valid_faster_lap_sets_record_and_ghost_and_ghost_log_replays_to_same_state`,
  `invalid_and_slower_laps_never_overwrite_the_record_or_ghost`,
  `invalidated_timed_session_lap_keeps_the_record_and_its_ghost`,
  `ghost_drives_alongside_without_colliding_or_changing_the_player_simulation`,
  `records_are_separate_per_circuit_and_weather_preset`,
  `ghost_attaches_only_to_its_recorded_circuit_and_weather_preset`,
  `profile_round_trip_keeps_records_ghosts_atomic_writes_and_schema_checks`.
  `crates/engine/tests/profile.rs` covers the schema version 3 profile,
  older-profile loading, newer-schema refusal and atomic writes.
- Terminal boundary, Textmode (`crates/cli/tests/terminal.rs`):
  `records_screen_lists_every_circuit_and_weather_preset_from_the_profile`,
  `records_and_ghost_persist_across_restarts_in_textmode`,
  `completed_valid_lap_writes_the_record_and_ghost_to_the_profile_for_the_next_run`,
  `time_trial_setup_offers_team_selection_and_persists_it`.
- Terminal boundary, 3D view with the fake Kitty terminal
  (`crates/cli/tests/view3d.rs`):
  `three_d_view_time_trial_ghost_and_records_survive_restarts` (persisted Ghost
  HUD `GHOST` in top rows, frames still framed, Records screen, relaunch) and
  `three_d_view_completed_lap_writes_the_record_and_ghost_to_the_profile`
  (lap set through the 3D view loop is saved and its Ghost decompresses).
- Unit tests: `view3d::tests::solo_instances_render_the_ghost_car_in_its_ghost_palette_and_the_team_livery`
  (15 instances with a Ghost, distinct palette, team livery),
  `textmode::tests::ghost_car_is_drawn_on_the_textmode_map_in_the_ghost_ink`,
  `session_ui::tests::hud_shows_ghost_flag_only_when_a_ghost_is_attached`.
- Debug-build diagnostic hook: `130R_TEST_LAP_START=1` places the car 30 m
  before the start/finish line rolling at 45 m/s, so PTY tests can watch a
  valid lap complete and the record and Ghost being written to the profile in
  under a second. It is compiled out of release builds.

## Known limits

- A Ghost replays its recorded session prefix once from tick 0 (the start line
  with the player's lap 1) and stops at its recorded lap; it does not loop or
  restart on later player laps. A record set on a later lap therefore includes
  the earlier laps of that session as its Ghost's warm-up.
- The Ghost is visual only: it has no HUD delta of its own and never takes
  part in collisions, penalties or timing of the player.
- The Team choice is Time Trial's (and the profile's) setting; Quick Race team
  selection is not part of this change.
