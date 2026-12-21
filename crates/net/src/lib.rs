//! Multiplayer transport for 130R, built on iroh 1.7.0, plus the
//! transport-agnostic protocol, codec, lobby and host/client loops.
//!
//! This crate owns all sockets, QUIC streams and runtime-facing code. It never
//! starts a thread or a tokio runtime: the caller (`cli`) provides a runtime and
//! drives the async iroh methods, while the protocol loops are polled without
//! blocking through the [`NetTransport`] interface. Protocol messages contain no
//! iroh types; [`InMemoryNetwork`] provides a deterministic virtual-clock
//! transport for tests and [`IrohTransport`] implements the same interface over
//! real iroh endpoints.
//!
//! ```
//! use net::{JoinInfo, RelayChoice, TransportConfig};
//!
//! let config = TransportConfig::direct();
//! assert_eq!(config.relay, RelayChoice::Direct);
//! assert!(JoinInfo::parse("not a ticket").is_err());
//! ```
//!
//! `JoinInfo` is a bearer secret: it carries the host address and is never
//! printed by [`std::fmt::Debug`]. Real-socket checks live in
//! `tests/transport_probe.rs` and only run when `130R_NET_PROBE=1` is set.

#![forbid(unsafe_code)]

mod buffer;
pub mod client;
pub mod codec;
pub mod host;
pub mod in_memory;
mod iroh_transport;
mod lobby;
mod prediction;
mod transport;

pub use buffer::{SNAPSHOT_BUFFER_CAPACITY, SnapshotFrame};
pub use client::{ClientConfig, ClientEvent, ClientPhase, ClientSession};
pub use codec::{
    Bye, ByeReason, Checkpoint, HELD_ACTION_BITS, Hello, InputFrame, Lobby, LobbyConfig,
    MAX_APP_VERSION_CHARS, MAX_CHECKPOINT_BYTES, MAX_CONTROL_BYTES, MAX_INPUT_FRAME_BYTES,
    MAX_INPUT_FRAME_TICKS, MAX_NAME_CHARS, MAX_SNAPSHOT_BYTES, MAX_TICKET_BYTES, Message,
    PROTOCOL_VERSION, Ping, Player, PlayerChoice, Pong, ProtocolError, RaceOver, Reject,
    RejectReason, Snapshot, Start, Welcome, decode_message, encode_message, hold_repeat,
    sanitise_display_name, validate_app_version, validate_player_name,
};
pub use host::{HostConfig, HostError, HostEvent, HostInputDelay, HostPhase, HostSession};
pub use in_memory::{InMemoryNetwork, InMemoryTransport, NetworkProfile};
pub use iroh_transport::IrohTransport;
pub use prediction::{
    PREDICTION_INPUT_HISTORY_TICKS, PREDICTION_POSE_BLEND_TAU_S, PREDICTION_SNAP_DISTANCE_M,
    PREDICTION_SNAP_YAW_RAD, PredictionStats,
};
pub use transport::{ConnId, NetTransport, TransportEvent};

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use iroh::endpoint::{Connection, PortmapperConfig, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, Watcher};
use iroh_tickets::endpoint::EndpointTicket;

/// ALPN protocol identifier for every 130R multiplayer connection.
pub const ALPN: &[u8] = b"130r/mp/1";

/// Largest control message accepted by [`ControlStream`], in bytes.
///
/// Control traffic is lobby and race control, not snapshots; the cap guards
/// memory against a peer that sends a bogus length prefix.
pub const MAX_CONTROL_MESSAGE_BYTES: usize = 64 * 1024;

/// Which path the transport may use to reach the other endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayChoice {
    /// N0 public relays plus N0 DNS/Pkarr address lookup, with direct paths
    /// preferred and relays as fallback.
    Public,
    /// No relays and no address lookup: direct IP addresses only, for LAN,
    /// overlay VPNs and a future dedicated server.
    Direct,
    /// Self-hosted relay URLs, keeping the N0 address lookup and direct paths.
    Custom(Vec<RelayUrl>),
    /// N0 public relays with IP transports disabled, so traffic must use the
    /// relayed path. Used by the relayed-path check.
    RelayOnly,
}

