//! Real iroh transport behind [`NetTransport`].
//!
//! [`IrohTransport`] is a synchronous, non-blocking handle. Binding an endpoint
//! creates driver tasks on the caller's tokio runtime (the CLI owns the
//! runtime; this crate never creates a thread or a runtime). The driver
//! accepts or dials connections, carries control messages as length-prefixed
//! frames on one reliable bidirectional stream per peer, and carries
//! datagrams over QUIC datagrams.
//!
//! Events flow back through a bounded channel drained by
//! [`NetTransport::poll`]. When the caller stops polling, channel sends
//! suspend and QUIC flow control presses back on the peer instead of growing
//! memory without bound.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointId, Watcher};
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use crate::transport::{ConnId, NetTransport, TransportEvent};
use crate::{
    ALPN, JoinInfo, MAX_CONTROL_MESSAGE_BYTES, NetError, PathInfo, RelayChoice, TransportConfig,
    bind_endpoint, connection_paths, read_control_frame, selected_path_info, wait_join_info_for,
    write_control_frame,
};

/// Datagram budget reported before any connection exists, in bytes. 1200 is
/// the QUIC datagram minimum guarantee; once a connection is open the live
/// `Connection::max_datagram_size()` (measured 1162-1414 B) is reported.
const FALLBACK_MAX_DATAGRAM_SIZE: usize = 1200;
const EVENT_QUEUE_CAPACITY: usize = 1024;
const CONN_COMMAND_CAPACITY: usize = 256;
const DRIVER_QUEUE_CAPACITY: usize = 16;
/// A dial that has not completed in this time reports `Closed` and gives up.
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// A QUIC handshake accepted by a host must finish in this time.
const INCOMING_TIMEOUT: Duration = Duration::from_secs(10);
/// An accepted peer must open its control stream in this time.
const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a closing connection waits for the peer to read and acknowledge
/// the final control frames before the connection is closed anyway.
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_secs(3);
/// Upper bound on waiting for the endpoint driver to finish closing.
const CLOSE_ENDPOINT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Host,
    Client,
}

enum DriverCommand {
    Dial { conn: ConnId, join: JoinInfo },
}

enum ConnCommand {
    Control(Vec<u8>),
    Datagram(Vec<u8>),
    Close(String),
}

struct ConnSlot {
    commands: mpsc::Sender<ConnCommand>,
    connection: Connection,
}

struct Shared {
    slots: Mutex<BTreeMap<ConnId, ConnSlot>>,
    next_conn: AtomicU32,
    events_tx: mpsc::Sender<TransportEvent>,
}

impl Shared {
    fn next_conn(&self) -> ConnId {
        ConnId(self.next_conn.fetch_add(1, Ordering::Relaxed))
    }

    fn command_sender(&self, conn: ConnId) -> Option<mpsc::Sender<ConnCommand>> {
        let slots = self.slots.lock().ok()?;
        slots.get(&conn).map(|slot| slot.commands.clone())
    }

    fn remove_slot(&self, conn: ConnId) {
        if let Ok(mut slots) = self.slots.lock() {
            slots.remove(&conn);
        }
    }

    /// Queues one event; `false` when the handle (and its receiving end) is
    /// gone, so the task should stop.
    async fn emit(&self, event: TransportEvent) -> bool {
        self.events_tx.send(event).await.is_ok()
    }
}

/// Real iroh endpoint implementing [`NetTransport`].
///
/// Create it from inside the caller-owned tokio runtime:
///
/// ```no_run
/// use std::time::Duration;
///
/// use net::{IrohTransport, RelayChoice, TransportConfig};
///
/// # async fn example() -> Result<(), net::NetError> {
/// let config = TransportConfig {
///     relay: RelayChoice::Direct,
///     bind_addr: Some("127.0.0.1:0".parse().expect("loopback address")),
/// };
/// let host = IrohTransport::bind_host(config).await?;
/// let ticket = host.wait_join_info(Duration::from_secs(5)).await?;
/// assert!(ticket.to_string().starts_with("endpoint"));
/// # Ok(())
/// # }
/// ```
///
/// `bind_host` and `bind_client` spawn the driver task on the current tokio
/// runtime. The synchronous [`NetTransport`] methods only queue commands and
/// drain the event queue, so the CLI frame loop never blocks. Dropping the
/// handle closes the endpoint through the driver; [`Self::shutdown`] waits
/// for that cleanup to finish.
pub struct IrohTransport {
    role: Role,
    shared: Arc<Shared>,
    endpoint: Endpoint,
    relay: RelayChoice,
    driver_tx: Option<mpsc::Sender<DriverCommand>>,
    driver: Option<tokio::task::JoinHandle<()>>,
    events_rx: mpsc::Receiver<TransportEvent>,
    dialed: bool,
}

