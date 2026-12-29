![130R — Terminal Formula Racing](docs/logo.png)

# 130R — Terminal Formula Racing

130R is a formula racing game that runs inside your terminal. It streams a real GPU-rendered 3D view into Ghostty 1.4+ or kitty, or falls back to a crisp Unicode Textmode in other terminals, and it simulates the car at a fixed 500 Hz: slip-based tyres, an 8-speed gearbox, Active Aero, Overtake Mode, Boost, energy management and a full set of 2026-style driver controls.

Five real circuits (Monza, Suzuka, Monaco, COTA and Buddh) are built from OpenStreetMap centrelines plus hand-authored metadata. Ten fictional teams field 20 identical Spec cars. You can chase a Ghost in Time Trial, race 19 AI drivers in Quick Race, earn your grid slot in a Grand Prix, play a five-round Career, or host a live race for 2 to 8 human players — all from one Player profile.

![130R 20-car race start in the terminal 3D view](docs/media/130r-race-start.gif)

![Monza Curva Grande in the 3D view](docs/media/130r-curva-grande.gif)

More screenshots: [the full 54-image 3D view gallery](docs/screenshots/3d-view/).

## Install

130R ships an official prebuilt binary for **macOS on Apple Silicon** only. Linux and Windows are not officially supported in v1, and CI tests the game on macOS only.

### Install with npm

If you have Node.js and npm, run 130R without installing it:

```sh
npx 130r
```

Or install it globally so `130r` is on your `PATH`:

```sh
npm install -g 130r
130r
```

The npm package is named `130r`. It carries the same macOS Apple Silicon binary as the release archive, with the circuit data embedded, so it needs no separate download. You do not need an npm account to run it. The npm package supports macOS on Apple Silicon only; npm refuses it on other systems with `EBADPLATFORM`. Use Ghostty 1.4+ or kitty for the 3D view.

### One-line installer (macOS, Apple Silicon)

```sh
curl -fsSL https://raw.githubusercontent.com/yashghogre/130R/main/install.sh | sh
```

The installer:

- checks that you are on macOS (Darwin) with an arm64 Mac and stops with a clear message otherwise;
- downloads `130r-aarch64-apple-darwin.tar.gz` and `130r-aarch64-apple-darwin.tar.gz.sha256` from GitHub Releases with `curl`;
- verifies the SHA-256 checksum with `shasum -a 256 -c` (or `sha256sum -c`) and refuses to install if the archive does not match;
- unpacks `130r` and installs it to `~/.local/bin/130r` (it creates the directory if needed, with no `sudo`);
- removes the macOS quarantine flag (`com.apple.quarantine`) from the installed binary;
- runs `130r --version` to confirm the binary works;
- tells you whether `~/.local/bin` is already on your `PATH`, or prints the exact `export PATH="…:$PATH"` line to add to your shell profile (open a new terminal afterwards).

Overrides for the installer:

| Variable | Default | Purpose |
| --- | --- | --- |
| `130R_VERSION` | latest GitHub Release | Install a specific release, for example `0.1.2` or `v0.1.2`. |
| `130R_REPO` | `yashghogre/130R` | GitHub repository (`owner/name`) to download from. Forks can set this. |
| `130R_BIN_DIR` | `$HOME/.local/bin` | Directory where `130r` is installed. |
| `130R_RELEASE_BASE_URL` | GitHub Releases URL | Directory holding the release assets; used for mirrors or local tests. |

Example with a pinned version (prefix overrides with `env`, because the variable names start with a digit and a shell cannot parse `130R_VERSION=… sh` on its own):

```sh
curl -fsSL https://raw.githubusercontent.com/yashghogre/130R/main/install.sh | env 130R_VERSION=0.1.2 sh
```

The same works for the other overrides, for example `env 130R_BIN_DIR="$HOME/bin" sh`. If you downloaded `install.sh` to a file, run `env 130R_VERSION=0.1.2 sh install.sh`.

### Install with Cargo

If you have Rust 1.91 or newer and the macOS build tools:

```sh
cargo install --git https://github.com/yashghogre/130R.git --locked --bin 130r cli
```

Cargo builds the release binary from source and installs it to `~/.cargo/bin/130r`. The trailing `cli` names the workspace package that contains the game binary; the repository also holds developer-only tools with their own binaries, so Cargo needs to know which package to build. Drop `--locked` only if you want Cargo to pick newer dependency versions inside the allowed ranges.

