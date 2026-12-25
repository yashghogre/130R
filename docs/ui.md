# Paddock UI: shell, palette, layout, splash and the main-menu hub

Everything shown before a driving session starts uses the **Paddock** shell:
the launch splash, the first-run welcome screen, the main menu, every picker,
setup, Records, Settings and Career screen, and every post-session results and
classification screen. The Paddock is drawn by `crates/cli/src/paddock.rs` into
the same cell grid the Textmode session view uses (`crates/cli/src/textmode.rs`).
Every menu and results screen stays real terminal text (copyable and
screen-reader friendly), so the same shell works in the 3D view and in Textmode.

## Shell

| Part | What it shows |
| --- | --- |
| Header | The `130R` wordmark in a red chip, the tagline `Terminal Formula Racing` (replaces the old F1 tagline), and once a Player profile exists: the driver name, the team name with a `■` swatch in the team colour, and `Sound: On` / `Sound: Off`. Wide headers keep the label `Player profile: <name>`; at 80 columns the compact form `Yash  ■ Asterion Motorsport  Sound: On` fits one row. |
| Body | A screen title row (red block, bold title, rule), optional note and context lines, then one or two columns. |
| Panels | Single-line rounded borders (`╭─ Title ─╮`) around lists, tables, cards and the name field. Tall tables (20-row standings) use an open-bottom frame on 24-row terminals so no row is lost. |
| Section headers | `DRIVE`, `GARAGE`, `LIVE` and other groups: red marker, bold amber title, rule. |
| Selection bar | The highlighted row is filled with deep racing red and bold white text starting with `> `, so both colour and a text marker show the selection. |
| Descriptions | One-line descriptions under the list explain the highlighted item or setting. |
| Footer hints | Key hints on the last row; long hints have a shorter narrow variant that fits 80 columns. |
| Messages | Settings and key-binding messages appear in accent/good ink under the list; name validation errors appear in red inside the field panel. |

## Palette

The Paddock reuses the Textmode `Ink` palette (`crates/cli/src/textmode.rs`)
and adds three entries in `paddock.rs`:

| Ink | 24-bit RGB | 256 fallback | Use |
| --- | --- | --- | --- |
| `INK_SELECT_BG` | `190, 28, 36` | 160 | Selection bar background |
| `INK_SELECT_FG` | `255, 255, 255` | 231 | Selection text, wordmark chip text, input field text |
| `INK_BORDER` | `86, 100, 120` | 60 | Panel borders, rules, input field background |

Panel titles, section headers, accent lines and the highlighted description
label use `INK_ACCENT` amber (226). Body text uses `INK_VALUE` (255) and
secondary or empty rows use `INK_DIM` (242); warnings and errors use
`INK_ACCENT` / `INK_BAD` (196); good news uses `INK_GOOD` (82). The team swatch
uses `textmode::team_ink(palette)` for the ten fictional teams.

`Grid` cells carry an optional background colour, rendered as
`ESC[48;2;r;g;bm` in 24-bit mode and `ESC[48;5;nm` in the fallback; the
fallback never emits 24-bit escapes. `ColourMode` comes from `COLORTERM`
(`truecolor` or `24bit` selects 24-bit colour; anything else uses the 256
fallback), the same rule as the Textmode session view.

## Layout rules

- **Wide layout:** at least 108 columns and at least 22 rows
  (`WIDE_MIN_COLS`, `WIDE_MIN_ROWS`). The body is split into a left menu column
  and a right-hand info card with a 2-column gap. The main menu reserves a
  48-column left column and first run a 62-column welcome panel; on a
  3D-view capable terminal the right column shows the live showroom hero in
  place of the info card. Setup and Career lists size the left column to their
  widest row (up to 66 columns for the 17-character labels) and give the rest
  to the card.
- **Narrow layout:** every other size, including 80×24 and short terminals.
  Everything is one column: list panel, description, notes, message, then the
  info card if at least four rows remain. In the main menu the right-hand card
  is replaced by a `Next up` line with circuit facts and a one-line controls
  tip.
- **Roomy terminals:** at 26 rows or more, horizontal rules frame the header
  and footer. Shorter terminals use a compact header (one row) and footer (one
  row) so 80×24 keeps 22 usable body rows.
- **No truncation of essential text:** long descriptions, notes, error
  messages and card lines are word-wrapped to their column; rows that must stay
  on one line (list rows, standings rows) are sized or have narrow variants.
  At 80×24 the circuit picker still shows the mini track map, all 15 Records
  rows fit with a summary line, the Career calendar and the 20-row standings
  fit, and the season-end title switches to a compact per-tab title when the
  full champion line does not fit the border.
- Every screen is a fresh `Grid` and each frame starts with a clear sequence, so
  a resize or a partially drawn frame never leaves stale menu text behind.
  Resizes redraw on the next event.

## Launch splash

`130r` opens with a short title card before the first-run or main-menu screen:

- A 2-row checkered stripe runs across the top and bottom (it shifts every two
  frames).
- The six-row block `130R` wordmark fades in and carries a moving highlight
  sweep.
- The tagline `Terminal Formula Racing` sits under the wordmark.
- A five-light start-light strip lights one light at a time (red `●`, unlit
  `○`) and goes out on the last frames.
- `Press any key to skip` shows above the bottom stripe.

The animation lasts `SPLASH_FRAMES` × `SPLASH_FRAME_MS` = 12 × 80 ms ≈ 0.96 s in
`paddock.rs`. Any key press (or mouse/terminal key event) skips it at once; a
resize redraws immediately. Setting `130R_SKIP_SPLASH=1` skips it completely
and is how the PTY test helpers and automated runs avoid waiting on splash
timing. A PTY test covers both the visible splash with key skip and the skip
hook.

## First run and rename