impl IrohTransport {
    /// Binds a listening host endpoint and spawns its driver on the current
    /// tokio runtime.
    pub async fn bind_host(config: TransportConfig) -> Result<Self, NetError> {
        Self::bind(config, Role::Host).await
    }

    /// Binds a client endpoint (no connection yet) and spawns its driver on
    /// the current tokio runtime.
    pub async fn bind_client(config: TransportConfig) -> Result<Self, NetError> {
        Self::bind(config, Role::Client).await
    }

    async fn bind(config: TransportConfig, role: Role) -> Result<Self, NetError> {
        let runtime = Handle::try_current()
            .map_err(|_| NetError::Bind("no tokio runtime in scope".to_string()))?;
        let endpoint = bind_endpoint(&config).await?;
        let relay = config.relay;
        let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        let (driver_tx, driver_rx) = mpsc::channel(DRIVER_QUEUE_CAPACITY);
        let shared = Arc::new(Shared {
            slots: Mutex::new(BTreeMap::new()),
            next_conn: AtomicU32::new(1),
            events_tx,
        });
        let driver = match role {
            Role::Host => {
                let endpoint = endpoint.clone();
                let shared = Arc::clone(&shared);
                runtime.spawn(host_driver(endpoint, shared, driver_rx))
            }
            Role::Client => {
                let endpoint = endpoint.clone();
                let shared = Arc::clone(&shared);
                runtime.spawn(client_driver(endpoint, shared, driver_rx))
            }
        };
        Ok(Self {
            role,
            shared,
            endpoint,
            relay,
            driver_tx: Some(driver_tx),
            driver: Some(driver),
            events_rx,
            dialed: false,
        })
    }

    /// This endpoint's identifier.
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Current join ticket. Call [`Self::wait_join_info`] first in relay modes
    /// so the ticket includes a home relay.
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

    /// Closes the endpoint and waits (bounded) for its driver task to finish.
    ///
    /// Keeping the transport alive after dropping it is not needed:
    /// `NetTransport::close` closes one connection, while `shutdown` closes
    /// the whole endpoint.
    pub async fn shutdown(mut self) {
        self.driver_tx.take();
        if let Some(driver) = self.driver.take() {
            let _ = tokio::time::timeout(CLOSE_ENDPOINT_TIMEOUT, driver).await;
        }
    }
}

