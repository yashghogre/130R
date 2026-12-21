# Track data

Centreline data in this folder comes from OpenStreetMap, pulled through the
Overpass API.

**© OpenStreetMap contributors** — licensed under the Open Database License
(ODbL) 1.0: <https://opendatacommons.org/licenses/odbl/1-0/>.

This folder is a derivative database of OpenStreetMap data and is kept separate
from the game code (MIT OR Apache-2.0). Keep the attribution and ODbL terms
with any copy or redistribution of these files. Official Formula 1 / FIA maps
and satellite imagery were not used, traced or consulted. The TUM racetrack
database (LGPL-3.0) was not used; any future pack that uses it must credit the
licence and attribution in its `provenance` block.

## Drafts

`drafts/{monza,suzuka,cota,monaco,buddh}.json` are draft centreline packs
(`130r.track-draft/1`) written by the developer-only importer
`crates/track-import`. They hold the closed centreline in local metres,
projection, start/finish point, provenance and OSM element IDs. Widths,
elevation, sectors, grid, pit lane, zones, kerbs, racing line and scenery are
still hand-authored before production. The import reports (03a for Monza,
Suzuka and COTA; 03b for Monaco and Buddh) are development notes kept in the
development workspace and are not required to use or rebuild the data.

Regenerate from the repository root:

```sh
cargo run -p track-import
```

## Production packs

`*.json` directly in this folder (currently `monza.json`, `suzuka.json`,
`buddh.json`, `cota.json` and `monaco.json`) are shipped track packs
(`130r.track-pack/1`). They are loaded and validated through the public
library API (`engine::track::TrackPack::load` for files and
`TrackPack::from_json` for embedded JSON), and the CI test
`every_shipped_track_pack_passes_validation` in
`crates/engine/tests/track.rs` validates every shipped pack.

The five shipped packs are compiled into the `130r` binary at build time
(`include_str!` in `crates/cli/src/session_ui.rs`), so a copied or installed
binary needs no files from this folder at run time. Each embedded pack keeps
its ODbL provenance and attribution fields, and the attribution and ODbL
terms above apply wherever the pack is distributed. `130R_TRACK_PATH=<file>`
loads a specific pack file (a custom pack or a development copy) instead of
the embedded shipped pack.

Each pack is generated from its reviewed draft plus curated metadata (`monza`
from `crates/track-author/src/monza.rs`, `suzuka` from
`crates/track-author/src/suzuka.rs`, `buddh` from
`crates/track-author/src/buddh.rs`, `cota` from
`crates/track-author/src/cota.rs`, `monaco` from
`crates/track-author/src/monaco.rs`) by the developer-only authoring tool. The
tool validates the pack with the public validator before writing it:

```sh
cargo run -p track-author                          # all five circuits
cargo run -p track-author -- --circuit monza       # Monza only
cargo run -p track-author -- --circuit suzuka      # Suzuka only
cargo run -p track-author -- --circuit buddh       # Buddh only
cargo run -p track-author -- --circuit cota        # COTA only
cargo run -p track-author -- --circuit monaco      # Monaco only
```

The command reads `data/tracks/drafts/<circuit>.json` and overwrites
`data/tracks/<circuit>.json`; pass `--draft <path>` / `--out <path>` with
`--circuit` to use other paths. The committed files are the reviewed output
and are tracked data.

### Schema (`130r.track-pack/1`)

All lengths are metres, angles are degrees, speeds are km/h and time is
seconds. Top-level fields:

- `format`: `"130r.track-pack/1"`.
- `circuit`, `name`, `official_length_m`: circuit id, display name and the
  official lap length the validator measures against (Monza 5793.0 m, Suzuka
  5807.0 m, Buddh 5125.0 m, COTA 5513.0 m, Monaco 3337.0 m).
- `provenance`: source, source URL, query, OSM snapshot timestamp, `license`
  (ODbL 1.0) and `attribution`, flags
  `official_f1_fia_maps_or_satellite_imagery_used` (must be false) and
  `tum_racetrack_database_used` (if true, `tum_license` and `tum_attribution`
  are required), importer and authoring tool versions, the draft path it was
  built from, and `field_sources`: a map from section name to whether that
  section is sourced or estimated.
