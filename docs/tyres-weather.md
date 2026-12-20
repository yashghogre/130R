# Compounds, Tyre wear and Weather presets

This note lists the five Compounds, how Tyre wear builds and lowers grip, and
the three Weather presets (Dry, Light rain, Heavy rain) that are chosen in
Time Trial setup and stay fixed for the whole session.

The research report (`.devlocal/research/terminal-f1-game-design.md`, §3.2 and
§5.3) gives the qualitative model — dry slick peak friction 1.6–2.0, wet/damp
about 0.82 of dry, and three dry Compounds with simple pace and wear — but no
per-Compound table. **Every number below is tuned game balance**, defined with
a doc comment beside the constant in `crates/engine/src/car.rs` or
`crates/engine/src/sim.rs`. The measured columns come from the headless tests
in `crates/engine/tests/tyres_weather.rs` (scripted Beginner driver on Monza,
fixed seed 130, 4 substeps).

## Session setup

Time Trial setup asks, in order:

1. Circuit
2. Scheme (Beginner or Advanced)
3. Weather preset (Dry, Light rain, Heavy rain; Dry is highlighted first)
4. Starting Compound — **only in Dry** (Soft, Medium, Hard; **Medium** is
   highlighted by default)

In Dry the player picks Soft, Medium or Hard. In Light rain every car starts on
**intermediates**; in Heavy rain every car starts on **wets**; the Compound
picker is skipped and no dry Compound can be chosen. The Weather preset never
changes during a session. The canonical input log (`130RLOG4`) stores the
Weather preset and starting Compound, so `130r replay` reproduces the same
conditions.

## Compounds

Grip is a multiplier on the dry soft baseline (peak friction `SPEC_MU_NOMINAL`
2.0 × load sensitivity × Compound grip × Weather grip × Tyre-wear grip).

| Compound | Grip | Wear rate at nominal load (per m) | Forced by | Measured 200→0 km/h stop (Dry) | Measured 1-lap Monza wear | Measured Beginner Monza lap (Dry) |
| --- | ---: | ---: | --- | ---: | ---: | ---: |
| Soft | 1.000 | 0.000020 | Dry choice | 69.1 m | 22.6% | 111.224 s |
| Medium (default) | 0.970 | 0.000013 | Dry choice | 71.1 m | 14.4% | 113.778 s |
| Hard | 0.940 | 0.000007 | Dry choice | 73.2 m | 7.6% | 116.688 s |
| Intermediate | 0.840 | 0.000016 | Light rain | — | 14.1% (Light rain lap) | 150.742 s (Light rain, Intermediate) |
| Wet | 0.760 | 0.000011 | Heavy rain | — | 8.6% (Heavy rain lap) | 182.374 s (Heavy rain, Wet) |

- Grip orders soft > medium > hard > intermediate > wet.
- Every Compound has a different wear rate. Dry one-lap wear on Monza orders
  soft (22.6%) > medium (14.4%) > hard (7.6%); the wet Compounds are measured
  in their own forced weather, where the lower cornering loads give 14.1% per
  Light rain lap (intermediate) and 8.6% per Heavy rain lap (wet).
- Lap times are the standing-start first lap of the scripted Beginner driver
  (pure-pursuit steering and throttle only; braking assist, automatic gearbox,
  ABS, TC, automatic Active Aero and energy are all automatic).

## Tyre wear

- Each physics substep adds
  `wear_rate_per_m(Compound) × distance_travelled × (total tyre load / car weight)`
  to Tyre wear, clamped to `0.0..=1.0`. Total tyre load is the static weight
  plus downforce, so wear grows with distance and with load (faster straights
  and corners wear tyres quicker).
- Grip multiplier from wear: `1 − 0.125 × wear`. At 50% wear grip is 0.9375×
  fresh; at 100% wear it is 0.875× fresh. A worn set therefore lowers cornering
  and braking grip and raises lap times.
- **High-wear threshold: 50% wear (`HIGH_WEAR_THRESHOLD = 0.50`).** When Tyre
  wear reaches the threshold, `high_wear_warning` turns true and the HUD shows
  `TYRE WEAR HIGH` (and the `TYRE` value turns amber).
- A fresh set is fitted at a pit stop: the stop fits the Compound chosen on
  the MFD Pit page (Soft, Medium or Hard in Dry; forced intermediate or wet in
  rain), resets Tyre wear to 0.0 and also repairs Aero damage, with no extra
  time beyond the 2 s stop. `Car::fit_compound` sets the Compound and resets
  wear; `Car::pit_stop` does both and repairs Aero damage. Resetting to the
  track keeps the current tyres and wear. Pit stops and the pit limiter are
  documented with measured numbers in [pit-damage.md](pit-damage.md).

**Measured (Beginner, Dry, Soft, four Monza laps):**

| Lap | Lap time | Tyre wear after lap | High-wear warning |
| ---: | ---: | ---: | --- |
| 1 (from rest) | 111.224 s | 22.6% | off |
| 2 | 110.926 s | 45.0% | off |
| 3 | 114.032 s | 66.8% | on from tick 124,324 (early in lap 3) |
| 4 | 117.306 s | 88.1% | on |

