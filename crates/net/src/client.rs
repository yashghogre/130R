//! Client loop: join handshake, lobby updates, clock sync, fixed-rate input
//! sampling with redundancy, snapshot buffering and host-lost detection.
//!
//! The loop never blocks. The CLI frame loop calls [`ClientSession::poll`] with
//! its monotonic time and a closure returning the local canonical
//! [`ActionState`]; between polls it sends lobby choices or leaves.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use engine::car::Compound;
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::race::RaceSnapshot;

use crate::PathInfo;
use crate::buffer::{SnapshotBuffer, SnapshotFrame};
use crate::codec::{
    Bye, ByeReason, Hello, InputFrame, Lobby, LobbyConfig, MAX_INPUT_FRAME_TICKS, MAX_TICKET_BYTES,
    Message, PROTOCOL_VERSION, Ping, PlayerChoice, Pong, ProtocolError, RejectReason, Snapshot,
    Welcome, decode_message, encode_message, hold_repeat, validate_app_version, validate_choice,
    validate_player_name,
};
use crate::transport::{ConnId, NetTransport, TransportEvent};

/// Default extra input lead beyond RTT/2 + one batch, in 500 Hz ticks (8 ms).
pub const DEFAULT_INPUT_MARGIN_TICKS: u16 = 4;
/// Largest accepted per-client extra input margin.
pub const MAX_INPUT_MARGIN_TICKS: u16 = 64;
/// Upper bound on the computed input lead, in 500 Hz ticks (320 ms).
pub const MAX_INPUT_LEAD_TICKS: u64 = 160;
/// RTT assumed before the first `Pong` arrives, in 500 Hz ticks (100 ms).
pub const DEFAULT_ASSUMED_RTT_TICKS: u64 = 50;
/// Render delay behind the estimated host tick, in ticks (100 ms).
pub const CLIENT_INTERPOLATION_DELAY_TICKS: u64 = 50;
/// Client declares the host lost after 3 s without a new snapshot.
pub const HOST_LOST_TIMEOUT_TICKS: u64 = 1500;
/// Ping interval on the client, local ticks (250 ms).
pub const PING_INTERVAL_TICKS: u64 = 125;

/// Lifecycle phase of [`ClientSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPhase {
    Connecting,
    Handshaking,
    Lobby,
    Racing,
    Finished,
    Lost,
    Rejected,
    Closed,
}

/// Something the client UI needs to know after a poll.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// The transport completed the dial and the control stream is ready.
    Connected,
    /// The host refused the join request.
    Rejected(RejectReason),
    /// The host accepted the join and assigned `seat`.
    Joined { seat: u8, host_app_version: String },
    /// Lobby state changed (also emitted right after `Joined`).
    Lobby(Lobby),
    /// The race started.
    Started {
        seed: u64,
        config: LobbyConfig,
        start_tick: u64,
    },
    /// Authoritative final classification snapshot.
    RaceOver(Box<RaceSnapshot>),
    /// No snapshot arrived for 3 s during the race.
    HostLost,
    /// The host sent a leave/removal notice.
    Bye(ByeReason),
    /// The transport connection closed before the race finished.
    Disconnected,
}

/// Configuration for one client session.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub ticket: String,
    pub app_version: String,
    pub name: String,
    pub team: u8,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub compound: Compound,
    pub input_period_ticks: u8,
    pub input_margin_ticks: u16,
}

impl ClientConfig {
    /// Defaults for the given join ticket and player name.
    #[must_use]
    pub fn new(ticket: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            ticket: ticket.into(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            name: name.into(),
            team: 0,
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            compound: Compound::Medium,
            input_period_ticks: crate::host::DEFAULT_INPUT_PERIOD_TICKS,
            input_margin_ticks: DEFAULT_INPUT_MARGIN_TICKS,
        }
    }
}

struct StartState {
    start_tick: u64,
}

struct ClockSync {
    best_rtt_us: Option<u64>,
    offset_us: Option<i64>,
}

