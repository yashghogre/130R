# 3D view: renderer, Kitty presenter, circuit scenes, cameras and doctor

The 3D view streams GPU-rendered frames of the selected circuit (Monza,
Suzuka, Buddh, COTA or Monaco from the Time Trial circuit picker) into Ghostty
1.4+ or kitty. On the same terminals the Paddock opening screens show a live 3D
showroom hero in the right-hand column (see [Showroom hero](#showroom-hero-paddock-opening-screens)).
The same code runs everywhere else in **Textmode**. Both paths drive the
same fixed 500 Hz simulation and produce the same session input log. Decision
record: [ADR 0001](adr/0001-kitty-graphics-3d-primary.md); transport and
resolution measurements are in
[Frame measurements in real terminals](#frame-measurements-in-real-terminals).

## Display selection

`src/caps.rs` reads environment hints, then asks the terminal itself before a
session starts (inside the menu's raw-mode terminal guard):

| Hint / probe | Classification | Chosen path (Display: Auto) |
| --- | --- | --- |
| `TERM_PROGRAM=ghostty` or `TERM=xterm-ghostty`, version missing or ≥ 1.4.0; `KITTY_WINDOW_ID`, `TERM_PROGRAM=kitty` or `TERM=xterm-kitty` | 3D-view capable when the active probe is answered `OK` | **3D view** |
| Same hints, but the probe gets an error or no reply within 1.2 s | Not capable | Textmode (truecolour when `COLORTERM` says so) |
| Ghostty version < 1.4.0 | Known incapable; no probe is sent | Textmode, doctor shows the upgrade command |
| Any other terminal (`COLORTERM=truecolor`/`24bit`, WezTerm, iTerm2, VS Code, …) | Textmode truecolour | Textmode (truecolour) |
| Anything else, including Terminal.app | Textmode 256-colour | Textmode (256-colour) |

- The active probe is a Kitty `a=q,i=31,s=2,v=2,f=32,t=d` query: it is never
  stored or displayed, and only an `OK` reply for id 31 counts.
- Independently of the display path, session startup sends the Kitty keyboard
  flags query (`CSI ? u`) once with a short 200 ms timeout
  (`KEY_RELEASE_PROBE_TIMEOUT` in `src/caps.rs`), so a silent terminal adds no
  noticeable delay. An answer selects release-aware held keys (a key stays
  active until its Release event, with a 60 s safety cap and clearing on pause,
  quit and focus loss); no answer keeps the 250 ms auto-repeat fallback. The
  probe runs in Textmode too and is skipped only when stdin or stdout is not a
  terminal. `130r doctor` uses the longer 1.2 s probe timeout.
- Settings → Display → **Textmode** forces Textmode and skips the probe.
- Settings → Display → **3D view** still falls back to Textmode automatically
  when the terminal cannot show it.
- Textmode output still gets its colour mode from `COLORTERM` as before.
- tmux and SSH connections are best effort: inline zlib frames, tmux wrapped in
  its DCS passthrough envelope.
- If the terminal is smaller than 60×16 cells, or no GPU renderer can be
  created, or no frame medium is accepted, the session falls back to Textmode
  automatically. A freshly opened terminal window can report a zero size for a
  few milliseconds, so the 3D view waits up to 600 ms for a usable size first
  (this was observed with Ghostty launching `130r` directly).

## Presenter, transports and framing (`src/kitty.rs`, `src/presenter.rs`)

- One fixed image id (`i=1`), raw RGBA (`f=32`), no animation frames. Local
  media in preference order: POSIX shared memory (`t=s`), temp file under
  `$TMPDIR/130r-tty-graphics-protocol-<pid>/` (`t=t`), inline zlib level 1
  (`t=d,o=z`, base64 chunks ≤ 4096 bytes). Remote (SSH) and tmux start at
  inline zlib.
- Each frame is `a=T,f=32,s=W,v=H,t=…,i=1,C=1,c=<cols>,r=<rows>`. `c`/`r`
  scale the image into a fixed terminal cell rectangle: 5 HUD rows on top,
  the image, then a status row and a hint row. The rectangle keeps a 16:9
  pixel shape assuming the usual 1:2 cell aspect: 32 cell columns per 9 rows
  (120×30 cells → 81×23 cells, 960×540 default source).
- The first frame on each medium is sent unquiet and its reply is awaited
  (`OK`, error or 1.2 s timeout). A refused or silent medium is replaced by
  the next one; if none is accepted the session falls back to Textmode.
  Steady-state frames carry `q=2` (no replies).
- Each frame is wrapped in DEC 2026 synchronized output (`CSI ?2026h … CSI
  ?2026l`) together with any changed HUD text rows. HUD rows are only sent
  when their text changes, and only the HUD rows are rendered (the image's
  cells are never overwritten).
- Cleanup: leaving the 3D view sends `ESC_Ga=d,d=A` (delete all images); the
  terminal guard and panic hook also send delete-images, close DEC 2026, pop
  Kitty keyboard flags, show the cursor, leave the alternate screen, restore
  raw mode and remove leftover shared-memory objects/temp files. Shared
  memory names are tracked and unlinked on exit after a 40 ms grace period so
  the terminal can consume the last frame.

## Live multiplayer in the 3D view

The 3D view is one of two independent display paths for a live multiplayer
race: each player's terminal picks the 3D view or Textmode on its own, and
both read the same shared `RaceSource` (`crates/cli/src/race_source.rs`) while
keeping their own renderer, camera, presenter and animation loops. The host
pumps `HostSession` once per rendered frame and the client polls
`ClientSession` (sampling inputs at its fixed rate and reading the snapshot
buffer on the render clock); `(prev, current, alpha)` frames are interpolated
exactly like Quick Race.

- **Cars and camera:** the 3D instance arrays are sized to the live seat count
  N (2 to 8) instead of 20, and the renderer draws all N cars with their team
  liveries; the bright player marker sits on the viewer's own seat. The
  camera, wheel spin, aero flaps and HUD follow the viewer's own seat from
  `RaceSnapshot::player` / `player_car()`; there are no AI cars in a live
  race. Look back uses the same render-only latch as solo races and clears
  when the leave dialog opens; it never enters the input messages.
- **HUD and tag:** the top HUD rows use the live title
  `130R | <Circuit> | Multiplayer | <Scheme> | <own seat name> (<own team>)`
  (no AI difficulty) and right-align the live link tag `DIRECT 8 ms` /
  `RELAY 41 ms` (RTT only before the path is known) on the title row.
- **Own-car prediction:** in a live race the client's own car is drawn and
  driven from a locally predicted `Session` so keys take effect within one
  input block; host checkpoints correct it 20 times a second with smoothed
  small offsets and a snap only on large jumps. The camera, wheel spin, aero
  flaps and HUD still follow the viewer's own seat, and other cars keep host
  interpolation.
- **Host input delay:** the host's own input is delayed automatically
  (`HostInputDelay::Auto`) to match the clients' measured lead, so the host
  car does not react a round trip ahead of guests; no key or menu changes it.
- **No pause and the leave dialog:** live races never use `PauseState`. Esc
  opens the leave confirmation without freezing the scene or network; the
  bottom status row shows `Leave race? Y/N   Y leave race   N keep racing`
  while the image keeps animating. Opening the dialog also clears held keys
  and the render-only Look back latch. `Y` leaves (host ends the race, client
  withdraws as DNF), `N`/Esc closes the dialog, and Ctrl-C quits cleanly.
- **Mid-race fallback:** if the 3D view cannot start (terminal too small, no
  GPU, every frame medium refused) the Textmode loop runs the live race from
  the same source, as before. If the 3D loop fails mid-race (renderer error,
  presenter/terminal failure, simulated by the debug hook
  `130R_VIEW3D_FAIL_AFTER_FRAMES`), the `ImageGuard` deletes the terminal
  image and the race returns `FallbackToTextmode` while the source keeps the
  host's ticking `HostSession` or the client's snapshot buffer. The Textmode
  loop then continues the same live race from the latest frames instead of
  constructing a new `RaceSession`.
- **Results:** when the host finalises the race or the client receives
  `RaceOver`, the image is deleted and the Paddock results screen draws the
  final authoritative `RaceSnapshot` with mode title `Multiplayer`, N seats,
  `DNF` for withdrawn cars, no AI difficulty line and no Career points.
- **Test hooks:** the debug-build `130R_VIEW3D_FAIL_AFTER_FRAMES=<n>` hook makes
  the 3D loop return a failure after `n` presented frames so the fake-Kitty PTY
  test can check the mid-race fallback; `130R_MP_TEST*`, `130R_MP_FAST_START`
  and the showroom hero stop/restore are documented in [ui.md](ui.md).
  Measured fake-Kitty PTY times: 1.8 s for a two-seat live 3D host race to
  results (HUD tag `DIRECT 0 ms`), and 1.8 s for the 4-frame mid-race fallback
  continuing to results in Textmode.

## Renderer (`src/render/`)

- **wgpu 31 offscreen** (Metal on macOS, Vulkan elsewhere through
  `Backends::PRIMARY`), `Rgba8UnormSrgb` colour + `Depth32Float`, 1024² shadow
  map following the car, two staging buffers, one-frame overlap (GPU readback
  of frame N-1 overlaps encode/handoff while frame N renders). No surface, no
  vsync.
- **Spec car** (`car.rs`): procedural meshes in car-local metres — floor and
  plank; octagonal lofts for monocoque, nose cone and sidepods (dark inlets,
  secondary top strips); engine cover with airbox and intake; halo (centre
  pillar, hoop, marker cap); helmet and visor; front wing main plane,
  endplates and two separate flap elements; rear wing endplates, main plane,
  beam wing, rain light and a separate upper flap; four wheels with tyre,
  rim and accent hub that spin and whose front pair steers toward the steering
  side (simulation steering is positive-left; `view3d::visual_steer_rad` flips
  the sign once into `CarVisual::steer_rad`, which is positive-right in the
  car-local +x right, +z forward render frame, for the player and every AI car);
  suspension arms
  and pushrods to each hub; T-cam pod and engine-cover spine in the driver
  marker colour. Flap angle eases between Corner Mode and Straight Mode.
  Roughly 2.5k triangles per car. Team liveries come from 10 fictional colour
  sets; the player's car carries a bright yellow marker. In Quick Race all 20
  cars are rendered every frame: the player wears the chosen team's livery
  with the yellow marker and each of the 19 AI cars wears its own team livery
  (`team_palette(team, is_player)`). The body extents are also the engine's
  wall-contact footprint (`CAR_FOOTPRINT_M`): front-wing corners ±0.946 m at
  +3.07 m, the steered front-wheel envelope (up to 0.42 rad) ±1.16 m between
  z = 1.469 m and 1.971 m, rim caps and rear tyres ±1.062 m (rear tyres at
  −1.58 m), rear-wing endplates ±0.538 m at −2.39 m; 5.46 m long and 2.32 m
  wide at the widest.
- **Cars tilt with the road** (render-only): `car_ground_pose` in
  `render/scenery.rs` samples `elevation_at` and `bank_rise` at the four wheel
  contact patches (front axle z = +1.72 m, rear −1.58 m, half-track 0.84 /
  0.86 m), fits the plane `y = a + b·z + c·x` by least squares and returns
  height `a + ROAD_SURFACE_LIFT_M`, pitch `atan(b)` and roll `atan(−c)`.
  Positive pitch raises the nose (uphill), positive roll raises the left side
  (positive bank). Each `CarVisual` carries `pitch_rad` and `roll_rad`; its
  model matrix is `T · R_y(π/2 − yaw) · R_z(−roll) · R_x(−pitch)`, preserving
  the positive-right `steer_rad` and wheel-spin conventions. The player,
  Ghost, all 20 race cars and every gallery car use it. The 2 cm road-mesh
  lift (`ROAD_SURFACE_LIFT_M`) in `push_road` is the same constant added to
  the fitted car height, so tyres touch the tarmac on flat ground. Measured
  across the steepest sections (Monza 1.88 % at s = 967 m, Suzuka 6.88 % at
  s = 703 m, Buddh 3.33 % at s = 643 m and the 7° bank at s = 3400 m, COTA
  6.25 % at s = 183 m, Monaco 7.69 % at s = 1143 m), crests, valleys and
  ±1.2 m lateral offsets, the largest wheel-bottom error against the road
  surface is 0.67 cm (unit tests bound it at 1.2 cm).
- **Circuit scenery from the track pack** (`scenery.rs`, generic for every
  pack): every mesh is generated from the loaded pack, whichever circuit it
  is. Road ribbon with elevation and corner banking, white edge lines,
  checkered start/finish band, sector lines, grid marks, red/white kerbs,
  run-off (asphalt, gravel, grass), pit wall, concrete walls, guardrails and
  tyre barriers with sponsor bands, pit lane ribbon with edge lines and 20
  painted pit boxes, start gantry with five red lamps (driven by the race
  phase, see below), bridges (a raised deck
  with girders, concrete parapets, a coloured accent band, an underside slab
  and piers reaching the ground below — the Suzuka figure-of-eight overpass
  where the back straight crosses about 7.5 m above the Degner–hairpin
  section), grandstands (stepped tiers, spectator blocks, cantilever roof),
  pit building with 20 garage bays facing the pit lane, tree clusters, park
  trees scattered past the local barriers, marshal posts with flags, big
  screens, towers (the COTA observation tower), fictional trackside boards
  (kept off the harbour side), tunnels (enclosed side walls, a ceiling with
  warm strip lights, a covered deck above and portal frames at both mouths —
  Monaco's `portier_gallery` and `monaco_tunnel`), a harbour basin (blue water
  with rippled bands, stone quay walls and caps, moored white yachts with
  coloured waterline stripes, two-deck superstructures and tall masts, and a
  lowered seabed), landmarks (an ornate multi-storey building with a stone
  plaza, window rows on front and side walls, a columned portico, cornice and
  mansard roof — Monaco's Casino Square) and a terrain skirt with rolling
  hills and distant ridges. The layout, counts and elevation come from the
  loaded pack: Monza's pack has 8 grandstands, 2 big screens and 25 scenery
  anchors, Suzuka's has the bridge deck, Buddh's has 14 grandstands, 4 big
  screens and 37 anchors with its Turn 10–12 corners carrying `bank_deg`,
  COTA's has 8 grandstands, 2 big screens, 27 anchors, a 40 m elevation range
  and an observation tower, and Monaco's has the narrow street circuit, two
  tunnels, the harbour basin and Casino Square landmark. Banked corners tilt
  the road, kerbs, run-off and barriers, and terrain corners near the track
  are dropped to the lowest road within one grid cell, so the skirt follows
  COTA's elevation change and never covers the road at the Turn 1 crest or
  the hairpins. Around a bridge the terrain follows the road passing
  underneath and drops beside the approach embankment so the underpass stays
  clear. Large parkland circuits get the 1400 m, 96×96-cell terrain skirt;
  compact street circuits (packs with a harbour) get a tighter, finer 480 m,
  192×192-cell skirt with gentler ground undulation and muted
  stone-and-garden colour so hillsides do not bury quays or landmarks.
- **Trees stay off the track and on the ground** (`tree_placements` in
  `render/scenery.rs`): park-cluster offsets and scattered park trees are
  projected onto the whole circuit before planting, so a folded layout cannot
  put a tree on another section (notably Buddh's `t16_park` cluster reaching
  Turn 5). Every tree must clear the local track edge, barrier and run-off on
  its projected side (minimum 24 m from the centreline), stay out of harbour
  basins, and takes its base height from the rendered terrain (`terrain_height`
  minus a 0.15 m sink) instead of the track elevation profile. The regression
  test `trees_stay_clear_of_every_track_and_sit_on_the_terrain` checks every
  placement on all five circuits; the Buddh scene keeps the broad T5 runoff
  and floating T16 trees out of the road.
- **Start gantry lamps** (`render/mesh.rs`, `render/scenery.rs`,
  `render/mod.rs`, `view3d.rs`): each of the five lamps' lens faces uses its
  own fixed shader slot, `SLOT_START_LAMP_BASE + i` = 11..=15
  (`SLOT_START_LAMP_BASE` = 11, `START_LAMP_COUNT` = 5; slot 10
  `SLOT_RED_LIGHT` is unchanged). The housing, truss and banner stay in the
  static slot 0, and the lens vertices keep the bright red colour. One shared
  helper, `view3d::start_lamps_mask`, maps `RacePhase` to a 5-bit mask:
  `PreStart` → 0, `Lights { lit }` → `(1 << min(lit, 5)) - 1` (1, 3, 7, 15,
  31 for one to five lights), `Racing` → 0 and `Finished` → 0. The mask is
  passed in `FrameParams::start_lamps_lit` and uploaded in the free
  `globals.params.w` float lane (the uniform block stays 272 bytes). In
  `fs_main`, lamp slots keep the existing bright red shaded look when their
  mask bit is set and draw a dark lens colour when it is clear. Quick Race,
  Grand Prix, Career and live Multiplayer pass the mask from the current race
  snapshot's phase, so the lamps are dark before the sequence, gain one lamp
  per red light and go dark at lights out and after the race. Time Trial and
  Qualifying have no race phase and pass 0; the showroom has no gantry and
  passes 0. Gallery scenes pass `0b1_1111` (all five lit) so the committed
  gallery PNG files stay byte-identical. Covered by unit tests (mask for every
  phase, lamp slots in all five shipped circuits' scenery, shader source);
  the fake-Kitty PTY tests cannot read GPU pixels, and no real-terminal pixel
  check of the lamp transition is recorded.
- **Grandstand clearance**: every grandstand footprint is checked against the
  road ribbon by `validate_scenery` before a pack loads, using one shared
  footprint definition in `engine::track` (`GRANDSTAND_*` constants and
  `grandstand_footprint`). It covers the full building including the
  cantilever roof overhang in the anchor frame (`anchor_frame`): seating block
  `GRANDSTAND_WIDTH_M` = 30 m wide across the track and `GRANDSTAND_DEPTH_M`
  = 13 m deep; roof half-width `GRANDSTAND_ROOF_HALF_WIDTH_M` = 16 m (32 m
  across), `GRANDSTAND_ROOF_DEPTH_M` = 15.5 m deep, from
  `GRANDSTAND_ROOF_FRONT_Z_M` = −0.75 m (overhang toward the track) to
  `GRANDSTAND_ROOF_BACK_Z_M` = 14.75 m (back overhang); `push_grandstand`
  builds its roof and seating from the same constants. The validator tests
  the rotated rectangle against every centreline segment's road strip (left
  and right tarmac edges from `width_profile`, two triangles per segment,
  plan view so curves and banking are covered) and rejects any footprint that
  overlaps the ribbon or comes closer than `GRANDSTAND_TRACK_CLEARANCE_M` =
  2.0 m to the tarmac edge, naming the anchor and the station range. The
  tightest shipped stand, Monaco's Tabac, clears by 2.27 m. Buddh's
  `t3_grandstand` used to sit at s = 700 m, lateral −28 m on the inside of
  Turn 3, where the straight building cut back through the road over
  s = 639.95–667.95 m; it now sits at lateral +28 m on the outside of Turn 3
  (20.13 m from the tarmac with the roof included). Buddh's `t8_grandstand`
  moved from s = 2950 m to s = 2900 m at lateral −24 m: at 2950 its back wall
  was only 16.8 m from the T13 approach straight while its front was 23.2 m
  from its own section, so it read as inverted from T13. At 2900 it fronts
  the T8 section and its back faces the same straight; the scenery test
  `grandstand_fronts_face_their_own_track_section` checks this for every
  shipped stand. The gallery frame
  `docs/screenshots/3d-view/34-buddh-turn-3-chase.png` shows the moved T3 stand
  clear of the road from the Turn 3 entry.
- **Landmark clearance**: Monaco's `casino_square` landmark used to be anchored
  at s = 897 m, lateral −22 m, on the inside of T4. Its 50 m wide, 16 m deep
  stone plaza (the building floor toward the track) cut across the road over
  s = 864.7–929.7 m, and the main body clipped the `casino_grandstand`
  footprint. It now sits at the same station and lateral +22 m on the outside
  of T4, keeping the same 7 m gap from the tarmac edge but clear of the whole
  circuit and the other buildings. The scenery test
  `landmark_footprints_stay_clear_of_the_track` checks both the plaza and the
  building footprint (roof, cornice and portico included) against the road
  ribbon for every shipped landmark.
- **Harbour quay clearance**: Monaco's harbour basin used to be 120 m long in
  the straight anchor frame, so its near quay wall and end walls cut across
  the curved start straight near s = 62–77 m and 167–188 m. The basin is now
  48 m long (`HARBOUR_HALF_LENGTH_M` = 24 m) with the three yachts placed
  inside it, which keeps the near and far quay caps and both end walls at
  least 2.35 m from the tarmac edge. The scenery test
  `harbour_quay_walls_stay_clear_of_the_track` checks the four wall
  footprints on every shipped harbour.
- **Walls follow the true barrier curve**: `push_barriers` starts from the
  3 m base station step and recursively subdivides a span whenever the chord
  between stations cuts more than the 1.2 cm target inside the true barrier
  offset curve (measured at the eighth points); straights keep the coarse 3 m
  step. Measured largest chord deviation across all barriers of all five
  circuits: 1.42 cm (unit test bound 2 cm). Pit walls are omitted across
  openings computed from where the pit lane path crosses the wall line
  (`PIT_WALL_OPENING_HALF_WIDTH_M` = 1.5 m, the widest steered car half-width
  plus a margin): Monza 55.25–83.25 m and 5385.49–5427.74 m; Suzuka
  502.75–544.25 m and 5655.23–5676.73 m; Buddh 64.75–117.5 m and
  4803.49–4835.22 m; COTA 58.25–96.75 m and 5298.24–5333.49 m; Monaco
  132.5–154.0 m and 3189.23–3217.69 m. Triangle counts after both changes:
  Monza 111,786, Suzuka 120,232, Buddh 113,396, COTA 112,546 and Monaco
  125,644 (previously 107,784, 112,468, 107,010, 104,262 and 117,446; all
  inside the scenery budget tests).
- **Scene orientation**: track data uses x east, z north, y up, which with y
  up is a left-handed compass frame (left of travel is `(-tangent_z,
  tangent_x)`). `Mat4::look_at` and the camera pose build screen right as
  `up × forward` so circuits appear in their true orientation (a right-hand
  corner turns right on screen); the ordinary right-handed `forward × up`
  would mirror every circuit left to right.
- **Shading** (`render/mod.rs` WGSL): sky gradient with sun glow and cloud
  bands, directional sunlight + hemispheric ambient, 3×3 PCF shadow map
  (1024², orthographic half extent 52 m, near 80 m / far 200 m around the
  140 m light eye — a 120 m depth range instead of 1–308 m — with a 3.5 cm
  world depth bias, up to 1.5× at grazing light, plus a 6 cm receiver normal
  offset: at most 9.5 cm shift along the light ray), so wheels (tyre top
  0.72 m), floor and sidepods cast attached contact shadows,
  a specular/fresnel highlight on car paint, distance fog, and wet mode
  (darker surfaces, denser grey fog, two layers of slanted rain streaks).
  The session's Weather preset picks the look (`weather_look`): Dry has
  wetness 0 (no rain streaks); Light rain uses wetness 0.55 (half-strength
  rain streaks, 11% darker asphalt) with a lighter grey-blue haze; Heavy rain
  uses wetness 1.0 (full rain streaks, 20% darker asphalt) with the cold dense
  fog. The gallery's heavy-rain scenes use the Heavy rain look unchanged. While
  the car is in the pit lane, a render-only ring and vertical light beam mark
  the player's box: amber while driving in, red while stopped for service and
  green after release (`pit_highlight` in `src/view3d.rs`, fed into the shader
  through the `highlight` and `highlight_colour` globals).
- **Cameras** (`camera.rs`): **Chase camera** (default, yaw-smoothed, behind
  and above), **T-cam** (above the airbox), **Cockpit camera** (driver's eye
  just ahead of the helmet, so the halo frames the view). Camera cycle key
  (default `C`) cycles Chase → T-cam → Cockpit → Chase; a mild speed FOV
  effect adds up to 9°. **Look back** (hold `B`, `Action::LookBack`) is a
  temporary front-looking-back chase view: eye 5.8 m ahead of the car and
  2.15 m up, target 4.6 m behind at normal height, using the car yaw directly
  (no yaw smoothing while held) and the Chase FOV plus the same speed gain. It
  works from all three camera modes, shows the player's own car in the
  foreground and pursuing cars behind, and releasing `B` returns to whichever
  camera was active; `C` still cycles the underlying mode while `B` is held.
  `CameraRig::update` keeps advancing the smoothed chase yaw during look back
  so release returns to the correct forward view. The hold latch lives beside
  `HeldKeys` in `src/keyboard.rs` and uses the same release-event 60 s safety
  cap and legacy 250 ms auto-repeat window; it is render-only and never enters
  `ActionState`, the input log, replays or multiplayer messages. Pausing,
  confirming quit, losing focus or opening the live leave dialog clears it.
  Camera state lives only in the renderer and never feeds the simulation.
- **Adaptive resolution** (`src/tier.rs`): 640×360 → 960×540 (default) →
  1280×720. Rolling 60-frame window; p95 > 16.7 ms steps down; p95 < 12.0 ms
  for 180 consecutive frames steps up; 120-frame cooldown. Frame "work" is
  measured from loop start to terminal flush, excluding the 60 Hz deadline
  wait. Pacing uses an absolute 16.667 ms deadline with a 1.5 ms spin margin
  after the coarse sleep.
- **HUD**: the session HUD (title, speed/gear/RPM/throttle/brake/aero/
  boost/overtake state, lap/times/battery/bias/Compound and Tyre wear,
  sectors/delta/Weather preset/Aero damage, flags including `TYRE WEAR HIGH`,
  `AERO DAMAGE`, the Advanced cues `REVERSE` and `SHIFT UP`, and the pit
  prompts `PIT LIMITER ON`/`PIT LIMITER OFF`,
  `PIT ASSIST`, `STOP IN PIT BOX`, `PIT STOP 1.2s` and `PIT RELEASE`) in rows
  0–4, camera and pause/quit status plus the key hint line in the bottom two
  rows. The running status row shows `Camera: <mode>   C cycles camera   hold B
  Look back   resolution steps automatically`; while Look back is held it shows
  `Camera: Look back   release B to return to <mode>`. While the MFD is open
  (key `O`), those bottom rows show the current MFD
  page summary and its key hints (the Info summary adds `Tyre <Compound> <wear>%`,
  the Weather preset and `Dmg <state>`; the Pit page summary shows the Pit
  Compound and Aero damage); the session keeps running. Pause and quit
  confirmation text replaces the status row. See [controls.md](controls.md),
  [tyres-weather.md](tyres-weather.md) and [pit-damage.md](pit-damage.md).
- **Minimap overlay (`src/render/minimap.rs`, composited in `src/view3d.rs`):**
  drawn inside the 3D image as RGBA pixels after GPU readback and before the
  presenter encodes the frame, so it adds no terminal HUD rows. It blends
  transparently over the game view with no panel box or background fill: the
  track is a light line over a dark semi-transparent under-stroke, ticks and
  markers have dark outlines, and only those pixels change inside a small
  top-right square (side length frame height / 6: 60 px at 640×360, 90 px at
  960×540, 120 px at 1280×720; margin frame height / 48: 7, 11 and 15 px),
  clipped inside the image. The whole overlay is rasterised at 4x panel
  resolution in a reused transparent scratch buffer and box-downsampled with
  premultiplied alpha before blending over the frame, keeping thin lines,
  ticks, dots and arrow edges smooth without dark halos; the cached full-map
  tile is built the same way and stored downsampled. Two map modes:
  - **Local zoomed (default):** heading-up map following the player, with the
    yellow player arrow fixed pointing up at 70% down the panel so more of the
    panel shows the road ahead. About 325 m ahead, 115 m behind and 220 m to
    each side are visible at one uniform scale; the centreline path,
    start/finish and sector ticks are drawn from the cached centreline frames
    every frame without heap allocation, and opponents and the Ghost transform
    into the same frame and clip to the panel.
  - **Full circuit:** the whole-circuit north-up map, rotated 90° for tall
    circuits (Monza, Buddh and Monaco) using the same fit comparison as the
    Textmode `TrackMap`, with the player arrow rotating by heading. Its
    transparent tile (centreline outline, white start/finish tick and cyan
    sector ticks from the pack's `sectors`) is cached per frame size and
    rebuilt only when the resolution tier changes.
  Pressing plain `M` (`m`/`M` Press; repeat and release ignored) toggles local
  zoomed ↔ full map as a transient 3D-view state, defaulting to local zoomed
  each session; it adds no engine `Action` or Player profile binding. Every
  frame stamps the yellow player heading arrow, an icy-blue Ghost dot in Time
  Trial, and team-coloured dots for every opponent (all 20 cars in Quick Race,
  Grand Prix, Career and live Multiplayer); Qualifying shows the player only,
  with no AI positions. Pit lane and pit boxes are omitted at this scale.
  Markers interpolate from the same `(prev, current, alpha)` snapshots as the
  rendered cars and travel in the pending frame slot as fixed `Copy` arrays, so
  the minimap presented with a frame matches that frame. Normal frames reuse the
  tile and buffers without allocating; minimap state is render-only and never
  feeds the simulation, input logs or multiplayer messages. The gallery and
  showroom call `Renderer` directly and remain unchanged, and Textmode keeps
  its full `TrackMap` playfield. Unit tests cover transparent blending,
  supersampled partial coverage and premultiplied-alpha downsampling without
  dark halos, panel placement, local heading-up projection and clipping,
  full-map mapping/bounds and 90° auto-rotation, yaw to screen heading, marker
  colours/overdraw/clipping, mode toggling, scratch reuse determinism,
  downsampled cached tiles and outside-panel pixels; fake-Kitty PTY temp-file
  pixel tests check the default local overlay and the `M` toggle in a real
  960×540 frame.

## Showroom hero (Paddock opening screens)

The first-run welcome and main menu can show a live 3D showroom hero in the
right-hand column on 3D-view capable terminals. `src/showroom.rs` owns the
lifecycle, layout and presenter writes; `src/render/showroom.rs` holds the
scene math and mesh.

- **When it runs:** only on `Screen::FirstRun` and `Screen::MainMenu`, when
  the display override is not forced Textmode, `caps::chosen_display` is
  `DisplayPath::ThreeDView`, and the right-column rectangle fits
  (`ShowroomLayout::fit`: at least 38 columns × 16 rows; the wide-layout
  minimum 108×22 always qualifies). Capability is detected with
  `caps::detect_graphics` (environment classification plus the active Kitty
  graphics probe, without the keyboard flags probe) once and cached for the
  process; forced Textmode and non-candidates never probe, and menu redraws
  never re-probe. Renderer or presenter failures are remembered per display
  override, so a failed hero is not retried on every key press.
- **Scene reuse:** the existing offscreen `Renderer` (same shader, pipelines,
  1024² shadow pass, two staging buffers, sRGB target, readback) is created
  with a static studio mesh instead of circuit scenery and the same procedural
  `CarMesh`. The car uses `team_palette(team, true)` (chosen team livery with
  the bright yellow player marker), straight-mode wing flaps and zero
  steering, flat on the floor.
- **Studio:** slate floor disc and raised turntable pad (radius 3.55 m), a
  thin racing-red accent ring (radius 3.74 m), and a two-band navy backdrop
  wall at radius 16 m and 10 m tall. The camera always sits inside the wall
  and looks slightly downward, so the sky pass never shows through. Studio
  haze (fog colour 0.016 / 0.024 / 0.050, density 0.026) blends the distant
  floor and wall into navy while the car keeps its livery colour; ambient is
  0.70 and the key light 1.40.
- **Camera and motion:** fixed camera at azimuth -0.55 rad, elevation 0.30 rad
  and 30° vertical FOV, looking at (0, 0.82, 0). The distance is
  `3.45 m / (tan 15° · aspect)` for aspects up to 1.31 and stays at that
  widest-fit distance for wider frames, so the turning car keeps its margin
  and the floor near the car stays in view. The car turns about its geometric
  centre (shifted to the world origin) once every 24 s, starting in a front
  three-quarter view. The key light swings ±0.85 rad around azimuth -1.15 rad
  at 0.72 rad elevation over a 20 s period, sweeping the highlight and the
  soft shadow across the floor and backdrop. Render-only; no simulation state.
- **Placement and resolution:** the cell rectangle comes from
  `paddock::showroom_rect` (main menu: after the 48-column menu and 2-column
  gap) or `paddock::first_run_rect` (first run: after the 62-column welcome
  panel and 2-column gap, full body height). Internal pixel height is 20 px
  per row clamped to 360–720 px, and width follows the cell rectangle's 1:2
  cell aspect: 68×26 cells → 680×520 at 120×30, 54×26 → 540×520, 56×20 (the
  108×22 minimum) → 560×400, 78×38 (130×42) → 739×720. Frames use fixed image
  id 1, `C=1`, `c`/`r` equal to the cell rectangle, and the cursor moved to
  the rectangle's top-left cell before each image escape inside DEC 2026 sync
  (`CSI ?2026h` … `CSI ?2026l`).
- **Presenter:** `Presenter::new(view3d::presenter_config(capability))` — the
  same shared memory → temp file → inline zlib ladder, `130R_TRANSPORT`
  override and tmux/remote handling as the driving view. The first frame on
  each medium is unquiet and its reply awaited; a refused or silent medium
  steps to the next one, and when none is accepted the hero stops and the
  Textmode info card returns. Steady-state frames carry `q=2`.
- **Loop:** the opening-screen loop in `main.rs` targets 30 fps
  (`showroom::TARGET_FPS`, 33.3 ms period). With the hero live it waits with
  `crossterm::event::poll` until the next frame deadline, handles key and
  resize events at once, and sends only the hero image frame when the deadline
  arrives; the full text grid is written only after a key that changes the
  screen, a resize, or a hero start/stop. Each frame is written and flushed
  synchronously. The hero starts and completes its first-frame reply before
  the opening-screen text is drawn, so keys typed in response to the menu are
  never read by the reply wait. With no live hero the loop blocks on input as
  before.
- **Lifecycle and fallbacks:** leaving the opening screens (any picker,
  Settings, Records, Career screen, session start, or first-run saving into
  the main menu) drops the live showroom: `ESC_Ga=d,d=A` is written,
  presenter cleanup removes shared-memory objects and temp files, and the
  renderer is dropped, all before the next screen draws. Returning to the main
  menu starts a fresh hero. A terminal resize recomputes the layout: a
  different rectangle stops and restarts the hero; leaving the wide layout
  deletes the image and falls back to the single-column menu; growing wide
  again restarts the hero from the cached capability. An empty medium ladder,
  GPU renderer failure and a failed probe keep the Textmode info card with no
  error exit. Quit, Ctrl-C and panics go through `TerminalGuard::restore` and
  the panic hook plus the showroom's own drop, sending delete-all images and
  cleaning presenter resources exactly like the 3D view. Debug builds keep the
  `130R_PANIC_AFTER_TITLE` seam and add `130R_SHOWROOM_NO_GPU=1`, which makes
  showroom renderer creation fail for the fallback test.
- **Measured frame rate** (2026-12-21, fake-Kitty PTY harness, 120×30 cells,
  680×520 hero over shared memory, Apple M5 / macOS): release build 30.0 fps
  sustained over 4.00 s (120 frames), per-frame work p50 2.67 ms / p95
  4.10 ms; debug build 30.0 fps over 4.00 s, work p50 4.49 ms / p95 6.07 ms
  (`measured_probe_showroom_frame_rate` in `crates/cli/tests/view3d.rs`,
  `#[ignore]`; run with `cargo test --release -p cli --test view3d
  measured_probe_showroom_frame_rate -- --ignored --nocapture`). "Work" is
  render, readback, encode and terminal flush for one frame, measured inside
  `Showroom::present_next`; frame rate is counted from frames arriving in the
  PTY. Real kitty/Ghostty windows were not measured for the hero. The
  `#[ignore]` unit test `render::showroom::tests::showroom_preview_pngs`
  renders preview PNG images (team 0/1, several times and frame sizes) to the temp
  directory for visual review.

## `130r doctor`

Prints terminal name (with the hints it came from), 3D view support (probe
result, old Ghostty version, or why no probe ran), truecolour, key-release
support (Kitty keyboard flags query reply vs auto-repeat fallback, with a
recommendation to use a release-reporting terminal such as Ghostty 1.4+ or
kitty for holding several keys at once), the chosen display path (honouring a
forced Textmode in the Player profile, read-only) and install/upgrade guidance
(`brew install --cask ghostty` / `kitty`, `brew upgrade --cask ghostty`, tmux
passthrough note). It only reads the environment and the Player profile; it
writes no file and does not enter the alternate screen.

## Screenshot gallery

```sh
cargo run --release -p cli -- gallery --out docs/screenshots/3d-view
# optional: --width 960 --height 540 (default 960×540)
```

Writes 54 scripted 960×540 PNG frames with no terminal, one set per shipped
circuit:

- **Monza** (files 01–10): main straight (Chase, T-cam, Cockpit), Variante del
  Rettifilo, Curva Grande in Straight Mode, Parabolica, car close-up in Corner
  and Straight Mode, a 20-car grid pack with the player's car marked, and a
  Heavy rain variant.
- **Suzuka** (files 11–24): main straight (Chase, T-cam, Cockpit), S Curves,
  Degner, Hairpin, Spoon, the back straight in Straight Mode, the overpass
  from the upper deck and from the lower road underneath, 130R, the Casio
  Triangle chicane, a 20-car grid pack and a Heavy rain variant.
- **Buddh** (files 25–34): main straight (Chase, T-cam, Cockpit), the long
  T3–T4 back straight in Straight Mode, Turn 4 at the end of the back straight,
  the banked Turn 10–12 complex (Chase and T-cam), the final Turn 16, a
  20-car grid pack and the Turn 3 corner entry with its grandstand.
- **COTA** (files 35–42): main straight climb (Chase, T-cam, Cockpit), the
  Turn 1 hill, the Esses, the T11–12 back straight in Straight Mode, the
  stadium section with the observation tower, and Turn 20.
- **Monaco** (files 43–54): the harbour straight in Chase, T-cam and Cockpit
  (harbour basin, yachts, pit wall), Casino Square, the Fairmont hairpin,
  tunnel entry, tunnel interior in Cockpit, tunnel exit in T-cam, the Nouvelle
  Chicane, the Swimming Pool section, La Rascasse and a Heavy rain variant.

Committed samples live in [`docs/screenshots/3d-view/`](screenshots/3d-view/).
They are visual review aids, not pass/fail tests. Gallery cars use the fixed
render-frame steering value `steer_rad = 0.08` (positive-right under the
documented `CarVisual::steer_rad` convention), so the existing PNG images stay
valid after the simulation-to-render sign flip. Gallery frames call `Renderer`
directly and have no minimap overlay, so the committed PNG files are unchanged.

The Time Trial circuit picker lists all five shipped circuits (Monza, Buddh,
COTA, Suzuka and Monaco), and every one is covered by the gallery and the PTY
3D view tests. Textmode draws the same packs generically: the map is the
centreline ribbon from the pack, with the start/finish gate, the two sector
gates, bridge spans marked `╬` (the Suzuka overpass) and tunnel spans
recoloured blue-grey.

## Frame measurements in real terminals

**Measured** on 2026-12-20, release build (`cargo build --release`), the same
Apple M5 / macOS 27.2.1 (26B131) machine as the frame-pipeline benchmark, on
battery (28%, discharging), 130×42-cell windows, font size 10 (kitty) / 11
(Ghostty), zero padding. Terminals: **kitty 0.51.1** and **Ghostty 1.4.0**,
both installed locally. Method: the release binary was launched inside the real
terminal with
`130R_AUTOSTART=1 130R_BENCH_FRAMES=<n> 130R_FRAME_STATS=<file>` and the
production shared-memory / temp-file / inline-zlib transports. The session
ran the real Monza scene, player Spec car, shadows, HUD updates every frame
and full adaptive-resolution logic. Each 960×540 run presented 200 frames
(~3.3 s); the step-up runs presented 420 frames (~7 s). "Work" is the per-frame
time from loop start to terminal flush, excluding the 60 Hz deadline wait; fps
is frames presented ÷ wall seconds.

| Terminal | Medium | Source tier | Runs (3) work p50 / p95 (ms) | Max p95 | Presented fps |
| --- | --- | --- | --- | ---: | ---: |
| kitty 0.51.1 | shared memory | 960×540 | 1.39 / 2.19 · 1.28 / 2.05 · 1.97 / 2.68 | 2.68 | 60.3 |
| kitty 0.51.1 | shared memory | 960×540 → 1280×720 (420 frames) | 1.56 / 2.03 (whole run, stepped up once) | 2.03 | 60.1 |
| kitty 0.51.1 | temp file | 960×540 | 1.77 / 1.98 | 1.98 | 60.3 |
| kitty 0.51.1 | inline zlib | 960×540 | 2.76 / 2.87 | 2.87 | 60.3 |
| Ghostty 1.4.0 | shared memory | 960×540 | 2.01 / 2.39 · 2.14 / 2.47 · 1.84 / 2.07 | 2.47 | 60.2–60.3 |
| Ghostty 1.4.0 | shared memory | 960×540 → 1280×720 (420 frames) | 2.32 / 2.86 (whole run, stepped up once) | 2.86 | 60.1 |
| Ghostty 1.4.0 | temp file | 960×540 | 2.57 / 3.02 | 3.02 | 60.3 |
| Ghostty 1.4.0 | inline zlib | 960×540 | 3.44 / 3.65 | 3.65 | 60.3 |

- At the default 960×540 tier, p95 work was **2.05–2.68 ms on kitty** and
  **2.07–2.47 ms on Ghostty**, well inside the 16.7 ms budget (about 6–8×
  headroom). Every run held ~60.2–60.3 presented frames/s on the 60 Hz
  deadline.
- **Adaptive step-up was observed** in both terminals: after a full 60-frame
  window plus 180 consecutive low-p95 frames (~4 s) the tier moved from
  960×540 to 1280×720 (`tier_changes: 1`, `tier_end: 1280x720`) and kept
  p95 under 3 ms. The 420-frame figures mix both tiers.
- Probe and first-frame replies were measured at 0–6 ms in both terminals
  (`130R_DEBUG_LOG`), and no first frames were refused.
- The 124×35 / 128×36-cell image rectangles rendered correctly in both
  terminals (one `screencapture` still each during development; the image,
  HUD rows above and hint rows below were visible and aligned).

**Not measured / inferred:**

- Display-side cadence (screen-recorder frame counting) was not repeated for
  this measurement pass; presented fps is app-side. The frame-pipeline
  benchmark's recorder observation (54–57 displayed fps at a ~57 fps recorder
  ceiling, no tearing with shared memory) is the related evidence.
- Adaptive **step-down** in a real terminal was not forced; the threshold
  behaviour is covered by headless controller tests. Real step-down would need
  an artificially slow frame source.
- Temp file and inline zlib were only run for ~3.3 s at 960×540; long-run
  inline zlib cost on kitty (the frame-pipeline benchmark showed ~57% terminal
  CPU at 960×540) was not re-measured here.
- tmux passthrough, SSH links and the inline-zlib remote cap were not tested
  end to end; only the framing has unit tests. They are best effort.
- Linux/Vulkan and Windows were not run. Windows starts on Textmode because
  local-media and probe code paths are Unix-gated.
- Heavy rain and the remaining circuits are represented only in the
  gallery/offscreen renders or short PTY framing tests. Live sessions
  (Textmode and 3D view) cover the Monza, Buddh, COTA, Suzuka and Monaco Dry
  Time Trials, and Textmode also covers the 20-car Quick Race start and the
  Suzuka overpass marker and Monaco tunnel; the real-terminal frame
  measurements above were taken on the Monza Time Trial only.
- **The 20-car Quick Race was not timed in a real kitty or Ghostty window.**
  Its evidence is the headless fake-Kitty PTY probe below (real GPU render,
  readback, shared-memory encode, present write and frame-stat hook, with a
  test responder instead of a real terminal painting frames). Monaco was
  rendered in the gallery and in a PTY 3D view test, but its live frame timing
  in a real terminal was not benchmarked.

### 20-car Quick Race frame probe (headless fake-Kitty PTY)

**Measured** on 2026-12-20 with the release binary in the fake-Kitty PTY
harness (`measured_probe_twenty_car_frame_budget` in
`crates/cli/tests/view3d.rs`, `#[ignore]`, run with
`cargo test --release -p cli --test view3d measured_probe_twenty_car_frame_budget -- --ignored --nocapture`).
The binary ran `130R_AUTOSTART_RACE=1` (Monza Quick Race defaults: Advanced,
Short, Pro, Dry, team 0, grid slot 20, player parked) with
`130R_BENCH_FRAMES=<n>`, `130R_FRAME_STATS=<file>` and `130R_NO_AUDIO=1`,
130×42-cell PTY, shared-memory transport, Apple M5 (Metal). "Work" is the same
per-frame loop-start-to-terminal-flush measure as the table above.

| Frames | Tier start → end | Runs work p50 / p95 (ms) | Max work (ms) | Presented fps |
| ---: | --- | --- | ---: | ---: |
| 230 | 960×540 → 960×540 (no step-up yet) | 0.66 / 2.53 · 1.47 / 3.25 | 10.04 | 60.2 |
| 900 | 960×540 → 1280×720 (one step-up) | 0.75 / 1.30 · 2.56 / 3.45 · 2.91 / 5.43 | 8.52 | 60.0–60.1 |

- At the default 960×540 tier the 230-frame runs stayed at 960×540 for the
  whole run (all 20 cars on the grid) with p95 work **2.53–3.25 ms**; the
  900-frame runs cover lights out and the first seconds of the 20-car race,
  step up to 1280×720 once after the step-up window (240 frames) and stayed
  under 6 ms p95. All runs are well inside the 16.7 ms budget.
- This is app-side work into a PTY with a fake responder; it does not include
  a real terminal emulator painting the frames, and no real kitty/Ghostty
  window was measured for the 20-car race.

## Diagnostic environment variables

| Variable | Purpose |
| --- | --- |
| `130R_AUTOSTART=1` | Skip the menu and Player profile and start the Monza Time Trial directly (used for real-terminal measurements); add `130R_CIRCUIT=monaco` (or any shipped circuit key) to start another circuit instead, and `130R_WEATHER=dry\|light\|heavy` to pick a Weather preset (Dry default; wet presets force their Compound). |
| `130R_AUTOSTART_RACE=1` | Skip the menu and Player profile and start the Monza Quick Race with the default config (Advanced, Short, Pro, Dry, team 0, grid slot 20, player parked) in the 3D view; used with `130R_BENCH_FRAMES`/`130R_FRAME_STATS` for the 20-car frame probe. |
| `130R_TRACK_PATH=<file>` | Load a specific track pack file instead of the embedded shipped pack (for tests, custom packs and authoring checks). |
| `130R_BENCH_FRAMES=<n>` | Leave the 3D view cleanly after presenting `n` frames. |
| `130R_FRAME_STATS=<file>` | On exit, write adapter, Weather preset and scene wetness, transport, frame count, work p50/p95/max, start/end tier and tier changes. |
| `130R_TRANSPORT=shm\|tmpfile\|inline` | Force one frame medium instead of the preference ladder (3D view and showroom hero). |
| `130R_DEBUG_LOG=<file>` | Append display-selection and transport probe results with timings, plus showroom hero lines (`showroom: start`, `showroom: livery`, `showroom: first frame OK on ...`, `showroom: stop frames=... fps=... work_p50_ms=... work_p95_ms=...`). |
| `130R_PANIC_AFTER_FRAMES=<n>` (debug builds) | Test seam: panic after `n` presented frames to check image and terminal cleanup. |
| `130R_PANIC_AFTER_TITLE` (debug builds) | Test seam: panic right after the first opening draw, with the showroom hero active when available, to check image cleanup and terminal restore. |
| `130R_SHOWROOM_NO_GPU=1` (debug builds) | Test seam: makes showroom renderer creation fail so a PTY test checks the Textmode info card fallback. |
| `130R_VIEW3D_FAIL_AFTER_FRAMES=<n>` (debug builds) | Test seam: the 3D view fails after `n` presented frames so a live race falls back to Textmode continuing the same race. |
| `130R_MP_TEST=host\|client`, `130R_MP_TEST_BOTS`, `130R_MP_TEST_HOST`, `130R_MP_TEST_PATH`, `130R_MP_RELAY_ONLY=1`, `130R_MP_FAST_START=1` (debug builds) | Offline in-memory multiplayer test transport, relay-only probe hook and fast-start hook; see [ui.md](ui.md#transport-seam-runtime-and-test-hooks). |

## Dependencies added to `cli`

All MIT OR Apache-2.0 compatible; `Cargo.lock` is committed.

- `wgpu 31` — offscreen GPU rendering; already the renderer proven in the
  frame-pipeline benchmark.
- `base64 0.22` — Kitty payload encoding.
- `flate2 1` with `zlib-rs` — zlib for the inline fallback transport and PNG
  gallery frames.
- `libc 0.2` (Unix only) — POSIX shared memory, `poll` for terminal probes
  and replies.

The `engine` crate gained no dependencies and stays free of GPU, terminal and
wall-clock code.
