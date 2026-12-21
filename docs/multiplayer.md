# Multiplayer: iroh transport gate and measurements

Multiplayer in 130R is host-authoritative live racing for 2–8 human players over
iroh 1.7.0. The architecture decision is
[ADR 0003](adr/0003-host-authoritative-multiplayer.md). This page records the
gate measurements that let game code depend on iroh, how to run the real-socket
probes, what is still unverified, and the transport-agnostic protocol, codec,
lobby and host/client loops added on top of the transport skeleton. Ticket 36
added the real iroh `IrohTransport` backend and the path-info accessors; ticket
37 added the Multiplayer screens and shared live race flow; ticket 40 wires
the real transport into those screens (runtime, Connection row, live path tags
and the CLI probes below). Own-car prediction is ticket 38 and the final
docs/scope pass is ticket 39.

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

## The `net` crate skeleton and the iroh transport

`crates/net` is the only crate that will own sockets, QUIC streams and
async runtime use. It is `#![forbid(unsafe_code)]`, inherits workspace lints and
takes `iroh`, `iroh-tickets` and `tokio` from `[workspace.dependencies]` with
exact pins. It starts no thread and no tokio runtime of its own; the caller
(`cli`, from ticket 37 on) supplies a tokio runtime and drives the async methods
(see ADR 0003). Ticket 36 added `IrohTransport` (below), the real
`NetTransport` backend for the loops.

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
| `IrohTransport` | synchronous `NetTransport` handle over a real iroh endpoint; `bind_host`/`bind_client`, `wait_join_info`, `join_info`, `endpoint_id`, `shutdown` |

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
`max_datagram_size()`, `path_info(conn)` and `close(now, conn, reason)`. `poll`
yields `TransportEvent::{Connected, Closed, Control, Datagram}` with an opaque
`ConnId`. `InMemoryNetwork` implements it deterministically (virtual clock,
per-client `NetworkProfile` with latency, jitter, loss, reorder, duplicate and
handshake delay, seeded RNG) and keeps the default `path_info` = `None`.
`IrohTransport` implements the same interface over real iroh 1.7.0 endpoints
(below); its driver tasks run on the CLI-owned tokio runtime and its `poll`
never blocks.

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
  Option<SnapshotFrame>`, `latest_snapshot()`, `final_snapshot()`,
  `player_path(seat) -> Option<PathInfo>`.
- `ClientSession::new(Box<dyn NetTransport>, ClientConfig)`: ticket, app
  version, name, initial choice, input period and margin. `poll(now,
  local_input_sampler) -> Vec<ClientEvent>` performs the dial/handshake,
  clock sync, fixed-rate input sampling, datagram sending, host-lost timer and
  returns `ClientEvent`s (`Connected`, `Rejected`, `Joined`, `Lobby`,
  `Started`, `RaceOver`, `HostLost`, `Bye`, `Disconnected`). Commands:
  `set_choice(now, PlayerChoice)`, `set_ready(now, ready)`, `leave(now, reason)`.
  Views: `phase()`, `seat()`, `lobby()`, `rtt_ms()`, `result()`,
  `latest_snapshot()`, `frame(now)`, `host_app_version()`,
  `host_path() -> Option<PathInfo>`. A transport `Closed` event before
  `Connected` (a failed async dial) puts the client in `Closed` and emits
  `Disconnected`.
- Both loops are non-blocking and start no thread or runtime; the CLI frame
  loop passes the elapsed `Duration` and a sampler closure that returns the
  current canonical `ActionState` (held keys plus any one-shot bits for that
  sample). The sampler is called only when a sample block is due, never on
  every render call.

### `IrohTransport`: real iroh backend

`crates/net/src/iroh_transport.rs` implements `NetTransport` over iroh 1.7.0
with ALPN `130r/mp/1`. Protocol messages still contain no iroh types: the
sessions only see `NetTransport`, `ConnId`, `TransportEvent` and `PathInfo`.

| Item | Behaviour |
| --- | --- |
| `IrohTransport::bind_host(config).await` | Binds a listening endpoint with `TransportConfig` (`relay` + optional `bind_addr`) and spawns its driver on the current tokio runtime. Must be called inside the caller-owned tokio runtime (`runtime.block_on(...)` or a task); outside one it returns `NetError::Bind` instead of panicking. |
| `IrohTransport::bind_client(config).await` | Binds a client endpoint and driver; no connection until `NetTransport::dial`. |
| `wait_join_info(timeout).await` / `join_info()` | Host ticket as `JoinInfo`. Direct returns immediately (77 chars for loopback); `Public`/`Custom` wait for a home relay (218 chars measured on `Public`); `RelayOnly` 122 chars. Never calls `Endpoint::online()`. |
| `endpoint_id()` | This endpoint's identifier. |
| `shutdown(self).await` | Drops the command sender (the driver sees the closed channel), waits up to 10 s for the driver to finish `Endpoint::close()`. |
| `NetTransport::dial(ticket)` | Client only. Parses with `JoinInfo::parse`; a malformed ticket returns `NetError::JoinInfo` (plain message, input never echoed). The async `Endpoint::connect` runs in the driver with a 15 s timeout; success emits `Connected(conn)`, failure or timeout emits `Closed(conn)` so `ClientSession` reports `Disconnected`. |
| `NetTransport::poll(now, events)` | Drains ready events with `try_recv`; never blocks. |
| `NetTransport::send_control(now, conn, payload)` | Queues one reliable frame (4-byte big-endian length + payload, same framing as `ControlStream`; transport cap 64 KiB, codec caps 1 KiB control / 8 KiB results). The per-connection writer task writes frames in order. |
| `NetTransport::send_datagram(now, conn, payload)` | Checks the payload against that connection's live `Connection::max_datagram_size()` and queues an unreliable QUIC datagram. |
| `max_datagram_size()` | Smallest live `Connection::max_datagram_size()` across open connections, or 1200 B (QUIC datagram minimum guarantee) before any connection exists. Measured 1162 B at first send and up to 1414 B after path MTU discovery in the loopback runs below. |
| `path_info(conn)` | Reads `Connection::paths()` on demand and returns the selected path as `PathInfo { is_relay, is_selected, rtt }`; `None` for unknown connections or while no path is selected yet. |
| `close(now, conn, reason)` | Removes the slot and queues a close behind already queued control frames. The writer finishes the stream, then waits up to 3 s for the peer to read to EOF and close its side (so our connection close cannot drop an unread final `Reject`/`Bye`), then closes the connection with `reason`. If the queue is full it closes immediately. |

**Runtime ownership and CLI wiring (tickets 37 and 40).** `net` creates no
thread and no tokio runtime: `bind_host`/`bind_client` spawn only tasks on the
caller's runtime via `tokio::runtime::Handle::try_current()`. The CLI owns the
runtime (ADR 0003) in `MpRuntime` (`crates/cli/src/multiplayer.rs`):

- `MpRuntime::new()` builds a **one-worker multi-thread** tokio runtime with
  I/O and timers enabled (`Builder::new_multi_thread().worker_threads(1)
  .enable_all()`; `crates/cli` enables tokio's `rt-multi-thread` and `net`
  features). The worker thread runs the iroh driver and connection tasks while
  the CLI frame loop keeps polling `HostSession`/`ClientSession` synchronously,
  so a live race, lobby or dial needs no await in the render loop.
- The runtime is created when Multiplayer opens from the main menu and dropped
  when the app leaves Multiplayer for the main menu or quits. It stays alive
  while a live race runs and while the app returns to the Multiplayer hub after
  a lobby or race. `crates/cli/src/multiplayer.rs` is the only place a
  transport is constructed.
- `create_host_link(&runtime, HostConnection)` runs
  `IrohTransport::bind_host(config)` and then `wait_join_info(5 s)` inside
  `runtime.block_on`, and returns the ticket string plus `PathReporter::real()`.
  A bind error or join-info timeout returns a plain inline message on Host
  setup (`No relay answered within 5 s. Check your internet connection, or
  pick Direct (LAN or VPN).`); the endpoint is dropped and closes in the driver
  task in the background. Blocking the UI thread during those two awaits is
  bounded by the 5 s timeout (Direct returns in milliseconds; N0 Online
  measured about 0.5–1.0 s here).
- `create_client_link(&runtime)` runs `IrohTransport::bind_client(config)`
  inside `runtime.block_on` and returns `PathReporter::real()`;
  `ClientSession::new` dials the already validated ticket through the
  transport. Config/bind errors show inline on Join race.
- Shutdown is bounded: every path that closes Multiplayer drops the session
  (sending `Bye` first on leave) before calling `MpRuntime::shutdown()`, which
  keeps the runtime alive for a 300 ms grace so queued final control frames
  flush and the driver's `Endpoint::close()` can finish, then drops the
  runtime (stopping the worker thread and cancelling any remaining task).
  Ctrl-C from a lobby runs the same leave + shutdown path; a panic unwinds
  `App`, dropping `mp` before `mp_runtime`.
- The debug-build in-memory test transport (`130R_MP_TEST=host|client`) is
  chosen before any runtime work, so default tests never open a socket.

Connection mode is picked on the Host setup screen (row `Connection`):

| Setting | Effect |
| --- | --- |
| `Online (relay fallback)` (default) | `RelayChoice::Public`: N0 public relays plus DNS/Pkarr lookup, direct paths preferred. The ticket is long (measured 218–252 chars) and includes a home relay. |
| `Direct (LAN or VPN)` | `RelayChoice::Direct`: relays off, no address lookup, ticket carries direct addresses only (measured 144 chars on this machine, 77–144 depending on interfaces). Direct clients paste the ticket into the same Join race field; the client endpoint stays `Public` (or custom below), which can dial both ticket kinds. |
| `130R_MP_RELAY_URL=https://relay.example` | Both Online hosts and clients use `RelayChoice::custom(url)` (`RelayChoice::Custom(vec![url])`), keeping N0 address lookup and direct paths with a self-hosted `iroh-relay`. Direct mode ignores the variable. An invalid URL shows `130R_MP_RELAY_URL is not a valid relay URL (expected https://host).` inline. |

