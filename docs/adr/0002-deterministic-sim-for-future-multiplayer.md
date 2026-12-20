# Deterministic simulation for future multiplayer

## Context

Multiplayer is out of scope for v1, but the plan is direct-IP/LAN racing and a hosted relay after v1. Retrofitting a deterministic, replayable simulation onto a game whose handling depends on frame rate or wall-clock time is expensive.

## Decision

The simulation steps at a fixed 500 Hz, never reads the wall clock, renderer or terminal state, uses seeded random number generators, and records player input as canonical per-tick actions so any session and Ghost can be replayed exactly on the same build and platform. Rendering interpolates from simulation snapshots and never writes simulation state.

## Consequences

- Same config, seed and input log produce the same result at any render frame rate; cross-platform bit-exactness is not required.
- Ghosts, determinism tests and later netcode (prediction, reconciliation and state sync) reuse the same session record and replay format.
- Random behaviour (AI pace spread and mistakes, career weather draws, start-light hold) must always come from the session seed, never from ad-hoc randomness.