impl RelayChoice {
    /// Parses one self-hosted relay URL into a [`RelayChoice::Custom`] choice,
    /// which keeps N0 address lookup and direct paths.
    pub fn custom(url: &str) -> Result<Self, NetError> {
        let parsed: RelayUrl = url
            .trim()
            .parse()
            .map_err(|err| NetError::Bind(format!("invalid relay URL: {err}")))?;
        Ok(Self::Custom(vec![parsed]))
    }
}

/// Settings for binding a [`Transport`].
#[derive(Debug, Clone)]
pub struct TransportConfig {
    /// Path selection and relay configuration.
    pub relay: RelayChoice,
    /// Bind the endpoint to one socket instead of all interfaces.
    pub bind_addr: Option<SocketAddr>,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            relay: RelayChoice::Public,
            bind_addr: None,
        }
    }
}

impl TransportConfig {
    /// Direct-only configuration with no relays and no address lookup.
    #[must_use]
    pub fn direct() -> Self {
        Self {
            relay: RelayChoice::Direct,
            bind_addr: None,
        }
    }
}

/// Errors from binding, dialling, accepting or moving bytes.
#[derive(Debug)]
#[non_exhaustive]
pub enum NetError {
    /// A join info string could not be parsed.
    JoinInfo(String),
    /// The endpoint could not be bound.
    Bind(String),
    /// A connection could not be dialled or accepted.
    Connection(String),
    /// A control stream could not be opened, read or written.
    Control(String),
    /// A datagram could not be sent or received.
    Datagram(String),
    /// A control message is larger than [`MAX_CONTROL_MESSAGE_BYTES`].
    ControlMessageTooLarge { size: usize, max: usize },
    /// The endpoint closed before the operation finished.
    Closed,
    /// A wait timed out.
    Timeout,
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::JoinInfo(detail) => write!(f, "invalid join info: {detail}"),
            Self::Bind(detail) => write!(f, "could not bind endpoint: {detail}"),
            Self::Connection(detail) => write!(f, "connection failed: {detail}"),
            Self::Control(detail) => write!(f, "control stream failed: {detail}"),
            Self::Datagram(detail) => write!(f, "datagram failed: {detail}"),
            Self::ControlMessageTooLarge { size, max } => {
                write!(f, "control message is {size} bytes, limit is {max}")
            }
            Self::Closed => f.write_str("endpoint closed"),
            Self::Timeout => f.write_str("network operation timed out"),
        }
    }
}

impl std::error::Error for NetError {}

/// The string a host shares so a client can dial it.
///
/// Wraps an [`EndpointTicket`]; the ticket is a bearer secret and is redacted
/// from [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinInfo(EndpointTicket);

impl JoinInfo {
    /// Encodes an endpoint address (endpoint id plus relay and/or IP
    /// addresses) as a shareable ticket string.
    #[must_use]
    pub fn from_endpoint_addr(addr: &EndpointAddr) -> Self {
        Self(EndpointTicket::new(addr.clone()))
    }

    /// Parses a ticket string, ignoring surrounding whitespace. Tickets longer
    /// than [`MAX_TICKET_BYTES`] (4 KiB) are rejected before parsing.
    pub fn parse(text: &str) -> Result<Self, NetError> {
        let trimmed = text.trim();
        if trimmed.len() > MAX_TICKET_BYTES {
            return Err(NetError::JoinInfo(format!(
                "ticket is {} bytes, limit is {MAX_TICKET_BYTES}",
                trimmed.len()
            )));
        }
        trimmed
            .parse::<EndpointTicket>()
            .map(Self)
            .map_err(|err| NetError::JoinInfo(err.to_string()))
    }

    /// Returns a copy of the endpoint address encoded in this ticket.
    #[must_use]
    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.0.endpoint_addr().clone()
    }
}

impl fmt::Display for JoinInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Debug for JoinInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JoinInfo(<redacted>)")
    }
}

