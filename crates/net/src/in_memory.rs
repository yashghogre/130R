//! Deterministic in-memory transport with a virtual clock.
//!
//! Tests create one [`InMemoryNetwork`], ask it for a host endpoint (plus its
//! ticket string) and one client endpoint per player. Each client carries its
//! own [`NetworkProfile`]: one-way latency (half the round-trip time), jitter,
//! datagram loss, reordering and duplication. Control messages are reliable
//! and ordered per connection; datagrams may be lost, delayed, duplicated or
//! reordered. Every random draw comes from a seeded generator owned by the
//! connection, so the same poll schedule reproduces the same delivery order.

use std::cell::RefCell;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use crate::NetError;
use crate::transport::{ConnId, NetTransport, TransportEvent};

/// Largest datagram payload the in-memory transport sends, in bytes. Matches
/// the measured direct QUIC datagram limit from the ticket 33 gate (1351).
pub const IN_MEMORY_MAX_DATAGRAM_SIZE: usize = 1351;

/// Link conditions applied to both directions of one client connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetworkProfile {
    /// One-way propagation delay.
    pub latency: Duration,
    /// Uniform jitter added in `0..=jitter`.
    pub jitter: Duration,
    /// Datagram loss probability in permille (`0..=1000`).
    pub loss_permille: u16,
    /// Datagram reorder probability in permille; a reordered datagram gets
    /// `reorder_extra` added to its delay.
    pub reorder_permille: u16,
    /// Extra delay applied when a datagram is reordered.
    pub reorder_extra: Duration,
    /// Datagram duplication probability in permille.
    pub duplicate_permille: u16,
}

impl NetworkProfile {
    /// Zero latency, no jitter, loss, reordering or duplication.
    #[must_use]
    pub fn clean() -> Self {
        Self::default()
    }

    /// Clean link with the given round-trip time in milliseconds.
    #[must_use]
    pub fn round_trip_ms(ms: u64) -> Self {
        Self {
            latency: Duration::from_micros(ms * 500),
            ..Self::default()
        }
    }

    /// Clean link with a one-way delay.
    #[must_use]
    pub fn with_latency(latency: Duration) -> Self {
        Self {
            latency,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_jitter(mut self, jitter: Duration) -> Self {
        self.jitter = jitter;
        self
    }

    #[must_use]
    pub fn with_loss_permille(mut self, permille: u16) -> Self {
        self.loss_permille = permille.min(1000);
        self
    }

    #[must_use]
    pub fn with_reorder(mut self, permille: u16, extra: Duration) -> Self {
        self.reorder_permille = permille.min(1000);
        self.reorder_extra = extra;
        self
    }

    #[must_use]
    pub fn with_duplicates(mut self, permille: u16) -> Self {
        self.duplicate_permille = permille.min(1000);
        self
    }
}

#[derive(Debug, Clone, Copy)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9e37_79b9_7f4a_7c15))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

fn chance(rng: &mut Rng, permille: u16) -> bool {
    permille > 0 && rng.next() % 1000 < u64::from(permille.min(1000))
}

fn jitter_us(rng: &mut Rng, jitter: Duration) -> u64 {
    let max = duration_us(jitter);
    if max == 0 { 0 } else { rng.next() % (max + 1) }
}

fn duration_us(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

struct ConnRecord {
    a: u64,
    b: u64,
    profile: NetworkProfile,
    rng: Rng,
    closed: bool,
    control_last: [u64; 2],
}

struct EndpointState {
    listening: bool,
    pending_dial: Option<u64>,
    inbox: VecDeque<Packet>,
}

enum PacketKind {
    Connected,
    Closed,
    Control(Vec<u8>),
    Datagram(Vec<u8>),
}

struct Packet {
    conn: u32,
    kind: PacketKind,
}

struct Scheduled {
    deliver_us: u64,
    seq: u64,
    dst: u64,
    packet: Packet,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        (self.deliver_us, self.seq) == (other.deliver_us, other.seq)
    }
}

impl Eq for Scheduled {}

impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Scheduled {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.deliver_us, self.seq).cmp(&(other.deliver_us, other.seq))
    }
}

struct Inner {
    next_endpoint: u64,
    next_conn: u32,
    next_seq: u64,
    now_us: u64,
    endpoints: BTreeMap<u64, EndpointState>,
    connections: BTreeMap<u32, ConnRecord>,
    heap: BinaryHeap<Reverse<Scheduled>>,
}

impl Inner {
    fn new() -> Self {
        Self {
            next_endpoint: 1,
            next_conn: 1,
            next_seq: 0,
            now_us: 0,
            endpoints: BTreeMap::new(),
            connections: BTreeMap::new(),
            heap: BinaryHeap::new(),
        }
    }

    fn alloc_endpoint(&mut self, listening: bool) -> u64 {
        let id = self.next_endpoint;
        self.next_endpoint += 1;
        self.endpoints.insert(
            id,
            EndpointState {
                listening,
                pending_dial: None,
                inbox: VecDeque::new(),
            },
        );
        id
    }