impl ClockSync {
    fn new() -> Self {
        Self {
            best_rtt_us: None,
            offset_us: None,
        }
    }

    /// Applies a `Pong.host_tick` sample from a ping sent `rtt_us` ago. The
    /// lowest-RTT sample wins; ties keep the earlier sample (deterministic).
    fn on_pong(&mut self, host_tick: u64, rtt_us: u64, recv_local_us: u64) {
        let better = self.best_rtt_us.is_none_or(|best| rtt_us < best);
        if !better {
            return;
        }
        self.best_rtt_us = Some(rtt_us);
        let host_us = i128::from(host_tick) * 2000 + i128::from(rtt_us) / 2;
        let candidate = host_us - i128::from(recv_local_us);
        self.offset_us = Some(candidate.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64);
    }

    /// Anchors the offset to a snapshot taken at host engine `tick` (the host
    /// sends snapshots at host timeline `start_tick + tick`; tick 0 is sent
    /// early with `Start` and must not be used).
    fn anchor_from_snapshot(&mut self, start_tick: u64, tick: u64, recv_local_us: u64) {
        if tick == 0 {
            return;
        }
        let one_way_us = self.best_rtt_us.map_or(0, |rtt| rtt / 2);
        let host_send_us =
            (i128::from(start_tick) + i128::from(tick)) * 2000 + i128::from(one_way_us);
        let candidate = host_send_us - i128::from(recv_local_us);
        let candidate = candidate.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        match self.offset_us {
            None => self.offset_us = Some(candidate),
            Some(current) => {
                let estimated = i128::from(recv_local_us) + i128::from(current);
                if estimated + 4000 < i128::from(start_tick + tick) * 2000 {
                    self.offset_us = Some(candidate);
                }
            }
        }
    }

    fn estimated_host_us(&self, local_us: u64) -> Option<i64> {
        let offset = self.offset_us?;
        let estimate = i128::from(local_us) + i128::from(offset);
        Some(estimate.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
    }

    fn estimated_host_tick(&self, local_us: u64) -> Option<u64> {
        let estimate = self.estimated_host_us(local_us)?;
        if estimate <= 0 {
            Some(0)
        } else {
            Some((estimate as u64) / 2000)
        }
    }

    fn rtt_ms(&self) -> Option<u32> {
        self.best_rtt_us
            .map(|rtt| ((rtt + 500) / 1000).min(u64::from(u32::MAX)) as u32)
    }

    /// Input lead in ticks: ceil(RTT/2) + one sampling batch + margin, capped.
    fn lead_ticks(&self, period_ticks: u64, margin_ticks: u64) -> u64 {
        let one_way = match self.best_rtt_us {
            Some(rtt_us) => rtt_us.div_ceil(4000),
            None => DEFAULT_ASSUMED_RTT_TICKS / 2,
        };
        (one_way + period_ticks + margin_ticks).min(MAX_INPUT_LEAD_TICKS)
    }
}

/// Client-side multiplayer loop.
pub struct ClientSession {
    transport: Box<dyn NetTransport>,
    ticket: String,
    app_version: String,
    name: String,
    team: u8,
    preset: Preset,
    calibration: SteeringCalibration,
    compound: Compound,
    input_period_ticks: u8,
    input_margin_ticks: u16,
    choice: PlayerChoice,
    epoch: Option<Duration>,
    conn: Option<ConnId>,
    phase: ClientPhase,
    seat: Option<u8>,
    lobby: Option<Lobby>,
    host_app_version: Option<String>,
    clock: ClockSync,
    ping_sent: BTreeMap<u32, u64>,
    next_ping_seq: u32,
    next_ping_tick: u64,
    start: Option<StartState>,
    buffer: SnapshotBuffer,
    last_snapshot_us: u64,
    host_lost_sent: bool,
    final_snapshot: Option<RaceSnapshot>,
    next_block: u64,
    newest_tick: u64,
    ack_input_tick: u64,
    tick_history: BTreeMap<u64, ActionState>,
    pending_events: VecDeque<ClientEvent>,
    link_events: Vec<TransportEvent>,
}

impl ClientSession {
    /// Creates a client over a fresh client transport. The dial starts on the
    /// first poll.
    pub fn new(
        transport: Box<dyn NetTransport>,
        config: ClientConfig,
    ) -> Result<Self, ProtocolError> {
        let ticket = config.ticket.trim().to_string();
        if ticket.is_empty() || ticket.len() > MAX_TICKET_BYTES {
            return Err(ProtocolError::BadValue("ticket"));
        }
        let app_version = validate_app_version(&config.app_version)?;
        let name = validate_player_name(&config.name)?;
        validate_choice(
            config.team,
            config.preset,
            config.calibration,
            config.compound,
        )?;
        if !(crate::host::MIN_INPUT_PERIOD_TICKS..=crate::host::MAX_INPUT_PERIOD_TICKS)
            .contains(&config.input_period_ticks)
        {
            return Err(ProtocolError::BadValue("input_period_ticks"));
        }
        if config.input_margin_ticks > MAX_INPUT_MARGIN_TICKS {
            return Err(ProtocolError::BadValue("input_margin_ticks"));
        }
        let choice = PlayerChoice {
            team: config.team,
            preset: config.preset,
            calibration: config.calibration,
            compound: config.compound,
            ready: false,
        };
        Ok(Self {
            transport,
            ticket,
            app_version,
            name,
            team: config.team,
            preset: config.preset,
            calibration: config.calibration,
            compound: config.compound,
            input_period_ticks: config.input_period_ticks,
            input_margin_ticks: config.input_margin_ticks,
            choice,
            epoch: None,
            conn: None,
            phase: ClientPhase::Connecting,
            seat: None,
            lobby: None,
            host_app_version: None,
            clock: ClockSync::new(),
            ping_sent: BTreeMap::new(),
            next_ping_seq: 0,
            next_ping_tick: 0,
            start: None,
            buffer: SnapshotBuffer::new(),
            last_snapshot_us: 0,
            host_lost_sent: false,
            final_snapshot: None,
            next_block: 0,
            newest_tick: 0,
            ack_input_tick: 0,
            tick_history: BTreeMap::new(),
            pending_events: VecDeque::new(),
            link_events: Vec::new(),
        })
    }