- `geometry`: units and axes (`x` east, `z` north, `y` up), direction of
  travel (`clockwise` / `counter_clockwise`), winding signed area, projection
  origin latitude and longitude, the lateral-offset convention and notes.
- `centerline`: `closed` flag, spline name, `length_m`, and `points` as
  `[x, z]` pairs. The closing segment from the last point back to the first
  is implicit; every segment (including closing) must be 2–5 m long.
- `start_finish`: station `s_m` (0), `x`, `z`, and `heading_deg`.
- `sectors`: exactly three contiguous sectors numbered 1, 2, 3 tiling
  `[0, length_m]`; sectors 2 and 3 begin at the sector boundaries.
- `corners`: named corner complexes with `turns` label (`T1-2`, `T3`, …),
  corner name, entry/apex/exit stations, and optional `bank_deg` (degrees;
  positive raises the left edge of the road, absent means flat). Buddh's
  Turn 10–12 complex carries `bank_deg` so the 3D view builds a banked road
  surface there.
- `width_profile`: `source` and `anchors` (`s_m`, `left_m`, `right_m`),
  interpolated linearly and wrapping from the last anchor back to the first.
  The track-limit boundary is the centreline offset by this profile.
- `elevation_profile`: `source`, `published_range_m`, and `anchors`
  (`s_m`, `y_m`) starting at 0 and closing at the lap length with the same
  height; the anchor range must match `published_range_m` within 0.5 m.
  Corner `bank_deg` values must lie between −30 and 30 degrees.
- `grid_slots`: 20 slots (`slot` 1–20, `s_m`, `lateral_m`, `x`, `z`), slot 1
  closest to the start/finish line, stations decreasing with slot number.
- `pit_lane`: `entry_s_m`, `exit_s_m`, `speed_limit_kmh`, `side`,
  `lane_offset_m` (centre of the pit lane on that side, beyond the track
  edge), `path` (`[x, z]` points from entry to exit) and `boxes` (20 boxes
  with `slot`, `s_m`, `x`, `z`). If `exit_s_m < entry_s_m` the pit lane
  wraps past the start/finish line.
- `straight_mode_zones`: named station intervals (`name`, `start_s_m`,
  `end_s_m`), listed in ascending start order and non-overlapping. An
  interval with `end_s_m < start_s_m` wraps across the start/finish line
  (used by Monza's, Buddh's, COTA's and Suzuka's wrap zones). The list may be
  empty: Monaco runs with Straight Mode disabled for the whole lap, so Active
  Aero never opens and the car stays in Corner Mode.
- `overtake`: list of Overtake Mode point pairs, in ascending detection
  station order; each has `detection_s_m`/`detection_x`/`detection_z` and
  `activation_s_m`/`activation_x`/`activation_z`. Monza, COTA, Suzuka and
  Monaco each have one pair; Buddh has two, one on each former DRS straight.
  Monaco's detection sits between Turns 16 and 17 and its activation between
  Turns 18 and 19 onto the start/finish straight. Activation may wrap past
  the start/finish line relative to detection.
- `kerbs`: kerb strips (`corner`, `start_s_m`, `end_s_m`, `side`, `width_m`);
  ordered and non-overlapping per side.
- `run_off`: run-off areas (`corner`, `start_s_m`, `end_s_m`, `side`,
  `surface` = `asphalt`/`gravel`/`grass`, `width_m`); ordered and
  non-overlapping per side.
- `barriers`: segments (`name`, `start_s_m`, `end_s_m`, `side`, `offset_m`,
  `kind` = `pit_wall`/`concrete_wall`/`guardrail`/`tyre_barrier`). Barriers
  on each side cover `[0, length_m]` in order without gaps or overlaps, and
  sit outside the track edge.
- `track_limit_boundary`: `definition`, `left` and `right` world points, one
  per centreline point, equal to the centreline offset by `width_profile`.
- `racing_line`: `method`, `source`, `lateral_margin_m`, `offset_m` and
  `speed_kmh` (one value per centreline point), and `speed_model` with the
  acceleration limits and `estimated_lap_time_s` it was derived from.
  Offsets keep `|d|` inside the track width minus `lateral_margin_m`, and the
  lap time recomputed from the offsets and speeds must match
  `estimated_lap_time_s` within 0.5 s.
