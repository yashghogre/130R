# Kitty graphics 3D view with Textmode fallback

130R could stay in text cells (runs everywhere, about 400×180 pixels at best) or stream GPU-rendered frames through a terminal image protocol. We chose the Kitty graphics protocol — Ghostty 1.4+ or kitty — for the primary 3D view because it is the only 2026 path with evidence of real 3D at 960×540–1280×720 and 60 fps locally on Apple Silicon, and kept Unicode Textmode as a selectable mode and automatic fallback so the game still runs in every truecolour terminal. Sixel and iTerm2 static images wait until after v1: they are slower (10–30 fps at 480×270–640×360) and would add a third display path before the first two are proven.

## Considered Options

- Textmode only: universal and cheap, but capped at a retro mosaic look.
- Sixel primary: wider terminal support, but low frame rate and palette cost.
- Native window: best graphics, but leaves the terminal.

## Consequences

- The 60 fps 3D view needs Ghostty 1.4+ or kitty on the same machine; `130r doctor` checks the terminal and tells the player what to install.
- Both display paths read the same simulation state, so every gameplay feature must work in both.