    /// Current lifecycle phase.
    #[must_use]
    pub fn phase(&self) -> ClientPhase {
        self.phase
    }

    /// Assigned seat once welcomed.
    #[must_use]
    pub fn seat(&self) -> Option<u8> {
        self.seat
    }

    /// Host application version reported in `Welcome`.
    #[must_use]
    pub fn host_app_version(&self) -> Option<&str> {
        self.host_app_version.as_deref()
    }

    /// Current lobby view once welcomed.
    #[must_use]
    pub fn lobby(&self) -> Option<&Lobby> {
        self.lobby.as_ref()
    }

    /// Lowest-RTT round-trip estimate in milliseconds, once measured.
    #[must_use]
    pub fn rtt_ms(&self) -> Option<u32> {
        self.clock.rtt_ms()
    }

    /// Selected network path to the host, when connected and the transport
    /// reports path stats (`None` for transports without path stats such as
    /// the in-memory transport).
    #[must_use]
    pub fn host_path(&self) -> Option<PathInfo> {
        self.conn.and_then(|conn| self.transport.path_info(conn))
    }

    /// Authoritative final snapshot once `RaceOver` arrived.
    #[must_use]
    pub fn result(&self) -> Option<&RaceSnapshot> {
        self.final_snapshot.as_ref()
    }

    /// Newest buffered snapshot.
    #[must_use]
    pub fn latest_snapshot(&self) -> Option<&RaceSnapshot> {
        self.buffer.latest()
    }