The first-run screen is a branded `WELCOME TO 130R` panel with the wordmark and
tagline, "Welcome to 130R.", the helper text
`Enter your name (1-16 printable characters):`, a text field (`> name` with a
block cursor), the inline validation error
`Name must be 1-16 printable characters.` in red, and `Enter saves. Ctrl-C
quits.` A `PLAYER PROFILE` card on the right (wide) or below (narrow) explains
what the Player profile stores; on a 3D-view capable terminal with the wide
layout the showroom hero fills the right-hand column instead of the card. Enter
saves and goes to the main menu; Ctrl-C quits. The same name rules apply;
Settings → Rename uses the same panel with a `RENAME` card and Esc cancels.

## Main-menu hub

The main menu is the Paddock hub:

- **DRIVE:** Time Trial, Quick Race, Grand Prix, Career, Multiplayer.
- **GARAGE:** Records, Settings, Quit.
- **Description:** one line for the highlighted item (for example Time Trial:
  "A solo session against the clock. Your best lap is saved as a Ghost.").
- **Live context (`LIVE`):**
  - Career: `Start a season`, `Round n/5 · Circuit · Weather preset` for the
    next round, `Round n/5 · Circuit · weather pending` before the draw, or
    `Season complete · Champion <name>`.
  - Records: `<set>/15 records` (5 circuits × 3 Weather presets).
  - Sound: `Sound: On · Volume N%`, or `Sound: Off (audio unavailable)` when
    audio is unavailable.
  - Narrow layouts add `Next up: ...` with circuit length and corner count and
    a controls tip.
- **Showroom hero (wide 3D view):** the live 3D showroom in the right-hand
  column, replacing the Info card (see below).
- **Info card (wide/Textmode, or when the hero is unavailable):** `NEXT UP · <CIRCUIT>` with a mini track map
  drawn from the shipped track pack (road, pit lane, sector gates, start line
  and bridges; wet weather draws wet asphalt and rain marks), circuit stats
  (length in km, corners, direction, official race distance), the next-up line
  and a controls tip. The next circuit is the active Career's next round when a
  season is under way, otherwise Time Trial at Monza.

### 3D showroom hero

On a 3D-view capable terminal with a wide enough window, the opening screens
(first run and main menu) show a live 3D showroom hero in the right-hand
column instead of the Textmode info card. Everything else stays terminal text:
the header, menu panel, descriptions, live context lines and footer hints are
unchanged, and the hero covers only the right column's cell rectangle.