### Build from source

```sh
git clone https://github.com/yashghogre/130R.git
cd 130r
cargo build --release --bin 130r
./target/release/130r --version
```

The binary is `target/release/130r`. `cargo build --workspace --release` also builds the developer-only tools `track-import` and `track-author`, which are never part of the shipped game.

### Check the install

```sh
130r --version   # prints: 130r 0.1.2
130r doctor      # reports what your terminal supports and how to get the 3D view
```

With `npx`, run `npx 130r --version` and `npx 130r doctor`.

### Requirements

| Item | What you need |
| --- | --- |
| System | macOS on Apple Silicon (M-series) for the prebuilt binary; a Metal-capable GPU for the 3D view. Checked on macOS 27.2.1 on an Apple M5. |
| npm install | Node.js and npm (for `npx 130r` or `npm install -g 130r`). The npm package carries the macOS Apple Silicon binary only; other systems get `EBADPLATFORM`. |
| 3D view | Ghostty 1.4.0 or newer, or kitty, on the same machine. At least 60×16 cells; 130×42 cells shows the image and HUD comfortably. |
| Held keys | Ghostty 1.4+ or kitty report key releases, so several keys can be held at once (for example throttle while steering). Other terminals fall back to auto-repeat with a 250 ms timeout. |
| Gamepad | Optional. Pads with an Xbox-style layout, such as Xbox, PlayStation and Switch Pro controllers. |
| Textmode | Any truecolour (24-bit) terminal. Terminals without truecolour, such as Terminal.app, get the readable 256-colour Textmode. 80×24 or larger is recommended; the two-column Paddock layout starts at 108×22. |
| Audio | Optional. Without an output device the game runs silently. |
| Source builds | Rust 1.91 or newer (iroh needs 1.91; the workspace uses edition 2024). Checked on Rust 1.100.0 on macOS 27.2.1 arm64. |

### Where your Player profile is saved

130R keeps one Player profile per installation in your OS config directory:

- macOS: `~/Library/Application Support/130r/profile.json`
- Linux: `~/.config/130r/profile.json` (or `$XDG_CONFIG_HOME/130r/profile.json`)
- Windows: `%APPDATA%\130r\profile.json`

Set `130R_CONFIG_DIR` to store the profile in a different directory. Saves are written atomically. If a profile comes from a newer 130R version with a newer schema, 130R refuses to load it and leaves the file untouched.

## Play

The game opens on the Paddock: a short launch splash (any key skips it, or set `130R_SKIP_SPLASH=1`), a first-run name prompt (1–16 printable characters), then the main menu. Everything before a session and every results screen is real terminal text with a wide two-column layout on large terminals and a single-column layout down to 80×24. On a 3D-view capable terminal with the wide layout, the main menu shows a live 3D showroom of your car. [Paddock UI details](docs/ui.md)

| Mode | What it is |
| --- | --- |
| **Time Trial** | A solo session against the clock with unlimited laps. Your best valid lap for each circuit and Weather preset is saved as a record with its Ghost: a non-colliding car that replays your lap alongside you. Invalid laps never set records or Ghosts. [Details](docs/time-trial.md) |
| **Quick Race** | Pick circuit, scheme (Beginner or Advanced), Race distance (Short 3 laps, Standard 5 laps, Full official lap count), AI difficulty (Rookie, Pro, Expert, Legend), Weather preset, starting Compound in Dry, team and grid slot, then go straight to the lights. You race 19 AI cars in a 20-car grid. [Details](docs/race.md) |
| **Grand Prix** | One single-lap Qualifying shootout (an out-lap and one timed flying lap; the 19 AI cars post generated times) sets the grid, then the race runs with the same weather and settings. [Details](docs/grand-prix.md) |
| **Career** | One season of five Grand Prix rounds: Monza, Suzuka, Monaco, COTA, Buddh. Pick a fictional team, scheme, Race distance, AI difficulty and dry starting Compound; they are locked for the season. Each round draws its Weather preset before Qualifying (Dry 60%, Light rain 20%, Heavy rain 20%), and points go to the top 10 (25-18-15-12-10-8-6-4-2-1, no fastest-lap point, ties broken by countback). Each finished round is saved and locked; a new Career asks before replacing the active one. [Details](docs/career.md) |
| **Multiplayer** | Live races for 2 to 8 human players with no AI cars. [Details](docs/multiplayer.md) |
| **Records** | Best valid lap and sector times for every circuit and Weather preset: 5 circuits × 3 presets = 15 slots. |
| **Settings** | Rename, Key bindings, Driving keys (WASD or Arrows, default WASD), Steering (Normal or Calm, default Calm), Camera (Chase camera, T-cam, Cockpit camera), Display (Auto, 3D view, Textmode), Resolution (640×360, 960×540, 1280×720), Sound (On/Off), Volume (0–100%, default 50%) and Back. |