    /// Interpolated client view on the render clock `(prev, current, alpha)`.
    #[must_use]
    pub fn frame(&self, now: Duration) -> Option<SnapshotFrame<'_>> {
        let epoch = self.epoch?;
        let start = self.start.as_ref()?;
        if !matches!(
            self.phase,
            ClientPhase::Racing | ClientPhase::Finished | ClientPhase::Lost
        ) {
            return None;
        }
        let local_us = u64::try_from(now.saturating_sub(epoch).as_micros()).unwrap_or(u64::MAX);
        let render_tick = match self.clock.estimated_host_us(local_us) {
            Some(estimate) => {
                estimate as f64 / 2000.0
                    - start.start_tick as f64
                    - CLIENT_INTERPOLATION_DELAY_TICKS as f64
            }
            None => f64::INFINITY,
        };
        self.buffer.frame_at(render_tick)
    }

    /// Updates the client's car choice and ready flag in the lobby.
    pub fn set_choice(&mut self, now: Duration, choice: PlayerChoice) -> Result<(), ProtocolError> {
        validate_choice(
            choice.team,
            choice.preset,
            choice.calibration,
            choice.compound,
        )?;
        if self.phase != ClientPhase::Lobby {
            return Err(ProtocolError::BadValue("not in lobby"));
        }
        let (Some(conn), Some(seat)) = (self.conn, self.seat) else {
            return Err(ProtocolError::BadValue("not connected"));
        };
        self.choice = choice;
        if let Some(lobby) = self.lobby.as_mut()
            && let Some(player) = lobby.players.get_mut(usize::from(seat))
        {
            player.team = choice.team;
            player.preset = choice.preset;
            player.calibration = choice.calibration;
            player.compound = choice.compound;
            player.ready = choice.ready;
        }
        let bytes = encode_message(&Message::PlayerChoice(choice))?;
        let _ = self.transport.send_control(now, conn, &bytes);
        Ok(())
    }

    /// Sets only the client's ready flag, keeping its current car choice.
    pub fn set_ready(&mut self, now: Duration, ready: bool) -> Result<(), ProtocolError> {
        let mut choice = self.choice;
        choice.ready = ready;
        self.set_choice(now, choice)
    }

    /// Leaves the lobby or race with `Bye { reason }` and closes the connection.
    pub fn leave(&mut self, now: Duration, reason: ByeReason) {
        if let Some(conn) = self.conn.take() {
            if let Ok(bytes) = encode_message(&Message::Bye(Bye { reason })) {
                let _ = self.transport.send_control(now, conn, &bytes);
            }
            self.transport.close(now, conn, "left");
        }
        if self.phase != ClientPhase::Finished && self.phase != ClientPhase::Rejected {
            self.phase = ClientPhase::Closed;
        }
    }

    /// Pumps the transport, handles timers, samples inputs at the fixed rate
    /// and returns UI events accumulated since the last poll.
    pub fn poll(
        &mut self,
        now: Duration,
        mut local_input: impl FnMut() -> ActionState,
    ) -> Vec<ClientEvent> {
        let now_us = self.ensure_epoch(now);
        let now_tick = now_us / 2000;
        if self.phase == ClientPhase::Connecting && self.transport.dial(&self.ticket).is_ok() {
            self.phase = ClientPhase::Handshaking;
        }
        self.link_events.clear();
        self.transport.poll(now, &mut self.link_events);
        let events = std::mem::take(&mut self.link_events);
        for event in events {
            self.handle_link_event(now, now_us, event);
        }
        if self.phase == ClientPhase::Racing {
            self.process_racing(now, now_us, &mut local_input);
        }
        self.send_due_pings(now, now_us, now_tick);
        self.pending_events.drain(..).collect()
    }

    fn ensure_epoch(&mut self, now: Duration) -> u64 {
        let epoch = *self.epoch.get_or_insert(now);
        u64::try_from(now.saturating_sub(epoch).as_micros()).unwrap_or(u64::MAX)
    }

