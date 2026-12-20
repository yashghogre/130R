# Paddock UI: shell, palette, layout, splash and the main-menu hub

Everything shown before a driving session starts uses the **Paddock** shell:
the launch splash, the first-run welcome screen, the main menu, and every
picker, setup, Records, Settings and Career screen. The Paddock is drawn by
`crates/cli/src/paddock.rs` into the same cell grid the Textmode session view
uses (`crates/cli/src/textmode.rs`). Every menu stays real terminal text
(copyable and screen-reader friendly), so the same shell works in the 3D view
and in Textmode.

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
  and a right-hand info card with a 2-column gap. Setup and Career lists size
  the left column to their widest row (up to 66 columns for the 17-character
  labels) and give the rest to the card.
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
what the Player profile stores. Enter saves and goes to the main menu; Ctrl-C
quits. The same name rules apply; Settings → Rename uses the same panel with a
`RENAME` card and Esc cancels.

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
- **Info card (wide/Textmode):** `NEXT UP · <CIRCUIT>` with a mini track map
  drawn from the shipped track pack (road, pit lane, sector gates, start line
  and bridges; wet weather draws wet asphalt and rain marks), circuit stats
  (length in km, corners, direction, official race distance), the next-up line
  and a controls tip. The next circuit is the active Career's next round when a
  season is under way, otherwise Time Trial at Monza.

### Showroom hook for the 3D hero

`paddock::showroom_rect(&shell)` returns the right-hand card rectangle of the
wide main menu. Today the Textmode info card is drawn in that rectangle and no
Kitty graphics are sent from any Paddock screen. The 3D showroom hero replaces
the card in the same rectangle on 3D-capable wide terminals; narrow terminals,
Textmode and forced Textmode keep the info card.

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
  columns, a narrow selection page at 80×24, word wrapping, splash frames and
  panel clearing. `textmode.rs` tests keep the palette and mini-map reuse
  covered.
- PTY tests in `crates/cli/tests/terminal.rs` cover the splash (visible, any key
  skips, auto-advance, `130R_SKIP_SPLASH=1`), the main-menu hub (groups,
  descriptions, live context, mini map and info card, Career next-up), narrow
  80×24 menus/pickers/settings/records/career tables, 24-bit and 256-colour
  menu output, and keep every existing first-run, rename, settings, records,
  Time Trial, Quick Race, Grand Prix and Career flow. Fake-Kitty PTY tests in
  `crates/cli/tests/view3d.rs` check that the Paddock hub stays terminal text
  with no graphics escapes before a session and run every 3D-view menu flow on
  the new layout.