    fn schedule(&mut self, dst: u64, conn: u32, kind: PacketKind, deliver_us: u64) {
        if !self.endpoints.contains_key(&dst) {
            return;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.heap.push(Reverse(Scheduled {
            deliver_us,
            seq,
            dst,
            packet: Packet { conn, kind },
        }));
    }

    fn drain(&mut self, now_us: u64) {
        while let Some(Reverse(next)) = self.heap.peek() {
            if next.deliver_us > now_us {
                break;
            }
            let Some(Reverse(scheduled)) = self.heap.pop() else {
                break;
            };
            if let Some(endpoint) = self.endpoints.get_mut(&scheduled.dst) {
                endpoint.inbox.push_back(scheduled.packet);
            }
        }
    }

    fn connect(&mut self, client: u64, host: u64, profile: NetworkProfile, seed: u64, now_us: u64) {
        let conn = self.next_conn;
        self.next_conn += 1;
        let latency = duration_us(profile.latency);
        self.connections.insert(
            conn,
            ConnRecord {
                a: client,
                b: host,
                profile,
                rng: Rng::new(seed ^ u64::from(conn).wrapping_mul(0x9e37_79b9)),
                closed: false,
                control_last: [0, 0],
            },
        );
        self.schedule(client, conn, PacketKind::Connected, now_us + latency);
        self.schedule(host, conn, PacketKind::Connected, now_us + latency);
    }

    fn send_control(
        &mut self,
        sender: u64,
        conn: u32,
        payload: Vec<u8>,
        now_us: u64,
    ) -> Result<(), NetError> {
        let (peer, deliver) = {
            let record = self
                .connections
                .get_mut(&conn)
                .ok_or_else(|| NetError::Control("unknown connection".to_string()))?;
            if record.closed {
                return Err(NetError::Control("connection closed".to_string()));
            }
            let (peer, dir) = if record.a == sender {
                (record.b, 0)
            } else if record.b == sender {
                (record.a, 1)
            } else {
                return Err(NetError::Control("unknown connection".to_string()));
            };
            let latency = duration_us(record.profile.latency);
            let jitter = jitter_us(&mut record.rng, record.profile.jitter);
            let mut deliver = now_us + latency + jitter;
            if deliver <= record.control_last[dir] && deliver > now_us {
                deliver = deliver.max(record.control_last[dir] + 1);
            }
            if deliver <= record.control_last[dir] {
                deliver = record.control_last[dir] + 1;
            }
            record.control_last[dir] = deliver;
            (peer, deliver)
        };
        self.schedule(peer, conn, PacketKind::Control(payload), deliver);
        Ok(())
    }

    fn send_datagram(
        &mut self,
        sender: u64,
        conn: u32,
        payload: Vec<u8>,
        now_us: u64,
    ) -> Result<(), NetError> {
        let (peer, deliveries) = {
            let record = self
                .connections
                .get_mut(&conn)
                .ok_or_else(|| NetError::Datagram("unknown connection".to_string()))?;
            if record.closed {
                return Err(NetError::Datagram("connection closed".to_string()));
            }
            let peer = if record.a == sender {
                record.b
            } else if record.b == sender {
                record.a
            } else {
                return Err(NetError::Datagram("unknown connection".to_string()));
            };
            let profile = record.profile;
            let mut deliveries = Vec::new();
            if !chance(&mut record.rng, profile.loss_permille) {
                let latency = duration_us(profile.latency);
                let jitter = jitter_us(&mut record.rng, profile.jitter);
                let mut deliver = now_us + latency + jitter;
                if chance(&mut record.rng, profile.reorder_permille) {
                    deliver += duration_us(profile.reorder_extra);
                }
                deliveries.push(deliver);
                if chance(&mut record.rng, profile.duplicate_permille) {
                    deliveries.push(deliver + 1000);
                }
            }
            (peer, deliveries)
        };
        for deliver in deliveries {
            self.schedule(peer, conn, PacketKind::Datagram(payload.clone()), deliver);
        }
        Ok(())
    }

    fn close_from(&mut self, sender: u64, conn: u32, now_us: u64) {
        let Some((peer, latency)) = self.connections.get_mut(&conn).and_then(|record| {
            if record.closed {
                return None;
            }
            let peer = if record.a == sender {
                record.b
            } else if record.b == sender {
                record.a
            } else {
                return None;
            };
            record.closed = true;
            Some((peer, duration_us(record.profile.latency)))
        }) else {
            return;
        };
        self.schedule(peer, conn, PacketKind::Closed, now_us + latency);
    }

    fn drop_endpoint(&mut self, endpoint: u64) {
        let conns: Vec<u32> = self
            .connections
            .iter()
            .filter(|(_, record)| !record.closed && (record.a == endpoint || record.b == endpoint))
            .map(|(&conn, _)| conn)
            .collect();
        let now = self.now_us;
        for conn in conns {
            self.close_from(endpoint, conn, now);
        }
        self.endpoints.remove(&endpoint);
    }
}

/// A shared virtual network cloud. Cheap to clone (reference counted).
#[derive(Clone)]
pub struct InMemoryNetwork {
    inner: Rc<RefCell<Inner>>,
}

impl Default for InMemoryNetwork {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryNetwork {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner::new())),
        }
    }

    /// Creates the listening host endpoint and returns it with its ticket.
    #[must_use]
    pub fn host(&self, seed: u64) -> (InMemoryTransport, String) {
        let mut inner = self.inner.borrow_mut();
        let id = inner.alloc_endpoint(true);
        let ticket = format!("inmem:{id}");
        let transport = InMemoryTransport {
            inner: Rc::clone(&self.inner),
            endpoint: id,
            profile: NetworkProfile::clean(),
            seed,
            open_connections: Vec::new(),
        };
        (transport, ticket)
    }

    /// Creates a client endpoint whose future connection to the host uses
    /// `profile` for both directions.
    #[must_use]
    pub fn client(&self, profile: NetworkProfile, seed: u64) -> InMemoryTransport {
        let mut inner = self.inner.borrow_mut();
        let id = inner.alloc_endpoint(false);
        InMemoryTransport {
            inner: Rc::clone(&self.inner),
            endpoint: id,
            profile,
            seed,
            open_connections: Vec::new(),
        }
    }
}