    fn handle_link_event(&mut self, now: Duration, now_us: u64, event: TransportEvent) {
        match event {
            TransportEvent::Connected(conn) => {
                if self.conn.is_some() || self.phase != ClientPhase::Handshaking {
                    return;
                }
                self.conn = Some(conn);
                self.pending_events.push_back(ClientEvent::Connected);
                let hello = Hello {
                    protocol: PROTOCOL_VERSION,
                    app_version: self.app_version.clone(),
                    name: self.name.clone(),
                    team: self.team,
                    preset: self.preset,
                    calibration: self.calibration,
                    compound: self.compound,
                };
                if let Ok(bytes) = encode_message(&Message::Hello(hello)) {
                    let _ = self.transport.send_control(now, conn, &bytes);
                }
            }
            TransportEvent::Closed(conn) => {
                if self.conn.is_none()
                    && matches!(
                        self.phase,
                        ClientPhase::Connecting | ClientPhase::Handshaking
                    )
                {
                    self.phase = ClientPhase::Closed;
                    self.pending_events.push_back(ClientEvent::Disconnected);
                    return;
                }
                if self.conn != Some(conn) {
                    return;
                }
                self.conn = None;
                match self.phase {
                    ClientPhase::Racing => {
                        if !self.host_lost_sent {
                            self.host_lost_sent = true;
                            self.pending_events.push_back(ClientEvent::HostLost);
                        }
                        self.phase = ClientPhase::Lost;
                    }
                    ClientPhase::Connecting | ClientPhase::Handshaking | ClientPhase::Lobby => {
                        self.phase = ClientPhase::Closed;
                        self.pending_events.push_back(ClientEvent::Disconnected);
                    }
                    ClientPhase::Finished
                    | ClientPhase::Lost
                    | ClientPhase::Rejected
                    | ClientPhase::Closed => {}
                }
            }
            TransportEvent::Control(conn, bytes) => {
                if self.conn != Some(conn) {
                    return;
                }
                let Ok(message) = decode_message(&bytes) else {
                    return;
                };
                self.handle_control(now, now_us, message);
            }
            TransportEvent::Datagram(conn, bytes) => {
                if self.conn != Some(conn) {
                    return;
                }
                if let Ok(Message::Snapshot(snapshot)) = decode_message(&bytes) {
                    self.handle_snapshot(now_us, snapshot);
                }
            }
        }
    }

    fn sync_choice_from_lobby(&mut self) {
        let Some(seat) = self.seat else {
            return;
        };
        let Some(player) = self
            .lobby
            .as_ref()
            .and_then(|lobby| lobby.players.get(usize::from(seat)))
        else {
            return;
        };
        self.choice = PlayerChoice {
            team: player.team,
            preset: player.preset,
            calibration: player.calibration,
            compound: player.compound,
            ready: player.ready,
        };
    }

    fn handle_control(&mut self, now: Duration, now_us: u64, message: Message) {
        match message {
            Message::Welcome(welcome) => self.handle_welcome(now, welcome),
            Message::Reject(reject) => {
                self.phase = ClientPhase::Rejected;
                self.pending_events
                    .push_back(ClientEvent::Rejected(reject.reason));
                if let Some(conn) = self.conn.take() {
                    self.transport.close(now, conn, "rejected");
                }
            }
            Message::Lobby(lobby) => {
                let Some(seat) = self.seat else {
                    return;
                };
                if usize::from(seat) >= lobby.players.len() {
                    return;
                }
                if self.lobby.is_none() {
                    return;
                }
                self.lobby = Some(lobby.clone());
                self.sync_choice_from_lobby();
                self.pending_events.push_back(ClientEvent::Lobby(lobby));
            }
            Message::Start(start) => self.handle_start(now_us, start),
            Message::RaceOver(over) => self.handle_race_over(now_us, over),
            Message::Ping(ping) => {
                let pong = Message::Pong(Pong {
                    seq: ping.seq,
                    host_tick: self.clock.estimated_host_tick(now_us).unwrap_or(0),
                });
                if let Some(conn) = self.conn
                    && let Ok(bytes) = encode_message(&pong)
                {
                    let _ = self.transport.send_control(now, conn, &bytes);
                }
            }
            Message::Pong(pong) => {
                if let Some(sent_us) = self.ping_sent.remove(&pong.seq) {
                    let rtt_us = now_us.saturating_sub(sent_us);
                    self.clock.on_pong(pong.host_tick, rtt_us, now_us);
                }
            }
            Message::Bye(bye) => {
                self.pending_events.push_back(ClientEvent::Bye(bye.reason));
                if matches!(
                    self.phase,
                    ClientPhase::Racing
                        | ClientPhase::Lobby
                        | ClientPhase::Handshaking
                        | ClientPhase::Connecting
                ) {
                    self.phase = ClientPhase::Lost;
                }
                if let Some(conn) = self.conn.take() {
                    self.transport.close(now, conn, "bye");
                }
            }
            _ => {}
        }
    }

