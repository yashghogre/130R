//! Real-socket full-flow probes for [`net::IrohTransport`].
//!
//! Ignored by default so offline CI never opens a socket. Run them with
//! `130R_NET_PROBE=1`:
//!
//! ```text
//! 130R_NET_PROBE=1 cargo nextest run -p net --run-ignored only --no-capture
//! ```
//!
//! `iroh_transport_direct_loopback_full_flow` uses loopback UDP only and works
//! offline. `iroh_transport_n0_public_loopback_full_flow` and
//! `iroh_transport_n0_relay_only_full_flow` contact the public N0 relays and
//! need internet access.

#![allow(clippy::unwrap_used, reason = "probe tests assert with unwrap")]

use std::cell::RefCell;
use std::net::SocketAddr;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use engine::car::{Compound, WeatherPreset};
use engine::input::ActionState;
use engine::log::TrackId;
use engine::race::{RaceDistance, RacePhase, RaceSnapshot};
use engine::track::{TrackGeometry, TrackPack};
use net::{
    ByeReason, ClientConfig, ClientEvent, ClientPhase, ClientSession, ConnId, HostConfig,
    HostEvent, HostPhase, HostSession, IrohTransport, LobbyConfig, Message, NetError, NetTransport,
    PathInfo, RelayChoice, TransportConfig, TransportEvent, decode_message,
};
use tokio::runtime::Runtime;

const PROBE_ENV: &str = "130R_NET_PROBE";

fn probe_enabled() -> bool {
    std::env::var(PROBE_ENV).is_ok_and(|value| value == "1")
}

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn load_track(name: &str) -> TrackGeometry {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../data/tracks/{name}.json"));
    let pack = TrackPack::load(&path).expect("the shipped track pack loads");
    TrackGeometry::new(pack)
}