Wear grows every lap, grip falls with it (`wear_grip_factor`), and the flying
laps slow down: lap 3 is 3.1 s slower than lap 2, lap 4 is 6.4 s slower. The
warning is raised on the first tick wear reaches 50% and not before.

## Weather presets

| Weather preset | Grip scale (on top of Compound) | Compound for every car | Measured grip (with forced Compound) | Measured 200→0 km/h stop | Measured Beginner Monza lap |
| --- | ---: | --- | ---: | ---: | ---: |
| Dry | 1.00 | player's choice (default Medium) | 0.970 (Medium) | 71.1 m | 113.778 s (Medium) |
| Light rain | 0.86 | Intermediate | 0.722 | 93.6 m (+32%) | 150.742 s |
| Heavy rain | 0.78 | Wet | 0.593 | 112.4 m (+58%) | 182.374 s |

- Wet presets lower grip and lengthen braking. The 200→0 km/h full-brake test
  is driven in Advanced with canonical actions only (half throttle below
  130 km/h, full throttle above, full brake from 200 km/h).
- Weather stays fixed for the whole session; the HUD shows `WEATHER Dry`,
  `WEATHER Light rain` or `WEATHER Heavy rain`.
- In Beginner, braking assist multiplies its target speed by the current tyre
  grip relative to the dry soft baseline (linear in grip: `0.76 × grip`), and
  its pedal band is 4 km/h. That keeps the assisted line on track as tyres
  wear, on harder Compounds and in both wet presets; the automatic gearbox,
  ABS, traction control, automatic Active Aero and energy still run.

## What the player sees

- **HUD (3D view top rows and Textmode):**
  - row 2: `TYRE Medium 0%` — Compound and wear percentage (`TYRE` value turns
    amber and bold at high wear);
  - row 3: `WEATHER Dry` / `WEATHER Light rain` / `WEATHER Heavy rain` (wet
    presets in blue);
  - row 4 flags: `TYRE WEAR HIGH` in red once wear crosses 50%.
- **MFD Info page (Textmode panel and 3D view bottom summary):** adds
  `Compound / Tyre wear` (`Intermediate 0%`) and `Weather` (`Light rain`).
- **Textmode map:** Dry asphalt is grey `INK_ROAD` (110, 120, 135). In wet
  presets the road ribbon is darker wet asphalt `INK_ROAD_WET` (58, 76, 102),
  with sparse `'` rain marks in Light rain and denser `/` marks in Heavy rain
  over empty map cells (deterministic per cell, redrawn every frame).
- **3D view:** the Weather preset selects the scene look (`weather_look` in
  `crates/cli/src/render/mod.rs`):

  | Weather preset | Wetness (asphalt darkening + rain-streak alpha) | Fog colour | Fog density (/m) | Ambient | Sun |
  | --- | ---: | --- | ---: | ---: | ---: |
  | Dry | 0.00 | 0.58, 0.72, 0.90 | 0.00085 | 0.92 | 1.22 |
  | Light rain | 0.55 | 0.51, 0.61, 0.73 | 0.00145 | 0.99 | 0.86 |
  | Heavy rain | 1.00 | 0.46, 0.52, 0.58 | 0.00220 | 1.05 | 0.55 |

  The shader already darkens every surface by `20% × wetness` and draws two
  layers of slanted rain streaks scaled by `wetness`. Heavy rain matches the
  gallery's wet-scene numbers, so the committed heavy-rain gallery frames are
  unchanged. `130R_FRAME_STATS` writes `weather:` and `wetness:` lines.

## Tests

- Headless session boundary (`crates/engine/tests/tyres_weather.rs`, 6 tests):
  `compounds_have_distinct_grip_and_wear_rates`,
  `dry_compound_grip_and_wear_order_on_track`,
  `tyre_wear_builds_over_laps_lowers_grip_and_raises_lap_time_with_hud_warning`,
  `wet_weather_presets_force_compounds_and_lengthen_braking`,
  `weather_stays_fixed_and_beginner_aids_still_work_in_wet_conditions`,
  `beginner_lap_times_order_compounds_and_weather`.
- Terminal boundary:
  - `crates/cli/tests/terminal.rs`:
    `setup_light_and_heavy_rain_force_compounds_and_show_wet_textmode_state`
    (Light rain and Heavy rain setup, forced Compounds, HUD, MFD Info, wet
    Textmode ink and rain marks, log fields, Esc back) and
    `dry_setup_defaults_to_medium_and_player_can_pick_soft` (Dry default
    Medium, player picks Soft, no rain marks in Dry);
  - `crates/cli/tests/view3d.rs`:
    `three_d_view_heavy_rain_selection_shows_wet_hud_and_wet_scene_stats`
    (Heavy rain chosen in setup, 3D view HUD `WEATHER Heavy rain` /
    `TYRE Wet 0%`, frame stats `weather: Heavy rain` and `wetness: 1.00`) and
    `autostart_with_light_rain_selects_the_light_rain_scene_and_shows_wet_hud`
    (`130R_WEATHER=light`, stats `weather: Light rain`, `wetness: 0.55`, HUD
    `Light rain` / `Intermediate`); plus the unit test
    `weather_presets_select_dry_light_and_heavy_rain_scenes` in `src/view3d.rs`
    for the Dry/Light/Heavy look ordering.