The side card explains the selected mode and both cards fit the 80×24 narrow
layout with the footer hints. `PathReporter` is now a small concrete adapter,
not a separate store of path state: `host_path(&HostSession, seat)` calls
`HostSession::player_path(seat)` and `client_path(&ClientSession)` calls
`ClientSession::host_path()`, mapping `PathInfo { is_relay, .. }` to
`LinkPath::Relayed` when `is_relay` and `LinkPath::Direct` otherwise. Host
lobby rows and the host's live HUD (seat with the highest client ping) use
`player_path`; the client lobby, its link tag and HUD use `host_path`. A
client lobby shows the path only on its own row (it knows no other client's
path); the host's own lobby row shows `-`. Before a selected path exists, or
with the in-memory transport and `130R_MP_TEST_PATH` unset, the tag falls back
to the ping/pong RTT only (`8 ms`), or `DIRECT -- ms` / `RELAY -- ms` when the
path is known before the first RTT sample. Debug builds keep
`130R_MP_TEST_PATH=direct|relay` as the simulated override.

After setup, the render loop only calls `HostSession::poll` /
`ClientSession::poll` with the monotonic `Duration`; the driver and
per-connection tasks move bytes asynchronously on the runtime. `Direct` is
`TransportConfig::direct()` (`RelayChoice::Direct`, no bind address);
`Public` is `TransportConfig::default()`; `Custom(vec![relay_url])` keeps N0
lookup with a self-hosted relay; `RelayOnly` keeps N0 relays with IP transports
disabled (probe use).