impl NetTransport for IrohTransport {
    fn dial(&mut self, ticket: &str) -> Result<(), NetError> {
        if self.role != Role::Client {
            return Err(NetError::Connection(
                "transport is not a client".to_string(),
            ));
        }
        if self.dialed {
            return Ok(());
        }
        let join = JoinInfo::parse(ticket)?;
        let conn = self.shared.next_conn();
        let sender = self.driver_tx.as_ref().ok_or(NetError::Closed)?;
        sender
            .try_send(DriverCommand::Dial { conn, join })
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => {
                    NetError::Connection("driver queue full".to_string())
                }
                mpsc::error::TrySendError::Closed(_) => NetError::Closed,
            })?;
        self.dialed = true;
        Ok(())
    }

    fn poll(&mut self, _now: Duration, events: &mut Vec<TransportEvent>) {
        while let Ok(event) = self.events_rx.try_recv() {
            events.push(event);
        }
    }

    fn send_control(
        &mut self,
        _now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError> {
        if payload.len() > MAX_CONTROL_MESSAGE_BYTES {
            return Err(NetError::ControlMessageTooLarge {
                size: payload.len(),
                max: MAX_CONTROL_MESSAGE_BYTES,
            });
        }
        let sender = self
            .shared
            .command_sender(conn)
            .ok_or_else(|| NetError::Control("unknown connection".to_string()))?;
        sender
            .try_send(ConnCommand::Control(payload.to_vec()))
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => {
                    NetError::Control("outbound queue full".to_string())
                }
                mpsc::error::TrySendError::Closed(_) => {
                    NetError::Control("connection closed".to_string())
                }
            })
    }

    fn send_datagram(
        &mut self,
        _now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), NetError> {
        let (sender, limit) = {
            let Ok(slots) = self.shared.slots.lock() else {
                return Err(NetError::Datagram(
                    "transport state unavailable".to_string(),
                ));
            };
            let Some(slot) = slots.get(&conn) else {
                return Err(NetError::Datagram("unknown connection".to_string()));
            };
            (slot.commands.clone(), slot.connection.max_datagram_size())
        };
        let Some(limit) = limit else {
            return Err(NetError::Datagram(
                "datagrams are not supported on this connection".to_string(),
            ));
        };
        if payload.len() > limit {
            return Err(NetError::Datagram(format!(
                "datagram is {} bytes, limit is {limit}",
                payload.len()
            )));
        }
        sender
            .try_send(ConnCommand::Datagram(payload.to_vec()))
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => {
                    NetError::Datagram("outbound queue full".to_string())
                }
                mpsc::error::TrySendError::Closed(_) => {
                    NetError::Datagram("connection closed".to_string())
                }
            })
    }

    fn max_datagram_size(&self) -> usize {
        let Ok(slots) = self.shared.slots.lock() else {
            return FALLBACK_MAX_DATAGRAM_SIZE;
        };
        let mut smallest: Option<usize> = None;
        for slot in slots.values() {
            let Some(size) = slot.connection.max_datagram_size() else {
                continue;
            };
            smallest = Some(smallest.map_or(size, |current| current.min(size)));
        }
        smallest.unwrap_or(FALLBACK_MAX_DATAGRAM_SIZE)
    }

    fn path_info(&self, conn: ConnId) -> Option<PathInfo> {
        let connection = {
            let slots = self.shared.slots.lock().ok()?;
            slots.get(&conn)?.connection.clone()
        };
        selected_path_info(&connection_paths(&connection))
    }

    fn close(&mut self, _now: Duration, conn: ConnId, reason: &str) {
        let slot = {
            let Ok(mut slots) = self.shared.slots.lock() else {
                return;
            };
            slots.remove(&conn)
        };
        let Some(slot) = slot else {
            return;
        };
        match slot
            .commands
            .try_send(ConnCommand::Close(reason.to_string()))
        {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                slot.connection.close(0u32.into(), reason.as_bytes());
            }
        }
    }
}

async fn host_driver(
    endpoint: Endpoint,
    shared: Arc<Shared>,
    mut commands: mpsc::Receiver<DriverCommand>,
) {
    loop {
        tokio::select! {
            biased;
            command = commands.recv() => {
                if command.is_none() {
                    break;
                }
            }
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let endpoint = endpoint.clone();
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    accept_host_connection(endpoint, shared, incoming).await;
                });
            }
        }
    }
    endpoint.close().await;
    if let Ok(mut slots) = shared.slots.lock() {
        slots.clear();
    }
}

async fn client_driver(
    endpoint: Endpoint,
    shared: Arc<Shared>,
    mut commands: mpsc::Receiver<DriverCommand>,
) {
    while let Some(command) = commands.recv().await {
        match command {
            DriverCommand::Dial { conn, join } => {
                let endpoint = endpoint.clone();
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    dial_and_serve(endpoint, shared, conn, join).await;
                });
            }
        }
    }
    endpoint.close().await;
    if let Ok(mut slots) = shared.slots.lock() {
        slots.clear();
    }
}

async fn dial_and_serve(endpoint: Endpoint, shared: Arc<Shared>, conn: ConnId, join: JoinInfo) {
    let connected =
        tokio::time::timeout(DIAL_TIMEOUT, endpoint.connect(join.endpoint_addr(), ALPN)).await;
    let Ok(Ok(connection)) = connected else {
        shared.emit(TransportEvent::Closed(conn)).await;
        return;
    };
    let opened = tokio::time::timeout(STREAM_OPEN_TIMEOUT, connection.open_bi()).await;
    let Ok(Ok((send, recv))) = opened else {
        if connection.close_reason().is_none() {
            connection.close(0u32.into(), b"control stream failed");
        }
        shared.emit(TransportEvent::Closed(conn)).await;
        return;
    };
    let (command_tx, command_rx) = mpsc::channel(CONN_COMMAND_CAPACITY);
    {
        let Ok(mut slots) = shared.slots.lock() else {
            if connection.close_reason().is_none() {
                connection.close(0u32.into(), b"transport closed");
            }
            return;
        };
        slots.insert(
            conn,
            ConnSlot {
                commands: command_tx,
                connection: connection.clone(),
            },
        );
    }
    if !shared.emit(TransportEvent::Connected(conn)).await {
        shared.remove_slot(conn);
        if connection.close_reason().is_none() {
            connection.close(0u32.into(), b"transport closed");
        }
        return;
    }
    serve(shared, conn, connection, send, recv, command_rx).await;
}