Between sessions, all three things are automatic: settings and key bindings save when you change them in Settings, a faster valid Time Trial lap writes its record and Ghost to the Player profile straight away, and Career progress saves after every completed round.

Weather presets, Compounds, Tyre wear and Aero damage: [docs/tyres-weather.md](docs/tyres-weather.md), [docs/pit-damage.md](docs/pit-damage.md).

## Controls

Both schemes are fixed presets chosen when you set up a session, and every default key can be rebound in **Settings → Key bindings** for the Beginner, Advanced and Arrow layouts. The key tables below show the default **Driving keys: WASD** setting. Profiles from older builds fill in the default **Look back** binding (`B`) when they load.

### Driving keys: WASD or Arrows

**Settings → Driving keys** switches the driving keys between `WASD` (default) and `Arrows` for every session and view: Time Trial, Quick Race, Grand Prix, Career and live Multiplayer, in Textmode and the 3D view.

- **WASD** (default): each scheme uses its own key layout; the tables below apply unchanged.
- **Arrows + Advanced**: the whole Arrow layout drives — `↑` throttle, `↓` brake, `←`/`→` steering, and the other Advanced actions from the Arrow layout column.
- **Arrows + Beginner**: throttle, brake and steering move to `↑`/`↓`/`←`/`→` from the Arrow layout, while Boost (`Space`), Pause (`Esc`), Camera cycle (`C`) and Look back (`B`) stay. No Advanced-only actions become active.

The Arrow layout column in **Settings → Key bindings** is editable. HUD hints, start guidance, pause/quit prompts and the 3D status line follow the active keys and show arrow glyphs (`↑ ↓ ← →`). The choice saves in the Player profile at once; profiles from older builds load as `WASD`.

### Steering: Normal or Calm

**Settings → Steering** chooses the solo steering response. **Calm** is the default, including for profiles from older builds: it uses steering calibration Y with a slower turn-in and slightly lower maximum lock. **Normal** uses calibration X with the quicker ramp and higher Advanced lock. The choice applies to Time Trial, Quick Race, Grand Prix and Career and saves in the Player profile at once. Multiplayer players still pick calibration X (Normal) or Y (Calm) in the Join lobby.

### Advanced (default keys)