fn setup() -> LobbyConfig {
    LobbyConfig {
        circuit: TrackId::Monza,
        distance: RaceDistance::Short,
        weather: WeatherPreset::Dry,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectPath {
    Direct,
    Relay,
    Any,
}

#[derive(Default)]
struct Stats {
    max_datagram_size_seen: usize,
    largest_datagram_sent: usize,
    largest_snapshot: usize,
    largest_input: usize,
    snapshots_sent: u64,
    inputs_sent: u64,
    controls_sent: u64,
    path: Option<PathInfo>,
}

/// Wraps [`IrohTransport`] to record payload sizes and path samples while
/// staying a plain [`NetTransport`] for the sessions.
struct ObservedTransport {
    inner: IrohTransport,
    stats: Rc<RefCell<Stats>>,
}

impl ObservedTransport {
    fn new(inner: IrohTransport) -> (Self, Rc<RefCell<Stats>>) {
        let stats = Rc::new(RefCell::new(Stats::default()));
        (
            Self {
                inner,
                stats: Rc::clone(&stats),
            },
            stats,
        )
    }
}

impl NetTransport for ObservedTransport {
    fn dial(&mut self, ticket: &str) -> Result<(), NetError> {
        self.inner.dial(ticket)
    }

    fn poll(&mut self, now: Duration, events: &mut Vec<TransportEvent>) {
        self.inner.poll(now, events);
    }

    fn send_control(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError> {
        let result = self.inner.send_control(now, conn, payload);
        if result.is_ok() {
            self.stats.borrow_mut().controls_sent += 1;
        }
        result
    }

    fn send_datagram(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError> {
        let limit = self.inner.max_datagram_size();
        let result = self.inner.send_datagram(now, conn, payload);
        if result.is_ok() {
            let mut stats = self.stats.borrow_mut();
            stats.max_datagram_size_seen = stats.max_datagram_size_seen.max(limit);
            stats.largest_datagram_sent = stats.largest_datagram_sent.max(payload.len());
            match decode_message(payload) {
                Ok(Message::Snapshot(_)) => {
                    stats.snapshots_sent += 1;
                    stats.largest_snapshot = stats.largest_snapshot.max(payload.len());
                }
                Ok(Message::InputFrame(_)) => {
                    stats.inputs_sent += 1;
                    stats.largest_input = stats.largest_input.max(payload.len());
                }
                _ => {}
            }
        }
        result
    }

    fn max_datagram_size(&self) -> usize {
        let size = self.inner.max_datagram_size();
        let mut stats = self.stats.borrow_mut();
        stats.max_datagram_size_seen = stats.max_datagram_size_seen.max(size);
        size
    }

    fn path_info(&self, conn: ConnId) -> Option<PathInfo> {
        let info = self.inner.path_info(conn);
        if let Some(info) = info {
            self.stats.borrow_mut().path = Some(info);
        }
        info
    }

    fn close(&mut self, now: Duration, conn: ConnId, reason: &str) {
        self.inner.close(now, conn, reason);
    }
}

fn assert_same_classification(host: &RaceSnapshot, client: &RaceSnapshot, seat: u8) {
    assert_eq!(client.phase, RacePhase::Finished, "client seat {seat}");
    assert_eq!(
        client.order, host.order,
        "client seat {seat} has the host's authoritative order"
    );
    assert_eq!(client.cars.len(), host.cars.len());
    for (host_car, client_car) in host.cars.iter().zip(client.cars.iter()) {
        assert_eq!(
            client_car.index, host_car.index,
            "car order matches for seat {seat}"
        );
        assert_eq!(client_car.position, host_car.position);
        assert_eq!(client_car.finished, host_car.finished);
        assert_eq!(client_car.finish_time_ms, host_car.finish_time_ms);
        assert_eq!(client_car.final_time_ms, host_car.final_time_ms);
        assert_eq!(client_car.penalty_ms, host_car.penalty_ms);
        assert_eq!(client_car.dnf, host_car.dnf);
        assert_eq!(client_car.laps_completed, host_car.laps_completed);
    }
    assert_eq!(client.fastest_lap_ms, host.fastest_lap_ms);
    assert_eq!(client.fastest_lap_car, host.fastest_lap_car);
}

fn run_full_flow(config: TransportConfig, label: &str, expect: ExpectPath, timeout_secs: u64) {
    let track = load_track("monza");
    let line = track.length_m();
    runtime().block_on(async move {
        let bind_start = Instant::now();
        let host_transport = IrohTransport::bind_host(config.clone()).await.unwrap();
        let host_bind = bind_start.elapsed();
        let join_start = Instant::now();
        let ticket = host_transport
            .wait_join_info(Duration::from_secs(30))
            .await
            .unwrap();
        let join_wait = join_start.elapsed();
        let ticket_text = ticket.to_string();
        let addr = ticket.endpoint_addr();
        let relay_count = addr.relay_urls().count();
        let ip_count = addr.ip_addrs().count();
        match expect {
            ExpectPath::Direct => {
                assert_eq!(relay_count, 0, "direct ticket carries no relay");
                assert_eq!(ip_count, 1, "direct loopback ticket carries one IP");
            }
            ExpectPath::Relay => {
                assert_eq!(relay_count, 1, "relay-only ticket carries its home relay");
                assert_eq!(ip_count, 0, "relay-only ticket carries no IP address");
            }
            ExpectPath::Any => {
                assert_eq!(relay_count, 1, "N0 public ticket carries a home relay");
                assert!(ip_count > 0, "N0 public ticket carries direct addresses");
            }
        }

        let (host_transport, host_stats) = ObservedTransport::new(host_transport);
        let host_config = HostConfig::new(track.clone(), setup(), "Host", 130);
        let mut host = HostSession::new(Box::new(host_transport), host_config).unwrap();

        let names = ["Alex", "Blair"];
        let mut clients = Vec::new();
        let mut client_stats = Vec::new();
        let mut client_bind_times = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let bind_start = Instant::now();
            let transport = IrohTransport::bind_client(config.clone()).await.unwrap();
            client_bind_times.push(bind_start.elapsed());
            let (transport, stats) = ObservedTransport::new(transport);
            client_stats.push(stats);
            let mut client_config = ClientConfig::new(&ticket_text, *name);
            client_config.team = (index as u8) + 1;
            client_config.compound = if index == 0 {
                Compound::Soft
            } else {
                Compound::Medium
            };
            clients.push(ClientSession::new(Box::new(transport), client_config).unwrap());
        }

        let epoch = Instant::now();
        let mut host_events: Vec<HostEvent> = Vec::new();
        let mut client_events: Vec<Vec<ClientEvent>> = vec![Vec::new(); clients.len()];
        let mut ready_sent = false;
        let mut started = false;
        let mut joined_at = None;
        let mut started_at = None;
        let mut last_path_sample = Duration::ZERO;
        let mut path_samples: Vec<PathInfo> = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "{label}: flow did not finish in {timeout_secs}s; host {:?}, clients {:?}",
                    host.phase(),
                    clients.iter().map(ClientSession::phase).collect::<Vec<_>>()
                );
            }
            let now = epoch.elapsed();
            host_events.extend(host.poll(now, ActionState::default));
            for (index, client) in clients.iter_mut().enumerate() {
                client_events[index].extend(client.poll(now, ActionState::default));
            }
            if joined_at.is_none()
                && clients
                    .iter()
                    .all(|client| client.phase() == ClientPhase::Lobby)
                && host.lobby().players.len() == clients.len() + 1
            {
                joined_at = Some(epoch.elapsed());
                for client in &mut clients {
                    client.set_ready(now, true).unwrap();
                }
                ready_sent = true;
            }
            if ready_sent && !started && host.can_start() {
                started_at = Some(epoch.elapsed());
                let _start_tick = host.start_race(now).unwrap();
                let race = host.debug_race_mut().unwrap();
                race.skip_start_sequence();
                race.start_on_final_lap();
                for seat in 0..=clients.len() {
                    let gap = 80.0 + seat as f64 * 12.0;
                    race.place_human(seat as u8, line - gap, 0.0, 0.0, 40.0, 5);
                }
                started = true;
            }
            if started
                && now.saturating_sub(last_path_sample) >= Duration::from_millis(250)
                && let Some(path) = host.player_path(1)
            {
                path_samples.push(path);
                last_path_sample = now;
            }
            if started
                && host.phase() == HostPhase::Finished
                && clients
                    .iter()
                    .all(|client| client.phase() == ClientPhase::Finished && client.result().is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let finished_at = epoch.elapsed();

        let host_final = host.final_snapshot().unwrap().clone();
        assert_eq!(host_final.phase, RacePhase::Finished);
        assert_eq!(host_final.order.len(), clients.len() + 1);
        for (index, client) in clients.iter().enumerate() {
            let result = client.result().unwrap();
            assert_same_classification(&host_final, result, (index + 1) as u8);
            assert!(
                client.rtt_ms().is_some(),
                "client {index} measured an application RTT"
            );
        }
        assert!(host_events.iter().any(|event| matches!(event, HostEvent::RaceFinished(_))));
        assert!(
            host_events
                .iter()
                .filter(|event| matches!(event, HostEvent::PlayerJoined { .. }))
                .count()
                == clients.len()
        );
        assert!(
            !host_events.iter().any(|event| matches!(
                event,
                HostEvent::PlayerTimedOut { .. } | HostEvent::PlayerRejected { .. }
            )),
            "no client stalled or was rejected in the full flow"
        );
        let pings: Vec<(u8, u16)> = host_events
            .iter()
            .filter_map(|event| match event {
                HostEvent::PlayerPing { seat, ping_ms } => Some((*seat, *ping_ms)),
                _ => None,
            })
            .collect();
        assert!(!pings.is_empty(), "host measured at least one client ping");
        for events in &client_events {
            assert!(events.iter().any(|event| matches!(event, ClientEvent::Joined { .. })));
            assert!(events.iter().any(|event| matches!(event, ClientEvent::Started { .. })));
            assert!(events.iter().any(|event| matches!(event, ClientEvent::RaceOver(_))));
            assert!(!events.iter().any(|event| matches!(
                event,
                ClientEvent::HostLost
                    | ClientEvent::Disconnected
                    | ClientEvent::Rejected(_)
                    | ClientEvent::Bye(_)
            )));
        }

        let host_paths: Vec<Option<PathInfo>> = (1..=clients.len())
            .map(|seat| host.player_path(seat as u8))
            .collect();
        let host_own_path = host.player_path(0);
        let client_paths: Vec<Option<PathInfo>> = clients
            .iter()
            .map(ClientSession::host_path)
            .collect();
        for (index, path) in host_paths.iter().enumerate() {
            let path = path.expect("host sees the client's selected path");
            assert!(path.is_selected, "selected path is reported");
            match expect {
                ExpectPath::Direct => assert!(!path.is_relay, "loopback path is direct"),
                ExpectPath::Relay => assert!(path.is_relay, "relay-only path is relayed"),
                ExpectPath::Any => {}
            }
            println!("{label}: host path seat {}: {:?}", index + 1, path);
        }
        for (index, path) in client_paths.iter().enumerate() {
            let path = path.expect("client sees its selected path");
            assert!(path.is_selected, "selected path is reported");
            match expect {
                ExpectPath::Direct => assert!(!path.is_relay, "loopback path is direct"),
                ExpectPath::Relay => assert!(path.is_relay, "relay-only path is relayed"),
                ExpectPath::Any => {}
            }
            println!("{label}: client {} path: {:?}", index + 1, path);
        }
        assert_eq!(host_own_path, None, "host seat has no remote path");
        assert!(!path_samples.is_empty(), "sampled path info during the race");

        println!("{label}: ticket {} chars, {} relay(s), {} direct address(es)", ticket_text.len(), relay_count, ip_count);
        println!("{label}: host bind {host_bind:?}, join info {join_wait:?}, client binds {client_bind_times:?}");
        println!(
            "{label}: joined at {:?}, race started at {:?}, finished at {:?}",
            joined_at.unwrap(),
            started_at.unwrap(),
            finished_at
        );
        {
            let host_s = host_stats.borrow();
            println!(
                "{label}: host max_datagram_size {} B, {} snapshots sent (largest {} B), controls {}, path samples {:?}",
                host_s.max_datagram_size_seen,
                host_s.snapshots_sent,
                host_s.largest_snapshot,
                host_s.controls_sent,
                path_samples,
            );
            assert!(host_s.snapshots_sent > 0, "host sent snapshots");
            assert!(
                host_s.largest_snapshot <= host_s.max_datagram_size_seen,
                "largest snapshot fits the observed datagram limit"
            );
        }
        for (index, stats) in client_stats.iter().enumerate() {
            let stats = stats.borrow();
            println!(
                "{label}: client {} max_datagram_size {} B, {} input frames sent (largest {} B), controls {}",
                index + 1,
                stats.max_datagram_size_seen,
                stats.inputs_sent,
                stats.largest_input,
                stats.controls_sent,
            );
            assert!(stats.inputs_sent > 0, "client sent input frames");
            assert!(
                stats.largest_input <= stats.max_datagram_size_seen,
                "largest input frame fits the observed datagram limit"
            );
        }
        println!("{label}: final order {:?}, pings {:?}", host_final.order, pings);

        // Host leaving sends `Bye { HostLeft }` on the reliable control
        // stream; the flush-before-close path must deliver it to both clients.
        let leave_now = epoch.elapsed();
        host.leave(leave_now);
        let mut byes = vec![0usize; clients.len()];
        let leave_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if tokio::time::Instant::now() >= leave_deadline {
                panic!("{label}: host leave notice did not reach every client");
            }
            let now = epoch.elapsed();
            for (index, client) in clients.iter_mut().enumerate() {
                for event in client.poll(now, ActionState::default) {
                    if matches!(event, ClientEvent::Bye(ByeReason::HostLeft)) {
                        byes[index] += 1;
                    }
                }
            }
            if byes.iter().all(|&count| count >= 1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        println!("{label}: host leave Bye delivered to {byes:?}");

        // After the Bye, the host closes each connection; clients process the
        // transport Closed event and drop their connection handle.
        let closed_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while clients.iter().any(|client| client.host_path().is_some()) {
            assert!(
                tokio::time::Instant::now() < closed_deadline,
                "{label}: clients did not see the host close its connections"
            );
            let now = epoch.elapsed();
            for client in &mut clients {
                let _ = client.poll(now, ActionState::default);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        println!("{label}: host close delivered as Closed on every client");

        drop(clients);
        drop(host);
        // Give the transport driver tasks a moment to close their endpoints
        // before the test runtime is dropped.
        tokio::time::sleep(Duration::from_millis(150)).await;
    });
}

#[test]
#[ignore = "real-socket probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn iroh_transport_direct_control_datagram_and_shutdown() {
    if !probe_enabled() {
        eprintln!("skipping iroh transport raw probe: set {PROBE_ENV}=1");
        return;
    }
    runtime().block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
            let config = TransportConfig {
                relay: RelayChoice::Direct,
                bind_addr: Some(loopback),
            };
            let bind_start = Instant::now();
            let mut host = IrohTransport::bind_host(config.clone()).await.unwrap();
            let host_bind = bind_start.elapsed();
            let ticket = host.wait_join_info(Duration::from_secs(2)).await.unwrap();
            let mut client = IrohTransport::bind_client(config).await.unwrap();
            assert!(
                matches!(client.dial("not a ticket"), Err(NetError::JoinInfo(_))),
                "a malformed ticket returns a plain join info error"
            );

            let handshake_start = Instant::now();
            client.dial(&ticket.to_string()).unwrap();
            let mut client_events = Vec::new();
            let mut host_events = Vec::new();
            let client_conn = loop {
                client.poll(Duration::ZERO, &mut client_events);
                if let Some(TransportEvent::Connected(conn)) = client_events
                    .iter()
                    .find(|event| matches!(event, TransportEvent::Connected(_)))
                {
                    break *conn;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            client
                .send_control(Duration::ZERO, client_conn, b"ping")
                .unwrap();
            let host_conn = loop {
                host.poll(Duration::ZERO, &mut host_events);
                if let Some(TransportEvent::Connected(conn)) = host_events
                    .iter()
                    .find(|event| matches!(event, TransportEvent::Connected(_)))
                {
                    break *conn;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            let handshake = handshake_start.elapsed();
            let ping_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !host_events.iter().any(|event| matches!(
                event,
                TransportEvent::Control(conn, bytes) if *conn == host_conn && bytes == b"ping"
            )) {
                assert!(
                    tokio::time::Instant::now() < ping_deadline,
                    "host received the client's first control frame"
                );
                host.poll(Duration::ZERO, &mut host_events);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }

            host.send_control(Duration::ZERO, host_conn, b"pong")
                .unwrap();
            let max = host.max_datagram_size();
            let payload: Vec<u8> = (0..max).map(|index| (index % 251) as u8).collect();
            host.send_datagram(Duration::ZERO, host_conn, &payload)
                .unwrap();
            assert!(
                matches!(
                    host.send_datagram(Duration::ZERO, host_conn, &vec![0u8; max + 1]),
                    Err(NetError::Datagram(_))
                ),
                "oversized datagram is rejected before queueing"
            );

            let mut got_control: Option<Vec<u8>> = None;
            let mut got_datagram: Option<Vec<u8>> = None;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while (got_control.is_none() || got_datagram.is_none())
                && tokio::time::Instant::now() < deadline
            {
                client.poll(Duration::ZERO, &mut client_events);
                for event in client_events.drain(..) {
                    match event {
                        TransportEvent::Control(conn, bytes) if conn == client_conn => {
                            got_control = Some(bytes);
                        }
                        TransportEvent::Datagram(conn, bytes) if conn == client_conn => {
                            got_datagram = Some(bytes);
                        }
                        _ => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert_eq!(got_control.as_deref(), Some(&b"pong"[..]));
            assert_eq!(got_datagram.as_deref(), Some(payload.as_slice()));

            let mut host_path: Option<PathInfo> = None;
            let mut client_path: Option<PathInfo> = None;
            let path_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while (host_path.is_none() || client_path.is_none())
                && tokio::time::Instant::now() < path_deadline
            {
                host_path = host.path_info(host_conn);
                client_path = client.path_info(client_conn);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let host_path = host_path.expect("host sees a selected path");
            let client_path = client_path.expect("client sees a selected path");
            assert!(!host_path.is_relay && host_path.is_selected);
            assert!(!client_path.is_relay && client_path.is_selected);

            let close_start = Instant::now();
            client
                .send_control(Duration::ZERO, client_conn, b"bye")
                .unwrap();
            client.close(Duration::ZERO, client_conn, "probe done");
            assert!(client.path_info(client_conn).is_none());
            let mut saw_bye = false;
            let mut closed = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while (!saw_bye || !closed) && tokio::time::Instant::now() < deadline {
                host.poll(Duration::ZERO, &mut host_events);
                for event in host_events.drain(..) {
                    match event {
                        TransportEvent::Control(conn, bytes)
                            if conn == host_conn && bytes == b"bye" =>
                        {
                            assert!(!closed, "final control frame arrives before Closed");
                            saw_bye = true;
                        }
                        TransportEvent::Closed(conn) if conn == host_conn => {
                            assert!(saw_bye, "Closed arrives after the final control frame");
                            closed = true;
                        }
                        _ => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(
                saw_bye && closed,
                "host sees the flushed final control frame, then Closed"
            );
            let close_seen = close_start.elapsed();
            host.shutdown().await;
            client.shutdown().await;

            println!(
                "direct-raw: host bind {host_bind:?}, handshake {handshake:?}, max_datagram_size {max} B, close {close_seen:?}"
            );
            println!("direct-raw: host path {host_path:?}, client path {client_path:?}");
        })
        .await
        .expect("raw transport probe finishes before timeout");
    });
}

#[test]
#[ignore = "real-socket probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn iroh_transport_direct_loopback_full_flow() {
    if !probe_enabled() {
        eprintln!("skipping iroh transport direct loopback probe: set {PROBE_ENV}=1");
        return;
    }
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let config = TransportConfig {
        relay: RelayChoice::Direct,
        bind_addr: Some(loopback),
    };
    run_full_flow(config, "direct-loopback", ExpectPath::Direct, 30);
}

#[test]
#[ignore = "real-network probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn iroh_transport_n0_public_loopback_full_flow() {
    if !probe_enabled() {
        eprintln!("skipping iroh transport N0 public probe: set {PROBE_ENV}=1");
        return;
    }
    run_full_flow(TransportConfig::default(), "n0-public", ExpectPath::Any, 60);
}

#[test]
#[ignore = "real-network probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn iroh_transport_n0_relay_only_full_flow() {
    if !probe_enabled() {
        eprintln!("skipping iroh transport N0 relay probe: set {PROBE_ENV}=1");
        return;
    }
    let config = TransportConfig {
        relay: RelayChoice::RelayOnly,
        bind_addr: None,
    };
    run_full_flow(config, "n0-relay-only", ExpectPath::Relay, 120);
}