- **Scene:** the procedural Spec car in the player's chosen team livery (with
  the bright yellow player marker) on a clean dark slate studio floor and navy
  backdrop, with a thin racing-red accent ring, a soft shadow and a slow
  key-light sweep. The car turns gently on a 24 s turntable; the key light
  sweeps back and forth over 20 s. Details in
  [3d-view.md](3d-view.md#showroom-hero-paddock-opening-screens).
- **Placement:** the main menu uses `paddock::showroom_rect(&shell)` (after
  the 48-column menu plus the 2-column gap); first run uses
  `paddock::first_run_rect(&shell)` (after the 62-column welcome panel plus
  the 2-column gap, over the full body height). At 120×30 the main-menu hero
  occupies 68×26 cells at column 51, row 2 (rendered at 680×520 px) and the
  first-run hero 54×26 cells at column 65, row 2 (540×520 px). The pixel size
  follows the cell rectangle's 1:2 cell aspect so the image is not stretched.
  The Textmode info card (`NEXT UP · ...` on the main menu, `PLAYER PROFILE`
  on first run) is not drawn under an active hero.
- **Size gates and fallbacks:** the hero needs the wide layout (at least 108
  columns and 22 rows) and a right column of at least 38 columns × 16 rows
  (`showroom::MIN_COLS` / `MIN_ROWS`; the wide layout always meets this).
  Narrow or short terminals keep the single-column menu with the `Next up`
  line and no graphics. Forced Textmode (Settings → Display → Textmode), an
  unsupported terminal, a failed graphics probe, a renderer that cannot be
  created, or a presenter whose every medium is refused all silently keep the
  Textmode info card; the menu stays fully usable and the exit code stays 0.
- **Livery source:** `profile.settings.team` (0..10), the team chosen in the
  Time Trial scheme picker (Left/Right) and the setup team rows. The hero
  reads it live and restarts with the new livery after returning to the menu.
  On first run no Player profile exists yet, so the hero shows the default
  team (team 0, Asterion Motorsport).
- **Animation and input:** while the hero is live the opening-screen loop
  polls crossterm events with a deadline to the next frame (target 30 fps,
  `showroom::TARGET_FPS`). Idle frames send only the hero image inside DEC
  2026 synchronized output; the text grid is redrawn only when a key changes
  the screen, the terminal is resized, or the hero starts or stops. Keys are
  read between frame deadlines and are never blocked by animation; first-run
  typing, menu navigation, display override changes and quit behave exactly as
  before. With the hero inactive the loop blocks on input as before.
- **Lifecycle:** entering any picker, Settings, Records, Career screen,
  Multiplayer screen or a session deletes the hero image (`ESC_Ga=d,d=A`), closes its presenter
  (cleaning shared-memory objects and temp files) and drops its renderer before
  the new screen draws; returning to the main menu starts a fresh hero.
  Resizing out of the wide layout or changing its rectangle stops the hero and
  restores the Textmode layout; growing back wide starts it again. Leaving
  Settings with Display changed applies the new override on the menu. Quit,
  Ctrl-C and panics delete images, clean up presenter resources and restore the
  terminal through the same `TerminalGuard` / panic-hook path as the 3D view.
  `130R_PANIC_AFTER_TITLE` (debug builds) panics with the hero active after
  the first draw.
- **Test hooks:** no new hook is needed for normal operation; tests reuse
  `130R_DEBUG_LOG` (logs `showroom: start ... team=... primary=...`,
  `showroom: livery ...`, `showroom: first frame OK on ...` and
  `showroom: stop frames=... elapsed=... fps=... work_p50_ms=... work_p95_ms=...`),
  `130R_TRANSPORT` and `TMPDIR`. The debug-build hook
  `130R_SHOWROOM_NO_GPU=1` makes showroom renderer creation fail so a PTY test
  can cover the renderer-failure fallback.

## Multiplayer screens

Multiplayer is a DRIVE item on the main menu after Career. The section grouping
is data-driven: `MAIN_SECTIONS` in `src/main.rs` lists the `MAIN_ITEMS` indices
under DRIVE and GARAGE, and the PTY tests share the same index constants from
`crates/cli/tests/common/mod.rs`. The hub (`130R - Multiplayer`) lists `Host
race` and `Join race`; Esc backs out to the main menu with Multiplayer still
highlighted. Live races have 2 to 8 human drivers, no AI cars, and write
nothing to Records, Ghosts or Career.

### Host flow

- **Host setup** reuses the Paddock selection shell for Circuit (five shipped
  circuits), Race distance (Short 3 laps, Standard 5 laps, Full official lap
  count), Weather preset (Dry, Light rain, Heavy rain) and Connection:
  `Online (relay fallback)` (default: N0 public relays plus direct paths when
  available) or `Direct (LAN or VPN)` (relays and address lookup off, direct
  addresses only). Left/Right cycles the row; the side card explains the
  selected mode. The four rows, description and both connection cards fit
  80×24 with the footer hints. The host car uses the Player profile name and
  team with the Beginner scheme, steering calibration X and Medium starting
  Compound; each client picks its own car in the lobby. Enter binds the real
  transport and, on Direct or once the ticket is ready, opens the lobby with
  the real ticket; Online waits up to 5 s for a home relay before giving up.
  Esc returns to the hub. Bind or ticket errors show inline in red, for example
  `No relay answered within 5 s. Check your internet connection, or pick
  Direct (LAN or VPN).` Setting `130R_MP_RELAY_URL` (for example
  `https://relay.example`) swaps the N0 relay for a self-hosted one on Online
  hosts and clients; an invalid URL shows an inline error.
- **Host lobby** (`130R - Multiplayer - Host lobby`) shows the ticket (wrapped
  across lines, never truncated; wrapping is display only), the picked
  Circuit, Race distance and
  Weather preset, and a `PLAYERS n/8` table with seat, team colour swatch,
  driver name, team, ready flag (`Yes`/`No`), ping (`N ms`) and Direct/Relayed
  path from the client's selected transport path (the host row shows `-`).
  The host row shows the host's own details. Up/Down moves the red bar over client rows, `K` (or Backspace)
  removes the selected waiting client (`Removed <name>.`), `C` (or `c`) copies
  the exact unwrapped ticket to the system clipboard through OSC 52 and shows
  `Ticket copied to clipboard.` (or `Could not copy the ticket: ...`) in the
  message line, Enter starts the
  race when the net rule holds (at least two players connected and every client
  ready), and Esc leaves the lobby and sends `Bye`. The footer hints read
  `Up/Down select  K remove  C copy  Enter start race  Esc leave`. A status line reads `All
  ready. Press Enter to start the race.`, `Waiting for players (2 to 8). Share
  the ticket.` or `Waiting for every client to be ready.`; join, leave and copy
  events appear as a message line under the status in the wide left column and
  the narrow layout.
- Starting moves straight into the shared race screen with the live
  `RaceSession` (N human seats, grid in lobby order).

### Join and client flow

- **Join race** (`130R - Multiplayer - Join race`) has a text input that shows
  the tail of long tickets or Direct addresses (horizontal tail scroll, so a
  pasted ticket stays visible at the latest characters) and accepts typing and
  paste. Enter validates the ticket before dialling; inline red errors cover an
  empty ticket (`Paste the host's ticket first.`), spaces (`A ticket cannot
  contain spaces.`), an over-long ticket (`That ticket is too long.`) and a
  malformed ticket or address (`That is not a valid ticket or Direct
  address.`). Esc goes back to the hub. Enter accepts an Online relay ticket or
  a Direct ticket in the same field, validates it and binds the client
  transport; a bind/config error shows inline in red. `c` and `C` type into
  the field here and emit no clipboard escape.
- **Client lobby** (`130R - Multiplayer - Join lobby`) shows `JOINING` with the
  ticket while dialling and the handshake runs; `C` (or `c`) copies the exact
  unwrapped ticket and shows `Ticket copied to clipboard.` on the `JOINING`
  panel too. Once welcomed it shows the host
  config (host name, Circuit, Race distance with laps, Weather preset), the
  ticket, the player list (own seat highlighted in red, its own row showing
  the Direct/Relayed path), the own link tag (`DIRECT 8 ms` / `RELAY 41 ms`
  from the selected transport path and ping/pong RTT, or RTT only before the
  path is known) and
  five selectable rows: Team (10 fictional teams), Scheme (Beginner/Advanced),
  Steering calibration (X/Y), Starting compound (Soft/Medium/Hard, dry
  presets) and Ready (`No`/`Yes`). Up/Down moves the red bar, Left/Right
  changes the value, Enter on Ready or `R` toggles Ready, `C` (or `c`) copies
  the ticket again, and every change is
  sent to the host. The footer hints read
  `Up/Down move  Left/Right change  R ready  C copy  Esc leave`; the copy
  confirmation or error appears in the message line (left column and side
  card in wide layouts, under the status in narrow layouts). Defaults come
  from the Player profile: profile team,
  Beginner, calibration X, Medium. Esc leaves the lobby with `Bye` and returns
  to the hub.
- A rejected join shows the plain-English reject reason on the Join race
  screen (`The lobby is full.`, `The race is already in progress.`, ... ) with
  the ticket still in the field. Host closed, kicked, timed out or connection
  lost while in the lobby returns to the main menu with a clear message
  (`The host closed the lobby.`, `The host removed you from the lobby.`,
  `Connection lost.`, `Host lost. Connection closed.`). When the host sends
  `Started`, the client enters the same live race screen as the host.

### Live race HUD, leave dialog and results

- Live races use the Quick Race screen in Textmode or the 3D view, chosen
  independently on each terminal. The HUD title reads `130R | <Circuit> |
  Multiplayer | <Scheme> | <own seat name> (<own team>)` from the viewer's own
  live seat config (not the host's `RaceConfig`), and the live link tag
  (`DIRECT 8 ms` / `RELAY 41 ms`, or `8 ms` before the path is known) is
  right-aligned on the HUD title row in Textmode and the 3D view's top rows.
  There is no AI difficulty line in the title. Textmode maps and the 3D view
  draw the N live cars; the camera, player car and HUD follow the viewer's
  seat. The host's tag shows the highest client ping and that client's
  selected path; the client's tag shows its own selected path and ping/pong
  RTT. `DIRECT`/`RELAY` comes from the live session's selected path
  (`HostSession::player_path` / `ClientSession::host_path`); before a path is
  selected, or on the in-memory test transport, only `N ms` is shown.
- The host session is built with `HostInputDelay::Auto` (`app_host_config`
  in `crates/cli/src/multiplayer.rs`), so the host's own input takes the same
  lead as the slowest connected client's; the host sees no selector for it.
  On a client, own-car prediction draws and drives the viewer's own car from
  the predicted state (both Textmode and the 3D view read the same
  `RaceSource` frame), while other cars, order, gaps, timing and results stay
  host truth; see [multiplayer.md](multiplayer.md#host-input-delay).
- Live races have no pause. Esc (or the Pause action) opens `Leave race? Y/N`
  without freezing ticks or input sampling: the host keeps pumping the network
  and stepping the race, the client keeps sampling inputs and reading
  snapshots. Opening the dialog clears held keys and the render-only Look back
  latch. `Y` leaves: the host sends `Bye { HostLeft }` and ends the race for
  everyone; the client sends `Bye { Leaving }`, its seat becomes DNF on the
  host and the host race continues. `N` or Esc closes the dialog and resumes
  control. Ctrl-C quits the app with the usual terminal, image and network
  cleanup (the leaving `Bye` is sent).
- Finished live races use the Paddock results screen with mode title
  `Multiplayer` (`Multiplayer · Results · <Circuit>`), fed by the final
  authoritative `RaceSnapshot` from the host: the host sees its own
  `HostSession::final_snapshot()`, the client the `RaceOver` snapshot. Both
  ends show the same order, times, penalties and `DNF` entries for N seats.
  Live results hide the AI difficulty line and show no Career points line.
  Enter, Esc and Q return to the main menu with Multiplayer highlighted;
  Ctrl-C quits.

### Layout, colour and idle updates

- Lobby and join screens use `paddock::begin` (header with wordmark, tagline,
  driver, team swatch and sound; footer hints) and `paddock::panel`,
  `draw_wrapped` and `draw_side_card`, with the red selection bar in 24-bit
  colour or the xterm-256 fallback. Wide layouts (108 columns and 22 rows) put
  the players and own options on the left and a `LOBBY` / `LIVE LOBBY` card
  with setup, ticket, link tag and help on the right. 80×24 layouts are single
  column and are covered by 80×24 PTY tests (host setup with both connection
  cards, host lobby with 2–3 players, join screen and client lobby). The
  worst-case row budget fits the
  22-row body exactly: the host lobby needs 1 title + 1 setup + 4 wrapped
  ticket lines (252 characters at 78 columns) + 11 player panel rows (8
  players) + 1 status = 18 rows, leaving room for the message row, and the
  client lobby needs 1 + 1 + 4 + 11 + 5
  option rows = 22 rows. The copy confirmation in the message line is covered
  by 80×24 PTY tests for the host lobby, the client lobby and the `JOINING`
  panel. Every menu and lobby element stays real terminal
  text.
- Host lobby, client lobby and the join screen are poll-driven: the game loop
  waits with `event::poll(25 ms)` and calls `App::tick()` on timeout instead
  of blocking in `event::read()`. Ticks pump the active `HostSession` or
  `ClientSession`, handle net events and start the race when the host starts or
  `Started` arrives; a redraw happens only when an event, lobby change, RTT
  change or screen change happens. The showroom hero is stopped and its image
  deleted before any Multiplayer screen opens, and a fresh hero starts when
  the main menu is shown again.

### Transport seam, runtime and test hooks

`crates/cli/src/multiplayer.rs` is the only place a transport is constructed:
`create_host_link(&MpRuntime, HostConnection)` returns a `HostLink`
(`Box<dyn NetTransport>`, real ticket, `PathReporter`) and
`create_client_link(&MpRuntime)` a `ClientLink` (`Box<dyn NetTransport>`,
`PathReporter`). Both bind `IrohTransport` on the CLI-owned
runtime for the chosen connection mode (`Online` → `RelayChoice::Public`,
`Direct` → `RelayChoice::Direct`; `130R_MP_RELAY_URL` switches Online and
clients to `RelayChoice::Custom`; the debug-only `130R_MP_RELAY_ONLY=1` test
hook switches public configs to `RelayChoice::RelayOnly` for the relayed-path
probe). Host setup shows the accepted ticket or an
inline bind/timeout error; Join race shows an inline bind/config error.

`MpRuntime` (ADR 0003) is a one-worker multi-thread tokio runtime with I/O and
timers enabled (`new_multi_thread().worker_threads(1).enable_all()`). Its
worker thread drives the iroh endpoint and connection tasks while the CLI
frame loop keeps polling `HostSession`/`ClientSession` synchronously. The
runtime is created when Multiplayer opens and shut down when the app returns
to the main menu or quits; it stays alive through lobbies and live races.
Sessions are dropped before `MpRuntime::shutdown()`, which waits a bounded
300 ms grace so final `Bye` frames flush and endpoints close, then drops the
runtime and its worker thread. Ctrl-C from a lobby, leaving a lobby/race and
panic unwinding use the same drop order.

`PathReporter` is a copyable adapter (real or `simulated`). For the real
transport `host_path(&HostSession, seat)` calls `HostSession::player_path`
and `client_path(&ClientSession)` calls `ClientSession::host_path`, mapping
`PathInfo.is_relay` to `LinkPath::Relayed` or `LinkPath::Direct`. Lobby rows,
the client lobby tag and the race HUD all read the live session; no second
path query exists. Host lobby rows and the host HUD show a client's path from
`player_path`; the client lobby and HUD show its own `host_path()`.

Debug builds (`debug_assertions`) plug in the offline deterministic in-memory
transport (`net::InMemoryNetwork`, no sockets) when `130R_MP_TEST` is set,
before any runtime or socket work:

| Variable | Purpose |
| --- | --- |
| `130R_MP_TEST=host` | Host side uses an in-memory host endpoint plus scripted in-memory clients; the ticket is `inmem:1`. |
| `130R_MP_TEST_BOTS=<1..7>` | Number of scripted clients (default 1). They join, ready up automatically and hold throttle in the race. |
| `130R_MP_TEST=client` | Client side uses an in-memory client endpoint and an embedded scripted host; tickets must look like `inmem:<id>` (`inmem:1`). |
| `130R_MP_TEST_HOST=ok\|full\|racing\|host-leaves\|race-host-leaves` | Embedded host scenario: normal lobby and auto-start ~700 ms after every client is ready; lobby prefilled to 8 players; race already in progress; host closes the lobby after ~0.9 s; host closes the race 350 ms after starting. |
| `130R_MP_TEST_PATH=direct\|relay` | Simulates the `PathReporter` path kind for lobby rows and the HUD tag in the in-memory test transport; unset reports RTT only. |
| `130R_MP_RELAY_ONLY=1` | Debug-only test hook: Online hosts and clients use `RelayChoice::RelayOnly` (N0 relay only, IP transports disabled) so the relayed two-process test forces and observes a relayed connection. |
| `130R_MP_FAST_START=1` | Debug hook: starts the host live race on its final lap with lights skipped, every human car 20 m before the line at 30 m/s, and the shortest Start lead (64 ms) so PTY tests finish in about a second. |
| `130R_VIEW3D_FAIL_AFTER_FRAMES=<n>` | Debug hook: the 3D view returns a renderer/presenter-style error after `n` presented frames so a PTY test can check the live mid-race fallback to Textmode. |

### Measured numbers (in-memory test transport)

Measured on 21 December 2026 with `cargo nextest` on the debug binary (Apple
M5, macOS aarch64), no sockets:

| Check | Result |
| --- | --- |
| `RaceSource` unit tests (`race_source::tests`, 5 tests) | pass in 0.06 s: local stepping matches a direct `RaceSession` frame for frame; host sampler runs at the fixed ~125 Hz rate (tolerance ±16 calls); client source hits 125 Hz sampling, interpolates host/client snapshots and reports `HostLost` after the 3 s snapshot timeout; a leaving client becomes DNF for the host |
| Host PTY flow (80×24 Textmode, embedded client) | 2.0 s including lobby, race and results; lobby join/ready appears within the first 25 ms idle ticks |
| Client PTY flow (80×24 Textmode, DIRECT tag, choices, race, results) | 2.7 s; lobby link tag `DIRECT 0–30 ms` over the in-memory clean link |
| Join rejection PTY test (racing and full) | 0.4 s for both scenarios |
| Leave confirmation during live host race | 0.7 s dialog wait shows the PRE-START countdown advancing; 1.2 s total test |
| 3D live host race (fake Kitty, 30×120) | 1.8 s to results; HUD link tag `DIRECT 0 ms`; frames at the normal 960×540 tier |
| 3D mid-race fallback to Textmode | 1.8 s; after 4 frames the Textmode loop continues the same race to results |
| Showroom hero stop/restore around Multiplayer | 0.6 s; delete-all sent before the hub text and hero frames restart on return |

Real-transport CLI probes (same machine, debug build, UDP loopback / N0
relays; commands and full timings in [multiplayer.md](multiplayer.md)):

| Check | Result |
| --- | --- |
| `multiplayer::tests::real_transport_direct_lobby_race_results_and_path_tags` | 1.28 s; Direct ticket 144 chars, bind+ticket 18.9–30.8 ms, join ~61 ms, race finished at ~0.98 s, tag `DIRECT 3–5 ms` |
| `multiplayer::tests::real_transport_online_n0_lobby_race_results_and_path_tags` | 1.7–2.3 s; N0 Public ticket 218 chars, bind+ticket 0.48–1.02 s, path selected Direct, tag `DIRECT 5–6 ms` (contacts N0 relays) |
| `multiplayer_two_process_real_direct_host_and_client_reach_results` | ~2.8 s wall for two real `130r` PTYs; host lobby 13 ms, client joined 139–141 ms, race started 352–361 ms, finished 1417–1429 ms, client lobby tag `DIRECT 26–27 ms`, both exit 0 with terminal restored (ranges over two runs) |
| `multiplayer_two_process_real_online_relay_only_host_and_client_reach_results` | 6.8–8.3 s wall for two real `130r` PTYs over the N0 relay (`130R_MP_RELAY_ONLY=1`); ticket 122 chars, host lobby 1513–1520 ms, client joined 3529–4700 ms, race started 3954–5468 ms, finished 5041–6543 ms, client lobby tag `RELAY 297–428 ms`, both HUDs show `RELAY`, both results screens and exit 0 (ranges over two runs) |

Re-run on 21 Dec 2026 after the host-delay and relay-only changes:
`multiplayer_host_setup_lobby_race_and_results_textmode` (host flow now with
`HostInputDelay::Auto`) passes in 2.3 s, and the 16 tests matched by
`cargo nextest run -p cli -E 'test(/multiplayer/)'` pass in 4.3 s.
`app_host_config_uses_profile_car_defaults_and_auto_host_delay` and
`relay_only_probe_hook_switches_only_public_relay_configs` cover the app
default and the debug hook.

## Results and classification screens

The post-session screens use the same Paddock shell: Quick Race results, Grand
Prix Qualifying classification (before the race and again after the race),
Grand Prix race results, Career Qualifying classification, Career round
results and Multiplayer live race results. `crates/cli/src/race_ui.rs` draws them into a fresh `Grid` through
`paddock::begin`: the `130R` wordmark chip, the `Terminal Formula Racing`
tagline, the driver name, the session team name with its `■` swatch in the
team colour and `Sound: On` / `Sound: Off` from the session settings. The
header team is the team chosen for that session (Quick Race / Grand Prix
setup team or Career team), not a stale profile team. The panel title names
the mode, screen and circuit:

- `<Mode> · Results · <Circuit>` for race results.
- `<Mode> · Qualifying classification · <Circuit>` for Qualifying.

`<Mode>` is `Quick Race`, `Grand Prix`, `Career Round n/5` or `Multiplayer`. Footer hints show
the Enter action (`Press Enter to start the race.` before a Grand Prix or
Career race, `Press Enter for the Qualifying classification.`,
`Press Enter for the standings.` or `Press Enter to return to the main menu.`)
followed by `Esc/Q menu   Ctrl-C quit`. The summary card or compact rail also
repeats the next action. Enter, Esc/Q and Ctrl-C behave exactly as before.

### Layout

- **Wide (at least 108 columns and 22 rows, the Paddock threshold):**
  the classification table panel sits on the left with the `RACE SUMMARY` or
  `QUALIFYING SUMMARY` card on the right. At 120×24 the race table shows all
  eight columns (`POS`, `DRIVER`, `TEAM`, `TIME / GAP`, `BEST LAP`, `TYRE`,
  `STOPS`, `PEN`) and the card keeps every summary line, including wet
  presets (`Intermediate`, 12-character Tyre label). On a 108-column terminal
  the full race table would leave less than 30 columns for the card (79 + 2
  gap + 30 = 111 > 106 body columns even with dry tyres), so the table switches
  to the compact column set (`POS`, `DRIVER`, `TEAM`, `TIME / GAP`, `PEN`)
  beside the full-width summary card; the player's `BEST LAP`, Tyre, stops and
  penalty stay visible in the card. Qualifying uses a 53-column table beside
  the same card.
- **Narrow or short (anything else, including 80×24):** one column. An
  open-bottom panel (no bottom border, so 24-row terminals do not scroll)
  holds the table on the left and a compact summary rail on the right of the
  same panel: the race table is 55 columns and the rail 21 columns at 80
  columns; the Qualifying table is 53 columns and the rail 22 columns. At
  80×24 the body has 22 rows: panel title row, one column-header row and all 20
  classification rows fit exactly (measured in unit tests and the 80×24 PTY
  tests). Position, driver, team, time/gap and penalty are never truncated;
  a 16-character Player profile name and all 19-character team names stay
  whole on the player's row. The compact race rail shows `SUMMARY` (Race
  distance + lap count, AI difficulty, Weather), `PODIUM` (top three with team
  swatches), `YOUR RACE` (Position, Gap, `Points: +N pts` in Career, Tyre,
  Stops, Best lap, Penalty) and `FASTEST LAP`. The compact Qualifying rail
  shows Circuit, Race distance, AI difficulty, Weather preset, `POLE`, `YOUR
  GRID` (grid slot, name, time, `NO TIME` and the invalidated-lap note when
  applicable) and `NEXT`.
- **Row fit:** at 24 rows the wide table also uses an open-bottom frame (22-row
  body = column header + 20 rows); at 25 or more rows it gets the full rounded
  panel. There is no trailing newline and no raw text writer any more.

### Highlight, palette and colours

The player's row is filled across the table with `INK_SELECT_BG`
(24-bit `190, 28, 36`; 256 fallback xterm 160) and bold white `INK_SELECT_FG`
(`255, 255, 255`; xterm 231), and starts with `>` in the marker column. The
`>` marker also shows the player's row in plain text and when colour is
stripped. 24-bit output emits `ESC[48;2;190;28;36m` and
`ESC[38;2;255;255;255m`; the 256-colour fallback emits `ESC[48;5;160m` and
`ESC[38;5;231m` and never emits 24-bit escapes (checked in unit tests for both
layouts and in the 80×24 PTY 256-colour test). Panel titles and section headers
use `INK_ACCENT` amber, borders `INK_BORDER`, body text `INK_VALUE`, secondary
text `INK_DIM`, invalidated `NO TIME` and penalties `INK_BAD`/`INK_ACCENT`, and
podium/fastest-lap swatches use `textmode::team_ink`. `ColourMode` is detected
at draw time from `COLORTERM`, as elsewhere. All content is ordinary terminal
text: no Kitty graphics are sent from results screens, and the results draw
normally after the 3D view image is deleted.

### Summary content

- **Race results:** mode title, Circuit, Race distance + lap count, AI
  difficulty and Weather preset; 20-car classification with winner total time
  `m:ss.mmm`, gaps `+0.812 s`, unfinished cars `+N lap(s)`, `-:--.---` when
  there is no best lap, the Compound label, stop count and `+Ns` or `-`
  penalty. The summary adds the podium (top three with team colour swatches),
  the player's position and gap, `Points: +N pts` in Career,
  `Tyre: <Compound> · N stops`, `Penalty: +Ns` / `Penalty: None`, the player's
  best lap and the fastest lap (driver with team swatch + time). Values come
  from the engine classification after penalties, so the winner and gaps match
  `RaceSnapshot::order` and `final_time_ms`. In `Multiplayer` mode the table
  shows N seats, `DNF` for withdrawn cars (and `+N lap(s)` for classified cars
  behind the winner), and the summary hides the AI difficulty line — live races
  have no AI cars — and shows no Career points line.
- **Qualifying classification:** mode title, Circuit, Race distance + lap
  count, AI difficulty and Weather preset; grid-order rows with `GRID`,
  `DRIVER`, `TEAM`, `TIME`; `NO TIME` for a car with no valid time (an
  invalidated player flying lap shows `NO TIME` in the table and summary, with
  `Lap invalidated by Track limits` and grid slot P20); pole sitter, the
  player's grid slot and the next action in the summary. The footer differs
  between `Press Enter to start the race.` and `Press Enter to return to the
  main menu.`.

### Career points

The Career results summary shows the points earned with
`engine::career::points_for_position(position)`: `25-18-15-12-10-8-6-4-2-1` for
positions 1–10 and `+0 pts` below 10th, with no fastest-lap point. The round
context appears in the panel title (`Career Round n/5 · Results · <Circuit>`).

### Keys and resizing

The results loop polls the terminal in raw mode: `Event::Resize` clears and
redraws the screen at the new size (wide ↔ narrow and card ↔ compact switch on
the same thresholds), key-release events are ignored, Enter returns
`ScreenExit::Next`, Esc/Q return `ScreenExit::QuitToMenu` and Ctrl-C returns
`ScreenExit::QuitApp`. The flows in `race_ui.rs` map those exactly as before:
Quick Race Enter/Esc/Q returns to the main menu; Grand Prix Enter goes race
results → Qualifying classification → main menu while Esc/Q on race results
returns straight to the menu; Career Enter on race results returns to the
Career hub or season end, Esc/Q returns to the menu. The Career `record`
callback still runs at the flag before the results screen; quitting before the
flag saves nothing.

## Screen-by-screen context

| Screen | List | Context / info card |
| --- | --- | --- |
| Time Trial circuit picker | Five shipped circuits | Mini map, length, corners, direction, official race distance |
| Scheme picker | Beginner, Advanced | Team colour swatch, teammate, scheme aids and key summary |
| Weather picker | Dry, Light rain, Heavy rain | Weather effect, forced starting tyres, mini map in that weather |
| Compound picker | Soft, Medium, Hard | Grip and Tyre wear summary |
| Quick Race setup | 8 rows | Per highlighted row: circuit map/stats, scheme, laps at that circuit, AI difficulty, weather effect, Compound, team swatch and teammate, grid slot |
| Grand Prix setup | 7 rows (no grid slot) | Same cards, plus the note "Qualifying first: one out-lap and one timed flying lap set the grid." |
| Career setup | Team, Scheme, Race distance, AI difficulty, Starting Compound | Team swatch/teammate, scheme, per-distance lap rules (Full lists all five circuits), difficulty, dry Compound; locked notes, calendar and 60/20/20 weather draw; overwrite warning when replacing a Career |
| Career round intro | Details panel | Mini map, stats, weather effect, team swatch and teammate |
| Career calendar / standings / season end | Tabs and table | Tab strip, colour-coded rows, full standings; compact title on narrow season end |
| Career new-Career confirm | Y/N choices | Active Career summary with team swatch |
| Records | 15-row circuit × Weather preset table | Wide card with records count, best lap and Ghost note; narrow summary lines |
| Settings | 10 rows | Per-row explanation (rename rules, key bindings, Driving keys, Steering, camera, display, resolution, sound status, Volume) |
| Key bindings | 27 actions, 3 layouts | Header title carries column and visible range; capture prompt and messages stay on the last inner row; the Arrow layout column drives when Driving keys is Arrows and supplies Beginner's arrow driving keys; Look back defaults to B in every layout and older profiles fill missing bindings on load |
| Multiplayer hub | Host race, Join race | Live race summary (2–8 human drivers, no AI cars) and key steps |
| Host setup | Circuit, Race distance, Weather preset | Circuit stats/map, lap rule for the distance, weather effect/map |
| Host lobby | Players table; Up/Down selects a client | Ticket (wrapped), setup, start-rule status, ping/path per player, message line; `K` removes the selected client; `C` copies the exact ticket |
| Join race | Ticket/address input | Inline validation errors, tail-scroll tip, how-to-join card; `c`/`C` type normally |
| Join lobby | Players table and five own-car rows | Host config, ticket, link tag, ready status, message line; `C` copies the exact ticket, also while `JOINING` |

**Settings → Driving keys** sits right after Key bindings and shows `Driving
keys: WASD` or `Driving keys: Arrows`. Enter or Left/Right toggles the choice,
saves the Player profile at once and shows `Driving keys set to Arrows.` or
`Driving keys set to WASD.` The card explains the active choice: `WASD` drives
from the chosen scheme layout, while `Arrows` drives with `↑`/`↓` throttle and
brake and `←`/`→` steering from the Arrow layout. Advanced uses the whole Arrow
layout; Beginner keeps its reduced Boost (`Space`), Pause (`Esc`), Camera
cycle (`C`) and Look back (`B`) keys plus the Arrow driving keys. The setting applies to every
session — Time Trial, Quick Race, Grand Prix, Career and live Multiplayer — in
Textmode and the 3D view, and HUD hints, start guidance, pause/quit prompts and
the 3D status line show `↑ ↓ ← →` for arrow keys. The key binding screen still
edits all three layouts (Beginner, Advanced and Arrow layout), and its Arrow
layout column supplies the driving keys when Driving keys is Arrows.
**Steering** sits right after Driving keys and shows `Steering: Calm` (default)
or `Steering: Normal`. Enter or Left/Right cycles Normal (calibration X) and
Calm (calibration Y), saves the Player profile at once and shows `Steering set
to Normal.` or `Steering set to Calm.` The setting applies to Time Trial,
Quick Race, Grand Prix and Career; multiplayer keeps its X/Y calibration
picker. All ten rows, the description and the change messages fit 80×24.

All keys and flows are unchanged: Up/Down moves, Left/Right changes values or
tabs, Enter confirms or starts, Esc goes back (and cancels rebinding/rename),
Q quits from the main menu and records, N starts a new Career from Career
screens, Y/N confirm overwrites and quitting a session, and Ctrl-C quits the
app everywhere. Multiplayer adds K in the host lobby, R/Enter for Ready in the
client lobby, C (or c) to copy the exact ticket in both lobbies, and Esc → Y/N
for leaving a live race (no pause).

## Tests

- Unit tests in `paddock.rs` cover wide/narrow layout thresholds, the red
  selection bar in 24-bit and 256-colour modes, header contents at 120 and 80
  columns, the showroom/first-run right-column rectangles, a narrow selection
  page at 80×24, word wrapping, splash frames and panel clearing. `textmode.rs`
  tests keep the palette and mini-map reuse covered. Headless showroom tests in
  `showroom.rs` cover the frame layout, size gates and capability/fallback
  decisions; `render/showroom.rs` tests cover the studio mesh, camera framing
  through a full turntable turn, turntable and light-sweep math, and the frame
  look.
- Results unit tests in `race_ui.rs` cover the Paddock header and footer, wide
  and narrow layouts, all 20 rows and the compact summary at 80×24, the player
  highlight in 24-bit and 256-colour modes, the 108-column compact-table
  fallback with a full summary card, `NO TIME` and the invalidated-lap note,
  podium/fastest-lap/points formatting (`+25 pts` and `+0 pts` for 11th),
  `-:--.---`, `+N laps`, long 16-character Player profile and 19-character
  team names, and identical text in 24-bit and 256-colour renders
  (`wide_race_results_show_shared_shell_full_table_summary_and_highlight`,
  `narrow_race_results_fit_twenty_rows_and_compact_summary_at_80x24`,
  `qualifying_shows_grid_pole_no_time_invalid_lap_and_next_action`,
  `career_results_show_round_context_and_points_for_position`,
  `long_player_and_team_names_are_not_truncated_in_either_layout`,
  `results_keep_penalties_best_lap_fallback_and_lap_gaps_and_render_in_256_colours`,
  `wide_qualifying_and_race_thresholds_switch_layouts_and_wet_career_card_fits`,
  `footer_hints_include_next_action_and_exit_keys`).
- Multiplayer tests: `race_source::tests` cover the shared local, host and
  client sources; `race_ui::tests` covers live results (Multiplayer title,
  DNF, no AI difficulty, no Career points); `main::tests` covers the
  data-driven main-menu sections, ticket wrapping and host setup cycling.
  New PTY tests in `terminal.rs` cover the Multiplayer menu and 80×24 layout,
  join input validation and long-ticket tail scroll, the host setup → lobby →
  race → results flow with an embedded in-memory client, kicking a waiting
  client, join rejection reasons, the client lobby choices with DIRECT tag and
  80×24 race/results, RELAY tag and host-closed/connection messages, the live
  leave confirmation without freezing the host, `C`/`c` ticket copy in the
  host lobby (wide and 80×24) and client lobby (on `JOINING` and after join)
  with OSC 52 payload checks, no OSC 52 while typing `c`/`C` on Join race, and
  unchanged Player profile
  bytes after live races (no Records, Ghosts or Career writes). Fake-Kitty PTY
  tests in `view3d.rs` cover the 3D live host race with DIRECT tag and results,
  mid-race 3D failure continuing the same live race in Textmode, and the
  showroom hero stopping before Multiplayer and restoring on return.
- PTY tests in `crates/cli/tests/terminal.rs` cover the splash (visible, any key
  skips, auto-advance, `130R_SKIP_SPLASH=1`), the main-menu hub (groups,
  descriptions, live context, mini map and info card, Career next-up), narrow
  80×24 menus/pickers/settings/records/career tables, 24-bit and 256-colour
  menu output, and keep every existing first-run, rename, settings, records,
  Time Trial, Quick Race, Grand Prix and Career flow. Results tests include
  `narrow_80x24_race_results_show_all_twenty_rows_and_player_highlight`
  (whole 20-car table, compact summary, footer and the 24-bit red highlight at
  80×24) and
  `narrow_256_colour_results_are_readable_and_use_the_colour_fallback`
  (xterm 160 highlight, `38;5;` foreground, no 24-bit escapes, full content).
  Fake-Kitty PTY tests in
  `crates/cli/tests/view3d.rs` cover the showroom hero: fixed rectangle and
  cell placement, idle animation frames with no text-grid resends, key input
  while animating, livery change through the Time Trial team picker (checked
  on real frame pixels and the debug log), first run with the default team,
  stop before pickers and restore on return, display override changes in
  Settings, wide → narrow → wide resize, cleanup on quit / Ctrl-C / panic, and
  the fallback paths (forced Textmode, unsupported terminal, narrow and short
  terminals, renderer failure hook, refused shared memory → temp file, all
  media refused → info card). They also run every 3D-view menu flow on the new
  layout, including the results screens after the 3D view image is deleted.