| Key | Action | What it does |
| --- | --- | --- |
| `W` / `S` | Throttle / Brake | Ramped pedals. In Advanced, `S` is the brake; holding it at rest selects reverse after 0.35 s, then `W` is the reverse throttle. |
| `A` / `D` | Steer left / right | Ramped, speed-sensitive steering lock. |
| `F` / `G` | Half throttle / half brake | 50% pedal modulation; the full key overrides it. |
| `Q` / `E` | Gear down / gear up | Manual 8-speed gearbox; over-rev downshifts are rejected. |
| `Space` | Boost (hold) | Adds up to +150 kW while held with throttle and drains the battery. |
| `Z` | Overtake Mode | Toggles Overtake Mode on or off when it is unlocked for the current lap. |
| `X` | Active Aero | Toggles Corner Mode / Straight Mode inside a Straight Mode zone while on full throttle. |
| `[` / `]` | Brake bias rearward / forward | Shifts brake bias by 1% per press (45–72% front). |
| `O` | MFD open/close | Opens the Multi-Function Display without pausing the session. |
| `Tab` | MFD next page | Cycles Brakes → Differential → Energy → Info → Pit → Brakes. |
| `;` / `'` | MFD select up / down | Moves the selected row on the current page. |
| `,` / `.` | MFD adjust down / up | Changes the selected value. |
| `R` | Reset to track | Returns the car to the centreline. Time Trial adds 5 s to the current lap; a race adds a +5 s race-time penalty. |
| `\` | Pit limiter | Toggles the limiter on or off in Advanced. Caps throttle at the pit speed limit (80 km/h). Ignored in Beginner, where Pit Assist uses it automatically. |
| `C` | Camera cycle | 3D view only: Chase camera → T-cam → Cockpit camera. |
| `B` | Look back (hold) | 3D view only: hold to look back from ahead of your car at your own car and pursuing cars; release returns to the chosen camera. `C` still cycles the underlying camera while held. |
| `Esc` | Pause | Solo sessions: freezes the clock; `Q` then `Y` confirms quitting. In a live multiplayer race `Esc` opens `Leave race? Y/N` instead. |
| `Ctrl-C` | Quit | Quits the app at any time and restores the terminal. |
| `H` | HUD detail | Bound and rebindable, but reserved: pressing it has no gameplay effect in v1. |
| `T` | Radio | Bound and rebindable, but reserved for team radio: pressing it has no gameplay effect in v1. |
| `N` | Neutral | Bound and rebindable, but reserved: pressing it has no gameplay effect in v1. |

The HUD shows Active Aero state, Overtake Mode state (`OVERTAKE --`, `NEXT`, `READY`, `ON`), Boost, battery percentage, brake bias, Compound and Tyre wear, Weather preset, Aero damage, pit prompts, `REVERSE` and `SHIFT UP` cues, and the current lap, sector and delta timing. The shift-up cue appears near the 15,000 rpm rev limit in gears 1–7. [Full control reference, MFD pages and measured effects](docs/controls.md)

### Beginner

| Key | Action |
| --- | --- |
| `W` | Throttle |
| `S` | Brake; hold at rest to select reverse, then keep holding to drive backward |
| `A` / `D` | Steer left / right |
| `Space` | Boost (hold) |
| `Esc` | Pause |
| `C` | Camera cycle (3D view) |
| `B` | Look back (hold, 3D view) |

Beginner switches on every driving aid and binds nothing else. Launch assist holds the car at 10,500 rpm on the grid and releases the clutch at lights out, so you can never jump start. Steering assist, slow pedal ramps, slip-limited pedal help, an automatic gearbox, full traction control, ABS and braking assist smooth the car; a coloured racing line is drawn on the track (and in the 3D view); Active Aero, Overtake Mode and energy deployment switch automatically while `Space` still gives Boost on demand. Off-track recovery rejoins you rolling after 1.0 s off the track. In the pit lane, Pit Assist drives the lane at the 80 km/h limit, brakes for your box, waits through the 2 s stop, fits the chosen Compound and repairs Aero damage.

Reverse in Beginner: bring the car to rest, keep holding `S` for 0.35 s and the car selects reverse and starts driving backward while you keep holding `S`; releasing `S` lets it coast. `W` is the only key that leaves reverse. Holding `W` and `S` together lets `W` pull out of reverse while `S` brakes.

### Gamepad

A gamepad works beside the keyboard in the menus and in every session, and it can be plugged in or out at any time. It reports releases in every terminal, so throttle and steering work together in terminals without key-release support too. The hints on screen name pad buttons while the pad was used last and keys after a key press.

| Button (Xbox names) | On track | In menus |
| --- | --- | --- |
| Left stick, D-pad left / right | Steer | Move, change a value |
| `RT` / `LT` | Throttle / brake: half when pressed partway, full when pressed far | |
| `LB` / `RB` | Gear down / up | |
| `A` | Boost (hold) | Confirm |
| `B` | Look back (hold, 3D view) | Back |
| `X` / `Y` | Active Aero / Overtake Mode | |
| `View` | Camera cycle (3D view); hold 0.7 s for Reset to track | New Career on the Career screens |
| `Start` | Pause, or `Leave race?` in a live race | Confirm |
| D-pad up / down | MFD open/close / Pit limiter | Move |
| Right stick click | MFD next page | |
| Right stick | MFD row (up / down) and value (left / right) | |

On an Advanced grid, hold `LT` for the clutch, set the revs with `RT` and release `LT` at lights out. In Beginner only throttle, brake, steering, Boost, Pause, Camera cycle and Look back do something, like the keys. When paused, `Start` or `B` resumes and `View` then `A` quits. Steering is on or off like the keys, and the buttons cannot be rebound. Text such as your name still needs the keyboard. `130R_NO_GAMEPAD=1` switches the gamepad off. Details: [docs/controls.md](docs/controls.md#gamepad).

### Held keys and key-release support

At session startup 130R sends a short (200 ms) query asking the terminal to report key releases. In Ghostty 1.4+ and kitty the terminal answers, so a held key stays active until you release it — you can hold `W` and then hold `A` without losing throttle. In other terminals 130R falls back to a 250 ms auto-repeat timeout: each repeat keeps a key active, but once another key takes over the repeat stream the first key expires 250 ms later. For holding several keys at once, use Ghostty 1.4+ or kitty; `130r doctor` tells you which method your terminal uses. Look back (`B`) uses the same rules: on a release-reporting terminal it stays active until `B` is released (with a 60 s safety cap), and on a legacy terminal it expires 250 ms after the last repeat. Pausing, confirming quit, losing window focus or opening the live `Leave race? Y/N` dialog clears it. Look back is render-only and never enters the simulation, input log, replay or multiplayer messages.

### Live multiplayer keys

While racing online or on a LAN:

- Driving keys follow your chosen scheme and **Settings → Driving keys** (`WASD` or `Arrows`).
- In the 3D view, hold `B` for Look back; releasing returns to your chosen camera. Opening the leave dialog clears it.
- `Esc` opens `Leave race? Y/N` without freezing the race. `Y` leaves, `N` or `Esc` keeps racing.
- As host, leaving ends the race for everyone. As a client, leaving retires your seat as DNF while the race continues.
- There is no pause in a live race. `Ctrl-C` quits the app at any time and cleans up the terminal, image and network connection.

## Sound

Every sound is synthesized in code from the session state at your output device's sample rate. There are no sample files or audio assets. Voices cover the engine note following RPM and throttle, shift cuts, over-run crackle and the rev limiter, the MGU-K electric whine on Boost and Overtake Mode, tyre scrub on wheelspin and lock-up, wind and road noise rising with speed, kerb rumble and rain hiss in wet Weather presets.

Settings has **Sound** (On/Off, default On) and **Volume** (0–100%, default 50%, step 10%). Both save in the Player profile and apply to the next session started from the menu. With Sound off or Volume 0, no output device is opened. If there is no audio device or the stream cannot open, the game runs silently without an error and Settings shows `(audio unavailable)`.

To hear the sound without driving, render the demo WAV and play it:

```sh
130r audio-demo --out target/engine-check.wav
afplay target/engine-check.wav
```

No demo WAV is committed; the command above generates it (8.63 s, mono, 48 kHz, 16-bit PCM). The listening check is described in [docs/sound.md](docs/sound.md#manual-listening-check).

## Multiplayer

Live races are for 2 to 8 human players on one circuit with zero AI cars. No account or sign-up is needed.

- **Host race**: Main menu → Multiplayer → Host race. Pick Circuit, Race distance, Weather preset and Connection:
  - **Online (relay fallback)** (default): internet play using the N0 public relays and N0 DNS address lookup, with direct paths preferred when they work and relays as fallback.
  - **Direct (LAN or VPN)**: relays and address lookup are off; the ticket carries direct addresses only. Every player must be able to reach the host's address on the LAN or overlay VPN (such as ZeroTier or Tailscale, set up outside 130R).
  Share the join ticket through a private channel. Press `C` (or `c`) in the host lobby to copy the exact unwrapped ticket to the clipboard. Press Enter when at least two players are present and every client is ready. The host can remove a waiting client with `K` (or Backspace).
- **Join race**: Main menu → Multiplayer → Join race. Paste the ticket into the field and press Enter. In the join lobby you pick Team (any of the 10 fictional teams), Scheme (Beginner or Advanced), Steering calibration (X or Y), Starting compound (Soft/Medium/Hard in Dry) and Ready (`R` or Enter on Ready); Left/Right changes a value. Press `C` (or `c`) in the join lobby, including while `JOINING` is shown, to copy the exact ticket again. When the host starts, everyone enters the same live race.
- **Ready rule**: the host is implicitly ready; a race starts when at least two players are present and every client is ready. Changing circuit, distance or weather clears all ready flags. A dropped or leaving client is retired as DNF and cannot rejoin that race.
- **In the race**: there is no pause. `Esc` opens `Leave race? Y/N`. The host leaving ends the race for everyone. A client that sends no input for 2 s is marked DNF; a client that receives no snapshot for 3 s reports host lost. The HUD title row shows your seat and team and a live link tag: `DIRECT 8 ms`, `RELAY 41 ms`, or just `8 ms` before a path is known. Results come from the host and show `DNF` for withdrawn cars.
- **Own-car prediction and host fairness**: on a client, your own car is driven by a local prediction so your keys take effect within one input block; host checkpoints correct it about 20 times a second. Other cars, order, gaps, lap timing, penalties and results always come from the host. The host's own input is delayed automatically to match the clients' input lead, so the host has no head start.
- **Privacy and relay limits**: there are no accounts, profiles or matchmaking servers; the ticket is the only way in. Online mode uses the free N0 public relays and N0 DNS/Pkarr lookup by default. The public relays are rate-limited, have no SLA and can be slow when loaded. Traffic between players is encrypted end to end, so a relay forwards encrypted packets and sees connection metadata (addresses, timing, volume), not game messages or inputs. A ticket is a bearer secret: anyone who has it can try to join while the lobby is open. Tickets are never logged by 130R, but Direct tickets include the host's LAN or overlay addresses and Online tickets include the host's home relay and direct addresses, so share them only in private. Copying a ticket puts it on your system clipboard until you clear or overwrite it. Self-host a relay with `130R_MP_RELAY_URL=https://relay.example` on the host and every client to replace the N0 relays while keeping N0 lookup and direct paths.
- Live races write nothing to Records, Ghosts or Career progress.