    fn handle_welcome(&mut self, _now: Duration, welcome: Welcome) {
        if !matches!(self.phase, ClientPhase::Handshaking | ClientPhase::Lobby) {
            return;
        }
        if usize::from(welcome.seat) >= welcome.players.len() {
            return;
        }
        self.seat = Some(welcome.seat);
        self.host_app_version = Some(welcome.host_app_version.clone());
        let lobby = Lobby {
            config: welcome.config,
            players: welcome.players,
        };
        self.lobby = Some(lobby.clone());
        self.phase = ClientPhase::Lobby;
        self.next_ping_tick = 0;
        self.sync_choice_from_lobby();
        self.pending_events.push_back(ClientEvent::Joined {
            seat: welcome.seat,
            host_app_version: welcome.host_app_version,
        });
        self.pending_events.push_back(ClientEvent::Lobby(lobby));
    }

    fn handle_start(&mut self, now_us: u64, start: crate::codec::Start) {
        if self.start.is_some() {
            return;
        }
        if self.lobby.is_none() {
            return;
        }
        if let Some(lobby) = self.lobby.as_mut() {
            lobby.config = start.config;
        }
        self.start = Some(StartState {
            start_tick: start.start_tick,
        });
        self.phase = ClientPhase::Racing;
        self.next_block = 0;
        self.newest_tick = 0;
        self.ack_input_tick = 0;
        self.tick_history.clear();
        self.host_lost_sent = false;
        self.last_snapshot_us = now_us;
        if let (Some(tick), Some(received_us)) =
            (self.buffer.latest_tick(), self.buffer.latest_received_us())
        {
            self.clock
                .anchor_from_snapshot(start.start_tick, tick, received_us);
        }
        self.pending_events.push_back(ClientEvent::Started {
            seed: start.seed,
            config: start.config,
            start_tick: start.start_tick,
        });
    }

    fn handle_race_over(&mut self, now_us: u64, over: crate::codec::RaceOver) {
        let Some(lobby) = self.lobby.as_ref() else {
            return;
        };
        let names: Vec<String> = lobby
            .players
            .iter()
            .map(|player| player.name.clone())
            .collect();
        let Ok(race) = over.to_race(&names) else {
            return;
        };
        self.buffer
            .insert(over.seq(), over.tick(), now_us, race.clone());
        self.final_snapshot = Some(race.clone());
        if self.phase != ClientPhase::Finished {
            self.phase = ClientPhase::Finished;
            self.pending_events
                .push_back(ClientEvent::RaceOver(Box::new(race)));
        }
    }

    fn handle_snapshot(&mut self, now_us: u64, snapshot: Snapshot) {
        if self.seat.is_none() {
            return;
        }
        if !matches!(self.phase, ClientPhase::Lobby | ClientPhase::Racing) {
            return;
        }
        let Some(lobby) = self.lobby.as_ref() else {
            return;
        };
        let names: Vec<String> = lobby
            .players
            .iter()
            .map(|player| player.name.clone())
            .collect();
        let Ok(race) = snapshot.to_race(&names) else {
            return;
        };
        let seq = snapshot.seq();
        let tick = snapshot.tick();
        let ack = snapshot.ack_input_tick();
        if !self.buffer.insert(seq, tick, now_us, race) {
            return;
        }
        if self.phase == ClientPhase::Racing {
            self.last_snapshot_us = now_us;
            if let Some(start) = self.start.as_ref() {
                self.clock
                    .anchor_from_snapshot(start.start_tick, tick, now_us);
            }
            if ack > self.ack_input_tick {
                self.ack_input_tick = ack;
            }
            while let Some((&first, _)) = self.tick_history.first_key_value() {
                if first <= self.ack_input_tick {
                    self.tick_history.remove(&first);
                } else {
                    break;
                }
            }
        }
    }

