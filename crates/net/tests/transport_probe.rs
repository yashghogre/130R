//! Real-socket probes for the iroh transport gate.
//!
//! These tests are ignored by default so offline CI never opens a socket. Run
//! them explicitly with `130R_NET_PROBE=1`:
//!
//! ```text
//! 130R_NET_PROBE=1 cargo test -p net --test transport_probe -- --ignored --nocapture
//! ```
//!
//! `direct_probe_*` only uses loopback UDP and works offline.
//! `n0_relay_probe_*` contacts the public N0 relays and needs internet.

#![allow(clippy::unwrap_used, reason = "probe tests assert with unwrap")]

use std::time::{Duration, Instant};

use net::{ALPN, JoinInfo, NetError, RelayChoice, Transport, TransportConfig};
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

async fn exchange_control(host: &net::Peer, client: &net::Peer) -> (Duration, usize) {
    let ((client_rtt, reply_len), ()) = tokio::join!(
        async {
            let mut control = client.open_control().await.unwrap();
            let start = Instant::now();
            control.send(b"ping").await.unwrap();
            let reply = control.recv().await.unwrap().unwrap();
            assert_eq!(reply, b"pong", "echo reply matches ping");
            let oversized = vec![0u8; net::MAX_CONTROL_MESSAGE_BYTES + 1];
            assert!(
                matches!(
                    control.send(&oversized).await,
                    Err(NetError::ControlMessageTooLarge { .. })
                ),
                "oversized control message is rejected before writing"
            );
            (start.elapsed(), reply.len())
        },
        async {
            let mut control = host.accept_control().await.unwrap();
            let message = control.recv().await.unwrap().unwrap();
            assert_eq!(message, b"ping", "host receives ping");
            control.send(b"pong").await.unwrap();
        }
    );
    (client_rtt, reply_len)
}

async fn exchange_datagram(sender: &net::Peer, receiver: &net::Peer) -> usize {
    let max = sender
        .max_datagram_size()
        .expect("peer supports QUIC datagrams");
    let payload: Vec<u8> = (0..max).map(|index| (index % 251) as u8).collect();
    let start = Instant::now();
    sender.send_datagram(&payload).unwrap();
    let received = tokio::time::timeout(Duration::from_secs(5), receiver.recv_datagram())
        .await
        .expect("datagram arrives before timeout")
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(received.len(), max, "full-size datagram arrives intact");
    assert_eq!(received, payload, "datagram bytes match");
    println!("datagram sent/recv: {max} bytes in {elapsed:?}");
    max
}

#[test]
#[ignore = "real-socket probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn direct_probe_round_trips_control_and_datagrams() {
    if !probe_enabled() {
        eprintln!("skipping direct probe: set {PROBE_ENV}=1");
        return;
    }
    runtime().block_on(async {
        let loopback = TransportConfig {
            relay: RelayChoice::Direct,
            bind_addr: Some("127.0.0.1:0".parse().unwrap()),
        };
        let start = Instant::now();
        let host = Transport::bind(loopback.clone()).await.unwrap();
        let host_bind = start.elapsed();
        let client = Transport::bind(loopback).await.unwrap();
        println!("direct bind times: host {host_bind:?}");

        let start = Instant::now();
        let join = host.wait_join_info(Duration::from_secs(2)).await.unwrap();
        println!(
            "direct join info ready in {:?} (no relay wait)",
            start.elapsed()
        );
        assert_eq!(
            join.endpoint_addr().ip_addrs().count(),
            1,
            "one loopback address"
        );
        assert_eq!(
            join.endpoint_addr().relay_urls().count(),
            0,
            "no relay in direct mode"
        );
        let text = join.to_string();
        println!(
            "direct ticket length: {} chars, alpn: {}",
            text.len(),
            String::from_utf8_lossy(ALPN)
        );
        let parsed = JoinInfo::parse(&text).unwrap();
        assert_eq!(parsed, join, "ticket round-trips through its string form");

        let start = Instant::now();
        let (dialed, accepted) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(client.dial(&parsed), host.accept())
        })
        .await
        .expect("direct handshake finishes before timeout");
        let handshake = start.elapsed();
        let client_peer = dialed.unwrap();
        let host_peer = accepted.unwrap();
        println!("direct relay-off handshake: {handshake:?}");
        assert_eq!(client_peer.alpn(), ALPN, "ALPN 130r/mp/1 negotiated");
        assert_eq!(host_peer.alpn(), ALPN, "ALPN 130r/mp/1 negotiated on host");
        assert_eq!(client_peer.remote_id(), host.endpoint_id());
        assert_eq!(host_peer.remote_id(), client.endpoint_id());

        let (control_rtt, reply_len) = exchange_control(&host_peer, &client_peer).await;
        println!("direct control ping/pong: {control_rtt:?} ({reply_len}-byte reply)");

        let max = exchange_datagram(&client_peer, &host_peer).await;
        println!(
            "direct max_datagram_size: client {:?}, host {:?}",
            client_peer.max_datagram_size(),
            host_peer.max_datagram_size()
        );
        assert!(
            max >= 1024,
            "QUIC datagrams support at least about a kilobyte"
        );

        let paths = client_peer.paths();
        println!("direct client paths: {paths:?}");
        assert!(!paths.is_empty(), "connection has an open path");
        assert!(
            paths.iter().all(|path| !path.is_relay),
            "direct mode has no relay path"
        );
        assert_eq!(
            paths.iter().filter(|path| path.is_selected).count(),
            1,
            "one selected path"
        );
        let selected = paths.iter().find(|path| path.is_selected).unwrap();
        println!("direct selected path: rtt {:?}", selected.rtt);
        println!("direct host paths: {:?}", host_peer.paths());

        client_peer.close("probe done");
        host_peer.close("probe done");
        client.close().await;
        host.close().await;
    });
}