**Queues, limits and lifecycle.** The event queue is a bounded channel
(1024 events). When the caller stops polling, driver sends suspend and QUIC
flow control presses back on the peer instead of growing memory; each
connection's outbound command queue holds 256 frames and `send_control` /
`send_datagram` return `NetError` when it is full. A host emits `Connected`
after the QUIC handshake and once the peer has opened its control stream
(10 s handshake limit, 10 s stream-open limit); silent peers therefore never
reach `HostSession` and its own pending cap / 3 s `Hello` timeout still apply
to every `Connected` peer. A received EOF or connection error emits exactly
one `Closed(conn)`; a local `close` does not echo `Closed` back. Dropping the
transport handle closes the command channel and the driver closes its
endpoint; `shutdown(self).await` waits for that cleanup (endpoint close waits
for QUIC draining, usually quickly and up to the ~3 s probe timeout for an
unclean peer). Final control frames (`Reject`, `Bye { HostLeft }`, `Bye
{ Kicked }`) are flushed before the connection closes, so keep the runtime
alive briefly after `leave`; the probe below confirms both clients receive
`Bye { HostLeft }` and then the transport `Closed` event. No ticket is logged
by `net` (`JoinInfo`'s `Debug` is redacted) and the probe prints only ticket
length, relay count and address count.

**Path info for the lobby and HUD (ticket 37).** `NetTransport::path_info`
defaults to `None` (the in-memory transport keeps that default). The sessions
surface it on demand, so it follows path changes (for example a relay path
becoming direct):

- `HostSession::player_path(seat: u8) -> Option<PathInfo>`: the selected path
  for a seated client; `None` for the host's own seat 0, absent seats, and
  in-memory transports.
- `ClientSession::host_path() -> Option<PathInfo>`: the selected path to the
  host once connected with a path-reporting transport; `None` before
  `Connected` or with the in-memory transport.

`PathInfo { is_relay, is_selected, rtt }` gives everything for the
`DIRECT n ms` / `RELAY n ms` label, for example:

```rust,ignore
let Some(path) = session.host_path() else { /* show nothing yet */ };
let kind = if path.is_relay { "RELAY" } else { "DIRECT" };
let label = format!("{kind} {} ms", path.rtt.as_millis());
```

The path RTT comes from iroh's path statistics (`Connection::paths()`), while
`ClientSession::rtt_ms()` and lobby `Player.ping_ms` remain the application
`Ping`/`Pong` estimates (useful as a fallback when a transport has no path
stats). The path may be briefly `None` right after `Connected` until the first
selected path exists. The relayed probe showed the path RTT rising from about
0.3 s to 1.4-2.6 s during a run, while `ping_ms` rose to 2-3.4 s in the most
loaded run; both are display values, and the host returns to authoritative
simulation regardless.

#### Measured real-transport numbers (21 Dec 2026, aarch64 macOS)

All three full-flow runs used host + 2 real clients (3 cars), Direct/Public on
loopback or `RelayOnly` through the N0 public relay, with a debug-build
final-lap sprint so the racing phase lasted a few seconds of real time:

| Measurement | Direct loopback | N0 `Public` loopback | N0 `RelayOnly` (Singapore relay) |
| --- | --- | --- | --- |
| Ticket | 77 chars, 0 relays, 1 IP | 218 chars, 1 relay, 4 IPs | 122 chars, 1 relay, 0 IPs |
| Host bind | 4.6-13.7 ms | 4.8-8.8 ms | 4.1-7.6 ms |
| Join ticket ready | 17-82 us | 0.47-0.92 s | 1.45-1.57 s |
| Client binds (each) | 3.3-4.6 ms | 4.9-6.3 ms | 6.7-8.7 ms |
| Dial + join to host lobby | ~19-23 ms | ~27-29 ms | 1.18-2.36 s |
| Race started after epoch | ~21-26 ms | ~30-40 ms | 1.30-2.67 s |
| Race finished after epoch | 3.42-3.43 s | 3.43-3.44 s | 6.46-6.94 s |
| Selected path | `is_relay=false`, RTT 0.4-4.1 ms | `is_relay=false`, RTT 0.5-6.8 ms | `is_relay=true`, RTT 0.26-1.74 s (host) / 0.4-2.58 s (client) |
| Host `PlayerPing` (`Ping`/`Pong`) | 4-8 ms | 4-30 ms | 261-3424 ms |
| `max_datagram_size` observed | 1162 B first send, up to 1414 B | up to 1414 B | up to 1414 B |
| Snapshots sent (2 clients) | 116, largest 319 B | 116, largest 319 B | 116, largest 319 B |
| Input frames per client | 365, largest 156-164 B | 363-364, largest 164-183 B | 468-599, largest 809 B |
| Host leave `Bye { HostLeft }` + `Closed` | delivered to both clients | delivered to both clients | delivered to both clients |

Raw transport probe (host + client endpoints, `TransportConfig::direct()`
loopback): host bind 4.1-13.7 ms, QUIC handshake to first control frame
9.8-15.4 ms, datagram payload of full `max_datagram_size` 1162 B arrived
intact, an oversized datagram was rejected before queueing, `path_info` was
`is_relay=false` with RTT 0.6-1.7 ms, and `NetTransport::close` delivered the
queued final control frame and then the peer's `Closed` event in 4.1-5.4 ms;
`shutdown` of both endpoints returned within the 20 s probe timeout. The
809 B relayed input frame is close to the 808 B in-memory measurement and
under the 1024 B codec cap; it still fits the 1288 B relay limit recorded at
the gate and the 1414 B observed here. Snapshot and input sizes stay well
under every observed datagram limit, so no fragmentation or stream fallback
is needed.

**Real-socket test gating (ADR 0003 exception).** STYLEGUIDE says tests never
touch the network; ADR 0003 records the explicit exception. Default
`cargo nextest run --workspace` stays offline: the real-socket tests in
`crates/net/tests/transport_probe.rs` and
`crates/net/tests/iroh_transport_probe.rs` are `#[ignore]` and also return
early unless `130R_NET_PROBE=1` is set. `iroh_transport_direct_control_datagram_and_shutdown`
and `iroh_transport_direct_loopback_full_flow` use loopback UDP only;
`iroh_transport_n0_public_loopback_full_flow` and
`iroh_transport_n0_relay_only_full_flow` contact the N0 relays and need
internet. Unit tests for ticket parsing/redaction and the selected-path
mapping stay offline.

**CLI real-transport probes (ticket 40).** Three `#[ignore]` tests follow the
same `130R_NET_PROBE=1` gate and run on demand; default CI skips them:

- `crates/cli/src/multiplayer.rs`
  `real_transport_direct_lobby_race_results_and_path_tags` (Direct UDP on this
  machine, no internet) and
  `real_transport_online_n0_lobby_race_results_and_path_tags` (N0 `Public`,
  needs internet) call `MpRuntime::new()`, `create_host_link` and
  `create_client_link`, drive host and client sessions through lobby → ready →
  the same final-lap diagnostic race setup → final snapshots, check the
  selected path and HUD tag, then leave and run `MpRuntime::shutdown`. Run
  both with:
  `env 130R_NET_PROBE=1 cargo test -p cli --bin 130r real_transport_ -- --ignored --nocapture`
- `crates/cli/tests/terminal.rs`
  `multiplayer_two_process_real_direct_host_and_client_reach_results` spawns
  two real `130r` processes in 80×24 PTYs with `130R_MP_FAST_START=1`, picks
  `Direct (LAN or VPN)` on Host setup, reads the wrapped ticket from the host
  lobby screen, pastes it into Join race, readies, starts, finishes and checks
  both results screens and clean exit. Run:
  `env 130R_NET_PROBE=1 cargo test -p cli --test terminal multiplayer_two_process_real_direct -- --ignored --nocapture`

#### Measured CLI real-transport runs (21 Dec 2026, debug build, aarch64 macOS)

| Run (two runs each) | Ticket | Bind + ticket | Joined | Race started | Finished | Shutdown | Total | Path / tag |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| In-process Direct (CLI seam, all-interface bind) | 144 chars | 18.9–30.8 ms | 60.5–62.5 ms | 63.2–65.8 ms | 979.4–981.6 ms | 302.3–305.1 ms | 1284.2–1284.6 ms | Direct, `DIRECT 3–5 ms` |
| In-process Online N0 (same machine) | 218 chars | 476.8–1018.5 ms | 504.0–1050.8 ms | 506.7–1054.0 ms | 1422.6–1972.3 ms | 303.0–305.4 ms | 1725.7–2277.9 ms | Direct selected, `DIRECT 5–6 ms` |
| Two-process PTY Direct | 144 chars | host lobby 13 ms | 139–141 ms | 352–361 ms | 1417–1429 ms | — | 2126–2149 ms (to both `q` exits) | Direct, client lobby tag `DIRECT 26–27 ms` |

- Timings vary with machine, load and relay; the ranges cover two runs each.
  `Joined` is from before host Enter to the client lobby screen (the
  two-process figure includes spawning and navigating the second `130r`).
- The CLI binds all interfaces (`bind_addr: None`), so its Direct ticket lists
  every local address (144 chars here) rather than the 77-char loopback-only
  probe ticket.
- `Shutdown` is the fixed 300 ms grace plus runtime drop, measured at about
  305 ms; the two PTY processes exited 0 with the terminal restored, and the
  in-process probe matched host and client final orders with no hang.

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

The numbers above come from the deterministic in-memory network only. The
real-transport measurements are in the `IrohTransport` section above; the CLI
real-transport runs are recorded below the real-socket gating section.

## Running the probes

Default tests and CI never open a socket: the four integration probes in
`crates/net/tests/transport_probe.rs` and the four in
`crates/net/tests/iroh_transport_probe.rs` are `#[ignore]` and also return
early unless `130R_NET_PROBE=1` is set. They close every endpoint before
exiting and never print a ticket (only its length).

```sh
# All eight probes (loopback, custom-relay hook, N0 public, N0 relayed)
env 130R_NET_PROBE=1 cargo nextest run -p net --run-ignored only --no-capture

# Same with cargo test (one binary per file)
env 130R_NET_PROBE=1 cargo test -p net --test transport_probe -- --ignored --nocapture --test-threads=1
env 130R_NET_PROBE=1 cargo test -p net --test iroh_transport_probe -- --ignored --nocapture --test-threads=1

# One probe by name
env 130R_NET_PROBE=1 cargo test -p net --test transport_probe direct_probe -- --ignored --nocapture
env 130R_NET_PROBE=1 cargo nextest run -p net --run-ignored only -E 'test(iroh_transport_direct_loopback_full_flow)' --no-capture
```

`direct_probe_*`, `custom_relay_probe_*`,
`iroh_transport_direct_control_datagram_and_shutdown` and
`iroh_transport_direct_loopback_full_flow` work offline (loopback or an
unreachable local relay URL). The `n0_*` probes and
`iroh_transport_n0_*_full_flow` need internet access to the N0 public relays.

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
  run; the relayed full-flow probe and the relayed gate probe both used two
  local endpoints whose only transport was the N0 public relay. Path selection
  moving from relayed to direct on live upgrade was not probed.
- The N0 DNS/Pkarr address lookup path was verified from the iroh 1.7.0
  source/docs only; tickets in the probes already carry the relay URL or
  direct addresses, so lookup by endpoint id alone is not exercised yet.
- `RelayChoice::Custom` is covered by the bind/timeout probe only (an
  unreachable local relay URL never falls back to N0); a full race through a
  self-hosted `iroh-relay` has not been run.
- The full-flow probes use 3 players (host + 2 clients) over real endpoints;
  8-player races over a real transport were not run (8-player snapshot sizes
  and logic are covered by the offline tests and the in-memory network).
  Host-side pending-cap/kick/rate-limit paths over real sockets rely on the
  same `HostSession` logic verified in-memory plus the real `Connected` /
  `Control` / `Closed` delivery shown by the probes.
- Linux and Windows builds were not run here (see above).
- CLI transport wiring and own-car prediction were verified on this machine by
  the in-process/non-socket probes and the two-process PTY race (Direct). Still
  not run through the CLI: a relayed selected path (both local CLI runs chose
  Direct; the relayed path itself is covered by the net probes), `Bye`
  delivery from the CLI over a relayed path, `130R_MP_RELAY_URL` against a
  live self-hosted `iroh-relay`, more than two real CLI processes, and
  prediction over a real network transport (prediction tests use the in-memory
  simulated network). Ticket 39 still owns the final docs/scope pass.

## Own-car prediction, reconciliation and host fairness

Added in ticket 38 on top of the transport, protocol and Multiplayer screens.
The host stays the single referee: snapshots remain the only source for other
cars, order, gaps, positions, penalties, notices, flags, DNF, finish times and
race timing. A client with prediction enabled draws and drives **its own car**
from a locally predicted production `Session` so a key press changes the
predicted car within one input block and the next rendered frame regardless of
round-trip time.

### Exact checkpoint export and restore (engine)

`engine::CarStateCheckpoint`, `CarCheckpoint`, `DriverInputCheckpoint`,
`DriveSimCheckpoint`, `SessionCheckpoint` and `HumanCarState` are plain public
field structs. Engine `export_*` / `restore_*` methods destructure and rebuild
their source structs exhaustively, so a new mutable engine field fails to
compile until it is carried. `net::codec` maps every checkpoint field
exhaustively too.

- Carried: all mutable `CarState` fields including the private reverse-hold
  timer, `Car` fields (grip scale, Compound, Weather preset, Tyre wear, Aero
  damage, launch bog/wheelspin timers), `DriverInput` ramps, `DriveSim` config
  and state, `Session` pit/overtake/MFD/sector/timing/grid state, the human
  launch state and race-control penalty/detector state.
- Rebuilt locally, never sent: immutable `TrackGeometry` (loaded from the local
  circuit pack), fixed `CarParams` (`spec_2026()`), and seat/lobby choices.
- Deliberately not in the checkpoint: `lap_trace` / `best_trace` (derived
  timing history for the live delta readout; they never steer physics or rules)
  and a Time Trial Ghost replay (`export_checkpoint` returns `None` when a
  Ghost is attached; live races never attach one). The traces are large
  (preallocated up to 120,000 samples × 16 bytes = 1.92 MB each; about 0.64 MB
  per 80 s lap per trace at 500 Hz), which would break the one-datagram
  checkpoint budget while carrying no simulation state. The predicted HUD
  takes lap/sector/delta timing from host snapshots, and
  `restore_checkpoint` clears the local traces.
- Restoring recomputes the cached state hash and keeps the local track pack.
  A headless replay test (`crates/engine/tests/prediction_checkpoint.rs`)
  checkpoints a live human car at tick 300, restores it on a fresh session and
  replays 200 scripted ticks of throttle, steering, braking and reset: every
  checkpoint field, `Session::state_hash()`, `history_hash()` and every
  `SessionSnapshot` field except the trace-derived `delta_ms` match the host
  car exactly. `RaceSession::restore_human_state` rebuilds the car in a fresh
  race; the ticket 34 `HumanCheckpoint` / `restore_human` seam still works.

### Checkpoint transport

A new `Checkpoint { seat, tick, state }` message (kind 12) travels host-to-
client on the unreliable datagram channel alongside each 20 Hz `Snapshot` (and
at race tick 0 with `Start`). The protocol version stays 1: old clients ignore
the unknown datagram kind, and new clients against old hosts simply receive no
checkpoints and stay on host snapshots.

| Item | Measured value |
| --- | --- |
| `Checkpoint` bytes, real host state, 2-8 humans (own car only) | 558 bytes (same for 2-8 cars) |
| `Checkpoint` sentinel values (every optional field set to maximum) | 645 bytes |
| Codec cap (`MAX_CHECKPOINT_BYTES`) | 1024 bytes |
| Smallest measured datagram limits | 1162 B first send, 1288 B relay, 1351 B direct |
| Rate | 20 Hz per connected client (every 25 engine ticks, one host snapshot event); 11.2 KB/s per client; ~78 KB/s checkpoints for 8 humans |
| Loss handling | unreliable; a lost checkpoint is replaced 50 ms later, duplicates/stale/out-of-order ticks are ignored, and a checkpoint older than the 512-tick (1.024 s) input history is skipped instead of freezing |

Decoding validates cap, protocol version, seat, tick, every enum/index, finite
floats bounded to `±1e9`, gear `-1..=8`, differential/brake-migration limits,
substeps `1..=64`, lap/sector/penalty times and trailing bytes; malformed,
truncated or NaN checkpoints return `ProtocolError` and never panic.

### Client prediction

`ClientSession::enable_prediction(track)` supplies the local circuit pack
(`cli` calls it in `race_ui::run_live_client`); without that call a client
keeps drawing host snapshots exactly as before. When `Start` arrives the client
builds a local production `Session` from the track pack, `Start.start_tick`
seed/config/Weather preset and its own seat's scheme, calibration and starting
Compound (fixed 4 substeps, matching the host).

- The client keeps its own sampled input blocks for the last 512 ticks (1.024 s)
  and the newest host checkpoint per seat. Checkpoints before the first Racing
  snapshot tick are not used (pre-start/lights launch rules stay host truth).
- Each poll it restores the latest checkpoint at host engine tick `C` and
  replays its recorded own inputs for ticks `C+1..` through the same
  `Session::tick` path (assists, pedals, auto gearbox, pit rules, energy,
  tyres). The predicted present is `estimated host engine tick + input lead - 1
  tick` (the 1-tick margin keeps the next tick known for interpolation);
  predicted per-tick snapshots are kept in a bounded 128-tick ring and the
  rendered pose is interpolated between adjacent predicted ticks. Predicted
  ticks advance smoothly with the client's estimated host clock at any frame
  rate.
- `ClientSession::frame(now)` returns an overlay of the same host snapshot pair
  used for remote cars: `RaceSnapshot::player` and the viewer's own
  `RaceCarSnapshot` (pose, steering, speed, gear, Compound, Tyre wear, Aero
  mode/damage, wheelspin/lock) carry the predicted state, while every other car
  keeps host interpolation. Lap/last/best/sector/delta timing, race clock,
  order, positions, gaps, penalties/notices, flags, DNF, finish times and pit
  stop counts stay host truth. Both Textmode and the 3D view read the same
  `RaceSource::frame`; HUD, pedal bars and engine audio read
  `frame.current.player`, and 3D own-car pose/flaps read the predicted own
  entry (the overlay sets identical predicted values in both `prev` and
  `current` for the own car so the shared interpolator returns the predicted
  pose).
- Predicted reaction measured at 100 ms RTT + 5 ms jitter + reorder/duplicate
  + 4% loss, polling every 2 ms: throttle visibly changes the predicted own car
  after **5 ticks (10 ms)**; the input-sampling block is 8 ms, so this is one
  input block plus the next tick, independent of RTT. In the CLI/CPU probe the
  first own-car change appeared within 12 ms. Run without prediction, the same
  input is only visible after the host applies it (74 ms at 100 ms RTT).
- `ClientSession::prediction_stats()` exposes rebases, correction counts/sizes,
  residual offset, base/predicted tick and simulated tick count;
  `predicted_snapshot_at(tick)` returns a recent predicted snapshot for
  diagnostics and tests.

### Reconciliation and cleanup

Every accepted host checkpoint rebases the predicted session to host truth and
re-replays the remaining unacked inputs, so contacts, walls, penalties, pit
events and drift converge to the host instead of accumulating. The predicted
physics state snaps to the checkpoint immediately; only the rendered own-car
pose is corrected:

- Correction <= 4.0 m and <= 0.5 rad: the difference between the previously
  rendered predicted pose and the new predicted pose is stored as a visual
  offset `(x, z, yaw)` and decays exponentially with a 50 ms time constant
  (about 3-5 frames at 60 Hz), so the car blends to the corrected line instead
  of teleporting or flickering.
- Larger corrections (teleport, reset, large wall/contact jump): the offset is
  dropped and the pose snaps to the new authoritative predicted pose.
- Measured at 100 ms RTT + jitter + 4% loss: an injected gentle car-to-car
  contact produced smoothed corrections with a **maximum 0.168 m** offset and
  a residual below 0.001 m within the run; the predicted car kept moving and,
  once settled, matched host truth exactly for 36 compared recent ticks. A
  150 m host-side teleport snapped once instead of blending and the car kept
  racing. Host penalty notices still reach the client HUD from snapshots.
- Bounds: one pending checkpoint (newest tick only), 512-tick input history,
  128-tick predicted snapshot ring, 4 pose fields. Leave, `Bye`, `RaceOver` and
  host-lost clear the predicted session, input history, ring, offsets and
  stats. While the host is silent the predicted car keeps moving on recorded
  inputs (no freeze); after the existing 3 s host-lost timeout the client emits
  `HostLost` and drops prediction. Quick Race/local races and host local state
  never run any prediction code (`HostSession` has no prediction path;
  `ClientSession::prediction_stats()` stays `None` without
  `enable_prediction`).

### Optional host input delay

`HostConfig::host_input_delay: HostInputDelay` is the host fairness control;
set it where the host session is constructed (`Auto` for RTT-matched delay, or
a fixed `Ticks(n)`); no environment variable is read by `net`:

- `HostInputDelay::Off` (the **default**): no added delay; existing live-race
  behaviour and Quick Race/local play are unchanged.
- `HostInputDelay::Ticks(n)`: fixed delay of `n` 500 Hz ticks (2 ms each),
  capped at 160 ticks (320 ms).
- `HostInputDelay::Auto`: resolved when `start_race` is called to the largest
  input lead among connected clients, using the same formula as the client's
  input lead: `ceil(RTT/2 in ticks) + input period + default margin (4 ticks)`,
  capped at 160 ticks. Each client's RTT comes from the lobby's measured
  `ping_ms`; a client without a ping yet counts as the default 100 ms assumed
  RTT. `HostSession::recommended_host_input_delay_ticks()` exposes this value
  before the start and `host_input_delay_ticks()` returns the resolved delay
  during the race.

The host still samples its own input on the same fixed period timer; with a
delay it schedules the sampled full action at the first tick `sample_tick +
delay` and held-bit repeats for the rest of the block, exactly the timing a
client's `InputFrame` block gets. One-shot bits are still only on the first
tick and are never repeated.

Measured at simulated 100 ms RTT (`crates/net/tests/multiplayer.rs`, virtual
clock, 2 ms ticks):

| Case | Host authoritative reaction | Guest authoritative reaction | Guest predicted reaction |
| --- | --- | --- | --- |
| Host delay `Off` | 2 ms | 74 ms | 12 ms |
| Host delay `Auto` (resolved 33 ticks = 66 ms) | 68 ms | 74 ms | 12 ms |
| Host delay `Ticks(33)` | 68 ms (same as Auto within 1 tick) | 74 ms | 12 ms |

With `Auto`, host and guest authoritative input latency differ by less than one
input sampling period (8 ms); with `Off` the host has a 72 ms head start at
100 ms RTT.

### CLI integration and measured CPU

`race_ui::run_live_client` enables prediction on the remote `ClientSession`
with the already loaded local track pack before entering the shared race loop;
Textmode and the 3D view both read the predicted own-car state through the same
`RaceSource` frame, and leave/host-lost paths clear it. Measured client
`RaceSource::step` + `frame` CPU per 16 ms frame (in-memory transport, one
client, release build): **0.9 µs** without prediction (plain host snapshots)
and **481.9 µs** with prediction over 250 measured frames (3,339 predicted
`Session::tick` calls including checkpoint rebase replays, about 3% of the
16 ms 60 fps budget; debug-build test 13.7 µs vs 519.3 µs). The prediction
cost includes the predicted physics replay and snapshot recording in the
optimized engine; the full Textmode terminal redraw and 3D GPU/terminal frame
time were not measured headlessly because they need a terminal/GPU session.

Tests added for this work: engine checkpoint replay (`prediction_checkpoint.rs`)
and in `crates/net/tests/multiplayer.rs`: checkpoint codec round-trip/size and
exact host-state match, malformed checkpoint rejection, reaction at 100 ms RTT
+ jitter/loss, convergence to host checkpoints when inputs settle, bounded
smoothed contact correction plus large-correction snap, host delay Off/Auto/
Ticks comparison, predicted final-sprint classification with prediction
cleanup, no-prediction fallback, and host-lost cleanup; CLI tests in
`race_source.rs` cover predicted own-car/HUD overlay, leave/host-lost cleanup
and the measured frame CPU.