- `scenery_anchors`: 3D-view anchors (`kind`, `label`, `s_m`, `lateral_m`,
  `x`, `z`); kinds are `grandstand`, `pit_building`, `start_gantry`,
  `tree_cluster`, `marshal_post`, `big_screen`, `tower`, `harbour` (a water
  basin, quay walls and moored yachts) and `landmark` (an ornate building;
  Monaco's Casino Square); all kinds except `start_gantry` sit off the track
  surface.
- `features`: `bridges` and `tunnels` spans (`name`, `start_s_m`, `end_s_m`,
  `clearance_m`); both empty for Monza, Buddh and COTA; Suzuka has one bridge
  (`crossover_overpass`, 4966–5022 m, 5.0 m clearance); Monaco has two tunnels
  (`portier_gallery`, 1472–1490 m; `monaco_tunnel`, 1576–1933 m), which the
  3D view builds as enclosed walls, a ceiling with strip lights, a deck and
  portal frames.

### Geometry and direction conventions

- `x` is east metres, `z` is north metres, `y` is elevation up metres. This
  was confirmed against the draft projection (`x_axis: east`, `z_axis:
  north`) and the Monza draft start direction (heading about 83.6° from east
  towards north, i.e. north-northeast up the main straight).
- `s` is arc length in metres from the start/finish line at the first
  centreline point `(0, 0)`, wrapping at the lap length.
- A lateral offset `d` is positive to the left of the direction of travel
  and negative to the right. The left normal is `(-tangent_z, tangent_x)`.
- Monza runs clockwise seen from above: the signed area in the `x-z` plane is
  negative (about −970,221 m²), and the validator rejects a pack whose
  declared direction disagrees with the winding of its centreline.
- `heading_deg` is measured from `+x` (east) towards `+z` (north).

### Validation

`TrackPack::validate` collects every problem it finds and the loader reports
them joined together. It rejects:

- unclosed centrelines (`closed: false`, a closing segment outside 2–5 m, or
  a spacing jump between consecutive points);
- self-intersecting centrelines unless a bridge or tunnel span covers one of
  the two crossing roads (the Suzuka figure-of-eight overpass; Monza has no
  crossings);
- lap lengths outside ±1 % of `official_length_m` (0.5 % is the tighter
  design target; Monza is +0.068 %) and a stored `length_m` that does not
  match the points;
- missing metadata: absent JSON fields, empty sections, wrong counts (grid
  slots, pit boxes, sectors), empty or short arrays, missing attribution or
  field sources (an empty `straight_mode_zones` list is valid and disables
  Straight Mode for the whole lap);
- unordered or overlapping zones: Straight Mode zones (including across the
  start/finish wrap), sectors, corners, kerbs, run-off, barriers, Overtake
  point pairs and bridge or tunnel spans;
- inconsistent geometry: direction and axes, start/finish position and
  heading, width profile, elevation range, grid/Pit/Overtake/scenery
  coordinates against the centreline, track-limit boundary, racing-line
  corridor and lap time, barriers clearing the track edge, and pit-lane
  offset, boxes and path.

### Monza pack: sourced versus estimated

Sourced values are marked `sourced` or `OpenStreetMap` in
`provenance.field_sources`; everything hand-authored or computed is marked
`estimated`:

- **Sourced**: centreline geometry and OSM provenance (OpenStreetMap relation
  284565 via Overpass, snapshot `2026-12-17T08:39:16Z`, ODbL 1.0, ©
  OpenStreetMap contributors); start/finish node 1828499259; the four 2026
  Straight Mode zones (start/finish, T3–4, T7–8, T10–11) and the Overtake
  Mode placement (detection just before Turn 11 entry, activation on Turn 11
  exit) from 2026 Italian Grand Prix track-map reporting; the 80 km/h
  pit-lane limit from the 2026 pit-lane rule.
- **Estimated (hand-authored in `crates/track-author/src/monza.rs`)**:
  track widths, elevation anchors (spanning the published ~12.8 m change, not
  surveyed), sector boundaries, corner stations, 20 grid slots, pit entry,
  exit, lane path and 20 boxes, kerb and run-off placement and widths,
  barrier offsets and kinds, scenery anchors, and the station boundaries of
  the zones and Overtake points.
- **Estimated (computed)**: track-limit boundary (centreline offset by the
  width profile); racing line (minimum-curvature elastic band clamped to the
  track width minus 0.6 m); speed profile (steady-state corner limit from
  the line curvature with assumed 35 m/s² lateral, 30 m/s² braking and
  11 m/s² acceleration limits, 340 km/h top speed). The model is a baseline
  for the AI, not measured telemetry.

### Suzuka pack: sourced versus estimated

Sourced values are marked `sourced` or `OpenStreetMap` in
`provenance.field_sources`; everything hand-authored or computed is marked
`estimated`:

- **Sourced**: main-course centreline geometry (40 OSM ways via Overpass,
  snapshot `2026-12-17T08:44:27Z`, ODbL 1.0, © OpenStreetMap contributors);
  the start/finish node 311839292 (middle node of main-straight way
  183391665), confirmed against the 2026 FIA sector lengths below; the three
  sector lengths from 2026 FIA Japanese Grand Prix circuit data (sector 1
  2.184 km ending about 110 m before Turn 8, sector 2 2.526 km ending about
  270 m before Turn 15, sector 3 1.097 km); the two 2026 Straight Mode zones
  (start/finish straight from 100 m after Turn 18, and the T14–T15 back
  straight from 70 m after Turn 14 to 130R); the Overtake Mode placement
  (detection at Turn 17 exit, activation at the Turn 18 apex); the overpass
  location (OSM way 175231434, `bridge=yes`, `layer=1`, where the back
  straight at about 4994.5 m crosses the Degner–hairpin section at about
  2614.5 m); the right-hand pit lane layout from OSM way 120917578; the
  80 km/h pit-lane limit from the 2026 pit-lane rule.
- **Estimated (hand-authored in `crates/track-author/src/suzuka.rs`)**:
  track widths (10–15 m total), elevation anchors (spanning the published
  ~40.4 m change, lowest between Turns 1 and 2 at 780 m and highest just out
  of Spoon at 4190 m; the back straight sits about 7.5 m above the lower road
  at the overpass), sector boundary stations, corner entry/apex/exit stations,
  20 grid slots, pit entry/exit stations, lane offsets and 20 boxes, kerb and
  run-off placement and widths, barrier offsets and kinds, scenery anchors,
  bridge deck boundaries and clearance, and the station boundaries of the
  zones and Overtake points.
- **Estimated (computed)**: track-limit boundary, racing line and speed
  profile, with the same model as Monza (estimated lap about 89.4 s).
- **Figure of eight**: the centreline crosses itself once. The validator
  accepts a crossing only when a bridge or tunnel span covers one of the two
  roads; the 3D view draws the deck, girders, parapets and piers, and
  simulation projection (`TrackGeometry::project_near`) keeps a car on its
  own layer through the crossing.

### Buddh pack: sourced versus estimated

- **Sourced**: centreline geometry and OSM provenance (OpenStreetMap relation
  2532569 via Overpass, snapshot `2026-12-20T09:19:36Z`, ODbL 1.0, ©
  OpenStreetMap contributors; six member track ways stitched automatically by
  `track-import` with no authored geometry); the start/finish line at OSM
  relation node 1986414860 (member role `start`), untagged and provisional in
  OSM, confirmed for 130R because the 20 grid slots, pit lane, pit boxes and
  pit building fit on the main straight around it; the former DRS straight
  placement of the two Straight Mode zones and Overtake pairs (T3–T4 back
  straight with detection before T3 and activation after T3; T16–T1
  start/finish straight with detection after T15 and activation after T16;
  Buddh has no 2026 zones); public descriptions of the banked T10–T12
  complex; the 80 km/h pit-lane limit from the 2026 pit-lane rule.
- **Estimated (hand-authored in `crates/track-author/src/buddh.rs`)**: track
  widths (no official width figure was available), the 7.0° T10–12 banking
  angle, elevation anchors (spanning the published ~14 m range, not surveyed),
  sector boundaries, corner stations, 20 grid slots, pit entry (4760 m), exit
  (190 m), lane path and 20 boxes, kerb and run-off placement and widths,
  barrier offsets and kinds, scenery anchors, and the exact stations of the
  zones and Overtake points.
- **Estimated (computed)**: track-limit boundary, racing line and speed
  profile by the same `track-author` model as Monza.

### COTA pack: sourced versus estimated

The COTA pack follows the same split as Monza, with every section labelled in
`provenance.field_sources`:

- **Sourced**: centreline geometry and OSM provenance (OpenStreetMap way list
  around way 118258939 via Overpass, snapshot `2026-12-17T08:40:21Z`, ODbL
  1.0, © OpenStreetMap contributors); the draft's main loop of 30 ways, with
  the short course, pit lane, karting and long-lap ways excluded; the
  provisional start/finish point (the middle of the main straight, OSM way
  118258939) was reviewed and kept as the start/finish line; the two 2026
  Straight Mode zones (`t11_t12` on the back straight and `start_finish` after
  Turn 20 into Turn 1) and the Overtake Mode placement (detection out of Turn
  20, activation on the start/finish line) from 2026 COTA track data; the
  80 km/h pit-lane limit from the 2026 pit-lane rule.
- **Estimated (hand-authored in `crates/track-author/src/cota.rs`)**: track
  widths (about 12.8–15.9 m total), elevation anchors (spanning the published
  40 m range: the climb to the Turn 1 crest, the descent through the Esses to
  Turn 12 and the rise through the stadium section; not surveyed), sector
  boundaries, 20 corner stations, 20 grid slots, pit entry, exit, lane path and
  20 boxes on the left of the main straight, kerb and run-off placement and
  widths, barrier offsets and kinds, scenery anchors (Turn 1 hill, Esses,
  tower and stadium grandstands), and the exact station boundaries of the
  zones and Overtake points.
- **Estimated (computed)**: track-limit boundary (centreline offset by the
  width profile); racing line (minimum-curvature elastic band clamped to the
  track width minus 0.6 m); speed profile (same assumed limits as Monza). The
  model is a baseline for the AI, not measured telemetry.

### Monaco pack: sourced versus estimated

Sourced values are marked `sourced` or `OpenStreetMap` in
`provenance.field_sources`; everything hand-authored or computed is marked
`estimated`:

- **Sourced**: centreline geometry and OSM provenance (OpenStreetMap relation
  148194 via Overpass, snapshot `2026-12-20T09:18:33Z`, ODbL 1.0, ©
  OpenStreetMap contributors): 42 member ways stitched into one loop, the
  duplicate pit-exit way `1388331347` removed, the 5.40 m node-mismatch prefix
  of way `1551240829` trimmed, and the Portier gap closed with an authored
  18.22 m straight chord between nodes `918118157` and `12571844664`; the
  start/finish node `4937755860`; the two tunnel ways tagged `tunnel=yes`
  (`1470365907` and `4230891`, carried as the `portier_gallery` and
  `monaco_tunnel` spans); Straight Mode disabled for the whole lap (2026
  Monaco Grand Prix reporting); the Overtake Mode placement (detection between
  Turns 16 and 17, activation between Turns 18 and 19 onto the start/finish
  straight) from 2026 Monaco Grand Prix reporting; the 80 km/h pit-lane limit
  from the 2026 pit-lane rule.
- **Estimated (hand-authored in `crates/track-author/src/monaco.rs`)**: narrow
  track widths around the FIA 10 m reference (7–12 m total, ~7 m at the
  hairpin), elevation anchors spanning the published ~42 m change (harbour
  level at the start, climb to Casino Square, descent through the tunnel),
  sector boundaries, corner stations and turn grouping from T1 to T19, 20
  grid slots, pit entry, exit, lane path and 20 boxes, kerbs, minimal asphalt
  run-off, close lap-covering barriers, scenery anchors (harbour basin, Casino
  Square landmark, grandstands, marshal posts) and tunnel span stations,
  clearances and Overtake stations.
- **Estimated (computed)**: track-limit boundary, racing line and speed
  profile by the same tool model as Monza, with a 290 km/h top-speed cap
  suited to Monaco's longest straight (the tunnel run). The model is a
  baseline for the AI, not measured telemetry.