Full guide, protocol notes, measured numbers and what is still pending: [docs/multiplayer.md](docs/multiplayer.md).

## Terminals, `130r doctor` and troubleshooting

### Getting the 3D view

The 3D view needs Ghostty 1.4.0+ or kitty on the same machine. With Homebrew:

```sh
brew install --cask ghostty    # or: brew install --cask kitty
brew upgrade --cask ghostty    # if your Ghostty is older than 1.4.0
```

Start `130r` directly inside that terminal window, not through a terminal multiplexer or SSH session. Inside tmux the 3D view is best effort (tmux 3.3+ with `set -g allow-passthrough on` and Ghostty 1.4+ or kitty as the outer terminal); over SSH it uses slower inline frames and is best effort. For 60 fps, run 130R locally.

`130r doctor` only reads your environment and Player profile and changes nothing. It reports:

- the terminal name and the hints it came from (`TERM_PROGRAM`, `TERM`);
- 3D view support: the result of the Kitty graphics query, or why it did not run (an old Ghostty version, a non-terminal, or an unknown terminal family);
- truecolour support;
- key-release support (Kitty keyboard flags reply vs the auto-repeat fallback) and, when needed, the recommendation to use Ghostty 1.4+ or kitty for holding several keys;
- the chosen display path (including a forced Textmode in your Player profile) and the starting resolution tier;
- install or upgrade commands for Ghostty or kitty.

