# Deferred beyond v1

Things we agreed to leave out of v1 so they are not forgotten. Nothing here is scheduled yet.

## Display

- Sixel and iTerm2 static-image display paths.
- 1080p60 and higher 3D resolutions (stretch goal, not promised for v1).

## Platforms

- Official Linux support (same 3D view as macOS once verified on a Linux machine).
- Official Windows support (textmode first, Sixel later).

## Race and rules

- VSC (virtual safety car).
- Full safety car.
- Red flags.
- Sprint formats.
- Full Q1/Q2/Q3 knockout qualifying.
- Tyre temperature.
- Weather that changes during a session.
- Blue flags, team orders and AI radio.

## Career

- Multi-season careers: contracts, team switching and car development.

## Profile

- Several player profiles on one machine.

## Inputs

- Gamepad support.
- Steering wheel support.

## Audio extras

- Recorded samples or voice, radio messages and music.
- Surround sound and positional AI-car audio.

## Multiplayer

Ships in v1: live races for 2–8 human players with zero AI cars. The host
picks circuit, Race distance and Weather preset and shares a join ticket;
clients paste it, pick Team, Scheme, steering calibration, starting Compound
and Ready, and race in Textmode or the 3D view. It runs over iroh 1.7.0 in
Online mode (N0 public relays with direct paths preferred) or Direct mode
(relays off, LAN/VPN addresses only), with a self-hosted relay swap through
`130R_MP_RELAY_URL` / `RelayChoice::Custom`. Live races include own-car
prediction and reconciliation, automatic host input delay, the
`DIRECT n ms` / `RELAY n ms` HUD tag, results for N seats and DNF on
disconnect. See `docs/multiplayer.md`.

Deferred beyond v1:

- A dedicated hosted server (the host loop and protocol can be reused for
  one).
- Online leaderboards, records, matchmaking and accounts.
- Spectators and spectator mode; rejoin after leaving or dropping out;
  mid-race kick (the host can only remove waiting clients in the lobby).
- 10+ cars, and AI cars in live races.
- ZeroTier/Tailscale integration in the app (Direct tickets already work over
  those networks when the player sets them up).
- Ghost Challenge export/import (unless separately ticketed).

## Rules packs

- "Classic" DRS-era pack (not planned now).