#[test]
#[ignore = "real-socket probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn custom_relay_probe_uses_configured_relay_url() {
    if !probe_enabled() {
        eprintln!("skipping custom relay probe: set {PROBE_ENV}=1");
        return;
    }
    runtime().block_on(async {
        let url: iroh::RelayUrl = "https://127.0.0.1:1".parse().unwrap();
        let config = TransportConfig {
            relay: RelayChoice::Custom(vec![url.clone()]),
            bind_addr: Some("127.0.0.1:0".parse().unwrap()),
        };
        let start = Instant::now();
        let host = Transport::bind(config).await.unwrap();
        let result = host.wait_join_info(Duration::from_secs(1)).await;
        assert!(
            matches!(result, Err(NetError::Timeout)),
            "unreachable custom relay must not fall back to N0 relays"
        );
        println!(
            "custom relay {url} accepted by builder; wait timed out after {:?} as expected",
            start.elapsed()
        );
        host.close().await;
    });
}

#[test]
#[ignore = "real-network probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn n0_public_probe_uses_relay_and_direct_addresses() {
    if !probe_enabled() {
        eprintln!("skipping N0 public probe: set {PROBE_ENV}=1");
        return;
    }
    runtime().block_on(async {
        let host = Transport::bind(TransportConfig::default()).await.unwrap();
        let client = Transport::bind(TransportConfig::default()).await.unwrap();

        let start = Instant::now();
        let join = host.wait_join_info(Duration::from_secs(30)).await.unwrap();
        println!("N0 public ticket ready in {:?}", start.elapsed());
        let addr = join.endpoint_addr();
        let relay_urls: Vec<String> = addr.relay_urls().map(ToString::to_string).collect();
        println!(
            "N0 public ticket: {} chars, relays {relay_urls:?}, {} direct addresses",
            join.to_string().len(),
            addr.ip_addrs().count()
        );
        assert_eq!(
            addr.relay_urls().count(),
            1,
            "N0 ticket carries a home relay"
        );
        assert!(
            addr.ip_addrs().count() > 0,
            "N0 ticket carries direct addresses"
        );

        let start = Instant::now();
        let (dialed, accepted) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(client.dial(&join), host.accept())
        })
        .await
        .expect("N0 handshake finishes before timeout");
        let client_peer = dialed.unwrap();
        let host_peer = accepted.unwrap();
        println!("N0 public handshake: {:?}", start.elapsed());
        assert_eq!(client_peer.alpn(), ALPN, "ALPN 130r/mp/1 negotiated");
        exchange_control(&host_peer, &client_peer).await;

        println!("N0 public client paths: {:?}", client_peer.paths());
        println!("N0 public host paths: {:?}", host_peer.paths());

        client_peer.close("probe done");
        host_peer.close("probe done");
        client.close().await;
        host.close().await;
    });
}

#[test]
#[ignore = "real-network probe: set 130R_NET_PROBE=1 and run with --ignored"]
fn n0_relay_probe_round_trips_over_public_relay() {
    if !probe_enabled() {
        eprintln!("skipping N0 relay probe: set {PROBE_ENV}=1");
        return;
    }
    runtime().block_on(async {
        let relay_only = TransportConfig {
            relay: RelayChoice::RelayOnly,
            bind_addr: None,
        };
        let host = Transport::bind(relay_only.clone()).await.unwrap();
        let client = Transport::bind(relay_only).await.unwrap();

        let start = Instant::now();
        let join = tokio::time::timeout(
            Duration::from_secs(30),
            host.wait_join_info(Duration::from_secs(30)),
        )
        .await
        .expect("home relay selected before timeout")
        .unwrap();
        println!("N0 host relay selected in {:?}", start.elapsed());
        let addr = join.endpoint_addr();
        let relay_urls: Vec<String> = addr.relay_urls().map(ToString::to_string).collect();
        println!("N0 home relay: {relay_urls:?}");
        println!(
            "N0 ticket length (relay only): {} chars",
            join.to_string().len()
        );
        assert_eq!(
            addr.ip_addrs().count(),
            0,
            "relay-only ticket carries no IP address"
        );
        assert_eq!(
            addr.relay_urls().count(),
            1,
            "relay-only ticket carries the home relay"
        );

        let start = Instant::now();
        let (dialed, accepted) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(client.dial(&join), host.accept())
        })
        .await
        .expect("relayed handshake finishes before timeout");
        println!("N0 relayed handshake: {:?}", start.elapsed());
        let client_peer = dialed.unwrap();
        let host_peer = accepted.unwrap();
        assert_eq!(
            client_peer.alpn(),
            ALPN,
            "ALPN 130r/mp/1 negotiated over relay"
        );

        let (control_rtt, _) = exchange_control(&host_peer, &client_peer).await;
        println!("N0 relayed control ping/pong: {control_rtt:?}");
        exchange_datagram(&client_peer, &host_peer).await;

        let paths = client_peer.paths();
        println!("N0 relayed client paths: {paths:?}");
        assert!(!paths.is_empty(), "relayed connection has an open path");
        assert!(
            paths.iter().all(|path| path.is_relay),
            "relay-only mode has only relay paths"
        );
        assert_eq!(
            paths.iter().filter(|path| path.is_selected).count(),
            1,
            "one selected path"
        );
        println!("N0 relayed host paths: {:?}", host_peer.paths());

        client_peer.close("probe done");
        host_peer.close("probe done");
        client.close().await;
        host.close().await;
    });
}