impl FromStr for JoinInfo {
    type Err = NetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

/// A bound iroh endpoint that accepts or dials peers over ALPN `130r/mp/1`.
pub struct Transport {
    endpoint: Endpoint,
    relay: RelayChoice,
}

/// Binds an iroh endpoint with the relay, portmapper and ALPN settings from
/// `config`.
pub(crate) async fn bind_endpoint(config: &TransportConfig) -> Result<Endpoint, NetError> {
    let mut builder = match &config.relay {
        RelayChoice::Public => Endpoint::builder(presets::N0),
        RelayChoice::Direct => Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .portmapper_config(PortmapperConfig::Disabled),
        RelayChoice::Custom(urls) => {
            Endpoint::builder(presets::N0).relay_mode(RelayMode::custom(urls.clone()))
        }
        RelayChoice::RelayOnly => Endpoint::builder(presets::N0).clear_ip_transports(),
    };
    builder = builder.alpns(vec![ALPN.to_vec()]);
    if let Some(addr) = config.bind_addr {
        builder = builder
            .clear_ip_transports()
            .bind_addr(addr)
            .map_err(|err| NetError::Bind(err.to_string()))?;
    }
    builder
        .bind()
        .await
        .map_err(|err| NetError::Bind(err.to_string()))
}

/// Waits until `endpoint` has the addresses a client needs and returns them
/// as a join ticket. Direct mode is ready immediately; relay modes wait for a
/// home relay. Never calls `Endpoint::online()`.
pub(crate) async fn wait_join_info_for(
    endpoint: &Endpoint,
    relay: &RelayChoice,
    timeout: Duration,
) -> Result<JoinInfo, NetError> {
    let wait = async {
        let mut watcher = endpoint.watch_addr();
        loop {
            let addr = watcher.get();
            if *relay == RelayChoice::Direct || addr.relay_urls().next().is_some() {
                return Ok(JoinInfo::from_endpoint_addr(&addr));
            }
            if watcher.updated().await.is_err() {
                return Err(NetError::Closed);
            }
        }
    };
    tokio::time::timeout(timeout, wait)
        .await
        .map_err(|_| NetError::Timeout)?
}

impl Transport {
    /// Binds an endpoint with the given relay and socket configuration.
    ///
    /// In [`RelayChoice::Direct`] mode this never calls `Endpoint::online()`,
    /// which would pend forever without relays.
    pub async fn bind(config: TransportConfig) -> Result<Self, NetError> {
        let endpoint = bind_endpoint(&config).await?;
        Ok(Self {
            endpoint,
            relay: config.relay,
        })
    }

    /// Returns the endpoint identifier of this host.
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Builds a join ticket from the current addresses.
    ///
    /// Call [`Self::wait_join_info`] first in relay modes so the ticket includes
    /// a home relay.
    #[must_use]
    pub fn join_info(&self) -> JoinInfo {
        JoinInfo::from_endpoint_addr(&self.endpoint.watch_addr().get())
    }

    /// Waits until the endpoint has the addresses a client needs, up to
    /// `timeout`. Direct mode returns immediately; relay modes wait for a home
    /// relay. Never calls `Endpoint::online()`.
    pub async fn wait_join_info(&self, timeout: Duration) -> Result<JoinInfo, NetError> {
        wait_join_info_for(&self.endpoint, &self.relay, timeout).await
    }

    /// Dials the host described by a join ticket.
    pub async fn dial(&self, join: &JoinInfo) -> Result<Peer, NetError> {
        let connection = self
            .endpoint
            .connect(join.endpoint_addr(), ALPN)
            .await
            .map_err(|err| NetError::Connection(err.to_string()))?;
        Ok(Peer::new(connection))
    }

    /// Waits for one incoming connection that negotiated [`ALPN`].
    pub async fn accept(&self) -> Result<Peer, NetError> {
        let incoming = self.endpoint.accept().await.ok_or(NetError::Closed)?;
        let connection = incoming
            .await
            .map_err(|err| NetError::Connection(err.to_string()))?;
        Ok(Peer::new(connection))
    }

    /// Closes the endpoint and all its connections.
    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

/// Owned snapshot of one open path of a [`Peer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathInfo {
    /// True when traffic on this path goes through a relay server.
    pub is_relay: bool,
    /// True when this path currently carries application data.
    pub is_selected: bool,
    /// Round-trip time estimate for this path.
    pub rtt: Duration,
}

/// An established connection to another endpoint.
pub struct Peer {
    connection: Connection,
}

impl Peer {
    fn new(connection: Connection) -> Self {
        Self { connection }
    }

    /// The negotiated application protocol; always [`ALPN`] for accepted peers.
    #[must_use]
    pub fn alpn(&self) -> &[u8] {
        self.connection.alpn()
    }

    /// The peer's endpoint identifier.
    #[must_use]
    pub fn remote_id(&self) -> EndpointId {
        self.connection.remote_id()
    }

