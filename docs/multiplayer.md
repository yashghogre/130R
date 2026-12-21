# Multiplayer: iroh transport gate and measurements

Multiplayer in 130R is host-authoritative live racing for 2–8 human players over
iroh 1.7.0. The architecture decision is
[ADR 0003](adr/0003-host-authoritative-multiplayer.md). This page records the
gate measurements that let game code depend on iroh, how to run the real-socket
probes, and what is still unverified. Protocol, lobby and UI details arrive with
the later multiplayer work.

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

There is no game protocol, lobby logic or UI in `crates/net` yet.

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
