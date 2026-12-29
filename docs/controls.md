# Driver controls: Advanced 2026 controls, MFD and Beginner scheme

This page documents the Advanced scheme's 2026 driver controls, the Multi-Function
Display (MFD), the HUD signals that show them, and the Beginner scheme with its
automatic aids and racing line. Time Trial setup asks for the circuit, the
scheme (Beginner or Advanced), the Weather preset (Dry, Light rain or Heavy
rain), the fictional team (Left/Right on the scheme screen, saved in the Player
profile) and, in Dry only, the starting Compound (Soft, Medium or Hard; default
Medium). Quick Race uses the same two schemes and asks for the circuit, scheme,
Race distance (Short, Standard or Full), AI difficulty (Rookie, Pro, Expert,
Legend), Weather preset, starting Compound in Dry, Team (the ten fictional
teams, default Asterion Motorsport) and grid slot (1–20, default last).
Grand Prix asks for the same rows as Quick Race except grid slot, then runs
Qualifying (one out-lap and one timed flying lap) before the race; see
[grand-prix.md](grand-prix.md). Career asks for one of the ten fictional teams,
scheme, Race distance, AI difficulty and a dry Starting Compound, all locked
for a five-round season in the order Monza, Suzuka, Monaco, COTA, Buddh; each
round draws its Weather preset before Qualifying and keeps it for the race; see
[career.md](career.md).
Main menu → **Records** lists each circuit's best valid lap and sector times
for Dry, Light rain and Heavy rain (dashes when empty); Time Trial detail,
Ghost storage and measured numbers are in [time-trial.md](time-trial.md).
The choices fix the key layout, the assist flags, the tyres and what the 3D
view and Textmode draw for that session. The scheme pickers in Time Trial and
Quick Race start on **Beginner**, and Grand Prix setup uses the same defaults;
**Advanced** is one selection away. Every default key is rebindable in
**Settings → Key bindings** across the Beginner, Advanced and Arrow layout
columns. **Settings → Driving keys** (`WASD` default, or `Arrows`) selects the
driving keys for every session and view (see
[Driving keys: WASD or Arrows](#driving-keys-wasd-or-arrows)). **Settings →
Steering** chooses the solo steering response, **Calm** (default; calibration
Y) or **Normal** (calibration X); multiplayer keeps the X/Y picker in the Join
lobby (see [Steering: Normal or Calm](#steering-normal-or-calm)).
The simulation stays deterministic: all of these controls are canonical
`ActionState` bits logged per tick (`130RLOG4`, four bytes per tick, plus the
Weather preset and starting Compound in the header). Compounds, Tyre wear and
Weather presets are documented with their numbers in
[tyres-weather.md](tyres-weather.md); Quick Race, the fictional team roster,
the race start and the 19 AI drivers are documented in [race.md](race.md).

Sources for the rules: the 2026 regulations summary in the design research
report (§1.1, §1.2, §3.2, §5.7 and §7.1–§7.3). Numbers marked **tuned** are
game-balance constants documented beside their definition in
`crates/engine/src/car.rs`, `crates/engine/src/input.rs` or
`crates/engine/src/sim.rs`.

## Paddock menus and launch splash

Everything before a session starts uses the shared Paddock shell: a header with
the `130R` wordmark, the `Terminal Formula Racing` tagline, driver name, team
name with a colour swatch and sound status; bordered panels; a red selection
bar; section headers; item descriptions; live context lines; and footer key
hints. Menus stay real terminal text in 24-bit colour or the 256-colour
fallback, in both the 3D view and Textmode. Wide terminals (108 columns or more
and at least 22 rows) use a two-column layout with a contextual info card
(circuit mini-map and stats, weather effect, team colour and teammate, and so
on); narrow or short terminals, including 80×24, use one column with no
essential text truncated. See [ui.md](ui.md) for the shell, palette, layout
rules and screen-by-screen details.

Launch shows a short branded splash (animated `130R` wordmark, checkered stripe
and five-light start-light strip). Any key skips it, and it ends on its own
after about one second. Set `130R_SKIP_SPLASH=1` to skip it completely. First
run is a branded welcome screen with the name field, helper text, inline
validation error, Enter to save and Ctrl-C to quit, keeping the 1–16 printable
character rule.

The main menu is the Paddock hub: **Drive** groups Time Trial, Quick Race,
Grand Prix, Career and Multiplayer; **Garage** groups Records, Settings and
Quit. The highlighted item shows a one-line description, live context lines show the
Career next round (or "Start a season"), the Records count (`n/15 records`) and
sound status, and on wide layouts the right-hand info card shows a mini track
map from the track pack with circuit stats, next-up info and a controls tip.
All menu keys and flows are unchanged: Up/Down move, Left/Right change a value
or tab, Enter confirms, Esc backs out, Q quits from the main menu, and Ctrl-C
quits the app.

## Multiplayer lobby and live race controls

The Multiplayer hub (`Host race`, `Join race`) uses Up/Down, Enter and Esc.
Host setup uses Up/Down, Left/Right and Enter (Esc back). In the host lobby,
Up/Down selects a waiting client row, `K` (or Backspace) removes it, `C` (or
`c`) copies the exact unwrapped ticket to the system clipboard (showing
`Ticket copied to clipboard.` or `Could not copy the ticket: ...`), Enter
starts the race once at least two players are connected and every client is
ready, and Esc leaves the lobby (sending `Bye`). On the Join race screen,
type or paste the ticket or Direct address, Enter joins, Esc goes back; long
inputs scroll horizontally to show the latest characters, and `c`/`C` type as
ordinary characters instead of copying. In the client
lobby, Up/Down selects Team, Scheme, Steering calibration, Starting compound
or Ready, Left/Right changes the value (or toggles Ready), Enter on Ready or
`R` toggles Ready, `C` (or `c`) copies the exact ticket (also while the
`JOINING` panel is showing), and Esc leaves the lobby with `Bye`. The ticket
is copied with the terminal clipboard escape OSC 52; on macOS Terminal.app it
is also piped to `pbcopy`. A copied ticket stays on the system clipboard until
you clear or overwrite it, so treat the clipboard as a secret too. Lobby and join
screens update from a 25 ms poll-driven idle tick, so joins, ready flags, ping
and path changes, host closing and rejections appear without pressing a key.

In a live race the driving keys follow the chosen scheme and **Settings →
Driving keys** (`WASD` or `Arrows`), in Beginner and Advanced, in Textmode and
the 3D view. **There is no pause.** Instead:

- `Esc` (or the Pause action if rebound) opens `Leave race? Y/N`. The dialog
  does not freeze anything: the host keeps ticking and pumping the network and
  the client keeps sampling inputs and reading snapshots while it is open.
  Driving input is cleared while the dialog is open.
- `Y` leaves the race. As host, leaving sends `Bye { HostLeft }` and ends the
  race for everyone; as a client, leaving sends `Bye { Leaving }` and your seat
  becomes DNF on the host while the host race continues.
- `N` or `Esc` closes the dialog and keeps racing.
- `C` still cycles the 3D view camera (`Z`/`X`/other Advanced keys work as
  usual), and holding `B` gives the 3D view Look back until you release it;
  opening the leave dialog clears it. Ctrl-C still quits the app at any time
  with terminal, image and network cleanup (a leaving `Bye` is sent).
- The HUD title shows `Multiplayer`, your own live seat name and your own team
  (from the car you picked in the lobby), and the live link tag
  `DIRECT 8 ms` / `RELAY 41 ms` (or `8 ms` before the path is known) sits at
  the right of the HUD title row. The host's tag uses the highest client ping,
  the client's its own RTT.
- Your own car responds immediately on a client: own-car prediction drives and
  draws your car while the host stays the referee for other cars, order,
  positions, gaps, lap timing, penalties and results. On the host's own
  machine, the host input delay is set automatically (`HostInputDelay::Auto`)
  to match the clients' input lead, so the host has no head start and there
  is no key or setting for it.

Live races have no Records, Ghosts or Career writes. When the race ends, the
Paddock results screen uses the same keys as other results (Enter/Esc/Q return
to the main menu, Ctrl-C quits the app).

## Default Advanced keys

| Key | Action | What it does |
| --- | --- | --- |
| `W` / `S` | Throttle / Brake | Ramped pedals; holding brake at rest selects reverse (except during the 2 s stationary pit stop, when the car is held in the box). In Beginner, holding `S` at rest selects reverse and keeping `S` held drives backward, while `W` is the only key that leaves reverse; in Advanced, `W` is the reverse throttle. |
| `A` / `D` | Steer left / right | Ramped, speed-sensitive steering lock. |
| `F` / `G` | Half throttle / half brake | 50% pedal modulation; full key overrides. |
| `Q` / `E` | Gear down / up | Manual 8-speed gearbox; over-rev downshifts are rejected. |
| `Space` | Boost (hold) | Adds up to +150 kW while held with throttle and drains the battery. |
| `Z` | Overtake Mode | Toggles Overtake Mode on when it is unlocked for the current lap. |
| `X` | Active Aero | Toggles Corner/Straight Mode inside a Straight Mode zone. |
| `[` / `]` | Brake bias rearward / forward | Shifts brake bias by 1% per press (45–72% front). |
| `O` | MFD open/close | Opens the MFD overlay without pausing the session. |
| `Tab` | MFD next page | Cycles Brakes → Differential → Energy → Info → Pit → Brakes. |
| `;` / `'` | MFD select up / down | Moves the selected row on the current page. |
| `,` / `.` | MFD adjust down / up | Changes the selected value. |
| `R` | Reset to track | Returns to the centreline. Time Trial adds 5 s to the current lap; a Quick Race or Grand Prix race adds a +5 s race-time penalty (`+5s RESET TO TRACK`) served at the end. |
| `H` | HUD detail | Canonical action (display detail toggle arrives with the HUD detail pass). |
| `T` | Radio | Canonical action reserved for team radio messages. |
| `\` | Pit limiter | Advanced: toggles the limiter on/off; caps throttle at the circuit's pit speed limit (80 km/h). Beginner: ignored (Pit Assist engages it automatically in the pit lane). |
| `N` | Neutral | Canonical action. |
| `C` | Camera cycle | 3D view only: Chase camera → T-cam → Cockpit camera. |
| `B` | Look back (hold) | 3D view only: hold to switch to the front-looking-back chase view (eye 5.8 m ahead and 2.15 m up, target 4.6 m behind) showing your own car and pursuing cars; release returns to the chosen camera. `C` still cycles the underlying camera while held. |
| `Esc` | Pause | Solo sessions: freezes the session clock; `Q` then `Y` confirms quitting. Live multiplayer races have no pause: `Esc` opens `Leave race? Y/N` instead (see above). |

## Driving keys: WASD or Arrows

**Settings → Driving keys** chooses `WASD` (default) or `Arrows` for every
session — Time Trial, Quick Race, Grand Prix, Career and live Multiplayer — in
Textmode and the 3D view:

- **`WASD`** keeps each scheme's layout: Beginner uses `W`/`S`/`A`/`D` plus
  `Space` Boost, `Esc` Pause, `C` Camera cycle and `B` Look back; Advanced
  uses the full default table above.
- **`Arrows` with Advanced** uses the whole **Arrow layout** map: `↑` throttle,
  `↓` brake, `←`/`→` steer, and every other action from the Arrow layout
  column (the Advanced defaults unless rebound).
- **`Arrows` with Beginner** keeps the reduced Beginner set: throttle, brake,
  steer left and steer right come from the Arrow layout (`↑`/`↓`/`←`/`→` by
  default), while Boost (`Space`), Pause (`Esc`), Camera cycle (`C`) and Look
  back (`B`) stay as bound in the Beginner layout. Advanced-only actions such
  as manual shift, Active Aero or Overtake Mode do not become active. Driving
  keys win if a Beginner action is rebound to an arrow key.
- The Arrow layout column in **Settings → Key bindings** is editable: rebinding
  Throttle there changes the driving key in both `Arrows` modes, and editing
  another Advanced Arrow action changes it in Advanced `Arrows`.
- HUD hints, start guidance, pause/quit prompts and the 3D view status line
  follow the active keys; the arrow keys show as `↑ ↓ ← →` in those hints and
  prompts. Settings and the key binding editor keep the names `Up`, `Down`,
  `Left` and `Right`.
- The default stays `WASD`, so existing play and Player profiles are unchanged;
  a profile without `driving_keys` loads as `WASD` at schema 3.

## Steering: Normal or Calm

**Settings → Steering** selects the solo steering response; **Calm** is the
default (including for profiles without `steering_response`) and **Normal** is
one Enter or Left/Right press away.

- **Calm** uses steering calibration Y: slower turn-in at every speed and
  slightly less maximum lock (0.90× grip limit in Beginner, 1.15× in
  Advanced). It is the default for new drivers.
- **Normal** uses calibration X: the quicker reference ramp and the higher
  Advanced lock (0.92× in Beginner, 1.25× in Advanced).
- The setting applies to Time Trial, Quick Race, Grand Prix and Career; it
  saves in the Player profile at once. Multiplayer lobbies still let each
  player choose calibration X (Normal) or Y (Calm).

In Beginner, `steering_assist` still limits the lock below the grip limit and
slows turn-in. In Advanced, `steering_assist` is off, so steering lock can
slightly exceed the grip limit and the driver manages oversteer and slides.
Steering calibration remains distinct from `steering_assist`: calibration
changes the base steering response in both schemes.

## Held keys and terminal key-release support

Session startup asks the terminal for its Kitty keyboard protocol flags once
with a short 200 ms probe (`KEY_RELEASE_PROBE_TIMEOUT` in `src/caps.rs`), so a
terminal that does not answer adds no noticeable delay.

- **Release-reporting terminal** (the probe is answered, for example Ghostty
  1.4+ or kitty): a held key stays active until the terminal reports its key
  release. Holding `W` and then holding `A` keeps throttle active even though
  `A` takes over the auto-repeat stream and `W` stops repeating. Any press,
  repeat or release refreshes the key; a 60 s safety cap (`HOLD_SAFETY_CAP` in
  `src/keyboard.rs`) clears a key whose release was lost, and pausing,
  quitting or the window losing focus clears every held key.
- **Legacy terminal** (no flags reply, for example Terminal.app): held keys
  fall back to the existing 250 ms auto-repeat timeout (`HOLD_TTL`). Each new
  press or repeat keeps the key active; once the terminal stops repeating a
  key because another key is held, that key expires 250 ms later. To hold
  several keys at once (for example throttle while steering), use a terminal
  that reports key releases such as Ghostty 1.4+ or kitty; `130r doctor`
  reports which method the terminal uses and gives the same recommendation.

Look back (`B`) is a render-only hold latch beside `HeldKeys` in
`src/keyboard.rs` and follows the same windows: release-reporting terminals
keep it active until `B` is released (60 s safety cap), and legacy terminals
expire it 250 ms after the last press or repeat. It never becomes an
`ActionState` bit, so it never enters the simulation, input log, replay or
multiplayer messages. Pausing, confirming quit, losing window focus or opening
the live `Leave race? Y/N` dialog clears it. In the 3D view the status row
shows `Camera: <mode>   C cycles camera   hold B Look back   resolution steps
automatically`; while Look back is active it shows `Camera: Look back   release
B to return to <mode>`. Textmode and `130r drive` ignore Look back silently.

This applies in Time Trial, Quick Race, Grand Prix, Career and live
Multiplayer races, in Beginner and Advanced, in Textmode and the 3D view. The
prototype `130r drive` command uses the same probe and modes.

## Gamepad

`src/gamepad.rs` reads pads through `gilrs` and turns them into the same
`ActionState` bits as the keys, so the engine, input logs, replays and
multiplayer messages know nothing about gamepads. The button table is in the
[README](../README.md#gamepad); `gamepad::action` holds the one-shot buttons.

- **Steering** is on or off, like the arrow keys. It starts at 35% stick travel
  and ends at 25%, so a stick at the edge of the dead zone does not flicker.
- **Triggers** give the half pedal from 12% travel (ending at 7%) and the full
  pedal from 70% (ending at 60%). Triggers without travel give the full pedal.
- **Pit choices** are on the MFD Pit page: D-pad up opens the MFD, a click of
  the right stick changes the page and the right stick itself selects the row
  and changes the value.
- **Reset to track** costs time, so it needs `View` held for 0.7 s; a shorter
  press cycles the camera when the button comes up.
- **Schemes**: an action without a key in the active scheme has no button
  either, so Beginner ignores the Advanced-only buttons.
- **Both devices**: `HeldKeys` adds the pad's held bits to the held keys. The
  60 s cap and the 250 ms timeout apply to keys only. The last device used
  decides whether hints and dialogs name keys or buttons.
- **Letting go**: unplugging releases everything at once. While the game is
  paused, a dialog is open or the terminal window has no focus, the pad does
  not drive; a trigger still held afterwards counts again.
- **Which pads**: those in the SDL mapping database that `gilrs` carries, those
  mapped by `SDL_GAMECONTROLLERCONFIG`, and those whose driver reports a left
  stick and a south button. All connected pads act as one.
- **No pad, no access**: the game runs on the keyboard alone. When gamepads
  cannot be read at all, `130R_DEBUG_LOG` gets the reason; a pad the user may
  not read is skipped. `130R_NO_GAMEPAD=1` never opens a pad; the PTY tests
  set it. Debug builds read made-up changes from the file in
  `130R_TEST_GAMEPAD` instead of a real pad.

`130r drive` ignores the gamepad. Linux builds need the libudev development
files (`libudev-dev` or `systemd-devel`).

## Beginner scheme

Beginner drives with `W` throttle, `S` brake, `A`/`D` steer, `Space` Boost
(hold), `Esc` pause, `C` camera cycle and `B` Look back (hold) — nothing else
is bound. (This is the default `WASD` Driving keys setting; with **Settings →
Driving keys → Arrows**, throttle, brake and steering move to
`↑`/`↓`/`←`/`→` while `Space`, `Esc`, `C` and `B` stay.) Every aid is
an independent boolean flag in `Assists` (`crates/engine/src/car.rs`); the
Beginner preset sets all of them and Advanced (`Assists::default()`) leaves all
of them off. Launch assist runs the standing start: it holds the car on the
grid at optimal launch revs (10,500 rpm) through the pre-start window and the
five red lights and releases the clutch automatically at lights out, so a
Beginner player only holds throttle and can never jump start. Pit Assist now
drives the pit lane: once the car enters the pit lane
(steering onto the entry path or leaving the track ribbon into the lane
corridor) it takes over steering, engages the 80 km/h limiter, brakes for the
player's box, holds the 2 s stationary stop, fits the chosen Compound, repairs
Aero damage and releases the car back onto the circuit.

In Beginner, `S` is both brake and reverse. Holding `S` brakes the car to a
standstill; once the car is at rest, the 0.35 s reverse hold selects reverse
gear (`−1`), and keeping `S` held drives the car backward with the throttle
pedal at 1.0 and the brake pedal at 0 on the normal ramps. The HUD throttle bar
fills and the brake bar stays empty while `S` is held in reverse, matching the
physics. Releasing `S` ends reverse drive and the car coasts to rest in
reverse; pressing `W` shifts `−1 → 0 → 1` in two ticks and drives forward;
holding `W` and `S` together lets `W` leave reverse while `S` brakes the car to
rest. `W` never drives the car backward in Beginner, and the automatic gearbox
leaves reverse only on `W`. Boost (`Space`) still adds its +150 kW of
deployment while reversing under the same rule as Advanced, though the 1 s
reverse speed and distance stay the same because rear grip limits acceleration.
In Advanced, `S` stays the brake and `W` stays the reverse throttle.

**Measured reverse (headless test track):** holding `S` from rest selects
reverse at 0.438 s (tick 219), and 1 s later the car is in gear `−1` at
18.82 km/h, 2.116 m backward (throttle 1.0 after 0.25 s, brake 0.0 after
0.12 s). Releasing `S` ramps the throttle off in 0.15 s and the car coasts to
rest 5.09 s after release, 13.63 m further back (peak 20.8 km/h just after
release, 16.3 km/h 1 s after release, 0.32 km/h at 5 s). `W` from rest reaches
27.57 km/h and 2.957 m forward in 1 s; from reverse, `W` shifts `−1 → 0 → 1`
in two ticks and reaches 31.60 km/h and 3.71 m forward in the first second.
Holding `W` and `S` together from reverse leaves reverse in two ticks, rolls
0.80 m further backward while the brake ramps and holds the car at rest in
first gear. In Advanced reverse, held `S` stays at 0.00 km/h and 0.000 m, while
`W` reaches 20.82 km/h and 2.495 m backward in 1 s.

| Aid | Source / tuning | What Beginner does | Measured (headless Monza or test track) |
| --- | --- | --- | --- |
| Assisted launch | research §1.3 pre-start window and start procedure; tuned in `race.rs` | On the Quick Race grid, holds the car at optimal launch revs (10,500 rpm, inside the 8,500–11,800 rpm clean window) and the clutch through the pre-start window and red lights, then releases cleanly at lights out; Brake is ignored and a Beginner cannot jump start | Speed 2 s after lights out 70.3 km/h and 3 s 108.8 km/h with zero bog or over-rev ticks; Advanced manual launch: a clean 9,500 rpm launch reaches 54.4 km/h at 2 s against 42.5 km/h after an over-rev launch (rear grip × 0.70 for 0.8 s) and 44.6 km/h after a bogged launch (torque × 0.55 for 0.7 s) |
| Steering assist | research §7.1; tuned in Spike 2 | 0.30 s steer-in ramp (speed scaled), lock capped at 0.92× the grip-limited angle; self-centres on release | Rest ramp 116 ticks vs Advanced 85; at 200 km/h held steer the angle is 0.0374 vs 0.0512 rad (0.73×) and peak front slip 1.42° vs 3.21° |
| Slow pedal ramps | research §7.1 | Throttle 0.25 s rise / 0.15 s fall, brake 0.18 s rise / 0.12 s fall | After 60 ms: throttle 0.24 vs 0.50, brake 0.33 vs 0.75 |
| Slip-limited pedal help | research §4.1; thresholds in `car.rs` | Trims throttle above 0.12 rear slip (floor 0.48–0.72 by speed) and brake on lock-up slip (floor 0.15) at 28/s cut, 3/s recovery | Full-throttle launch help throttle falls to 0.54; full brake from 200 km/h brake help falls to 0.15; Advanced stays at 1.00 |
| Automatic gearbox | spec Beginner preset | Upshifts at 12,500 rpm, downshifts below 7,000 rpm one gear at a time, ignores manual shift actions; throttle (`W`) in reverse or neutral walks back to first; in reverse, held brake (`S`) with `W` not held drives backward (throttle 1.0, brake 0) and never upshifts | Climbs 1→8 under full throttle; braking from 8th steps down one gear at a time; holding `S` at rest selects reverse at 0.438 s (tick 219), and 1 s more of held `S` leaves gear `−1` at 18.82 km/h, 2.116 m backward; releasing `S` coasts to rest 13.63 m further back; `W` shifts `−1→0→1` in two ticks; holding `W`+`S` leaves reverse in two ticks and holds at rest; Advanced stays in first until `E` is pressed, and in Advanced reverse `S` holds at rest while `W` reaches 20.82 km/h and 2.495 m backward in 1 s |
| Full traction control | research §7.1; tune in `car.rs` | Cuts rear drive torque from 0.10 rear slip to zero over the next 0.06 | 1.5 s full-throttle launch: 0 wheelspin ticks and peak rear slip 0.122, 50.3 km/h; Advanced 390 wheelspin ticks, slip clamped at 4.0, 40.6 km/h |
| ABS | research §7.1; tune in `car.rs` | Reduces brake torque from 0.10 lock-up slip to a 5% floor | Full brake from 200 km/h in 6th: 0 locked-wheel ticks, stops in 1,277 ticks; Advanced locks the fronts 1,272 and rears 1,254 ticks, stops in 1,359 |
| Braking assist | research §7.1 (auto-brake at braking zones); tuned | Target speed is 0.76 × the track pack racing-line speed profile at the current station, multiplied by the current tyre grip (Compound, Weather preset and Tyre wear relative to dry soft). Brake pedal rises from 0 to full over 4 km/h above target; while it brakes, throttle is cut and Active Aero counts as braking | Scripted throttle-and-steer lap brakes on 25,577 ticks, 81 of them above half brake at over 120 km/h; Advanced never brakes automatically (0 ticks); wet Beginner laps stay on track on intermediates and wets |
| Full racing line | research §7.1; track pack `racing_line` | Textmode draws a coloured `•` along the racing line over the road (red braking, amber coast/steady, green full throttle); the 3D view adds a 0.7 m ribbon along the racing line offset, 0.05 m above the road, in the same three colours; the HUD flags row shows `RACING LINE ON`. Hidden in Advanced | Textmode PTY test sees `•` only for Beginner; fake-Kitty 3D view PTY test sees `RACING LINE ON` and reduced hints only for Beginner |
| Automatic Active Aero | spec Beginner preset | Straight Mode on full throttle inside a Straight Mode zone; closes on braking (including automatic braking), lifting or zone end | Lap spends 14,978 ticks in Straight Mode with no toggle key; Advanced stays in Corner Mode without `X` |
| Automatic Overtake Mode and energy | spec 2026 energy rules | Overtake Mode switches on for any lap unlocked at the detection point and ignores the manual toggle; deployment and harvesting stay automatic; Boost still deploys only while its hold key is held | With a 0.9 s gap, lap 2 starts with `overtake_available` and `overtake_active` true and a 4.5 MJ capacity, no manual key; Advanced lap 2 stays inactive until `Z`. Holding `Space` with throttle adds 150 kW (750 → 900 kW) and drains about 30 kJ more in 0.2 s |
| Off-track recovery | research §7.1 (auto-reset with time loss); tuned | After 1.0 s continuously off the track, the car rejoins rolling forward along the centreline at its current station at the capped recovery speed `OFF_TRACK_RECOVERY_SPEED_MS` = 12 m/s (43.2 km/h, `sim.rs`), in first gear. Off track means no part of the car touches the track-limit boundary or tarmac inside it. No lap-time penalty is added; the time off track plus the speed still to recover (compared with staying on track) is a reduced but real time loss, and in timed sessions the excursion invalidates the lap. Counts as a reset on the HUD | Recovery fires 998 ms after the first off-track tick, `d = 0`, speed 43.2 km/h rolling forward, clock unchanged except elapsed ticks; Advanced stays off track with 0 resets |
| Pit Assist | research §5.3, §7.1; tuned in `session.rs` | In the pit lane, ignores player pedals/steering: follows the lane path (0.45 s lookahead, 7–24 m), engages the limiter for the whole visit, brakes to the limit and to `sqrt(2 × 9.0 × distance_to_box)`, holds the brake for the 2 s stop, fits the chosen Compound, repairs Aero damage, releases at the limit and hands back on rejoining the track. Exempt from the race pit-speeding penalty because it owns the throttle and brakes automatically | Beginner Monza stop: 2.000 s stationary, clean lane speed at most 80.6 km/h off the track ribbon against the 80 km/h limit (+1.0 km/h tolerance), wear 17.31% before the stop and 0.00% at release, heavy damage repaired, chosen Hard Compound fitted; clean two-lap pit loss 24.418 s (246.560 s vs 222.142 s staying out) |

**Measured clean Beginner lap (headless Monza, Dry, Soft, scripted driver
using only `W` throttle, `A`/`D` steering and the automatic aids):** lap 1
completes in 111,224 ms with 0 off-track ticks and 0 resets; braking assist,
pedal help, automatic gearbox (up to 8th), automatic Active Aero and automatic
energy deployment/harvest all run during the lap. With the setup default (Dry,
Medium) the same lap takes 113.778 s. In Light rain (Intermediate) and Heavy
rain (Wet) the lap still completes cleanly (150.742 s and 182.374 s). The same
scripted driver in Advanced uses manual shifts and `X` toggles, never brakes or
trims pedals automatically, and leaves Overtake Mode off on lap 2 until `Z` is
pressed.

Compounds, Tyre wear and Weather presets change grip and lap time: soft,
medium and hard dry Compounds stop from 200 km/h in 69.1, 71.1 and 73.2 m and
wear 22.6%, 14.4% and 7.6% in one Beginner Monza lap; wet presets lengthen the
same stop to 93.6 m (Light rain, intermediates) and 112.4 m (Heavy rain, wets).
See [tyres-weather.md](tyres-weather.md) for the full tables.

## Race start: Advanced manual launch, Beginner assisted launch, jump start

Quick Race starts on the grid: a 5 s pre-start window, then five red lights one
per second, then a seeded random hold (0.5–2.5 s), then lights out. The HUD
rows show the start panel (and Textmode a centred banner with five light
glyphs) with the scheme's guidance and the live launch revs.

| Scheme | Keys during the start | What happens |
| --- | --- | --- |
| Advanced | Hold `S` (Brake, the clutch) and `W` throttle or `F` half throttle during the pre-start window and the red lights. Release `S` at lights out and hold `W` | Revs rise freely towards 13,800 rpm on full throttle, 9,500 rpm on half throttle or fall back to idle 4,000 rpm (time constant 0.35 s). Releasing `S` releases the clutch and launches the car: 8,500–11,800 rpm is clean, above 11,800 rpm spins the rear tyres (grip × 0.70 for 0.8 s), below 8,500 rpm bogs the engine (torque × 0.55 for 0.7 s). If `S` is never pressed the clutch releases automatically at lights out with the revs reached so far |
| Beginner | Hold `W` throttle (other keys are ignored during the start) | Launch assist holds the car and 10,500 rpm and releases the clutch at lights out |

Grand Prix Qualifying has no lights-out start: the car rolls off the pit
lane at 80 km/h in third gear just past the pit exit, and the player simply
drives the out-lap and the flying lap ([grand-prix.md](grand-prix.md)). The
Grand Prix race itself starts on the grid from the Qualifying order with the
same start sequence as Quick Race. Grand Prix setup is on the main menu under
**Grand Prix**.

- **Jump start**: releasing the clutch (Advanced) so the car moves after the
  third red light and before lights out is recorded in the race snapshot
  (`jump_start`, `jump_start_tick`); the start HUD shows `JUMP START - +5s
  penalty at lights out.` Moving before the third light is not flagged until
  the third light comes on. Race control serves the **+5 s** penalty at lights
  out (`+5s JUMP START` notice) and resets the lap clock at lights out.
- **Lap timing**: the first crossing of the start line from the grid is the
  roll-off and is not a lap; lap 1 is timed from lights out to the first full
  lap crossing.
- **Track limits and penalties** in Quick Race: leaving the track is out when
  no part of the car touches the track-limit boundary or track inside it. The
  first excursion is a warning, the third strike and every strike after adds
  +5 s; pit-lane speeding +5 s (dedicated lane tarmac above 80 + 1 km/h, not
  Pit Assist); jump start +5 s; causing a collision +5 s or +10 s for a heavy
  hit; reset to track +5 s. Every penalty shows a HUD notice and is added to
  the final race time for player and AI (shown in the results `PEN` column).
  In timed sessions (Time Trial, Qualifying) an out-of-track lap is
  invalidated instead: `lap_invalid` / `last_lap_invalid` on the snapshot and
  `LAP INVALID` / `LAST LAP INVALID` on the Time Trial HUD; the Qualifying
  HUD shows `LAP INVALID - NO TIME` on the flying lap and the player starts
  the race last with no time.
- Full numbers and the measured launch table are in [race.md](race.md);
  Qualifying and Grand Prix numbers are in [grand-prix.md](grand-prix.md).

## Active Aero

- The car is in **Corner Mode** (high downforce, high drag: CdA 0.95 m²,
  ClA 3.7 m²) by default.
- In Advanced, `X` opens **Straight Mode** (CdA 0.58 m², ClA 2.9 m²) only while
  the car is inside a track Straight Mode zone **and** on full throttle.
  Toggling outside a zone is ignored.
- Straight Mode closes immediately on braking, on lifting off full throttle
  (including the half-throttle key) or when the car leaves the zone. Re-opening
  needs another `X` press inside a zone.
- In Beginner, Active Aero opens automatically on full throttle in a zone and
  closes on braking, lifting or zone end.
- In the 3D view the front and rear wing flaps are separate mesh parts; their
  angles ease between Corner Mode (0.42 rad front, 0.50 rad rear) and Straight
  Mode (0.08 rad, 0.10 rad). The sign of `flap_fraction` is render-only and never
  feeds the simulation.

**Measured (headless Monza start straight, s = 0 to 400 m, scripted shifts):**
Corner Mode takes 4,941 ticks (9.882 s) and reaches 298.1 km/h; using Straight
Mode takes 4,902 ticks (9.804 s) and reaches 309.1 km/h — 78 ms sooner and
11.0 km/h faster at 400 m.

## Overtake Mode

- **Detection:** every track pack Overtake detection point
  (`overtake[].detection_s_m`, such as Monza s = 4740 m before Turn 11) is
  checked when the car crosses it. If a car
  ahead is **within 1.0 s** (`OVERTAKE_GAP_S`, inclusive), Overtake Mode is armed
  for the **next lap**. A gap above 1 s does not arm it.
- **Unavailable before the leader first crosses detection:** at the start of a
  session no toggle has any effect and the HUD shows `OVERTAKE --`. The first
  crossing of the detection point enables the system. The scripted gap to the car
  ahead is supplied through `Session::set_car_ahead_gap_s`; in Quick Race the
  race feeds it from live positions of the other 19 cars (a live human-only
  race feeds it from the other human cars).
- **Next lap only:** crossing the start/finish line after an armed detection
  makes Overtake Mode **available** for that lap; the availability and the extra
  energy are cleared when the lap ends. The HUD shows `OVERTAKE NEXT` while armed
  and `OVERTAKE READY` on the unlocked lap.
- **Activation:** `Z` toggles Overtake Mode on or off while it is available; it
  does nothing otherwise. The HUD shows `OVERTAKE ON` while active.
- **Power:** normal deployment tapers from full 350 kW at 290 km/h linearly to
  zero at 350 km/h. While Overtake Mode is active, full 350 kW MGU-K power holds
  to **337 km/h** (`OVERTAKE_FULL_POWER_KMH`) and then tapers to zero at 350 km/h.
- **Energy:** an unlocked lap adds **+0.5 MJ** (`OVERTAKE_EXTRA_ENERGY_J`) of
  battery capacity, raising the 4.0 MJ store to 4.5 MJ so braking and coasting
  can charge above the normal cap.
- The track's activation point (`overtake[].activation_s_m`) is the exit of Turn 11
  where the mode is signalled; the unlock itself applies from the next lap line.

**Measured:** scripted Monza laps cross the detection point at 96.404 s (tick
48,202). With a scripted car 0.9 s ahead, `overtake_pending` becomes true at that
crossing, `overtake_available` becomes true at the lap 2 line (114.566 s), and
the battery capacity is 4,500,000 J on lap 2 and back to 4,000,000 J on lap 3.
A 1.1 s gap never arms the mode; a 1.0 s gap arms it. At 320 km/h in 8th gear,
normal deployment is 175 kW (575 kW total with the 400 kW ICE) while Overtake
Mode deploys 350 kW (750 kW total, +175 kW). At 336 km/h Overtake still deploys
350 kW; at 340 km/h it has begun to taper (about 270 kW).

## Low-rpm torque

Below 9,000 rpm the engine torque multiplier is `rpm / 9,000` clamped to a
20% floor (`LOW_RPM_TORQUE_FLOOR` = 0.2 and `LOW_RPM_TORQUE_FULL_RPM` = 9,000
in `crates/engine/src/car.rs`). It ramps linearly from the 20% floor at
1,800 rpm to full torque at 9,000 rpm, modelling low-rpm clutch/boost lag off
the line. The launch bog penalty (torque × 0.55 for 0.7 s) is separate.

## Boost and deployment taper

- Holding `Space` with throttle adds up to +150 kW (`BOOST_POWER_W`) and drains
  the battery alongside normal deployment. Boost is active only while held and
  on throttle.
- Deployment is MGU-K power scaled by the throttle pedal: full 350 kW to 290 km/h,
  linear to zero at 350 km/h unless Overtake Mode is active. Boost sits on top of
  that limit, so electrical draw can reach 500 kW while Boost is held below 290 km/h.

**Measured:** holding throttle and Boost at 250 km/h adds 150 kW at the crank
and drains the battery at least 50 kJ more than throttle alone over 0.5 s, with
a higher speed at the end.

## Energy harvesting and lift-and-coast

The battery is a 4.0 MJ store (`BATTERY_CAPACITY_J`), 4.5 MJ when Overtake Mode
adds its +0.5 MJ. Four recharge paths are modelled:

| Source | Condition | Harvest power |
| --- | --- | --- |
| Braking | Brake pedal pressed above 5% while moving | 60% of MGU-K power scaled by brake pedal (up to 210 kW) |
| Lift-off | Off throttle and off brake while moving | 40% of MGU-K power (140 kW, tuned) |
| Part throttle | Throttle between 5% and 95% | 60% of MGU-K power scaled by the missing throttle (up to 105 kW at half throttle, tuned) |
| Superclip | Full throttle at 310 km/h or more with battery at 50% state of charge or more | Ramps to 60% of MGU-K power by 345 km/h (tuned) and loads the drivetrain |

Harvesting is added to the battery and (except braking) subtracted from drive
power, so it slows the car at the end of a straight or while partly lifted.
Drive power uses the car's engine map and deployment; the battery is clamped to
`0 ..= capacity`.

**Lift-and-coast:** lifting early instead of staying on the throttle through a
corner approach harvests while coasting and saves deployment. In the headless
Monza segment from s = 250 m to 450 m, staying flat out takes 1,269 ticks
(2.538 s) and drains 835 kJ; lifting at 250 m takes 1,559 ticks (3.118 s, +0.58 s)
and charges 416 kJ. Part-throttle harvest at 330 km/h (105 kW) exceeds tapered
deployment, so the battery charges even on partial throttle.

## Brakes: bias and migration

- **Brake bias:** `[`/`]` or MFD Brakes row 1 shift the front share by 1% per
  press, clamped to 45–72% front (car tolerance 30–80%). More forward bias gives
  stronger front braking but front lock-up risk; more rearward bias gives
  rotation but rear lock-up risk.
- **Brake migration:** MFD Brakes row 2 selects 0–5 (`BRAKE_MIGRATION_MAX`).
  Migration moves the effective bias frontward at high pedal pressure and
  rearward as the pedal is released: effective bias = bias + level × 0.05 ×
  (brake pedal − 0.5), clamped to the car's bias range. At half pedal migration
  is neutral.

**Measured (full brake from 200 km/h in 6th gear):** forward bias 0.72 locks the
fronts at tick 34 and the rears at tick 322; rearward bias 0.45 locks the fronts
at tick 226 and the rears at tick 45. With base bias 0.60, migration 0 locks the
fronts at tick 56 and rears at tick 93 (rear locked 92% of the stop); migration 5
locks the fronts at tick 34 and rears at tick 341 (rear locked 73% of the stop).

## Differential: entry, mid and exit

The rear axle has a selectable lock level 0–4 (`DIFF_MAX_LEVEL`) for each corner
phase; defaults are 0 (open) so the car starts neutral. The active phase is
chosen from the driver's pedals each physics substep:

- **Entry:** braking (brake pedal above 5%).
- **Mid:** off throttle and off brake (coasting/steady corner).
- **Exit:** on throttle.

Each level adds a coupling torque proportional to the rear wheel speed difference
(`DIFF_COUPLING_NM_PER_RAD_S`), limited to the lock share of the axle's drive or
brake torque, shifting torque from the faster wheel to the slower one. More lock
on entry and mid resists wheel-speed difference and rotation; more lock on exit
reduces inside-wheel spin and improves traction.

**Measured (car step at fixed controls):**

- Entry (brake 0.8, steer 0.05 rad, 180 km/h): lock 4 vs 0 cuts peak sideslip
  from 1.02° to 0.48° and heading change from 16.24° to 14.97°.
- Mid (coast, steer 0.06 rad, 150 km/h): lock 4 vs 0 cuts peak yaw rate from
  0.714 to 0.628 rad/s, sideslip from 2.27° to 0.52° and heading change from
  30.4° to 26.4°.
- Exit (full throttle, steer 0.06 rad, 70 km/h in 2nd): lock 4 vs 0 cuts rear
  wheel slip difference from 1.79 to 0.06 and raises exit speed from 89.2 to
  101.4 km/h.

## Engine map / fuel mode

The Energy MFD page selects **Save**, **Race** (default) or **Push**.

| Map | ICE power scale | Fuel-flow scale |
| --- | --- | --- |
| Save | 0.90 | 0.85 |
| Race | 1.00 | 1.00 |
| Push | 1.06 | 1.15 |

Fuel burn is `0.35 kg/s × throttle × fuel scale` while on throttle
(`FUEL_FULL_FLOW_KG_S`, tuned). Save trades pace for range; Push burns more fuel
for a small pace gain.

**Measured (headless Monza start straight, 5 s from rest):** Push covers more
ground and is faster than Save, and fuel used orders Push > Race > Save by at
least 0.05 kg between adjacent maps (the car-level 2.5 s check measured Save
131.4 km/h / 0.770 kg, Race 134.9 km/h / 0.921 kg, Push 135.4 km/h / 1.071 kg).

## MFD pages

The MFD opens with `O` and never pauses the simulation: the clock, physics and
other driving keys keep running while it is open. `Tab` cycles pages, `;`/`'`
select a row and `,`/`.` adjust it. Adjustments apply on the next tick and are
recorded in the input log.

| Page | Rows | Adjustable? |
| --- | --- | --- |
| **Brakes** | Brake bias (front %), Brake migration (0–5) | Yes |
| **Differential** | Entry, Mid, Exit lock (0–4 each) | Yes |
| **Energy** | Engine map / fuel mode (Save/Race/Push), Fuel used (kg) | Engine map only |
| **Info** | Active Aero, Overtake Mode state, Compound / Tyre wear (%), Weather preset, Aero damage, brake bias/migration, differential levels and active phase, engine map, fuel used, battery charge/capacity, power | Read-only |
| **Pit** | Pit Compound (Soft / Medium / Hard in Dry; forced intermediate or wet in rain), Aero damage | Pit Compound in Dry only |

In Textmode the MFD is a boxed panel over the map; in the 3D view its page
summary and key hint replace the two bottom text rows around the image.

## HUD signals

The session HUD (Textmode and the 3D view's five top text rows) shows:

- `AERO Corner` / `AERO Straight` — Active Aero state.
- `OVERTAKE --` (unavailable), `OVERTAKE NEXT` (armed for next lap),
  `OVERTAKE READY` (unlocked this lap), `OVERTAKE ON` (active).
- `BOOST off` / `BOOST ON`.
- `BATTERY 100%` — state of charge of the current usable capacity (4.0 MJ, or
  4.5 MJ on an Overtake-unlocked lap).
- `BIAS 60/40` — brake bias front/rear percentage.
- `TYRE Medium 0%` — fitted Compound and Tyre wear (amber and bold once wear
  is high).
- `WEATHER Dry` / `WEATHER Light rain` / `WEATHER Heavy rain` — the session's
  fixed Weather preset (wet presets in blue).
- `TYRE WEAR HIGH` — flags-row warning once Tyre wear reaches the high-wear
  threshold (50%).
- `AERO DMG None` / `Front wing` / `Floor` / `Front+Floor` — row 3 Aero damage
  state; `AERO DAMAGE` joins the flags row while damaged (red).
- `PIT LIMITER ON` — the limiter is active (Advanced manual toggle or Beginner
  Pit Assist in the pit lane); `PIT LIMITER OFF` prompts an Advanced driver in
  the pit lane to switch it on.
- `PIT ASSIST`, `STOP IN PIT BOX`, `PIT STOP 1.2s` (countdown while stationary)
  and `PIT RELEASE` — pit visit prompts in the flags row.
- `REVERSE` — amber flags-row warning whenever the gear is reverse (gear `R`).
- `SHIFT UP` — amber flags-row cue with manual gears (Advanced) when engine
  speed reaches `SHIFT_UP_CUE_RPM` = 14,000 rpm in gears 1–7, 1,000 rpm below
  the 15,000 rpm rev limit. Beginner's automatic gearbox never shows it, and it
  does not show in 8th gear (nothing left to shift up to).
- `LAP INVALID` — the current Time Trial lap has left the track and will not
  become a record or Ghost; `LAST LAP INVALID` — the last completed lap was
  invalid and its time is shown in red on the `LAST` row.
- `GHOST` — the flags row (Textmode and the 3D view's top text rows) shows
  that a recorded Ghost is attached and driving alongside in Time Trial; the
  Ghost car is drawn in icy blue on the Textmode map and in its own ghost
  palette in the 3D view. A new best valid lap replaces the stored record and
  Ghost at once ([time-trial.md](time-trial.md)).

In **Quick Race** the same five HUD rows carry race information instead of the
Time Trial lap, sector and delta rows:

- Title row: `130R | Monza | Quick Race | Beginner | Pro | Yash (Asterion
  Motorsport)` with the Player profile name and the chosen team.
- Start panel before lights out: `START PRE-START 4.2s` or `RED LIGHTS 3 OF 5`,
  the five light glyphs (`●` red and bold for lit, `○` dim for unlit), the
  guidance line for the scheme and `REVS 9500 rpm OPTIMAL` (or `OVER-REV` /
  `LOW REVS`). Textmode also draws the centred start banner over the map.
- Race row: `POS 12/20`, `LAP 1/3` (or `LAP 53/53` in Full), `TIME 0:12.345`
  race clock, `LAST -:--.---`, `BEST -:--.---`, `GAP +1.234` (seconds to the
  car ahead; `LEADER` in P1, `+1 LAP` when lapped) and `TYRE Soft 22%`.
- Second row: battery, brake bias, `AERO DMG`, weather, sector times `S1`–`S3`
  and the live delta.
- Flags row additions: `LIGHTS OUT` (first 2 s of the race), `FINAL LAP`,
  `JUMP START`, `BOGGED DOWN`, `OVER-REV SPIN`, plus the usual off-track,
  wheelspin, lock-up, high Tyre wear, Aero damage and pit prompts.
- Penalty notices come first in the flags row for 4.0 s after issue:
  `TRACK LIMITS WARNING` (first strike), `+5s TRACK LIMITS` (third strike and
  later), `+5s PIT SPEEDING`, `+5s JUMP START`, `+5s COLLISION`,
  `+10s HEAVY COLLISION`, `+5s RESET TO TRACK`; an AI penalty includes the
  driver name (for example `+5s K. Vale PIT SPEEDING`).
- Textmode draws the 19 AI cars as heading arrows in their ten team colours
  (red, blue, orange, green, yellow, purple, teal, white, silver, gold) around
  the player's yellow arrow; the 3D view renders all 20 cars (the player's car
  wears the chosen team livery with the yellow driver marker) and the same top
  HUD rows. The results screen replaces the race view when the player crosses
  the line on the final lap: a 24-line table (header with Player profile name
  and team, 20 rows with POS, DRIVER, TEAM, TIME/GAP, BEST LAP, TYRE, STOPS,
  footer with fastest lap and the return prompt) so all 20 cars fit a 24-row
  terminal without scrolling; its `PEN` column shows each car's total time
  penalty (see [race.md](race.md)).
- In a **Grand Prix**, the race HUD title reads `Grand Prix` instead of
  `Quick Race` and the race results footer leads on with `Press Enter for the
  Qualifying classification.`; Enter then shows the Qualifying classification
  (GRID, DRIVER, TEAM, TIME; `NO TIME` for an invalidated flying lap) before
  returning to the menu.
- In a **Career** round the same HUD rows and controls apply with the titles
  `130R | <Circuit> | Career Qualifying | ...` and `130R | <Circuit> | Career |
  ...`; the round intro shows the drawn weather and locked settings before
  Qualifying, the Qualifying classification and race results lead on to the
  Career calendar and standings, and every control key stays bound from the
  Player profile (see [career.md](career.md)).

In **Grand Prix Qualifying** the same five HUD rows show:

- Title row: `130R | Monza | Grand Prix Qualifying | Beginner | Pro | Yash
  (Asterion Motorsport)`.
- Row 2: `PHASE OUT LAP` / `PHASE FLYING LAP` / `PHASE FINISHED`, `LAP 1/2`
  (out-lap) or `LAP 2/2` (flying lap), `TIME 0:12.345` (running clock of the
  current lap, red once the flying lap is invalid), `OUT LAP 0:00.000` (the
  completed out-lap time; `-:--.---` until the line), `TYRE Medium 0%` and
  `WEATHER Dry`.
- Row 3: sector splits `S1`–`S3` of the current lap, `SECTOR n/3`, battery,
  brake bias and `AERO DMG`.
- Flags row: `OUT LAP` or `FLYING LAP` in accent colour, `LAP INVALID - NO
  TIME` in red and bold when the flying lap has left the track (with `OFF
  TRACK` while off), plus the usual wheelspin, lock-up, high Tyre wear, Aero
  damage and `RACING LINE ON` flags.
- Textmode draws only the player's car on the map (the 19 AI cars post
  generated times and do not drive); the 3D view renders the player's car in
  the chosen team livery with the yellow marker. Pausing shows
  `Qualifying clock frozen.` and `Q` asks `Your Qualifying time will be
  lost.`

## Tests

- Headless session/car boundary: `crates/engine/tests/controls.rs` (15 tests
  covering Active Aero, Overtake Mode thresholds and power/energy, Boost,
  deployment taper, all four harvest paths, lift-and-coast, brake bias and
  migration, differential entry/mid/exit, engine map, MFD pages including the
  Pit page and default bindings/rebinding), `crates/engine/tests/tyres_weather.rs`
  (6 tests covering Compound grip and wear ordering, Tyre wear raising lap time
  and the high-wear warning, forced wet Compounds, wet braking distances, fixed
  weather and Beginner aids in the wet; see [tyres-weather.md](tyres-weather.md))
  and `crates/engine/tests/pit_damage.rs` (11 tests covering Pit Assist and the
  manual pit stop, the manual limiter toggle, the 20–25 s pit loss, wall and car
  impacts, Aero damage loads and repair, the MFD Pit page, log replay through a
  stop, the on-track pit-lane safety sweep on every circuit; see
  [pit-damage.md](pit-damage.md)). Quick Race, launch, jump start and AI
  behaviour are covered by 18 tests in `crates/engine/tests/race.rs` (including
  the ten-team/20-driver roster, 20-car team selection, the full 20-car Pro
  race and 20-car classification with driver and team names), and
  out-of-track detection, lap invalidation and every race penalty by 9 tests
  in `crates/engine/tests/penalties.rs`; see [race.md](race.md). Time Trial
  records, Ghost storage/replay, per-circuit and per-Weather separation,
  non-colliding Ghost replay and profile schema/atomic writes are covered by 7
  tests in `crates/engine/tests/time_trial.rs`; see [time-trial.md](time-trial.md).
- Gamepad: `crates/cli/tests/terminal.rs` drives scripted pads through the menus
  and dialogs, half and full pedals, every on-track button, unplugging, pad and
  keyboard together and the live leave dialog;
  `three_d_view_gamepad_cycles_the_camera_and_holds_look_back` in
  `crates/cli/tests/view3d.rs` covers the 3D view.
- Driving keys: `crates/engine/tests/profile.rs` covers `DrivingKeys` labels,
  cycle and default, the `WASD` old-profile load and `Arrows` round-trip at
  schema 3, the Look back default (`B`) in every layout, the old-profile
  migration that fills missing Look back bindings without adding Advanced-only
  actions to Beginner, and `Bindings::active_key`/`active_action` for all four
  scheme × Driving keys combinations, edited Arrow keys and Beginner isolation
  (the PTY tests listed under terminal and 3D view cover the setting screen and
  arrow driving in Textmode, Quick Race start guidance, live Multiplayer and
  the 3D view).
- Terminal boundary: `crates/cli/tests/terminal.rs`
  (`monza_hud_shows_2026_controls_and_mfd_adjusts_without_pausing`,
  `textmode_shows_pit_lane_box_stop_and_release_states_and_damage_repair`,
  `settings_rebinds_overtake_mode_and_persists_the_new_key`,
  `settings_driving_keys_toggle_persists_and_arrow_keys_drive_in_textmode`,
  `quick_race_arrow_driving_keeps_start_guidance_and_hints_on_arrows`,
  `multiplayer_live_arrows_hints_follow_driving_keys`,
  `setup_light_and_heavy_rain_force_compounds_and_show_wet_textmode_state`,
  `dry_setup_defaults_to_medium_and_player_can_pick_soft`,
  `scheme_picker_applies_beginner_with_racing_line_and_advanced_hides_it` for
  the Beginner default,
  `plain_terminal_expires_a_held_key_after_the_250_ms_timeout_while_steering_repeats`
  for the legacy fallback, and
  `quick_race_advanced_reset_shows_penalty_notice_and_results_penalty`) and
  `crates/cli/tests/view3d.rs`
  (`three_d_view_hud_shows_2026_controls_and_mfd_rows`,
  `three_d_view_shows_pit_box_stop_release_hud_and_damage_repair`,
  `three_d_view_heavy_rain_selection_shows_wet_hud_and_wet_scene_stats`,
  `autostart_with_light_rain_selects_the_light_rain_scene_and_shows_wet_hud`,
  `three_d_view_quick_race_shows_grid_lights_twenty_cars_hud_and_results`,
  `three_d_view_arrow_driving_shows_arrow_hints_and_holds_and_releases_arrows`,
  `release_reporting_terminal_keeps_held_throttle_active_while_steering_repeats_textmode`
  and
  `release_reporting_terminal_keeps_held_throttle_active_while_steering_repeats_in_3d_view`,
  `three_d_view_hold_b_look_back_release_returns_and_throttle_stays_active`,
  `three_d_view_look_back_cycles_underlying_camera_and_clears_on_pause`,
  `three_d_view_look_back_clears_when_the_live_leave_dialog_opens` and
  `three_d_view_legacy_terminal_repeats_refresh_look_back_and_expire_after_250_ms`,
  `three_d_view_time_trial_ghost_and_records_survive_restarts`,
  `three_d_view_completed_lap_writes_the_record_and_ghost_to_the_profile`,
  plus the existing flap-mesh test and the unit tests in `src/view3d.rs`
  (including the steering-sign test transforming a front wheel's forward
  vector and the solo Ghost/team instance palette test), `src/render/car.rs`,
  `src/keyboard.rs` (timeout and release modes, safety cap and clear),
  `src/session_ui.rs` (`REVERSE`, `SHIFT UP` and `GHOST` HUD cues),
  `src/textmode.rs`; Textmode Quick Race terminal tests
  `quick_race_setup_lists_and_changes_every_option`,
  `quick_race_beginner_textmode_shows_lights_race_hud_and_results` and
  `quick_race_team_picker_sets_livery_teammate_and_excludes_the_players_seat_driver`,
  and the records screen, Ghost persistence across restarts, a completed lap
  saved to the profile and team selection in
  `records_screen_lists_every_circuit_and_weather_preset_from_the_profile`,
  `records_and_ghost_persist_across_restarts_in_textmode`,
  `completed_valid_lap_writes_the_record_and_ghost_to_the_profile_for_the_next_run`
  and `time_trial_setup_offers_team_selection_and_persists_it`). The rolling
  off-track recovery is covered by
  `crates/engine/tests/beginner.rs::off_track_recovery_returns_beginner_to_the_track_and_never_runs_in_advanced`,
  and the unit test `hud_shows_invalid_lap_state_and_race_penalty_notices` in
  `src/session_ui.rs` covers the invalid-lap flags and every HUD notice text.
- Grand Prix and Qualifying: headless tests in
  `crates/engine/tests/grand_prix.rs` (9 tests: start past the pit exit on
  every circuit, a full scripted out-lap and flying lap, invalidated flying
  lap, valid lap grid slot in both schemes, seeded AI times and grid sorting,
  AI pace/compound/weather consistency, and the race from the Qualifying grid);
  Textmode PTY tests `grand_prix_setup_lists_quick_race_options_without_grid_slot_and_changes_them`,
  `grand_prix_qualifying_pause_freezes_the_clock_and_quit_abandons_the_grand_prix`,
  `grand_prix_textmode_runs_qualifying_out_lap_flying_lap_results_grid_race_and_both_classifications`
  and `grand_prix_invalidated_flying_lap_shows_warning_no_time_and_starts_last`;
  3D view PTY test
  `three_d_view_grand_prix_shows_qualifying_out_lap_flying_lap_and_results_from_the_grid`
  in `crates/cli/tests/view3d.rs`; see [grand-prix.md](grand-prix.md).
- Career: headless tests in `crates/engine/tests/career.rs` (11 tests covering
  the calendar, locked settings, the seeded 60/20/20 weather draw, points after
  penalties, countback ties, drivers' and teams' standings, locked results and
  validation, profile schema 3 migration/round-trip, overwrite confirmation,
  mid-round quit and a full season); Textmode PTY tests
  `career_setup_offers_all_teams_difficulties_and_distances_and_esc_returns_to_the_menu`,
  `career_textmode_runs_setup_intro_weather_qualifying_classification_race_results_and_standings`,
  `career_quit_mid_round_saves_nothing_and_restart_keeps_weather_and_seed`,
  `career_new_career_asks_before_overwriting_the_active_career` and
  `career_full_short_season_completes_five_rounds_with_a_champion`, and the 3D
  view PTY test
  `three_d_view_career_runs_round_intro_qualifying_race_results_and_standings`;
  see [career.md](career.md).