async fn accept_host_connection(
    endpoint: Endpoint,
    shared: Arc<Shared>,
    incoming: iroh::endpoint::Incoming,
) {
    let handshake = async {
        tokio::select! {
            result = async { incoming.await } => {
                result.map_err(|err| NetError::Connection(err.to_string()))
            }
            _ = endpoint.closed() => Err(NetError::Closed),
        }
    };
    let Ok(Ok(connection)) = tokio::time::timeout(INCOMING_TIMEOUT, handshake).await else {
        return;
    };
    let accepted = async {
        tokio::select! {
            result = connection.accept_bi() => {
                result.map_err(|err| NetError::Control(err.to_string()))
            }
            _ = connection.closed() => Err(NetError::Closed),
            _ = endpoint.closed() => Err(NetError::Closed),
        }
    };
    let Ok(Ok((send, recv))) = tokio::time::timeout(STREAM_OPEN_TIMEOUT, accepted).await else {
        if connection.close_reason().is_none() {
            connection.close(0u32.into(), b"no control stream");
        }
        return;
    };
    let conn = shared.next_conn();
    let (command_tx, command_rx) = mpsc::channel(CONN_COMMAND_CAPACITY);
    {
        let Ok(mut slots) = shared.slots.lock() else {
            if connection.close_reason().is_none() {
                connection.close(0u32.into(), b"transport closed");
            }
            return;
        };
        slots.insert(
            conn,
            ConnSlot {
                commands: command_tx,
                connection: connection.clone(),
            },
        );
    }
    if !shared.emit(TransportEvent::Connected(conn)).await {
        shared.remove_slot(conn);
        if connection.close_reason().is_none() {
            connection.close(0u32.into(), b"transport closed");
        }
        return;
    }
    serve(shared, conn, connection, send, recv, command_rx).await;
}

enum ServeExit {
    LocalClose,
    PeerGone,
}

async fn serve(
    shared: Arc<Shared>,
    conn: ConnId,
    connection: Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    mut commands: mpsc::Receiver<ConnCommand>,
) {
    let exit = {
        let writer = async {
            while let Some(command) = commands.recv().await {
                match command {
                    ConnCommand::Control(bytes) => {
                        if write_control_frame(&mut send, &bytes).await.is_err() {
                            return ServeExit::PeerGone;
                        }
                    }
                    ConnCommand::Datagram(bytes) => {
                        let _ = connection.send_datagram(bytes.into());
                    }
                    ConnCommand::Close(reason) => {
                        let _ = send.finish();
                        // Wait for the peer to read the stream to EOF and close
                        // its side, so our CONNECTION_CLOSE cannot make it drop
                        // an unread final Reject/Bye frame.
                        let _ = tokio::time::timeout(CLOSE_FLUSH_TIMEOUT, async {
                            let _ = send.stopped().await;
                            let _ = connection.closed().await;
                        })
                        .await;
                        if connection.close_reason().is_none() {
                            connection.close(0u32.into(), reason.as_bytes());
                        }
                        return ServeExit::LocalClose;
                    }
                }
            }
            if connection.close_reason().is_none() {
                connection.close(0u32.into(), b"closed");
            }
            ServeExit::LocalClose
        };
        let control_reader = async {
            loop {
                match read_control_frame(&mut recv).await {
                    Ok(Some(bytes)) => {
                        if !shared.emit(TransportEvent::Control(conn, bytes)).await {
                            return ServeExit::LocalClose;
                        }
                    }
                    Ok(None) | Err(_) => return ServeExit::PeerGone,
                }
            }
        };
        let datagram_reader = async {
            loop {
                match connection.read_datagram().await {
                    Ok(bytes) => {
                        if !shared
                            .emit(TransportEvent::Datagram(conn, bytes.to_vec()))
                            .await
                        {
                            return ServeExit::LocalClose;
                        }
                    }
                    Err(_) => return ServeExit::PeerGone,
                }
            }
        };
        tokio::select! {
            exit = writer => exit,
            exit = control_reader => exit,
            exit = datagram_reader => exit,
        }
    };
    if connection.close_reason().is_none() {
        connection.close(0u32.into(), b"closed");
    }
    shared.remove_slot(conn);
    if matches!(exit, ServeExit::PeerGone) {
        shared.emit(TransportEvent::Closed(conn)).await;
    }
}
