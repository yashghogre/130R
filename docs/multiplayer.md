# Multiplayer: iroh transport gate and measurements

Multiplayer in 130R is host-authoritative live racing for 2–8 human players over
iroh 1.7.0. The architecture decision is
[ADR 0003](adr/0003-host-authoritative-multiplayer.md). This page records the
gate measurements that let game code depend on iroh, how to run the real-socket
probes, what is still unverified, and the transport-agnostic protocol, codec,
lobby and host/client loops added on top of the transport skeleton. The real
iroh backend for the loop interface lands in ticket 36 and the screens in ticket
37; ticket 39 finalises this page.

## Gate result

**Passed on 21 December 2026.** `iroh = "=1.7.0"`, `iroh-tickets = "=1.0.0"`
and `tokio = "=1.54.2"` build in the workspace on macOS aarch64, pass
`cargo deny check` after three permissive licences are allowed (below), and
pass every required check. Direct relay-off dial works between two local
endpoints, QUIC datagrams send and receive over direct and relayed paths, and
the relayed path works from this machine through the N0 public relay in
Singapore (`aps1-1.relay.n0.iroh.link`).

Measurement host and tools:

| Item | Value |
| --- | --- |
| Date | 21 Dec 2026 |
| Host | macOS 27.2.1, arm64 (`aarch64-apple-darwin`) |
| Rust / Cargo | 1.100.0 (0ef1bc386 2026-11-09) |
| iroh | 1.7.0 (MIT OR Apache-2.0, edition 2024, needs Rust 1.91+) |
| iroh-tickets | 1.0.0 (separate crate; no ticket module in iroh 1.7.0) |
| tokio | 1.54.2 (already in `Cargo.lock`; satisfies iroh's `tokio 1.44.1+`) |
| cargo-nextest | 0.9.154 |
| cargo-deny | 0.22.3 |
| cargo-shear | 1.14.1 |
| typos-cli | 1.53.0 |
| committed | 1.1.12 |

## The `net` crate skeleton

`crates/net` is the only crate that will own sockets, QUIC streams and
async runtime use. It is `#![forbid(unsafe_code)]`, inherits workspace lints and
takes `iroh`, `iroh-tickets` and `tokio` from `[workspace.dependencies]` with
exact pins. It starts no thread and no tokio runtime of its own; the caller
(`cli`, from ticket 37 on) supplies a tokio runtime and drives the async methods
(see ADR 0003).

| Item | Purpose |
| --- | --- |
| `ALPN` | `b"130r/mp/1"`, the only ALPN accepted and dialled |
| `RelayChoice` | `Public` (N0 defaults), `Direct` (no relay, no lookup), `Custom(Vec<RelayUrl>)` (self-hosted relay), `RelayOnly` (N0 relays with IP transports disabled, for relayed-path checks) |
| `TransportConfig` | `relay` choice plus optional `bind_addr`; `TransportConfig::direct()` for direct mode |
| `Transport` | async `bind`, `wait_join_info`, `dial`, `accept`, `close`; `endpoint_id`; `join_info` |
| `JoinInfo` | endpoint ticket string; `parse`/`FromStr`, `Display`, `from_endpoint_addr`, `endpoint_addr`. `Debug` is redacted so tickets do not leak into logs |
| `Peer` | established connection: `alpn`, `remote_id`, `open_control`/`accept_control`, `send_datagram`/`recv_datagram`, `max_datagram_size`, `paths`, `close` |
| `ControlStream` | one reliable bidirectional QUIC stream with 4-byte big-endian length framing; `recv` returns `None` on clean EOF; cap is `MAX_CONTROL_MESSAGE_BYTES` = 64 KiB |
| `PathInfo` | owned copy of `is_relay`, `is_selected`, `rtt` for one open path |

The skeleton's public API is unchanged apart from `JoinInfo::parse`, which now
rejects ticket strings over `MAX_TICKET_BYTES` (4 KiB); it remains the low-level
iroh building block for the real transport backend and `tests/transport_probe.rs`
still compiles and runs against it. The transport-agnostic protocol, codec,
lobby and loops are built on the separate `NetTransport` interface described
below, so no protocol type contains an iroh type.

## Protocol, codec and loops

**Version and framing.** Every message starts with `protocol_version: u16`
(little-endian, currently `1`) and a one-byte kind. Control messages travel on
one reliable bidirectional stream (framed by `ControlStream`'s 4-byte length
prefix or the in-memory transport's message boundary); realtime `InputFrame` and
`Snapshot` messages travel as unreliable, unordered datagrams. A decoder checks
the per-kind cap before reading any payload (`MAX_CONTROL_BYTES` 1024 for
control/lobby messages, `MAX_INPUT_FRAME_BYTES` 1024 for `InputFrame`,
`MAX_SNAPSHOT_BYTES` 8192 for `Snapshot` and `RaceOver`) and rejects trailing
bytes. Join tickets are capped at `MAX_TICKET_BYTES` 4096 characters before
`JoinInfo::parse` touches the parser. All enums, indices, counts, ticks and
lengths are validated; malformed bytes return `ProtocolError` and never panic.

| Direction | Message | Channel | Cap | Payload |
| --- | --- | --- | --- | --- |
| C -> H | `Hello` | control | 1 KiB | `protocol`, `app_version`, `name`, `team`, `preset`, `calibration`, `compound` |
| H -> C | `Welcome` | control | 1 KiB | `seat`, `config`, `players`, `host_app_version` |
| H -> C | `Reject` | control | 1 KiB | `reason` (`UnsupportedProtocol`, `Full`, `RaceInProgress`, `InvalidHello`, `Busy`, `Timeout`) |
| H -> all | `Lobby` | control | 1 KiB | `config` (`circuit`, `distance`, `weather`), `players` (`seat`, `name`, `team`, `preset`, `calibration`, `compound`, `ready`, `connected`, `ping_ms`) |
| C -> H | `PlayerChoice` | control | 1 KiB | `team`, `preset`, `calibration`, `compound`, `ready` (no seat field) |
| H -> all | `Start` | control | 1 KiB | `seed`, `config`, `start_tick` |
| C -> H | `InputFrame` | datagram | 1 KiB | `start_tick`, `first_tick`, `count`, `actions[count]` (up to 200 consecutive ticks, u32 `ActionState` each) |
| H -> C | `Snapshot` | datagram | 8 KiB | `seq`, `tick`, `ack_input_tick`, `race`, `cars`, `own_hud` |
| H -> C | `RaceOver` | control | 8 KiB | same body as `Snapshot`, holding the final authoritative classification |
| both | `Ping` | control | 1 KiB | `seq` |
| both | `Pong` | control | 1 KiB | `seq`, `host_tick` |
| both | `Bye` | control | 1 KiB | `reason` (`Leaving`, `Kicked`, `HostLeft`, `InvalidChoice`, `Timeout`, `RateLimited`) |

**Snapshot codec.** `CompactRace`, `CompactCar` and `CompactHud` are private
wire structs in `crates/net/src/codec.rs`. Encoding destructures
`RaceSnapshot`, `RaceCarSnapshot` and `SessionSnapshot` exhaustively, and
decoding constructs the real engine structs field by field, so a new engine
field fails to compile until the wire carries it. `own_hud` carries the whole
viewer `SessionSnapshot` except `Ghost` (always `None` on the client), covering
the race HUD, start HUD, 3D status row, MFD and audio readers. Human car names
come from the lobby player list and team names from `roster::TEAMS`; the client
sanitises names again in `Snapshot::to_race`. Floating-point fields use
quantised fixed-point values (positions to 1 mm, angles to 1e-4 rad, speed to
0.01 km/h, pedals/tyres to 1/65535, RPM to 1, millisecond delta to 0.5 ms) and
the large telemetry floats use `f32` bits; times and ticks are exact integer
varints. `RaceOver` uses the same body as `Snapshot` and decodes to the final
`RaceSnapshot` so the existing results renderer shows the host's authoritative
order, penalties, fastest lap and DNFs.

**Measured message sizes** (21 Dec 2026, aarch64 macOS, `cargo nextest`):

| Message | Bytes | Limit |
| --- | --- | --- |
| `Snapshot`, real host state, 2 / 3 / 4 / 5 / 6 / 7 / 8 humans | 238 / 283 / 328 / 373 / 418 / 463 / 508 | 8192 cap; 1351 direct datagram, 1288 relay datagram |
| `Snapshot`, sentinel values (every field, including optional timings), 2 / 3 / 4 / 5 / 6 / 7 / 8 cars | 297 / 346 / 401 / 450 / 502 / 554 / 606 | same |
| `Welcome` with 8 players / `Lobby` with 8 players | 132 / 125 | 1024 |
| `InputFrame` with 200 actions (maximum) | 808 | 1024 |
| `InputFrame` largest seen in a 50 ms RTT run | 252 | 1024 |

No datagram fragmentation or compression is needed: even the sentinel 8-car
snapshot (606 bytes) leaves more than 680 bytes under the smallest measured QUIC
datagram limit (1288 bytes on the relay path, 1351 bytes on direct). Sequence
and redundancy live in the application messages: `Snapshot.seq` is monotonic
and latest-wins on the client, and `InputFrame` repeats unacked ticks by tick
number.

**Lobby rules.** 2 to 8 humans (host is seat 0, clients fill seats 1..N-1 in
lobby order); no AI cars, no AI difficulty picker (the wire carries
`AiDifficulty::Pro` on live snapshots because the results view reads the field)
and no grid-slot picker. Host picks circuit, Race distance and Weather preset;
changing any of them clears every client's ready flag and broadcasts `Lobby`.
Players pick team (0..9, duplicates allowed), scheme (Beginner/Advanced),
steering calibration and a dry starting Compound (Soft/Medium/Hard; wet
presets force intermediates or wets in the engine). A client is ready only
through its own `PlayerChoice`. The host can start when at least two players
are present and every client is ready (the host is implicitly ready); the host
sees all ready flags and RTT estimates in the lobby list. A client can be
removed with `kick` (`Bye { Kicked }`); remaining seats renumber, affected
clients get a fresh `Welcome` and everyone gets `Lobby`. Joining while the race
is running gets `Reject { RaceInProgress }`; a ninth player gets
`Reject { Full }`; a connection that sends no valid `Hello` within 1500 host
ticks (3 s) gets `Reject { Timeout }`; up to 16 pending connections are accepted
and the next gets `Reject { Busy }`. Control messages are rate-limited per
connection with a token bucket (burst 20, one token per 25 host ticks = 20
messages/s); 32 dropped over-budget messages close the connection with
`Bye { RateLimited }` and remove the player. Names follow the profile rule
(trim, 1-16 characters) plus ASCII printable/space only; the host and client
both validate them and the client sanitises again before display.

**Timing rules.** Times are integer 500 Hz ticks (2 ms) derived from the caller's
monotonic `now: Duration`; each node fixes its epoch at its first poll. Host
timeline ticks count from the host epoch. `Start.start_tick` is the host
timeline tick of race tick 0, with a default 250-tick (500 ms) lead (configurable
via `HostConfig.start_lead_ticks`, minimum 32); engine tick `E` maps to host
timeline `start_tick + E`. The host sends a tick-0 snapshot with `Start` and then
snapshots every 25 engine ticks (20 Hz), with monotonic `seq` starting at 0 and
`ack_input_tick` equal to the last simulated race tick. Clients buffer up to 16
snapshots and expose `(prev, current, alpha)` on the render clock, 50 ticks
(100 ms) behind the estimated host tick; the host's own view uses a 25-tick
(50 ms) delay. A client that receives `Start` late keeps pre-`Start` snapshots
in the same buffer (including tick 0) and re-anchors from the buffer and from
snapshots with tick > 0.

Input sampling runs on a fixed timer inside `net`, not on the render frame
rate: one sample block every 4 to 8 ticks (125 Hz default at 4 ticks, down to
62.5 Hz at 8; `ClientConfig.input_period_ticks`, `HostConfig.input_period_ticks`).
The sampler closure is called once per block; only the first tick of a block
carries one-shot bits, the rest carry held bits only. Frame batching in the
client does not change the sample rate (126 sampler calls per simulated second
measured with 16 ms polling). The input lead is
`ceil(RTT/2 in ticks) + period + margin`, margin default 4 ticks and configurable
via `ClientConfig.input_margin_ticks` (0..=64), capped at 160 ticks (320 ms);
before the first `Pong` it assumes 100 ms RTT. Each `InputFrame` carries the new
ticks and the unacked window from `ack_input_tick + 1` to the newest tick (up to
200 ticks); the client trims everything at or below `ack_input_tick`. The host
accepts only ticks above the last applied tick for that seat, drops frames with a
wrong `start_tick`, ignores past ticks and stores future ticks only up to
`current engine tick + 192`. A missing tick repeats only the held bits
(`THROTTLE`, `BRAKE`, `STEER_LEFT`, `STEER_RIGHT`, `HALF_THROTTLE`, `HALF_BRAKE`,
`BOOST`); `RESET`, shifts, toggles, bias, MFD and pit-limiter bits are never
repeated. Clock sync uses `Pong.host_tick`: offset = `host_tick * 2000 us +
RTT/2 - local_receive_us`, keeping the lowest-RTT sample (ties keep the earlier
sample); `Ping` runs every 125 ticks (250 ms) in both directions. Host heartbeat
is the input stream: a connected client that sends no valid `InputFrame` for
more than 1000 host ticks (2.0 s at 500 Hz) is marked DNF with `withdraw(seat)`
deterministically on the host tick (`HEARTBEAT_TIMEOUT_TICKS`, matching the
"about 2 s" target; the parenthetical "100 host ticks" in the ticket is a typo
for 1000 500 Hz ticks). `Bye` withdraws immediately. The client reports
`HostLost` once after more than 1500 ticks (3 s) without a new snapshot. There is
no pause: the race runs until finished, everyone retires, or the host leaves;
host leaving sends `Bye { HostLeft }` to everyone and ends the race.

**Loop API (for tickets 36, 37 and 38).** `NetTransport` is the only transport
interface the loops see: `dial(ticket)`, non-blocking `poll(now, &mut events)`,
`send_control(now, conn, bytes)`, `send_datagram(now, conn, bytes)`,
`max_datagram_size()` and `close(now, conn, reason)`. `poll` yields
`TransportEvent::{Connected, Closed, Control, Datagram}` with an opaque `ConnId`.
`InMemoryNetwork` implements it deterministically (virtual clock, per-client
`NetworkProfile` with latency, jitter, loss, reorder, duplicate and handshake
delay, seeded RNG). Ticket 36 wraps the async iroh `Transport`/`Peer`/
`ControlStream` in a `NetTransport` whose tasks are fed by the CLI-owned tokio
runtime and drained by this non-blocking `poll`.

- `HostSession::new(Box<dyn NetTransport>, HostConfig)`: bound host transport,
  track geometry, lobby setup, host player choice, race seed, input period and
  start lead. `poll(now, local_input_sampler) -> Vec<HostEvent>` pumps the
  transport, steps the race when due, sends snapshots/results and returns
  `HostEvent`s (`PlayerJoined`, `PlayerRejected`, `PlayerLeft`, `Lobby`,
  `RaceStarted`, `PlayerTimedOut`, `PlayerPing`, `RaceFinished`). Commands:
  `set_setup(now, setup, Option<TrackGeometry>)` (returns whether changed;
  resets ready flags), `set_host_choice(now, team, preset, calibration,
  compound)`, `start_race(now) -> Result<u64, HostError>`, `kick(now, seat,
  reason)`, `leave(now)`. Views: `lobby()`, `can_start()`, `frame(now) ->
  Option<SnapshotFrame>`, `latest_snapshot()`, `final_snapshot()`.
- `ClientSession::new(Box<dyn NetTransport>, ClientConfig)`: ticket, app
  version, name, initial choice, input period and margin. `poll(now,
  local_input_sampler) -> Vec<ClientEvent>` performs the dial/handshake,
  clock sync, fixed-rate input sampling, datagram sending, host-lost timer and
  returns `ClientEvent`s (`Connected`, `Rejected`, `Joined`, `Lobby`,
  `Started`, `RaceOver`, `HostLost`, `Bye`, `Disconnected`). Commands:
  `set_choice(now, PlayerChoice)`, `set_ready(now, ready)`, `leave(now, reason)`.
  Views: `phase()`, `seat()`, `lobby()`, `rtt_ms()`, `result()`,
  `latest_snapshot()`, `frame(now)`, `host_app_version()`.
- Both loops are non-blocking and start no thread or runtime; the CLI frame
  loop passes the elapsed `Duration` and a sampler closure that returns the
  current canonical `ActionState` (held keys plus any one-shot bits for that
  sample). The sampler is called only when a sample block is due, never on
  every render call.

**Diagnostic test hooks.** Development builds (`debug_assertions`) expose
`HostSession::debug_race_mut() -> Option<&mut RaceSession>` so headless tests can
use the engine's existing diagnostic helpers (`start_on_final_lap`,
`skip_start_sequence`, `place_human`) to set up final-lap classification,
penalty/DNF and network stress cases without waiting for a full race distance.
The helper is absent from release builds. Ticket 39 should decide whether these
hooks stay documented or move behind a dedicated test module.

**In-memory simulated results** (21 Dec 2026, `crates/net/tests/multiplayer.rs`,
no sockets):

| Scenario | Result |
| --- | --- |
| 2 clients, 0 / 50 ms RTT | finished, host order `[0, 1, 2]`, no timeouts |
| 3 clients, 0 / 50 / 100 ms RTT, 3-5 ms jitter, 2-5% loss, 2-5% reorder, 1% duplicate | finished, host order `[0, 1, 2, 3]`, state hash `7fe535b24e7d7979` |
| 4 clients, 0 / 50 / 100 / 50 ms RTT, 1-5% loss, reorder, 2-4 ms jitter, duplicates | finished, host order `[0, 1, 2, 3, 4]` |
| Lossy scenario replayed twice (same seeds and poll schedule) | identical state hash, order, tick and event count |
| Client RTT estimates for 0 / 50 / 100 ms links | 2 / 52 / 104 ms (host side 2 / 52 / 106 ms) |
| Input sampling under 16 ms polling | 126 client and 126 host sampler calls per simulated second |
| 500 racing ticks at 50 ms RTT | 125 InputFrames sent (largest 252 bytes); ticks advance by 500 |

The real iroh transport, the CLI screens and end-to-end PTY tests remain for
tickets 36, 37 and 39; the numbers above come from the deterministic in-memory
network only.

## Running the probes

Default tests and CI never open a socket: the four integration probes in
`crates/net/tests/transport_probe.rs` are `#[ignore]` and also return early
unless `130R_NET_PROBE=1` is set. They close every endpoint before exiting and
never print a ticket (only its length).

```sh
# All four probes (direct loopback, custom-relay hook, N0 public, N0 relayed)
env 130R_NET_PROBE=1 cargo nextest run -p net --run-ignored only --no-capture

# Same with cargo test
env 130R_NET_PROBE=1 cargo test -p net --test transport_probe -- --ignored --nocapture --test-threads=1

# One probe by name
env 130R_NET_PROBE=1 cargo test -p net --test transport_probe direct_probe -- --ignored --nocapture
```

`direct_probe_*` and `custom_relay_probe_*` work offline (loopback or an
unreachable local relay URL). `n0_public_probe_*` and `n0_relay_probe_*` need
internet access to the N0 public relays.

## Measured numbers

The numbers below are from the 21 Dec 2026 run on this machine; timings vary per
run. Loopback RTT is about 1–3 ms, and Singapore relay RTT from here is about
200–400 ms.

| Measurement | Result |
| --- | --- |
| Ticket length, Direct loopback host (endpoint id + one loopback IP) | 77 chars |
| Ticket length, N0 `Public` host (endpoint id + home relay + 4–5 direct addresses) | 218–252 chars (252 in the recorded run) |
| Ticket length, N0 `RelayOnly` host (endpoint id + home relay) | 122 chars |
| Ticket round-trip | `EndpointTicket::new(EndpointAddr)` → display string (`endpoint` prefix + base32) → `EndpointTicket::from_str` equals the original; `JoinInfo::parse` trims whitespace |
| ALPN | `130r/mp/1` negotiated on direct, N0 public and N0 relayed connections |
| Direct bind (loopback `127.0.0.1:0`, relays off) | 4–14 ms |
| Direct join info ready | 20–95 µs; no relay wait, `Endpoint::online()` is never called |
| Direct relay-off handshake (dial + accept) | 8.2–17.8 ms (warm runs 8.2–12.3 ms, first run 17.8 ms) |
| Direct control ping/pong (4-byte reply) | 0.84–1.65 ms round-trip |
| Direct QUIC datagram max size | 1351 bytes at first send in every run, up to 1382 bytes once path MTU discovery finishes |
| Direct datagram send/recv | Full 1351-byte payload arrived intact in 0.37–0.55 ms |
| Direct `PathList`/`Path` | One path: `is_relay = false`, `is_selected = true`, `rtt` 1.3–3.3 ms on each side |
| N0 `Public` home relay selected and ticket ready | 0.36–0.37 s |
| N0 `Public` ticket | 1 relay (`euc1-1` in the recorded run) plus 4–5 direct addresses; handshake 12.5–19.1 ms on the same machine, selected path direct |
| N0 `RelayOnly` home relay selected | 1.47–1.53 s; relay `https://aps1-1.relay.n0.iroh.link./` |
| N0 `RelayOnly` handshake over the public relay | 606–635 ms |
| N0 `RelayOnly` control ping/pong | 185–205 ms round-trip |
| N0 `RelayOnly` datagram max size and transfer | 1288 bytes; full payload arrived intact in 87–112 ms |
| N0 `RelayOnly` `PathList`/`Path` | One path on each side: `is_relay = true`, `is_selected = true`, `rtt` about 200–415 ms |
| `Custom` relay hook | Endpoint with `RelayChoice::Custom(["https://127.0.0.1:1"])` binds; `wait_join_info` times out after about 1.02 s instead of falling back to N0 relays |

### iroh 1.7.0 API notes verified for the gate

- **Tickets** live in `iroh-tickets` 1.0.0: `iroh_tickets::endpoint::EndpointTicket`
  with `new(EndpointAddr)`, `endpoint_addr()`, `Display`/`FromStr` via
  `iroh_tickets::Ticket`. `EndpointAddr { id: PublicKey, addrs: BTreeSet<TransportAddr> }`,
  where `TransportAddr` is `Relay(RelayUrl)`, `Ip(SocketAddr)` or `Custom`.
- **N0 preset** (`iroh::endpoint::presets::N0`): crypto provider from the
  enabled TLS feature (`tls-ring-ml-kem` is the default), `PkarrPublisher::n0_dns`,
  `PkarrResolver::n0_dns`, `DnsAddressLookup::n0_dns`, and
  `default_relay_mode()` = `RelayMode::Default`. Those four public relays are
  `use1-1.relay.n0.iroh.link.` (US East), `usw1-1.relay.n0.iroh.link.` (US
  West), `euc1-1.relay.n0.iroh.link.` (EU Central) and
  `aps1-1.relay.n0.iroh.link.` (Asia-Pacific, Singapore). Builder defaults add
  the portmapper (UPnP/PCP/NAT-PMP) and the default crate features enable
  `metrics`, `fast-apple-datapath`, `portmapper` and `tls-ring-ml-kem`. The
  public relays are free, rate-limited (limits unpublished) and have no SLA;
  none is in India.
- **Direct mode**: `Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)`
  plus `clear_address_lookup()` and `portmapper_config(PortmapperConfig::Disabled)`.
  The join ticket carries only direct IP addresses. `Endpoint::online()` would
  pend forever without relays, so `net` never calls it in direct mode; it uses
  `watch_addr()` (`Watcher::get`/`updated`) instead.
- **Relay swap**: `RelayMode::{Disabled, Default, Staging, Custom(RelayMap)}`;
  `RelayMode::custom(urls)` builds a custom map, and
  `Endpoint::builder(presets::N0).relay_mode(RelayMode::custom(...))` keeps the
  N0 lookup while replacing relays. `RelayOnly` uses the same builder with
  `clear_ip_transports()`, which makes the home relay the only transport.
- **Paths and RTT**: `Connection::paths() -> PathList` is a snapshot
  (`len`, `is_empty`, `iter`, `get`). `Path` exposes `id`, `remote_addr`,
  `local_addr`, `is_selected`, `is_ip`, `is_relay`, `stats` and `rtt() -> Duration`.
  `Connection::rtt(PathId)` and `Connection::paths_stream()`/`path_events()`
  exist for live updates. `net::Peer::paths()` copies `is_relay`, `is_selected`
  and `rtt` because `Path` borrows the connection.
- **Datagrams**: `Connection::send_datagram(Bytes)`,
  `read_datagram()`, `max_datagram_size() -> Option<usize>`. The maximum can
  change as path MTU is discovered (1351 → 1382 bytes on loopback), so callers
  read it before sending. `net` keeps the bytes opaque.
- **Streams**: `open_bi`/`accept_bi`; the peer only sees a new stream after the
  opener sends bytes, so the dialler sends the first control frame and the
  acceptor calls `accept_control` concurrently.

## Dependencies, licences and checks

- `Cargo.lock` package count: 207 → 483 (+276; includes platform- and
  wasm-specific crates for all targets). The `net` normal-dependency graph has
  252 unique name+version crates; direct dependencies are only `iroh`,
  `iroh-tickets` and `tokio`.
- New licences allowed in `deny.toml` (all permissive, with reasons recorded
  there): `BSD-3-Clause` (ed25519-dalek, curve25519-dalek, subtle, sha1_smol),
  `Unlicense` (pharos, async_io_stream, ws_stream_wasm; reachable only through
  wasm-only crates, public-domain dedication) and `CDLA-Permissive-2.0`
  (webpki-roots and webpki-root-certs root certificate data). `MPL-2.0` did not
  appear in the resolved graph, so it was not added. `cargo deny check` accepts
  every crate in the lock graph with these entries.
- `iroh 1.7.0` needs Rust 1.91+ and edition 2024; CI uses stable Rust.

Checks run on 21 Dec 2026 from the workspace root, all passing:

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets` | pass, no warnings |
| `cargo nextest run --workspace` | 457 passed, 0 failed, 7 skipped (the 4 ignored probes plus 3 existing ignored tests; no network) |
| `cargo test --workspace --doc` | pass (1 doctest in `net`) |
| `cargo deny check` | advisories ok, bans ok, licenses ok, sources ok (only duplicate-version warnings) |
| `cargo shear --deny-warnings` | pass, no issues |
| `typos` | pass, no findings |
| `cargo build --workspace --release` | pass |

Build impact on this machine: `cargo build --workspace --release` took 17.35 s
before the change and 34.94 s after (about +17.6 s, compiling the iroh graph
and `net`); `target/release/130r` was 7,722,176 bytes before and 7,722,096
bytes after (−80 bytes, effectively unchanged because `cli` does not link
`net` yet). No change to `.github/workflows/ci.yml` was needed: default CI
tests skip the ignored probes and the release build now also builds `net`.

### Linux and Windows

Not verified locally: only `aarch64-apple-darwin` is installed on this machine.
The crate uses no OS-specific APIs, and iroh uses rustls + ring (no system
OpenSSL), so no extra system package is expected. The CI matrix
(`ubuntu-latest`, `windows-latest`) must confirm compilation and default tests
for both; the ignored probes stay skipped there.

## Still unverified or pending

- A real internet race between two machines on different networks (including
  holepunching upgrades from relay to direct and NAT traversal) has not been
  run; the relayed path was verified with two local endpoints whose only
  transport was the N0 public relay.
- The N0 DNS/Pkarr address lookup path was verified from the iroh 1.7.0
  source/docs only; probes dial tickets that already carry the relay URL or
  direct addresses, so lookup by endpoint id alone is not exercised yet.
- Linux and Windows builds were not run here (see above).
- `RaceSession` host loop, wire protocol, lobby and UI are later work.
