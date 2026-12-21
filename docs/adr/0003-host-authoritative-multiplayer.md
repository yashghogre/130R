# Host-authoritative multiplayer over iroh

Status: accepted (21 December 2026).

## Context

Live multiplayer is in v1 scope: 2–8 human players, zero AI cars, racing from a
lobby on a circuit the host picks. The game needs a transport that works on the
open internet without port forwarding, stays usable on a LAN or overlay VPN,
and keeps the deterministic simulation crate free of sockets, threads and wall
clock. The 21 December 2026 transport gate (`crates/net`, recorded in
[docs/multiplayer.md](../multiplayer.md)) confirmed that iroh 1.7.0 with
`iroh-tickets` 1.0.0 and tokio fits: direct relay-off dial, datagrams and the
public N0 relayed path all work, and the dependency graph is permissively
licensed.

## Decision

Multiplayer uses a **host-authoritative listen server** over **iroh 1.7.0**
with ALPN `130r/mp/1`:

- **Authority:** the host runs `RaceSession` and owns the truth for positions,
  contacts, penalties and classification. Clients send only their inputs; the
  host steps the simulation and sends snapshots (and, for prediction, 20 Hz
  own-car state checkpoints) back. Clients do not run the authoritative race
  and never send state. Own-car prediction and reconciliation improve local
  responsiveness only and are corrected by host snapshots.
- **Prediction and host fairness:** a client with prediction enabled replays
  its own car from the newest host checkpoint through its unacked inputs, so
  its own car responds within one input block; other cars, timing, order,
  penalties and results remain host truth. The app host uses
  `HostInputDelay::Auto` so the host's own input takes the same lead as the
  slowest connected client's (measured from lobby RTTs); the `net` library
  default stays `Off` and solo play is unaffected.
- **Traffic split:** realtime inputs and snapshots use QUIC datagrams
  (unreliable, unordered; the protocol adds sequence numbers and redundancy).
  Lobby and control messages (`Hello`, `Welcome`, `Lobby`, `Start`, `RaceOver`,
  `Ping`/`Pong`, `Bye`) use one reliable bidirectional stream with
  length-prefixed framing. Protocol messages in `net` contain no iroh types.
- **Transport modes:** the default internet mode is the iroh `N0` preset:
  public relays plus N0 DNS/Pkarr address lookup, with direct paths preferred
  and relays as fallback. Direct mode uses `RelayMode::Disabled`, no address
  lookup and portmapper off, and dials only the direct addresses in the join
  ticket; it never calls `Endpoint::online()`, which would pend forever without
  relays. Self-hosted relays are a config-only swap through `RelayMode::Custom`
  (`RelayChoice::Custom(urls)`), not a second transport. A `RelayOnly` choice
  keeps the N0 relays with IP transports disabled for relayed-path checks.
- **Scope:** human-only, 2–8 players in v1. No AI cars, spectators, rejoin or
  late join; a dropped client is a DNF and the host leaving ends the race.
- **Determinism:** the host is authoritative, so cross-platform bit-exact
  simulation is not required for network play. The deterministic 500 Hz
  simulation stays as-is for Ghosts, replays and tests; wire snapshots carry
  rounded display values, and `state_hash` is for tests and debugging, not
  network agreement.
- **Runtime ownership:** `cli` owns the tokio runtime for multiplayer. `net`
  exposes async functions and owned types only; it starts no runtime and no
  thread, so the library-code thread rule and the engine determinism rules
  stay intact. `cli` creates the runtime when multiplayer is opened and drops
  it on exit, and its frame loop polls the net layer without blocking (for
  example `try_recv` on channels fed by net tasks). Running a runtime inside
  `net` was rejected because it would need an explicit STYLEGUIDE exception.
- **Test gating:** STYLEGUIDE says tests never touch the network, so default
  tests and CI stay offline. Unit tests use in-memory values and ticket
  strings; real-socket iroh probes are marked `#[ignore]` and additionally
  require `130R_NET_PROBE=1`, run on demand as documented in
  `docs/multiplayer.md`. Protocol, loop and prediction tests use an in-memory
  transport; any test that needs a real socket (including the two-process
  relayed-path probe with the debug-only `130R_MP_RELAY_ONLY=1` hook)
  follows the same env-gated ignored rule and is never part of default CI.
- **Public relay caveats:** the N0 public relays are free, rate-limited (limits
  unpublished) and carry no SLA. Their listed regions are US West, US East, EU
  Central and Singapore; the nearest to India is Singapore. Relayed fallback is
  expected for some players. The exit is to self-host `iroh-relay` and point
  `RelayChoice::Custom` at those URLs. Join tickets are bearer secrets that
  expose the host's addresses, so they are redacted from `Debug` output and
  logs.

## Consequences

- `engine` stays deterministic, single-threaded and network-free; all sockets,
  timers and tokio usage live in `net`, and `cli` holds the runtime.
- The host decides race outcomes; clients need only snapshot rendering and
  input capture, which keeps the wire protocol small and avoids lockstep
  stalls on loss.
- Direct mode covers LAN, ZeroTier/Tailscale overlays and a future dedicated
  server without a protocol change; internet play depends on N0 relays until a
  self-hosted relay is configured.
- `iroh`, `iroh-tickets` and `tokio` are pinned to exact versions in
  `[workspace.dependencies]` because iroh 2.0 will change identity handling.
- New transitive licences `BSD-3-Clause`, `Unlicense` and
  `CDLA-Permissive-2.0` are allowed in `deny.toml` with documented reasons;
  `cargo deny check`, `cargo shear --deny-warnings` and the workspace lints
  must stay green.
