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

- **DRIVE:** Time Trial, Quick Race, Grand Prix, Career.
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
- **Lifecycle:** entering any picker, Settings, Records, Career screen or a
  session deletes the hero image (`ESC_Ga=d,d=A`), closes its presenter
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

## Results and classification screens

The post-session screens use the same Paddock shell: Quick Race results, Grand
Prix Qualifying classification (before the race and again after the race),
Grand Prix race results, Career Qualifying classification and Career round
results. `crates/cli/src/race_ui.rs` draws them into a fresh `Grid` through
`paddock::begin`: the `130R` wordmark chip, the `Terminal Formula Racing`
tagline, the driver name, the session team name with its `■` swatch in the
team colour and `Sound: On` / `Sound: Off` from the session settings. The
header team is the team chosen for that session (Quick Race / Grand Prix
setup team or Career team), not a stale profile team. The panel title names
the mode, screen and circuit:

- `<Mode> · Results · <Circuit>` for race results.
- `<Mode> · Qualifying classification · <Circuit>` for Qualifying.

`<Mode>` is `Quick Race`, `Grand Prix` or `Career Round n/5`. Footer hints show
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
  `RaceSnapshot::order` and `final_time_ms`.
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
| Settings | 8 rows | Per-row explanation (rename rules, bindings, camera, display, resolution, sound status, Volume) |
| Key bindings | 26 actions, 3 layouts | Header title carries column and visible range; capture prompt and messages stay on the last inner row |

All keys and flows are unchanged: Up/Down moves, Left/Right changes values or
tabs, Enter confirms or starts, Esc goes back (and cancels rebinding/rename),
Q quits from the main menu and records, N starts a new Career from Career
screens, Y/N confirm overwrites and quitting a session, and Ctrl-C quits the
app everywhere.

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