/// One endpoint of an [`InMemoryNetwork`], implementing [`NetTransport`].
pub struct InMemoryTransport {
    inner: Rc<RefCell<Inner>>,
    endpoint: u64,
    profile: NetworkProfile,
    seed: u64,
    open_connections: Vec<u32>,
}

impl InMemoryTransport {
    fn parse_ticket(ticket: &str) -> Option<u64> {
        ticket.trim().strip_prefix("inmem:")?.parse::<u64>().ok()
    }
}

impl NetTransport for InMemoryTransport {
    fn dial(&mut self, ticket: &str) -> Result<(), NetError> {
        let host = Self::parse_ticket(ticket)
            .ok_or_else(|| NetError::Connection("invalid in-memory ticket".to_string()))?;
        let mut inner = self.inner.borrow_mut();
        let listening = inner
            .endpoints
            .get(&host)
            .is_some_and(|endpoint| endpoint.listening);
        if !listening {
            return Err(NetError::Connection("host not found".to_string()));
        }
        let Some(endpoint) = inner.endpoints.get_mut(&self.endpoint) else {
            return Err(NetError::Connection("endpoint dropped".to_string()));
        };
        if endpoint.pending_dial.is_some() {
            return Err(NetError::Connection("dial already pending".to_string()));
        }
        endpoint.pending_dial = Some(host);
        Ok(())
    }

    fn poll(&mut self, now: Duration, events: &mut Vec<TransportEvent>) {
        let now_us = duration_us(now);
        let mut packets = Vec::new();
        {
            let mut inner = self.inner.borrow_mut();
            inner.now_us = now_us;
            let pending = inner
                .endpoints
                .get_mut(&self.endpoint)
                .and_then(|endpoint| endpoint.pending_dial.take());
            if let Some(host) = pending {
                inner.connect(self.endpoint, host, self.profile, self.seed, now_us);
            }
            inner.drain(now_us);
            if let Some(endpoint) = inner.endpoints.get_mut(&self.endpoint) {
                packets.extend(endpoint.inbox.drain(..));
            }
        }
        for packet in packets {
            let conn = ConnId(packet.conn);
            match packet.kind {
                PacketKind::Connected => {
                    if !self.open_connections.contains(&packet.conn) {
                        self.open_connections.push(packet.conn);
                    }
                    events.push(TransportEvent::Connected(conn));
                }
                PacketKind::Closed => {
                    self.open_connections.retain(|&open| open != packet.conn);
                    events.push(TransportEvent::Closed(conn));
                }
                PacketKind::Control(bytes) => events.push(TransportEvent::Control(conn, bytes)),
                PacketKind::Datagram(bytes) => events.push(TransportEvent::Datagram(conn, bytes)),
            }
        }
    }

    fn send_control(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError> {
        let now_us = duration_us(now);
        let mut inner = self.inner.borrow_mut();
        inner.send_control(self.endpoint, conn.0, payload.to_vec(), now_us)
    }

    fn send_datagram(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError> {
        if payload.len() > self.max_datagram_size() {
            return Err(NetError::Datagram(format!(
                "datagram is {} bytes, limit is {}",
                payload.len(),
                self.max_datagram_size()
            )));
        }
        let now_us = duration_us(now);
        let mut inner = self.inner.borrow_mut();
        inner.send_datagram(self.endpoint, conn.0, payload.to_vec(), now_us)
    }

    fn max_datagram_size(&self) -> usize {
        IN_MEMORY_MAX_DATAGRAM_SIZE
    }

    fn close(&mut self, now: Duration, conn: ConnId, _reason: &str) {
        let now_us = duration_us(now);
        self.open_connections.retain(|&open| open != conn.0);
        let mut inner = self.inner.borrow_mut();
        inner.close_from(self.endpoint, conn.0, now_us);
    }
}

impl Drop for InMemoryTransport {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.drop_endpoint(self.endpoint);
        }
    }
}
