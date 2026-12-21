# 130R v0.1.0 release evidence

Final evidence bundle for the 130R v1 release, written on 21 December 2026.
It records what was measured, where the numbers come from, and what is still
pending. Every number marked **measured** was produced on the machine below or
in the cited document; numbers marked **pending** or **not verified** have not
been confirmed yet.

## Status at a glance

| Evidence item | Status |
| --- | --- |
| Frame times and cadence in real Ghostty 1.4.0 and kitty 0.51.1 (Monza Time Trial) | Measured 20 Dec 2026; recorded in [3d-view.md](3d-view.md#frame-measurements-in-real-terminals) and below |
| 20-car Quick Race and showroom hero frame probes | Measured in the fake-Kitty PTY harness; **not measured in a real Ghostty or kitty window** |
| Replay determinism and step-halving convergence | Automated tests pass; measured numbers below |
| Track validation for all five circuits | `every_shipped_track_pack_passes_validation` passes; report below |
| Behaviour check for every Advanced control | 15 headless control tests pass; H, T and N are reserved and currently have no gameplay effect |
| 3D screenshot gallery (54 PNG files) | Regenerated on 21 Dec 2026; all 54 byte-identical to the committed files |
| Audio automated tests and WAV properties | Pass; `audio-demo` reproduces the committed WAV byte for byte |
| Audio listening check | **Pending the user's listening check** (`afplay docs/sound/engine-check.wav`) |
| Multiplayer validation (offline, simulated network, real iroh Direct and N0 relay runs locally) | Pass; see [multiplayer.md](multiplayer.md) and the summary below |
| Two-home friend test, 8-player real-socket race, self-hosted relay race | **Pending / not run** |
| Human playtest notes | Author-reported issues from earlier release builds are recorded below with their fixes; the **final-build human playtest is pending the user's sign-off** |
| Release build, installer, release workflow, `cargo install --git` | Verified locally (build 24,001,008 bytes; installer success and checksum-rejection tests pass; fresh-clone `cargo install` prints `130r 0.1.0`); the GitHub tag, push and release have **not** been created from this ticket |
| CI on macOS, Linux and Windows on the release commit | Not run yet; this ticket only fixes the commit-message check and adds the release workflow. The GitHub CI run must confirm it |
| Deferred list and ADRs | Up to date ([deferred.md](deferred.md), [docs/adr/](adr/)) |

## Machine and tools

| Item | Value |
| --- | --- |
| Date | 21 Dec 2026 (real-terminal frame times measured 20 Dec 2026) |
| Machine | Apple M5, arm64 (`aarch64-apple-darwin`), macOS 27.2.1 (26B131) |
| Rust / Cargo | 1.100.0 (0ef1bc386 2026-11-09) / 1.100.0 |
| Terminals | Ghostty 1.4.0 (font size 11) and kitty 0.51.1 (font size 10), 130×42 cells, zero padding |
| Tools | cargo-nextest 0.9.154, cargo-deny 0.22.3, cargo-shear 1.14.1, typos-cli 1.53.0, committed 1.1.12 |
| Workspace version | `0.1.0` ([Cargo.toml](../Cargo.toml)) |
| Base commit | `4d679cb` (`integration/130r-v1`, after multiplayer, sound, UI, geometry and release-scope work) |

## Frame times and cadence

### Real terminals (measured 20 Dec 2026)

Release build, Monza Time Trial scene, player Spec car, shadows, HUD updated
every frame, full adaptive-resolution logic, 130×42-cell windows. "Work" is
per-frame time from loop start to terminal flush, excluding the 60 Hz deadline
wait; presented fps is frames presented divided by wall seconds (app-side).
Full table and method: [3d-view.md](3d-view.md#frame-measurements-in-real-terminals).

| Terminal | Medium | Source tier | Work p50 / p95 (ms) | Max p95 (ms) | Presented fps |
| --- | --- | --- | ---: | ---: | ---: |
| kitty 0.51.1 | shared memory | 960×540, 3 runs (200 frames each) | 1.39 / 2.19 · 1.28 / 2.05 · 1.97 / 2.68 | 2.68 | 60.3 |
| kitty 0.51.1 | shared memory | 960×540 → 1280×720 (420 frames, stepped up once) | 1.56 / 2.03 (whole run) | 2.03 | 60.1 |
| kitty 0.51.1 | temp file | 960×540 | 1.77 / 1.98 | 1.98 | 60.3 |
| kitty 0.51.1 | inline zlib | 960×540 | 2.76 / 2.87 | 2.87 | 60.3 |
| Ghostty 1.4.0 | shared memory | 960×540, 3 runs (200 frames each) | 2.01 / 2.39 · 2.14 / 2.47 · 1.84 / 2.07 | 2.47 | 60.2–60.3 |
| Ghostty 1.4.0 | shared memory | 960×540 → 1280×720 (420 frames, stepped up once) | 2.32 / 2.86 (whole run) | 2.86 | 60.1 |
| Ghostty 1.4.0 | temp file | 960×540 | 2.57 / 3.02 | 3.02 | 60.3 |
| Ghostty 1.4.0 | inline zlib | 960×540 | 3.44 / 3.65 | 3.65 | 60.3 |

At the default 960×540 tier, p95 work was 2.05–2.68 ms on kitty and 2.07–2.47 ms
on Ghostty, well inside the 16.7 ms budget for 60 fps. Adaptive step-up to
1280×720 happened once in both terminals and kept p95 under 3 ms. Probe and
first-frame replies were 0–6 ms.

Honest limits of this measurement:

- Display-side cadence (screen-recorder frame counting) was **not** repeated;
  presented fps is app-side. Spike 1's recorder observation (54–57 displayed
  fps under a ~57 fps recorder ceiling, no tearing with shared memory) is the
  related evidence.
- Adaptive step-down was not forced in a real terminal; it is covered by
  headless controller tests. Temp file and inline zlib were run for about
  3.3 s only. tmux, SSH and the remote inline cap were not tested end to end.
- The real-terminal runs used the **Monza Time Trial** only. A real kitty or
  Ghostty window was **not** measured for the 20-car Quick Race, the showroom
  hero, Monaco or the other circuits.
- The 3D showroom hero was measured only in the fake-Kitty PTY harness (below).

### 20-car Quick Race in the fake-Kitty PTY (measured 21 Dec 2026)

Release binary, Monza Quick Race defaults (Advanced, Short, Pro, Dry, team 0,
grid slot 20, player parked), real Metal rendering and shared-memory frames
into a 130×42 PTY with a fake Kitty responder, `130R_NO_AUDIO=1`:

| Frames | Tier start → end | Work p50 / p95 (ms) | Max work (ms) | Presented fps |
| ---: | --- | ---: | ---: | ---: |
| 230 (`BENCH_FRAMES=230`), measured 21 Dec 2026 | 960×540 → 960×540 | 1.79 / 2.09 | 2.95 | 60.2 |
| 900, measured 21 Dec 2026 run 1 | 960×540 → 1280×720, 1 change | 1.79 / 5.16 | 8.20 | 60.0 |
| 900, measured 21 Dec 2026 run 2 | 960×540 → 1280×720, 1 change | 2.44 / 5.36 | 8.62 | 60.0 |

The earlier 20 Dec 2026 recordings of the same probe in
[3d-view.md](3d-view.md#20-car-quick-race-frame-probe-headless-fake-kitty-pty)
were 0.66 / 2.53 · 1.47 / 3.25 (max 10.04) at 230 frames and 0.75 / 1.30 ·
2.56 / 3.45 · 2.91 / 5.43 (max 8.52) at 900 frames. These exclude a real
terminal emulator painting frames; **the 20-car race was not timed in a real
kitty or Ghostty window**.

### Showroom hero in the fake-Kitty PTY (measured 21 Dec 2026)

Release build, 120×30 cells, 680×520 hero over shared memory, 30 fps target:

| Run | Cadence | Work p50 / p95 (ms) |
| --- | --- | --- |
| Recorded in [3d-view.md](3d-view.md#showroom-hero-paddock-opening-screens) | 30.0 fps over 4.00 s (120 frames) | 2.67 / 4.10 |
| Re-measured 21 Dec 2026 | 30.0 fps over 4.00 s (120 frames) | 1.73 / 8.97 |

Debug build recorded earlier: 30.0 fps, p50 4.49 / p95 6.07 ms. Real
kitty/Ghostty windows were not measured for the hero.

## Replay determinism

The simulation runs at a fixed 500 Hz on integer 2 ms ticks, uses seeded random
draws and logs canonical per-tick actions (`130RLOG4`), never physical keys
or wall-clock time. Tests run on 21 Dec 2026:

| Command (focused tests) | Result |
| --- | --- |
| `cargo test -p engine --test session replay_of_the_recorded_lap_matches_live_state_at_every_frame_rate -- --nocapture` | pass (16.1 s): two headless replays equal the live result; fresh session replay equals the live snapshot; 30, 60, 144 and 240 fps render loops give the same result |
| `cargo test -p engine --test session monza_step_halving_converges -- --nocapture` | pass (8.1 s): lap ms at 1 / 2 / 4 / 8 substeps = 116,080 / 114,922 / 114,626 / 114,414; changes 1,158 / 296 / 212 ms (production default is 4 substeps) |
| `cargo test -p engine --test time_trial valid_faster_lap_sets_record_and_ghost_and_ghost_log_replays_to_same_state -- --nocapture` | pass (4.0 s): Monza Advanced Dry Soft scripted lap 114,626 ms; raw log 229,281 bytes; Ghost 8,306 bytes (27.6× smaller); replay equals live final state hash, history hash, tick count and lap time |
| `cargo test -p engine --test time_trial ghost_drives_alongside_without_colliding_or_changing_the_player_simulation` | pass (9.3 s): with and without a Ghost, `state_hash` and `history_hash` are equal at every checked tick (57,313-tick parked run and 12,000-tick driving run) |
| `cargo test -p engine --test pit_damage pit_stop_run_replays_deterministically_from_the_canonical_action_log` | pass (9.1 s): a Beginner run through the pit lane replays to the same tick count, state hash, history hash, laps and last lap time |
| `cargo test -p engine --test car_feel replay_is_identical_across_runs_and_render_frame_rates` | pass (0.24 s) |
| `cargo test -p engine --test live_race state_hash_replays_identically_and_changes_with_a_perturbed_input` | pass (0.30 s) |
| `cargo test -p engine --test prediction_checkpoint exported_human_state_replays_exactly_like_the_host_car` | pass (0.08 s): checkpoint restore and 200-tick replay match state hash, history hash and snapshots except the trace-derived live delta |

The current step-halving output (`116,080 → 114,922 → 114,626 → 114,414` ms)
differs from the historical table in
[spikes/08-monza-convergence.md](spikes/08-monza-convergence.md)
(`116,130 → 114,956 → 114,682 → 114,548` ms); that spike predates later
control changes. Both show shrinking changes as the internal step halves; the
numbers above are the ones the current test prints.

Further determinism and replay evidence recorded in the docs:

- [time-trial.md](time-trial.md): a Ghost is a zlib-compressed canonical log
  (8,306 bytes for the 114.626 s lap); replay gives the same lap time, final
  state hash and history hash as live driving; the Ghost never changes the
  player's state hash or history hash; profile schema 3 saves are atomic, and
  a newer schema is refused without overwriting.
- [pit-damage.md](pit-damage.md): MFD Compound changes and the pit limiter are
  recorded as canonical actions, so a pit stop replays to the same state hash;
  the state hash includes Aero damage flags, limiter limit, Compound, Tyre wear
  and Weather preset.
- [controls.md](controls.md): all Advanced controls are canonical `ActionState`
  bits logged per tick (`130RLOG4`, four bytes per tick); MFD adjustments apply
  on the next tick and are recorded in the log.
- [multiplayer.md](multiplayer.md): on the deterministic in-memory network, a
  lossy scenario (3 clients, 0/50/100 ms RTT, jitter, 2–5% loss, reordering and
  duplicates) produced host order `[0, 1, 2, 3]`, state hash `7fe535b24e7d7979`,
  and replaying it twice gave the identical hash, order, tick and event count.
  This is simulated, not a physical-network measurement.

## Track validation report

Command run on 21 Dec 2026 from the workspace root:

```sh
cargo test -p engine --test track every_shipped_track_pack_passes_validation -- --nocapture
```

Result: `test every_shipped_track_pack_passes_validation ... ok`, 1 passed in
0.09 s. Values below are read from the shipped `data/tracks/*.json` packs.

### Length and validation

| Circuit | Official length (m) | Pack length (m) | Deviation | Direction | Corners | Elevation range (m) | Validation |
| --- | ---: | ---: | ---: | --- | ---: | ---: | --- |
| Monza | 5,793.0 | 5,796.94 | +3.94 m (+0.068%) | clockwise | 8 complexes | 12.8 (anchors 0.0–12.8) | pass |
| Suzuka | 5,807.0 | 5,804.96 | −2.04 m (−0.035%) | clockwise | 16 complexes | 40.4 (anchors 18.0–58.4) | pass |
| Buddh | 5,125.0 | 5,123.57 | −1.43 m (−0.028%) | clockwise | 16 | 14.0 (anchors 0.0–14.0) | pass |
| COTA | 5,513.0 | 5,499.96 | −13.04 m (−0.237%) | counter-clockwise | 20 | 40.0 (anchors 0.0–40.0) | pass |
| Monaco | 3,337.0 | 3,321.06 | −15.94 m (−0.478%) | clockwise | 15 complexes (T1 to T18-19) | 42.0 (anchors 18.0–58.4) | pass |

Every pack is inside the 0.5% design target and the ±1% validator limit. The
validator also checks closure, point spacing, self-crossings (allowed only
under a bridge or tunnel span), required metadata and counts, zone ordering,
coordinate consistency, the track-limit boundary, racing-line corridor and
estimated lap time, and barrier and pit-lane geometry.

### Layout details

| Circuit | Barriers | Kerbs | Run-off | Grandstands | Straight Mode zones | Overtake pairs | Bridge / tunnel |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Monza | 32 | 13 | 8 | 8 | 4 | 1 | none |
| Suzuka | 55 | 23 | 16 | 15 | 2 | 1 | 1 bridge (`crossover_overpass`, 4966–5022 m, 5.0 m clearance) |
| Buddh | 26 | 23 | 12 | 14 | 2 | 2 | none |
| COTA | 54 | 42 | 19 | 8 | 2 | 1 | none |
| Monaco | 48 | 25 | 4 | 6 | 0 (Straight Mode disabled all lap) | 1 | 2 tunnels (`portier_gallery` 1472–1490 m, 4.8 m; `monaco_tunnel` 1576–1933 m, 5.5 m) |

Every shipped circuit sets `pit_lane.speed_limit_kmh = 80.0`, ships 20 grid
slots and 20 pit boxes, and has `tum_racetrack_database_used: false` and
`official_f1_fia_maps_or_satellite_imagery_used: false` in its provenance
block. Scenery anchors per circuit: Monza 25 (8 grandstands, 2 big screens),
Suzuka 36 (15 grandstands, 1 bridge deck), Buddh 37 (14 grandstands, 4 big
screens, banked T10–T12 at 7°), COTA 27 (8 grandstands, 2 big screens, one
observation tower, 40 m elevation), Monaco 22 (6 grandstands, 1 harbour basin,
1 Casino Square landmark, 2 tunnels). Full sourced-versus-estimated detail per
circuit is in [data/tracks/README.md](../data/tracks/README.md).

### Geometry and scenery fixes measured for this release

- **Folded inside barriers repaired (ticket 27):** inside barriers whose offset
  exceeded the local corner radius were repaired in the track-author presets
  and packs regenerated (for example Monza Rettifilo left stretch
  −0.383 → valid, Roggia left −0.409 → valid, Monaco Nouvelle Chicane right
  −0.217 → valid). The validator now rejects folded inside barrier offsets
  (`validator_rejects_folded_inside_barrier_offsets`), and all five packs pass.
- **Barrier jumps and whole-car wall contact (ticket 27):** barrier offsets are
  read from the active barrier span at the car's station, so inward jumps clamp
  immediately (COTA right at s = 420 m: 30 → 12 m; COTA left at s = 700 m;
  Monza left at s = 5270 m and s = 5330 m). One shared 12-point footprint
  resolver handles the player and AI; regression tests keep every footprint
  point within 3 cm of the barrier line on straights, at 10° and 20°, at the
  worst corners of all five circuits and across the COTA jump.
- **Walls follow the true barrier curve (ticket 27):** adaptive barrier
  sampling keeps drawn chords within 1.2 cm of the true curve; the measured
  largest chord deviation across all barriers of all five circuits is
  **1.42 cm** (unit-test bound 2 cm). Scenery triangle counts: Monza 111,786,
  Suzuka 120,232, Buddh 113,396, COTA 112,546, Monaco 125,644, all inside the
  budget tests.
- **Grandstands clear of the track (ticket 32):** every grandstand footprint
  (including the cantilever roof) is validated against the road ribbon with a
  2.0 m minimum clearance. All 51 stands across the five packs pass; the
  tightest is Monaco's Tabac stand at **2.27 m**. Buddh's `t3_grandstand` moved
  from the inside of Turn 3 (where it overlapped the road over s =
  639.95–667.95 m) to the outside at lateral +28 m, 20.13 m from the tarmac;
  `t8_grandstand` moved from lateral −28 m to −24 m (9.20 m from the T13
  tarmac).
- **Car grounding and shadows (ticket 27):** the four-wheel road-plane fit
  leaves the largest wheel-bottom error at 0.67 cm across the steepest
  sections, crests, valleys and ±1.2 m lateral offsets (unit-test bound
  1.2 cm); the shadow depth bias is bounded at 9.5 cm along the light ray.
- **OSM attribution:** centrelines come from OpenStreetMap via Overpass under
  ODbL 1.0 (© OpenStreetMap contributors). Track data is a derivative
  database; see the attribution in the README and data/tracks/README.md.

## Behaviour check for every Advanced control

`cargo test -p engine --test controls` run on 21 Dec 2026: **15 passed, 0
failed** in 7.76 s. The tests are:
`active_aero_closes_on_lifting_and_zone_end_and_toggle_only_works_in_a_zone`,
`straight_mode_use_is_measurably_faster_on_a_straight_than_corner_mode`,
`overtake_mode_does_not_unlock_beyond_one_second_at_the_detection_point`,
`overtake_mode_unlocks_within_one_second_for_the_next_lap_only`,
`overtake_mode_holds_full_power_to_337_kmh_and_adds_half_a_megajoule`,
`boost_hold_adds_150_kw_and_depletes_the_battery`,
`harvesting_from_braking_charges_the_battery`,
`harvesting_from_lift_off_part_throttle_and_superclip_charges_the_battery`,
`lift_and_coast_costs_time_and_charges_the_battery`,
`brake_bias_changes_front_and_rear_lock_up_tendency`,
`brake_migration_moves_bias_with_pedal_pressure_and_changes_lock_up`,
`differential_entry_mid_and_exit_each_change_car_behaviour`,
`engine_map_changes_pace_and_fuel_consumption`,
`mfd_pages_open_and_adjust_settings_without_pausing`, and
`default_advanced_keys_cover_the_2026_controls_and_are_rebindable`.

The table maps every default key in the Advanced layout to what changes and
the evidence for it. All values are from [controls.md](controls.md) and the
headless tests it cites; the headless tests drive the public session API, and
the PTY tests in `crates/cli/tests/terminal.rs` and
`crates/cli/tests/view3d.rs` check the screen output.

| Key | Action | What changes in the simulation or HUD | Evidence |
| --- | --- | --- | --- |
| `W` / `S` | Throttle / Brake | Ramped pedals (Advanced ramps 0.12 s throttle, 0.08 s brake). Holding `S` at rest for 0.35 s selects reverse; then `W` is the reverse throttle. During the 2 s stationary pit stop pedals are ignored. | `controls.rs` default-key test; `session.rs::advanced_session_shifts_eight_gears_and_reverses_with_throttle`; `pit_damage.rs` manual stop; measured Advanced reverse 20.82 km/h / 2.495 m backward in 1 s (controls.md) |
| `A` / `D` | Steer left / right | Ramped speed-sensitive steering lock (Advanced ramp 0.22 s in, 0.14 s out; lock 1.3× at 60 km/h easing to 0.8× at 200 km/h). | `controls.rs` default-key test; `car_feel.rs`; controls.md |
| `F` / `G` | Half throttle / half brake | 50% pedal target; the full key overrides it. | `controls.rs` default-key test; `sim.rs` / controls.md |
| `Q` / `E` | Gear down / up | Manual 8-speed gearbox; over-rev downshifts are rejected; `SHIFT UP` cue at 14,000 rpm in gears 1–7. | `controls.rs` default-key test (Q/E); `session.rs::advanced_session_shifts_eight_gears_and_reverses_with_throttle`; `session_ui.rs` HUD test |
| `Space` | Boost (hold) | Adds up to +150 kW while held with throttle and drains the battery (measured +150 kW at 250 km/h, at least 50 kJ more drain in 0.5 s). | `boost_hold_adds_150_kw_and_depletes_the_battery` |
| `Z` | Overtake Mode | Toggles Overtake Mode on/off while available; detection within 1.0 s arms it for the next lap only, adding +0.5 MJ capacity and holding 350 kW MGU-K to 337 km/h. | `overtake_mode_unlocks_within_one_second_for_the_next_lap_only`, `overtake_mode_does_not_unlock_beyond_one_second_at_the_detection_point`, `overtake_mode_holds_full_power_to_337_kmh_and_adds_half_a_megajoule` |
| `X` | Active Aero | Toggles Straight Mode inside a Straight Mode zone on full throttle; closes on braking, lifting or zone end. Measured on Monza s = 0–400 m: Corner Mode 9.882 s / 298.1 km/h, Straight Mode 9.804 s / 309.1 km/h. | `active_aero_closes_on_lifting_and_zone_end_and_toggle_only_works_in_a_zone`, `straight_mode_use_is_measurably_faster_on_a_straight_than_corner_mode` |
| `[` / `]` | Brake bias rearward / forward | Shifts front brake bias 1% per press (45–72%). At 0.72 the fronts lock first (tick 34), at 0.45 the rears lock first (tick 45). | `brake_bias_changes_front_and_rear_lock_up_tendency` |
| `O` | MFD open/close | Opens the MFD overlay without pausing the clock or physics. | `mfd_pages_open_and_adjust_settings_without_pausing`; PTY `monza_hud_shows_2026_controls_and_mfd_adjusts_without_pausing` |
| `Tab` | MFD next page | Cycles Brakes → Differential → Energy → Info → Pit → Brakes. | `mfd_pages_open_and_adjust_settings_without_pausing` |
| `;` / `'` | MFD select up / down | Moves the selected row on the current page. | `mfd_pages_open_and_adjust_settings_without_pausing` |
| `,` / `.` | MFD adjust down / up | Changes the selected value on the next tick: brake migration 0–5, differential entry/mid/exit 0–4, engine map Save/Race/Push, Pit Compound in Dry. | `mfd_pages_open_and_adjust_settings_without_pausing`, `brake_migration_moves_bias_with_pedal_pressure_and_changes_lock_up`, `differential_entry_mid_and_exit_each_change_car_behaviour`, `engine_map_changes_pace_and_fuel_consumption`; `pit_damage.rs::mfd_pit_page_and_weather_preset_choose_the_pit_stop_compound` |
| `R` | Reset to track | Returns the car to the centreline; Time Trial adds 5 s to the current lap; a race adds a +5 s race-time penalty (`+5s RESET TO TRACK`). | `session.rs::reset_to_track_returns_to_the_centreline_with_a_penalty_and_keeps_the_lap_clock`; `penalties.rs`; PTY `quick_race_advanced_reset_shows_penalty_notice_and_results_penalty` |
| `\` | Pit limiter | Toggles the manual pit limiter; caps throttle at the circuit's 80 km/h limit (settles 78.4–78.7 km/h under full throttle); ignored in Beginner. | `pit_damage.rs::advanced_manual_pit_limiter_toggle_caps_speed_while_beginner_ignores_it`, `advanced_manual_pit_limiter_braking_and_box_release_fits_fresh_tyres` |
| `C` | Camera cycle | 3D view only: Chase camera → T-cam → Cockpit camera; render-only and never feeds the simulation. | `render/camera.rs` tests (`cameras_cycle_in_glossary_order`, Chase camera placement); PTY `fake_kitty_terminal_gets_the_3d_view_with_valid_framing_hud_cameras_and_cleanup`; docs/3d-view.md; default-key test |
| `Esc` | Pause | Solo sessions: freezes the session clock and the car; `Q` then `Y` confirms quitting. Live multiplayer: opens `Leave race? Y/N` without pausing. | `session.rs::pause_freezes_the_session_clock_and_the_car_until_resumed`; PTY pause/quit tests; multiplayer leave tests |
| `Ctrl-C` | Quit | Not a rebindable action: quits the app at any time, restores the terminal and cleans up images/network. | Terminal guard and PTY cleanup tests (docs/3d-view.md, docs/ui.md) |
| `H` | HUD detail | **Reserved: bound and rebindable, but pressing it has no gameplay or HUD effect in v1.** `Action::HudDetail` has no `ActionState` bit and `hold_bit` / `edge_bit` map it to `None`; docs/controls.md says the HUD detail toggle arrives with a later HUD detail pass. | `input.rs` binding test `default_advanced_keys_cover_the_2026_controls_and_are_rebindable`; `profile.rs` binding list; `session_ui.rs::hold_bit`/`edge_bit`; `ActionState::ALL_BITS` = 22 bits (0–21) |
| `T` | Radio | **Reserved: bound and rebindable, but pressing it has no gameplay or HUD effect in v1.** `Action::Radio` has no `ActionState` bit and is reserved for team radio messages, which are deferred. | Same as `H`; docs/controls.md; docs/deferred.md |
| `N` | Neutral | **Reserved: bound and rebindable, but pressing it has no gameplay or HUD effect in v1.** `Action::Neutral` has no `ActionState` bit, and the manual gearbox selects neutral and reverse only through the brake/throttle rules, not through this key. | Same as `H`; `car.rs` reverse-from-neutral rule; docs/controls.md |

Additional Advanced behaviours shown by the same tests and docs: all four
harvest paths (braking, lift-off, part throttle, superclip) and lift-and-coast
(`harvesting_from_braking_charges_the_battery`,
`harvesting_from_lift_off_part_throttle_and_superclip_charges_the_battery`,
`lift_and_coast_costs_time_and_charges_the_battery`); deployment taper from
350 kW at 290 km/h to zero at 350 km/h; engine maps Save/Race/Push (fuel used
Push > Race > Save by at least 0.05 kg between adjacent maps); MFD Pit page
Compound choice; the full default binding list is pinned by
`default_advanced_keys_cover_the_2026_controls_and_are_rebindable` and the
Settings rebinding PTY test `settings_rebinds_overtake_mode_and_persists_the_new_key`.

Beginner keys (`W`, `S`, `A`/`D`, `Space`, `Esc`, `C`) and every Beginner aid
are covered by `crates/engine/tests/beginner.rs` (14 tests) and the measured
tables in [controls.md](controls.md#beginner-scheme).

Driving keys (`WASD` / `Arrows`) are covered by the mapping and profile tests in
`crates/engine/tests/profile.rs` and the PTY tests
`settings_driving_keys_toggle_persists_and_arrow_keys_drive_in_textmode`,
`quick_race_arrow_driving_keeps_start_guidance_and_hints_on_arrows`,
`multiplayer_live_arrows_hints_follow_driving_keys` and
`three_d_view_arrow_driving_shows_arrow_hints_and_holds_and_releases_arrows`.

## 3D screenshot gallery

- 54 PNG frames, 960×540, in [`docs/screenshots/3d-view/`](screenshots/3d-view/):
  - Monza: files 01–10 (10 frames)
  - Suzuka: files 11–24 (14 frames)
  - Buddh: files 25–34 (10 frames; frame 34 is the Turn 3 grandstand view)
  - COTA: files 35–42 (8 frames)
  - Monaco: files 43–54 (12 frames)
- Regenerate with:

  ```sh
  cargo run --release -p cli -- gallery --out docs/screenshots/3d-view
  # optional: --width 960 --height 540 (default 960×540)
  ```

- Regenerated on 21 Dec 2026 with the release binary into a temporary directory:
  54 files written in 1.15 s, and `shasum -a 256` of all 54 files matched the
  committed files (diff of the two checksum lists was empty; all 54
  byte-identical). Sample SHA-256 hashes:
  - `01-monza-main-straight-chase.png`:
    `20daa24625a67adeb2c751146717aa9eb108dec2740c89f3aac71efb715a4231`
  - `43-monaco-harbour-chase.png`:
    `8c5724993f15d5624e55081c85a1a663c8dd687c27dfaea1080559fed4f379f5`
  - `54-monaco-heavy-rain-chase.png`:
    `4b7d186c865271e9bca93aeb390e22fcc152d5d9c7cfb4538ccc6c19a07bd728`
- The gallery renders offscreen with no terminal; it is a visual review aid,
  not a pass/fail test. Determinism note from ticket 32: two independent
  renders to `docs/screenshots/3d-view` were byte-identical; 48 existing PNG
  files were byte-identical when the Turn 3 scene was added and COTA/Monaco
  were renumbered. The gallery scene list and per-circuit contents are in
  [3d-view.md](3d-view.md#screenshot-gallery).

## Audio listening check

Automated evidence (passing on 21 Dec 2026):

- `cargo test -p audio`: 14 synthesis tests pass in 0.17 s plus 1 doc test.
  They cover RPM-to-pitch mapping, shift cut, over-run crackle, rev limiter,
  MGU-K whine on Boost and Overtake Mode, tyre scrub on wheelspin and lock-up,
  wind/road/kerb/rain voices, gain bounds with every voice at full level
  across 8–96 kHz (all samples finite and strictly inside (−1, 1)), Volume
  scaling and zero silence, mute/pause/missing-snapshot silence, click-free
  pause fades, and bit-identical output across arbitrary buffer boundaries.
- PTY tests cover Settings Sound/Volume persistence, the `(audio unavailable)`
  note with `130R_NO_AUDIO=1`, a responsive session with the test sink, and
  `130r audio-demo` writing a 48 kHz PCM WAV.
- `target/release/130r audio-demo --out <tmp>/engine-check.wav` regenerated
  the demo on 21 Dec 2026: 828,524 bytes, RIFF WAVE PCM 16-bit mono 48 kHz,
  8.63 s, SHA-256 `4b42353d772be28e4c8c4aa50b2a42f46a9e4a15e5069e732bdcb301b77d6291`,
  byte-identical to the committed [`docs/sound/engine-check.wav`](sound/engine-check.wav).

**Status: pending the user's listening check.** The agent cannot judge the
sound by ear, and real CoreAudio playback of the stream on the Mac has not
been confirmed by a person. The check is:

```sh
afplay docs/sound/engine-check.wav
```

What to listen for at each timestamp (idle, pulls, shift cut, rev limiter,
Boost, Overtake Mode, over-run crackle, tyre scrub, lock-up, kerb rumble,
Light rain, Heavy rain, pause fade, resume fade) is in
[sound.md](sound.md#manual-listening-check). The committed WAV and the
automated tests are verified; how the mix sounds is not.

## Multiplayer validation summary

Source: [multiplayer.md](multiplayer.md) and its "What is verified and what is
pending" section (ticket 39, 21 Dec 2026). No network code changed in this
ticket; default tests stay offline.

- **Transport gate passed (21 Dec 2026):** iroh 1.7.0, iroh-tickets 1.0.0 and
  tokio 1.54.2 build and pass `cargo deny check`; Direct relay-off dial works
  between local endpoints, QUIC datagrams work directly and relayed, and the
  N0 public relay path works from this machine through the Singapore relay.
- **Net real-socket probes:** 8 of 8 pass (`130R_NET_PROBE=1`), including
  `iroh_transport_n0_relay_only_full_flow` (host + 2 clients, 3 cars, relayed
  on both ends, host order `[0, 1, 2]`, 122-char ticket, 116 snapshots with
  largest 319 B, client input frames 623 / 592 with largest 809 B, host leave
  `Bye { HostLeft }` delivered to both clients; 29.6 s for all eight).
- **Two-process PTY runs (debug build, release-validation re-runs, two runs
  each):**
  - Direct: ticket 144 chars, host lobby 9–13 ms, joined 140–200 ms, race
    started 358 ms, finished 1426–1439 ms, total 2134–2152 ms to both `q`
    exits; client lobby tag `DIRECT 27–28 ms`.
  - Online `RelayOnly` over the N0 relay: ticket 122 chars, host lobby
    1513–1520 ms, joined 3529–4700 ms, race started 3954–5468 ms, finished
    5041–6543 ms, total 6063–7677 ms; client lobby tag `RELAY 297–428 ms`;
    both HUDs show `RELAY`, both reach the `Multiplayer · Results · Monza`
    screen, exit 0 with terminal restored and no leftover files.
  - In-process CLI probes: Direct ticket 144 chars, joined ~75 ms, finished
    ~0.98 s, tag `DIRECT 3–5 ms`; Online N0 ticket 218 chars, bind+ticket
    0.48–1.71 s, path selected Direct on the same machine, tag `DIRECT 3–6 ms`.
- **Simulated in-memory network (no sockets):** 2 clients at 0/50 ms RTT
  finish in order `[0, 1, 2]`; a lossy 3-client run (0/50/100 ms RTT,
  3–5 ms jitter, 2–5% loss, 2–5% reorder, 1% duplicate) finishes in order
  `[0, 1, 2, 3]` with state hash `7fe535b24e7d7979`; a 4-client lossy run
  finishes in order `[0, 1, 2, 3, 4]`; replaying the lossy scenario gives the
  identical hash, order, tick and event count; RTT estimates 2 / 52 / 104 ms
  for 0 / 50 / 100 ms links; input sampling runs at 126 calls per simulated
  second under 16 ms polling.
- **Prediction and host delay (simulated, 100 ms RTT unless noted):** client
  own-car reaction is 5 ticks (10 ms) at 100 ms RTT + 5 ms jitter + reorder +
  duplicates + 4% loss (first own-car change within 12 ms in the CLI/CPU
  probe), against 74 ms when waiting for the host. With `HostInputDelay::Auto`
  (resolved to 33 ticks = 66 ms) the host's authoritative reaction is 68 ms
  and the guest's is 74 ms; with `Off` the host had a 72 ms head start.
  Reconciliation keeps smoothed corrections to at most 0.168 m after an
  injected gentle contact and snaps only on large jumps. Prediction CPU cost
  in the release `RaceSource::step + frame` probe: 1.0 µs/frame without
  prediction and 474.4 µs/frame with prediction (about 3% of a 16 ms frame
  budget; 250 frames, 3,339 predicted ticks).
- **Wire sizes:** real-host `Snapshot` is 238–508 bytes for 2–8 humans (cap
  8192 B); sentinel worst case 606 B; `Checkpoint` 558 B real / 645 B sentinel
  (cap 1024 B); `InputFrame` up to 808 B at 200 actions (cap 1024 B), below
  the measured 1351 B direct and 1288 B relay datagram limits.
- **Security and limits:** protocol caps, bounds and permutation checks,
  malformed input rejection without panics, name validation and sanitising,
  3 s handshake timeout, 16 pending connections, per-connection control rate
  limit, 2 s input heartbeat DNF, 3 s host-lost timeout, 8-player maximum, no
  rejoin, redacted ticket `Debug` output and no ticket logging. Each rule has
  an offline regression test listed in multiplayer.md.
- **Ticket 39 checks on the final tree:** `cargo fmt`, clippy, nextest (594
  passed, 0 failed, 15 skipped, 526.0 s), doc tests, `cargo deny check`,
  `cargo shear --deny-warnings`, `typos`, release build and commit check all
  passed; the release binary measured 24,001,008 bytes.

Still pending or not verified for multiplayer:

- **Two-home friend test:** a real internet race between two machines on
  different networks (NAT traversal and a relay-to-direct path upgrade while
  connected) has not been run. All real-transport runs used local endpoints or
  two processes on one machine.
- **8-player real-socket race:** real-socket runs used 3 players in the net
  probes and 2 CLI processes; 8-player sizing, lobby logic and races are
  covered offline and in-memory only.
- **Self-hosted relay:** `RelayChoice::Custom` / `130R_MP_RELAY_URL` is covered
  by config and bind/timeout tests only; no full race through a live
  self-hosted `iroh-relay` was run. The N0 `RelayOnly` path is verified.
- **Prediction over real internet latency and loss:** prediction runs in the
  CLI Direct and relayed two-process runs, but its reaction, correction and
  CPU numbers come from the simulated network and offline probes.
- **N0 DNS/Pkarr lookup by endpoint id alone** was verified from iroh
  source/docs; the probe tickets carry the relay URL or direct addresses.
- **Linux and Windows:** not verified locally; CI must confirm compilation and
  default tests there.

## Human playtest notes

No final-build human playtest session has been recorded yet; that sign-off is
**pending the user**. The notes below are the author-reported issues from
earlier release-build playtests and independent verifiers (from tickets 26–32,
39 and 41, as shipped), with their fixes. They are not quotes and not a
substitute for the final playtest.

| Area | Reported issue | Fix shipped |
| --- | --- | --- |
| Held keys (ticket 26) | In the release build, holding a drive key stopped working while another key was held; steering the car also drew the front wheels the wrong way; Beginner off-track recovery stopped the car dead; Advanced had no reverse or upshift cues; Quick Race defaulted to Advanced. | Release-aware held keys (key stays active until Release on terminals that report it; 250 ms auto-repeat fallback kept for others); one sign flip so front wheels point the right way; rolling off-track recovery at 12 m/s (43.2 km/h); `REVERSE` and `SHIFT UP` (14,000 rpm) HUD flags; Quick Race and scheme pickers default to Beginner. |
| Geometry and rendering (ticket 27) | Play-test geometry problems confirmed by two independent verifiers: cars passed through walls; barrier data folded on itself inside tight corners; walls cut corners instead of following the curve; the pit wall was switched off along the whole pit corridor; cars floated on slopes; shadows detaching from tyres and floor. | Exact barrier offsets at inward jumps; folded inside barrier stretches repaired and rejected by the validator; one shared 12-point whole-car wall resolver with side-aware pit-wall openings; adaptive walls within 1.42 cm; four-wheel road-plane tilt (max wheel error 0.67 cm); tightened shadow bias; pedals ignored during the 2 s pit stop so holding brake cannot select reverse. |
| Paddock UI (ticket 28) | Opening screens were a plain text banner; no branded look, no launch splash, plain first-run and menu screens. | Paddock shell with wordmark and `Terminal Formula Racing` tagline, splash (any key skips), branded first-run, Drive/Garage hub with live context and mini-map info card, restyled pickers/Settings/Records/Career; 80×24 and 256-colour layouts covered. |
| Showroom (ticket 29) | Static info card on the main menu did not show the car. | Live 3D showroom hero on 3D-capable wide terminals (30 fps target, chosen team livery, 24 s turntable, 20 s key-light sweep), silently replaced by the info card when unavailable; stopped and restored around other screens. |
| Beginner reverse (ticket 30) | Beginner could not drive backward: holding `S` selected reverse gear but no key produced reverse throttle. | Holding `S` at rest selects reverse and keeping it held drives backward (18.82 km/h, 2.116 m backward 1 s after selection at 0.438 s); releasing `S` coasts to rest; `W` leaves reverse in two ticks; holding `W` and `S` lets `W` pull away while `S` brakes; Advanced unchanged. |
| Results screens (ticket 31) | Race and Qualifying results were plain full-screen text, unlike the new Paddock menus. | Paddock-styled results and classification screens with the red player highlight, team swatches, 20-car table plus summary card (`RACE SUMMARY` / `QUALIFYING SUMMARY`), wide and 80×24 narrow layouts, 24-bit and 256-colour modes, no Kitty graphics on results. |
| Buddh Turn 3 grandstand (ticket 32) | The Buddh Turn 3 grandstand was drawn on top of the track. | `t3_grandstand` moved to the outside of Turn 3 (20.13 m clear, roof included); `t8_grandstand` moved from −28 m to −24 m (9.20 m from T13); validator rule enforces 2.0 m clearance for all 51 grandstands; tightest is Monaco Tabac at 2.27 m. |
| Multiplayer plan and docs (ticket 39) | Multiplayer was still planned for after v1 in early documents, and the release scope needed finalising once multiplayer moved into v1. | Scope updated to v1 live multiplayer (2–8 humans, no AI cars, iroh Online and Direct modes); ADR 0003 added; multiplayer guide, deferred list and README updated; end-to-end validation recorded. |
| 3D start lamps (ticket 41) | In the 3D view the five start gantry lamps were static bright red geometry and did not follow the race start. | Lamp lenses moved to shader slots 11–15 and driven per frame by the race phase (dark before the sequence, one more lamp per red light, dark at lights out and after the race; unlit in Time Trial, Qualifying and the showroom); gallery scenes stay all-lit so all 54 PNG files remain byte-identical. Covered by unit tests and the gallery byte comparison; the lit-to-unlit look was not checked in a real terminal. |
| Multiplayer ticket copy (ticket 42) | Selecting the wrapped ticket in the host or client lobby did not copy a usable ticket, and pasting wrapped text failed because a ticket cannot contain spaces. | `C` (or `c`) in both lobbies, including on the `JOINING` panel, copies the exact unwrapped ticket through OSC 52 (`pbcopy` also on macOS Terminal.app) and shows `Ticket copied to clipboard.` or a clear error; wrapping stays display-only; `c`/`C` still type on Join race; footer hints, guides and PTY tests updated. |
| Driving keys (ticket 43) | The player reported that the arrow keys could not drive the car; only WASD worked without hand-rebinding keys. | Settings → Driving keys (`WASD` / `Arrows`) wired into every session and view: Advanced uses the editable Arrow layout, Beginner keeps its reduced keys plus the Arrow driving keys, HUD hints/prompts/start guidance and the 3D status line show `↑ ↓ ← →`, and old Player profiles load as `WASD` at schema 3. Covered by engine mapping/profile tests and Textmode, Quick Race, live Multiplayer and 3D view PTY tests. |

Still pending: a **final-build human playtest** (driving feel with real keys on
Ghostty/kitty, sound by ear, menu readability on the player's own terminal,
and multiplayer between two homes) and the user's sign-off on the evidence
above. The two independent geometry verifiers for ticket 27 reported after the
fix, not a fresh final-build session.

## Build, install and installer verification

### Release build

- `cargo build --workspace --release`: pass, 0 warnings (73 s first build);
  `target/release/130r` is 24,001,008 bytes (about 24.0 MB).
- `target/release/130r --version` prints `130r 0.1.0`.
- `target/release/130r --help` lists `130r`, `doctor`, `drive`, `replay`,
  `gallery --out <dir>`, `audio-demo --out <wav>`, `spike2`, `--help` and
  `--version`.
- `130r doctor` with piped input/output (not attached to a terminal) exits 0
  and reports:
  - `3D view support: no — not run, because 130R is not attached to a terminal (piped input/output)`
  - `Truecolour: no — Textmode falls back to 256 colours`
  - `Key-release support: unknown — no terminal to query; the game would use the auto-repeat fallback`
  - `Chosen display path: Textmode (256-colour)`
  - Ghostty/kitty install guidance and the closing line `130r doctor only reports; it changed nothing on this system.`
  With `TERM_PROGRAM=ghostty TERM_PROGRAM_VERSION=1.3.1` it reports that
  Ghostty is older than 1.4.0 and prints `brew upgrade --cask ghostty`. With
  `TERM_PROGRAM=ghostty TERM_PROGRAM_VERSION=1.4.0` and `COLORTERM=truecolor`
  (still piped) it reports truecolour, Textmode (truecolour) and recommends
  running inside a direct terminal because the graphics probe did not run.
  The probe-answered 3D path itself is covered by the PTY tests in
  `crates/cli/tests/view3d.rs` and `docs/3d-view.md`.

### Installer (`install.sh`)

`sh -n install.sh`: pass. The release archive and checksum were built in a
temporary "release" directory with the workflow's asset names (tar containing
`130r`, `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`; checksum written by
`shasum -a 256`), then `install.sh` was run against it with
`130R_RELEASE_BASE_URL=file://…` and temporary `130R_BIN_DIR` directories:

| Test | Result |
| --- | --- |
| Install, `130R_BIN_DIR` on `PATH` | exit 0; `130r-aarch64-apple-darwin.tar.gz: OK`; installed `130r 0.1.0`; prints `PATH: … is already on your PATH.` |
| Install, `130R_BIN_DIR` not on `PATH` | exit 0; prints `PATH: … is not on your PATH yet`, the `export PATH="…:$PATH"` line for `~/.zshrc`, and a note to open a new terminal |
| Tampered archive (one byte appended, original checksum file) | exit 1; `shasum: WARNING: 1 computed checksum did NOT match`; `install.sh: checksum verification failed for 130r-aarch64-apple-darwin.tar.gz; nothing was installed`; nothing installed in the bin directory |
| Missing checksum file | exit 1 during download; nothing installed |
| Unsupported OS (`uname -s` = Linux) | exit 1 with a clear message and the `cargo install --git` source hint |
| Unsupported architecture (`uname -s` = Darwin, `uname -m` = x86_64) | exit 1 with a clear message and the source hint |
| URL construction (fake `curl`) with `130R_VERSION=0.1.0` | requests `https://github.com/yashghogre/130r/releases/download/v0.1.0/130r-aarch64-apple-darwin.tar.gz` and `.sha256` |
| URL construction with `130R_VERSION=v0.2.0` and `130R_REPO=someone/fork` | requests `https://github.com/someone/fork/releases/download/v0.2.0/…` |
| URL construction with defaults | requests `https://github.com/yashghogre/130r/releases/latest/download/…` |
| Leftover temp directories | 0 `130r-install.*` directories left in the temp dir |

The installer was not run against a real GitHub Release (none exists yet; the
repo has no remote configured in this worktree). The `shasum` path is tested;
the `sha256sum` fallback is untested on this Mac (it is not installed).

### `cargo install --git` from a fresh clone

A fresh bare clone of the repository (`git clone --bare` into a temporary
directory) was installed with Cargo on 21 Dec 2026:

```sh
cargo install --offline --git file://<tmp>/repo.git --root <tmp>/install-root \
  --locked --bin 130r cli
```

Result: exit 0 in 49 s; `Installed package cli v0.1.0
(file://<tmp>/repo.git#4d679cbd) (executable 130r)`; the installed
`<tmp>/install-root/bin/130r` is 24,001,008 bytes and prints `130r 0.1.0`.
The clone was at commit `4d679cb`; this ticket changes no Rust sources,
`Cargo.toml` or `Cargo.lock`, so the built code is identical to the release
commit. `--offline` used the local Cargo crate cache: the first online attempt
failed while downloading the `windows` crate from crates.io (HTTP 503 and
"transfer too slow" timeouts from the network, not a project error), and a
second online attempt was not needed. An earlier attempt without the trailing
`cli` package name failed with Cargo's `multiple packages with binaries found:
cli, spike-frame-bench, track-author, track-import` message, which is why the
README and `install.sh` source hint use `--bin 130r cli`.

### Release workflow

- `.github/workflows/release.yml` YAML parses (`ruby -ryaml`), triggers on
  `push` of tags `v*`, uses `permissions: contents: write`, `macos-latest`,
  `actions/checkout@v7`, `dtolnay/rust-toolchain@stable` with
  `targets: aarch64-apple-darwin` and `Swatinem/rust-cache@v2` (the same
  versions as `ci.yml`).
- It checks that the tag equals `v` + the workspace version in `Cargo.toml`,
  builds `cargo build --release --locked --bin 130r --target aarch64-apple-darwin`,
  checks the output is an arm64 Mach-O and (on an arm64 runner) that
  `130r --version` equals `130r <version>`, packages
  `dist/130r-aarch64-apple-darwin.tar.gz` with `README.md`, `LICENSE-MIT` and
  `LICENSE-APACHE` (`COPYFILE_DISABLE=1` avoids AppleDouble files), writes
  `dist/130r-aarch64-apple-darwin.tar.gz.sha256` in `shasum -a 256 -c`
  format, and creates or updates the GitHub Release with `gh` (`--clobber` on
  upload makes a rerun idempotent). No Apple notarization.
- The build uses the explicit `aarch64-apple-darwin` target, so it also works
  if `macos-latest` is an x86_64 runner (cross-compilation with the installed
  Apple SDK); the `--version` execution check runs only when the runner is
  arm64.
- **Not run on GitHub from this ticket.** CI (`ci.yml`) runs on any push,
  including the tag push, so tag only a commit whose CI run is green.
- `ci.yml` commit-message check fix: the check now validates only non-merge
  commits after fixed baseline `010dafb` (`git rev-list --no-merges
  "$base..HEAD"`), falling back to the event range if the baseline is missing.
  Locally, every non-merge commit in `010dafb..HEAD` (35 from earlier work
  plus this ticket's commits; see the verification section) passed
  `committed --commit-file -` and contained no "ticket" word. History before
  `010dafb` (old `Ticket NN:` subjects) is untouched and no longer checked.

### License texts

- `LICENSE-MIT`: MIT licence text, copyright 2026 Yash Ghogre.
- `LICENSE-APACHE`: the canonical Apache License 2.0 text from
  `https://www.apache.org/licenses/LICENSE-2.0.txt` (202 lines, 11,358 bytes,
  SHA-256 `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30`).
- README check: a grep for `F1`, `FIA`, `Formula 1`, `Formula One` and real
  team/driver/series names in `README.md` returned no matches.

## Verification commands on this tree

Run on 21 Dec 2026 from the workspace root on the final tree (no Rust source
changed by this ticket):

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets` | pass, no warnings (24.23 s) |
| `cargo nextest run --workspace --no-fail-fast` | 594 passed, 0 failed, 15 skipped (32 slow), 734.410 s (about 12.2 min); golden tests dominate; default tests stay offline |
| `cargo test --workspace --doc` | pass (1 audio doctest, 2 net doctests) |
| `cargo build --workspace --release` | pass, 0 warnings; `target/release/130r` 24,001,008 bytes; `--version` prints `130r 0.1.0` |
| `typos` | pass, no findings |
| `cargo shear --deny-warnings` | pass, no issues |
| `cargo deny check` | advisories ok, bans ok, licenses ok, sources ok (duplicate-version warnings only) |
| `sh -n install.sh` | pass (POSIX sh syntax; the installer was also run with `/bin/sh`) |
| Installer local tests | pass: on-PATH install, off-PATH install with export hint, tampered archive rejected with exit 1 and nothing installed, missing checksum rejected, unsupported OS and x86_64 Mac rejected, URL construction for default / version / repo override (see [Installer](#installer-installsh)) |
| Fresh-clone `cargo install --git ... --locked --bin 130r cli --offline` | pass in 49 s; installed binary prints `130r 0.1.0` |
| Workflow YAML (`ruby -ryaml` on `.github/workflows/ci.yml` and `release.yml`) | parses ok; no actionlint/shellcheck installed here |
| Commit messages: `git rev-list --no-merges 010dafb..HEAD` checked with `committed --commit-file -` and a `grep -i ticket` | every non-merge commit passes (35 earlier commits plus this ticket's commits; exact hashes in the hand-off report) |
| README forbidden-token grep (`F1`, `FIA`, `Formula 1`, `Formula One`, real team/driver/series names) | no matches |
| `target/release/130r gallery --out <tmp>` compared with committed gallery | 54 of 54 files byte-identical |
| `target/release/130r audio-demo --out <tmp>/engine-check.wav` compared with committed WAV | byte-identical (SHA-256 `4b42353d…d6291`) |

## Pending and unverified checklist

- [ ] GitHub tag `v0.1.0`, push of the release commit and GitHub Release
      publication (not done from this ticket; no remote configured here).
- [ ] CI green on macOS, Linux and Windows for the release commit (not run
      here; Linux and Windows were not run locally).
- [ ] Release workflow run on GitHub and real download through the one-line
      installer from the published release URL.
- [ ] Real-terminal frame timing for the 20-car Quick Race, showroom hero,
      Monaco and the other circuits (only the Monza Time Trial was measured in
      real Ghostty 1.4.0 and kitty 0.51.1).
- [ ] Display-side cadence measurement and forced adaptive step-down in a real
      terminal.
- [ ] `sha256sum -c` installer fallback on a system without `shasum`.
- [ ] User's audio listening check (`afplay docs/sound/engine-check.wav`).
- [ ] Real CoreAudio playback on the Mac (the automated tests open no device).
- [ ] Final-build human playtest sign-off.
- [ ] Two-home friend multiplayer test, including relay-to-direct upgrade.
- [ ] 8-player real-socket race.
- [ ] Full race through a live self-hosted `iroh-relay`.
- [ ] Docker packaging (not planned for v1; no Dockerfile or container in the
      repository).