    /// Largest datagram this connection can send, or `None` if unsupported.
    #[must_use]
    pub fn max_datagram_size(&self) -> Option<usize> {
        self.connection.max_datagram_size()
    }

    /// Sends one unreliable, unordered datagram.
    pub fn send_datagram(&self, data: &[u8]) -> Result<(), NetError> {
        self.connection
            .send_datagram(data.to_vec().into())
            .map_err(|err| NetError::Datagram(err.to_string()))
    }

    /// Waits for one unreliable datagram.
    pub async fn recv_datagram(&self) -> Result<Vec<u8>, NetError> {
        let bytes = self
            .connection
            .read_datagram()
            .await
            .map_err(|err| NetError::Datagram(err.to_string()))?;
        Ok(bytes.to_vec())
    }

    /// Opens the reliable control stream from the dialling side.
    pub async fn open_control(&self) -> Result<ControlStream, NetError> {
        let (send, recv) = self
            .connection
            .open_bi()
            .await
            .map_err(|err| NetError::Control(err.to_string()))?;
        Ok(ControlStream { send, recv })
    }

    /// Accepts the reliable control stream on the accepting side.
    pub async fn accept_control(&self) -> Result<ControlStream, NetError> {
        let (send, recv) = self
            .connection
            .accept_bi()
            .await
            .map_err(|err| NetError::Control(err.to_string()))?;
        Ok(ControlStream { send, recv })
    }

    /// Snapshot of the connection's currently open paths.
    #[must_use]
    pub fn paths(&self) -> Vec<PathInfo> {
        connection_paths(&self.connection)
    }

    /// Closes the connection immediately.
    pub fn close(&self, reason: &str) {
        self.connection.close(0u32.into(), reason.as_bytes());
    }
}

/// Copies one connection's open paths into owned [`PathInfo`] values.
pub(crate) fn connection_paths(connection: &Connection) -> Vec<PathInfo> {
    connection
        .paths()
        .iter()
        .map(|path| PathInfo {
            is_relay: path.is_relay(),
            is_selected: path.is_selected(),
            rtt: path.rtt(),
        })
        .collect()
}

/// Picks the selected path from a snapshot, or `None` while no path carries
/// application data yet.
pub(crate) fn selected_path_info(paths: &[PathInfo]) -> Option<PathInfo> {
    paths.iter().copied().find(|path| path.is_selected)
}

/// Length-prefixed reliable message stream over one bidirectional QUIC stream.
pub struct ControlStream {
    send: SendStream,
    recv: RecvStream,
}

/// Writes one length-prefixed control message to a send stream.
pub(crate) async fn write_control_frame(
    send: &mut SendStream,
    message: &[u8],
) -> Result<(), NetError> {
    if message.len() > MAX_CONTROL_MESSAGE_BYTES {
        return Err(NetError::ControlMessageTooLarge {
            size: message.len(),
            max: MAX_CONTROL_MESSAGE_BYTES,
        });
    }
    let len = u32::try_from(message.len()).map_err(|_| NetError::ControlMessageTooLarge {
        size: message.len(),
        max: MAX_CONTROL_MESSAGE_BYTES,
    })?;
    send.write_all(&len.to_be_bytes())
        .await
        .map_err(|err| NetError::Control(err.to_string()))?;
    send.write_all(message)
        .await
        .map_err(|err| NetError::Control(err.to_string()))?;
    Ok(())
}

/// Reads one length-prefixed control message, or `None` on clean EOF.
pub(crate) async fn read_control_frame(recv: &mut RecvStream) -> Result<Option<Vec<u8>>, NetError> {
    let mut header = [0u8; 4];
    let first = recv
        .read(&mut header[..1])
        .await
        .map_err(|err| NetError::Control(err.to_string()))?;
    if first.is_none() {
        return Ok(None);
    }
    recv.read_exact(&mut header[1..])
        .await
        .map_err(|err| NetError::Control(err.to_string()))?;
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_CONTROL_MESSAGE_BYTES {
        return Err(NetError::ControlMessageTooLarge {
            size: len,
            max: MAX_CONTROL_MESSAGE_BYTES,
        });
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body)
        .await
        .map_err(|err| NetError::Control(err.to_string()))?;
    Ok(Some(body))
}

impl ControlStream {
    /// Writes one length-prefixed control message.
    pub async fn send(&mut self, message: &[u8]) -> Result<(), NetError> {
        write_control_frame(&mut self.send, message).await
    }

