# Deterministic simulation for future multiplayer

## Context

Multiplayer was originally planned for after v1 (direct-IP/LAN racing and a hosted relay), and the deterministic simulation was built partly so future network play could reuse it. When multiplayer moved into v1, the team chose host-authoritative networking over iroh instead (see [ADR 0003](0003-host-authoritative-multiplayer.md)): the host steps the authoritative race and clients send inputs and draw snapshots, so live play needs neither lockstep nor cross-platform bit-exactness. The deterministic simulation still holds for Ghosts, replays, headless tests and own-car prediction.

## Decision

The simulation steps at a fixed 500 Hz, never reads the wall clock, renderer or terminal state, uses seeded random number generators, and records player input as canonical per-tick actions so any session and Ghost can be replayed exactly on the same build and platform. Rendering interpolates from simulation snapshots and never writes simulation state.

## Consequences

- Same config, seed and input log produce the same result at any render frame rate; cross-platform bit-exactness is not required.
- Ghosts, replays, determinism tests and own-car prediction (checkpoint restore and input replay on the client) reuse the same session record and replay format. Live multiplayer runs this same engine on the host, but results come from the host, not from cross-client determinism (ADR 0003).
- Random behaviour (AI pace spread and mistakes, career weather draws, start-light hold) must always come from the session seed, never from ad-hoc randomness.