### Display settings and fallbacks

**Settings → Display** chooses `Auto` (default), `3D view` or `Textmode`. `Camera` picks the default 3D camera (Chase camera, T-cam or Cockpit camera), and `Resolution` picks the 3D view image size (640×360, 960×540 default, 1280×720); the 3D view also adapts its resolution when frames run late and steps back up when there is headroom.

- On a 3D-view capable terminal, Auto uses the 3D view. Textmode forces Textmode and skips the graphics probe.
- `3D view` still falls back to Textmode automatically when the terminal cannot show it.
- Textmode starts automatically in any other terminal: truecolour when `COLORTERM` supports 24-bit colour, otherwise the 256-colour fallback (for example Terminal.app). Both display paths run the same simulation and gameplay.
- If the terminal is smaller than 60×16 cells, no GPU renderer can be created, or no frame transport is accepted, the session falls back to Textmode automatically. The showroom hero on the main menu is skipped on smaller layouts, and the Textmode info card is shown instead.
- A terminal resize is handled on menus and results screens; 80×24 is tested for every menu, picker, results table and the 20-car classification.

### Troubleshooting

| Symptom | What to do |
| --- | --- |
| The game runs in Textmode, not the 3D view | Run `130r doctor`. Install or upgrade Ghostty 1.4+ or kitty, run `130r` directly in it, and check **Settings → Display** is `Auto` or `3D view`. |
| I cannot hold throttle and steer at the same time | Your terminal does not report key releases. Use Ghostty 1.4+ or kitty. |
| My gamepad does nothing | Check that the system sees it and that its layout is known; an unusual pad needs an SDL mapping in the `SDL_GAMECONTROLLERCONFIG` environment variable. On Linux your user needs read access to its `/dev/input/event*` device. |
| `command not found: 130r` after the installer | Add `~/.local/bin` to your `PATH` with the `export PATH=…` line the installer printed, then open a new terminal. |
| No sound | Check **Settings → Sound** is `On` and **Volume** is above 0%. If Settings shows `(audio unavailable)`, 130R found no usable output device; the game still runs silently. Changes apply to the next session started from the menu. |
| `130r` says my profile is from a newer version | Keep the newer binary, or set `130R_CONFIG_DIR` to a fresh directory. 130R never overwrites a newer profile. |
| A key seems stuck on a terminal without key-release reporting | Release the key and pause (`Esc`); pausing clears held keys. Terminals with key-release reporting also clear all held keys on pause, quit and focus loss. |