    fn process_racing(
        &mut self,
        now: Duration,
        now_us: u64,
        local_input: &mut impl FnMut() -> ActionState,
    ) {
        if now_us.saturating_sub(self.last_snapshot_us) > HOST_LOST_TIMEOUT_TICKS * 2000 {
            if !self.host_lost_sent {
                self.host_lost_sent = true;
                self.pending_events.push_back(ClientEvent::HostLost);
            }
            self.phase = ClientPhase::Lost;
            if let Some(conn) = self.conn.take() {
                self.transport.close(now, conn, "host lost");
            }
            return;
        }
        let Some(start_tick) = self.start.as_ref().map(|start| start.start_tick) else {
            return;
        };
        let Some(estimate) = self.clock.estimated_host_us(now_us) else {
            return;
        };
        let period = u64::from(self.input_period_ticks);
        let margin = u64::from(self.input_margin_ticks);
        let lead = self.clock.lead_ticks(period, margin);
        let mut due = 0u64;
        loop {
            let block = self.next_block + due;
            let block_start = 1 + block.saturating_mul(period);
            let threshold =
                (i128::from(start_tick) + i128::from(block_start) - i128::from(lead)) * 2000;
            if i128::from(estimate) >= threshold {
                due += 1;
            } else {
                break;
            }
            if due >= 4000 {
                break;
            }
        }
        if due == 0 {
            return;
        }
        for _ in 0..due {
            let block_start = 1 + self.next_block * period;
            let action = ActionState::from_bits(local_input().bits());
            for offset in 0..period {
                let tick = block_start + offset;
                let tick_action = if offset == 0 {
                    action
                } else {
                    hold_repeat(action)
                };
                self.tick_history.insert(tick, tick_action);
            }
            self.newest_tick = block_start + period - 1;
            self.next_block += 1;
        }
        let keep_from = (self.ack_input_tick + 1)
            .max(
                self.newest_tick
                    .saturating_sub(MAX_INPUT_FRAME_TICKS as u64 - 1),
            )
            .max(1);
        self.tick_history.retain(|&tick, _| tick >= keep_from);
        let Some((&first, _)) = self.tick_history.first_key_value() else {
            return;
        };
        let count = self.newest_tick.saturating_sub(first) + 1;
        if count == 0 || count > MAX_INPUT_FRAME_TICKS as u64 {
            return;
        }
        let mut actions = Vec::with_capacity(count as usize);
        for tick in first..=self.newest_tick {
            let Some(&action) = self.tick_history.get(&tick) else {
                return;
            };
            actions.push(action);
        }
        let frame = InputFrame {
            start_tick,
            first_tick: first,
            actions,
        };
        if let Ok(bytes) = encode_message(&Message::InputFrame(frame))
            && let Some(conn) = self.conn
        {
            let _ = self.transport.send_datagram(now, conn, &bytes);
        }
    }

    fn send_due_pings(&mut self, now: Duration, now_us: u64, now_tick: u64) {
        if !matches!(self.phase, ClientPhase::Lobby | ClientPhase::Racing) {
            return;
        }
        let Some(conn) = self.conn else {
            return;
        };
        if now_tick < self.next_ping_tick {
            return;
        }
        self.next_ping_tick = now_tick + PING_INTERVAL_TICKS;
        let seq = self.next_ping_seq;
        self.next_ping_seq = seq.wrapping_add(1);
        self.ping_sent.insert(seq, now_us);
        self.ping_sent
            .retain(|_, sent| now_us.saturating_sub(*sent) < 10_000_000);
        if let Ok(bytes) = encode_message(&Message::Ping(Ping { seq })) {
            let _ = self.transport.send_control(now, conn, &bytes);
        }
    }
}