    /// Reads one control message, or `None` when the peer finished cleanly.
    pub async fn recv(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        read_control_frame(&mut self.recv).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_addr() -> EndpointAddr {
        let id: EndpointId = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6"
            .parse()
            .unwrap();
        EndpointAddr::from_parts(
            id,
            [iroh::TransportAddr::Ip("127.0.0.1:1234".parse().unwrap())],
        )
    }

    #[test]
    fn join_info_round_trips_through_ticket_string() {
        let join = JoinInfo::from_endpoint_addr(&sample_addr());
        let text = join.to_string();
        assert!(
            text.starts_with("endpoint"),
            "ticket must carry its kind prefix"
        );
        assert_eq!(JoinInfo::parse(&text).unwrap(), join);
        assert_eq!(join.endpoint_addr(), sample_addr());
    }

    #[test]
    fn join_info_parse_trims_whitespace_and_keeps_direct_addresses_only() {
        let join = JoinInfo::from_endpoint_addr(&sample_addr());
        let padded = format!("  {join}\n");
        let parsed = JoinInfo::parse(&padded).unwrap();
        assert_eq!(parsed, join);
        let addr = parsed.endpoint_addr();
        assert_eq!(addr.relay_urls().count(), 0, "sample ticket has no relay");
        assert_eq!(addr.ip_addrs().count(), 1, "sample ticket has one address");
        assert_eq!(
            parsed.to_string(),
            join.to_string(),
            "Display round-trips the ticket string"
        );
    }

    #[test]
    fn join_info_parse_rejects_garbage_without_echoing_it() {
        let err = JoinInfo::parse("not-a-ticket").unwrap_err();
        assert!(
            matches!(err, NetError::JoinInfo(_)),
            "garbage is a join info error"
        );
        assert!(
            !err.to_string().contains("not-a-ticket"),
            "error must not echo input"
        );
    }

    #[test]
    fn join_info_debug_redacts_ticket() {
        let join = JoinInfo::from_endpoint_addr(&sample_addr());
        let debug = format!("{join:?}");
        assert_eq!(debug, "JoinInfo(<redacted>)");
        assert!(
            !debug.contains("endpoint"),
            "debug output must not leak ticket bytes"
        );
    }

    #[test]
    fn transport_config_defaults_to_n0_public_relays() {
        let config = TransportConfig::default();
        assert_eq!(config.relay, RelayChoice::Public);
        assert_eq!(config.bind_addr, None);
        assert_eq!(TransportConfig::direct().relay, RelayChoice::Direct);
    }

    #[test]
    fn custom_relay_choice_keeps_given_relay_url() {
        let url: RelayUrl = "https://relay.example.test.".parse().unwrap();
        let choice = RelayChoice::Custom(vec![url.clone()]);
        match choice {
            RelayChoice::Custom(urls) => assert_eq!(urls, vec![url]),
            other => panic!("expected custom relay choice, got {other:?}"),
        }
    }

    #[test]
    fn custom_relay_choice_parses_one_url_and_rejects_garbage() {
        let choice = RelayChoice::custom(" https://relay.example.test ").unwrap();
        let RelayChoice::Custom(urls) = choice else {
            panic!("expected custom relay choice, got {choice:?}");
        };
        assert_eq!(urls.len(), 1);
        assert!(RelayChoice::custom("not a url").is_err());
    }

    #[test]
    fn selected_path_info_reports_the_selected_direct_or_relayed_path() {
        let direct = PathInfo {
            is_relay: false,
            is_selected: true,
            rtt: Duration::from_millis(3),
        };
        let relay = PathInfo {
            is_relay: true,
            is_selected: false,
            rtt: Duration::from_millis(190),
        };
        assert_eq!(selected_path_info(&[relay, direct]), Some(direct));
        let selected_relay = PathInfo {
            is_selected: true,
            ..relay
        };
        assert_eq!(
            selected_path_info(&[direct_without_selection(direct), selected_relay]),
            Some(selected_relay)
        );
        assert_eq!(selected_path_info(&[relay]), None);
        assert_eq!(selected_path_info(&[]), None);
    }

    fn direct_without_selection(direct: PathInfo) -> PathInfo {
        PathInfo {
            is_selected: false,
            ..direct
        }
    }
}
