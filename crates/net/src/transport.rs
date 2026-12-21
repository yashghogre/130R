//! Minimal non-blocking transport contract shared by the in-memory test
//! network, the iroh backend (ticket 36) and the host/client loops.
//!
//! A transport is created already bound as a host (accepting incoming
//! connections) or as a client (calling [`NetTransport::dial`]). It never
//! blocks and starts no thread or runtime of its own: the caller polls events
//! and supplies the current time. Control payloads are reliable; datagrams are
//! unreliable and unordered.

use std::time::Duration;

use crate::{NetError, PathInfo};

/// Identifier of one connection inside a transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnId(pub u32);

/// Something that happened on the transport since the last poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportEvent {
    /// A connection is ready: accepted on a host, or dial completed on a client.
    Connected(ConnId),
    /// The peer closed the connection or the connection failed.
    Closed(ConnId),
    /// One complete reliable control message payload.
    Control(ConnId, Vec<u8>),
    /// One unreliable datagram payload.
    Datagram(ConnId, Vec<u8>),
}

/// Non-blocking send/receive interface implemented by every transport backend.
///
/// `send_*` only queues or sends and never waits for the network. The
/// in-memory transport uses the `now` argument to schedule delivery; other
/// backends may ignore it. `poll` drains ready events into `events` and must
/// not block.
pub trait NetTransport {
    /// Starts dialling the host described by `ticket` (client side). The
    /// result arrives later as [`TransportEvent::Connected`] or
    /// [`TransportEvent::Closed`].
    fn dial(&mut self, ticket: &str) -> Result<(), NetError>;

    /// Drains ready events into `events` without blocking.
    fn poll(&mut self, now: Duration, events: &mut Vec<TransportEvent>);

    /// Queues one reliable control message on `conn`.
    fn send_control(&mut self, now: Duration, conn: ConnId, payload: &[u8])
    -> Result<(), NetError>;

    /// Queues one unreliable datagram on `conn`.
    fn send_datagram(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError>;

    /// Largest datagram payload this transport can send, in bytes.
    fn max_datagram_size(&self) -> usize;

    /// The selected network path of `conn` (relayed or direct, with its RTT),
    /// or `None` when unknown or unsupported. Transports without path stats
    /// keep the default `None`.
    fn path_info(&self, conn: ConnId) -> Option<PathInfo> {
        let _ = conn;
        None
    }

    /// Closes `conn`, notifying the peer.
    fn close(&mut self, now: Duration, conn: ConnId, reason: &str);
}