## Documentation

- [Controls](docs/controls.md), [Sound](docs/sound.md), [3D view](docs/3d-view.md), [Multiplayer](docs/multiplayer.md), [Paddock UI](docs/ui.md)
- [Quick Race and AI drivers](docs/race.md), [Grand Prix and Qualifying](docs/grand-prix.md), [Career](docs/career.md), [Time Trial, Ghosts and records](docs/time-trial.md), [Compounds, Tyre wear and Weather](docs/tyres-weather.md), [Pit stops and Aero damage](docs/pit-damage.md)
- [Track data and provenance](data/tracks/README.md), [architecture decisions](docs/adr/), [glossary](GLOSSARY.md), [style guide](STYLEGUIDE.md), [releasing](docs/releasing.md)

## Licences and attributions

### Game code

The code in this repository is licensed under **MIT OR Apache-2.0**, at your option. The full licence texts are in [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE). Third-party Rust crates are used under their own licences; the allowed licence set and checks live in [deny.toml](deny.toml) and `Cargo.lock`.

### Circuit data: OpenStreetMap, ODbL 1.0

The circuit centrelines in `data/tracks/` and `data/tracks/drafts/` come from **OpenStreetMap** via the Overpass API.

**© OpenStreetMap contributors** — licensed under the Open Database License (ODbL) 1.0: <https://www.opendatacommons.org/licenses/odbl/1-0/>. The full ODbL 1.0 text is in [npm/ODbL-1.0.txt](npm/ODbL-1.0.txt) and is included in the npm package.

The track data folder is a derivative database of OpenStreetMap data and is kept separate from the game code. Any copy or redistribution of those files must keep the attribution and the ODbL terms; see [data/tracks/README.md](data/tracks/README.md) for the per-circuit sources (OSM relation or way IDs and snapshot timestamps) and what is sourced versus estimated.

Each track pack also contains hand-authored or computed metadata marked `estimated`: track widths, elevation anchors spanning the published elevation range (not surveyed), sector and corner stations, grid slots, pit lanes and boxes, kerbs, run-off, barriers, scenery anchors, and the racing line and speed profile (a computed baseline, not telemetry).

### TUM Racetrack Database

**No TUM Racetrack Database data is shipped with 130R.** Every shipped track pack sets `tum_racetrack_database_used: false`. Track widths and other metadata were hand-authored or computed without it, so no LGPL-3.0 data from that database is included. Any future pack that uses it must carry the licence and attribution in its `provenance` block.

### Fictional content and no official marks

130R uses entirely fictional teams, drivers, liveries and sponsors: ten teams and twenty named drivers live in `crates/engine/src/roster.rs`. The game contains no real-world motorsport series or governing-body marks, no real team or driver names, and no official maps or satellite imagery. No official motorsport maps or satellite imagery were used, traced or consulted for the track data. All 3D cars, tracks and scenery are generated procedurally in code from the track packs; there are no external model, texture, font or audio asset files.

130R is an independent fan project and is not affiliated with or endorsed by Formula 1, the FIA, Suzuka Circuit, any real racing series, team or driver.
