//! Host loop: join handshake, lobby, authoritative 500 Hz race stepping,
//! input application, 20 Hz snapshots, heartbeats and results.
//!
//! The loop never blocks and starts no thread. The CLI frame loop calls
//! [`HostSession::poll`] with its monotonic time and a closure that returns the
//! host player's canonical [`ActionState`]; between polls it calls the lobby
//! and race commands. Events for the UI are returned from `poll`.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::time::Duration;

use engine::ai::AiDifficulty;
use engine::car::Compound;
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::log::TrackId;
use engine::race::{RaceSession, RaceSnapshot, SeatConfig};
use engine::sim::DEFAULT_SUBSTEPS;
use engine::track::TrackGeometry;

use crate::PathInfo;
use crate::buffer::{SnapshotBuffer, SnapshotFrame};
use crate::codec::{
    Bye, ByeReason, Checkpoint, Hello, InputFrame, Lobby, LobbyConfig, MAX_INPUT_FRAME_TICKS,
    MAX_TICK, Message, Ping, PlayerChoice, Pong, ProtocolError, Reject, RejectReason, Snapshot,
    Start, Welcome, decode_message, encode_message, hold_repeat, validate_app_version,
    validate_choice, validate_player_name,
};
use crate::lobby::LobbyState;
use crate::transport::{ConnId, NetTransport, TransportEvent};

/// Default fixed input sampling period in 500 Hz ticks (125 Hz).
pub const DEFAULT_INPUT_PERIOD_TICKS: u8 = 4;
/// Fastest input sampling period, ticks (125 Hz).
pub const MIN_INPUT_PERIOD_TICKS: u8 = 4;
/// Slowest input sampling period, ticks (62.5 Hz, inside the 60-125 Hz band).
pub const MAX_INPUT_PERIOD_TICKS: u8 = 8;
/// Default lead between sending `Start` and race tick 0, host ticks (500 ms).
pub const DEFAULT_START_LEAD_TICKS: u64 = 250;
/// Smallest accepted `start_lead_ticks`.
pub const MIN_START_LEAD_TICKS: u64 = 32;
/// Snapshot cadence, engine ticks (20 Hz at 500 Hz).
pub const SNAPSHOT_INTERVAL_TICKS: u64 = 25;
/// Host local render delay, ticks (one snapshot interval = 50 ms).
pub const HOST_INTERPOLATION_DELAY_TICKS: u64 = 25;
/// A silent client seat is marked DNF after this many host ticks (2 s).
pub const HEARTBEAT_TIMEOUT_TICKS: u64 = 1000;
/// A connected peer must send a valid `Hello` within this many host ticks.
pub const HANDSHAKE_TIMEOUT_TICKS: u64 = 1500;
/// Maximum connections waiting for `Hello` at once.
pub const MAX_PENDING_CONNECTIONS: usize = 16;
/// Control-message token bucket burst per connection.
pub const CONTROL_RATE_BURST: u32 = 20;
/// Host ticks to refill one control token (20 messages per second).
pub const CONTROL_RATE_REFILL_TICKS: u64 = 25;
/// Host ping interval, host ticks (250 ms).
pub const PING_INTERVAL_TICKS: u64 = 125;
/// Input ticks accepted ahead of the current host race tick.
pub const MAX_INPUT_FUTURE_TICKS: u64 = 192;
/// Largest host self-input delay accepted, ticks (matches the client input
/// lead cap of 160 ticks = 320 ms).
pub const MAX_HOST_INPUT_DELAY_TICKS: u64 = crate::client::MAX_INPUT_LEAD_TICKS;

/// How the host delays applying its own input so its car feels the same lead
/// as clients' cars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostInputDelay {
    /// Host input applies on the tick it is sampled: zero extra delay. This is
    /// the default and keeps Quick Race and existing live-race behaviour
    /// unchanged.
    #[default]
    Off,
    /// Fixed delay in 500 Hz ticks, capped at [`MAX_HOST_INPUT_DELAY_TICKS`].
    Ticks(u64),
    /// Resolved when the race starts from the lobby's measured client round
    /// trips: the largest client input lead (`ceil(RTT/2) + input period +
    /// default margin`) among connected clients.
    Auto,
}

/// Lifecycle phase of [`HostSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPhase {
    Lobby,
    Racing,
    Finished,
    Closed,
}

/// Something the host UI needs to know after a poll or command.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// A client joined the lobby at `seat`.
    PlayerJoined { seat: u8, name: String },
    /// A join request or pending connection was rejected.
    PlayerRejected { reason: RejectReason },
    /// A lobby client left or was removed.
    PlayerLeft {
        seat: u8,
        name: String,
        reason: ByeReason,
    },
    /// Lobby players, choices, ready flags or settings changed.
    Lobby(Lobby),
    /// The race was started; engine tick 0 maps to host timeline `start_tick`.
    RaceStarted {
        seed: u64,
        config: LobbyConfig,
        start_tick: u64,
    },
    /// A silent client seat was withdrawn as DNF after the 2 s heartbeat timeout.
    PlayerTimedOut { seat: u8, name: String },
    /// A client's measured round-trip time changed.
    PlayerPing { seat: u8, ping_ms: u16 },
    /// The race finished; final classification snapshot for the host's view.
    RaceFinished(Box<RaceSnapshot>),
}

/// Why a host command failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostError {
    NotEnoughPlayers,
    NotAllReady,
    AlreadyStarted,
    InvalidSetup,
    InvalidChoice,
    UnknownSeat,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotEnoughPlayers => "a live race needs at least two players",
            Self::NotAllReady => "every client must be ready before the host starts",
            Self::AlreadyStarted => "the race has already started",
            Self::InvalidSetup => "invalid lobby setup",
            Self::InvalidChoice => "invalid player choice",
            Self::UnknownSeat => "unknown seat",
        })
    }
}

impl std::error::Error for HostError {}

/// Configuration for one host session.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub app_version: String,
    pub name: String,
    pub team: u8,
    pub preset: Preset,
    pub calibration: SteeringCalibration,
    pub compound: Compound,
    pub setup: LobbyConfig,
    pub track: TrackGeometry,
    pub seed: u64,
    pub input_period_ticks: u8,
    pub start_lead_ticks: u64,
    /// Optional delay for the host's own input ([`HostInputDelay::Off`] by
    /// default; Quick Race never uses this type).
    pub host_input_delay: HostInputDelay,
}

impl HostConfig {
    /// Defaults for the given track, setup, host name and race seed.
    #[must_use]
    pub fn new(
        track: TrackGeometry,
        setup: LobbyConfig,
        name: impl Into<String>,
        seed: u64,
    ) -> Self {
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            name: name.into(),
            team: 0,
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            compound: Compound::Medium,
            setup,
            track,
            seed,
            input_period_ticks: DEFAULT_INPUT_PERIOD_TICKS,
            start_lead_ticks: DEFAULT_START_LEAD_TICKS,
            host_input_delay: HostInputDelay::Off,
        }
    }
}

struct ConnState {
    seat: Option<u8>,
    tokens: u32,
    last_refill_tick: u64,
    hello_deadline_tick: u64,
    ping_sent: BTreeMap<u32, u64>,
    ping_seq: u32,
    ping_ms: Option<u16>,
    violations: u32,
}

struct HostRace {
    session: RaceSession,
    start_tick: u64,
    engine_tick: u64,
    seats: usize,
    next_seq: u32,
    last_applied: Vec<u64>,
    last_action: Vec<ActionState>,
    pending_inputs: Vec<BTreeMap<u64, ActionState>>,
    last_input_seen: Vec<u64>,
    host_block_next_start: u64,
    host_last_action: ActionState,
    /// Host self-input delay resolved at race start, in engine ticks.
    host_input_delay_ticks: u64,
    /// Host self-input actions scheduled ahead by `host_input_delay_ticks`.
    host_scheduled: BTreeMap<u64, ActionState>,
    snapshot_buffer: SnapshotBuffer,
    final_snapshot: Option<RaceSnapshot>,
    finished: bool,
}

/// Host-side authoritative loop.
pub struct HostSession {
    transport: Box<dyn NetTransport>,
    app_version: String,
    epoch: Option<Duration>,
    processed_tick: u64,
    phase: HostPhase,
    lobby: LobbyState,
    track: TrackGeometry,
    seed: u64,
    input_period_ticks: u64,
    start_lead_ticks: u64,
    host_input_delay: HostInputDelay,
    connections: BTreeMap<ConnId, ConnState>,
    conn_by_seat: Vec<Option<ConnId>>,
    next_ping_tick: u64,
    race: Option<HostRace>,
    pending_events: VecDeque<HostEvent>,
    link_events: Vec<TransportEvent>,
}

fn track_matches(track: &TrackGeometry, circuit: TrackId) -> bool {
    track.pack().circuit.eq_ignore_ascii_case(circuit.label())
}

fn name_snapshot(snapshot: &RaceSnapshot, names: &[String]) -> RaceSnapshot {
    let mut named = snapshot.clone();
    for car in &mut named.cars {
        if let Some(name) = names.get(usize::from(car.index)) {
            car.name = std::borrow::Cow::Owned(name.clone());
        }
    }
    named
}

impl HostSession {
    /// Creates a host session over an already-bound host transport.
    pub fn new(
        transport: Box<dyn NetTransport>,
        config: HostConfig,
    ) -> Result<Self, ProtocolError> {
        let app_version = validate_app_version(&config.app_version)?;
        let name = validate_player_name(&config.name)?;
        validate_choice(
            config.team,
            config.preset,
            config.calibration,
            config.compound,
        )?;
        if !(MIN_INPUT_PERIOD_TICKS..=MAX_INPUT_PERIOD_TICKS).contains(&config.input_period_ticks) {
            return Err(ProtocolError::BadValue("input_period_ticks"));
        }
        if config.start_lead_ticks < MIN_START_LEAD_TICKS {
            return Err(ProtocolError::BadValue("start_lead_ticks"));
        }
        if !track_matches(&config.track, config.setup.circuit) {
            return Err(ProtocolError::BadValue("circuit"));
        }
        let host_choice = PlayerChoice {
            team: config.team,
            preset: config.preset,
            calibration: config.calibration,
            compound: config.compound,
            ready: true,
        };
        let lobby = LobbyState::new(config.setup, name, host_choice)?;
        Ok(Self {
            transport,
            app_version,
            epoch: None,
            processed_tick: 0,
            phase: HostPhase::Lobby,
            lobby,
            track: config.track,
            seed: config.seed,
            input_period_ticks: u64::from(config.input_period_ticks),
            start_lead_ticks: config.start_lead_ticks,
            host_input_delay: config.host_input_delay,
            connections: BTreeMap::new(),
            conn_by_seat: vec![None],
            next_ping_tick: 0,
            race: None,
            pending_events: VecDeque::new(),
            link_events: Vec::new(),
        })
    }

    /// Current lifecycle phase.
    #[must_use]
    pub fn phase(&self) -> HostPhase {
        self.phase
    }

    /// Current lobby state (also retained during and after the race).
    #[must_use]
    pub fn lobby(&self) -> Lobby {
        Lobby {
            config: self.lobby.config(),
            players: self.lobby.players().to_vec(),
        }
    }

    /// Selected network path for the client in `seat`, when the transport
    /// reports path stats (`None` for the host's own seat 0, unknown seats and
    /// transports without path stats such as the in-memory transport).
    #[must_use]
    pub fn player_path(&self, seat: u8) -> Option<PathInfo> {
        let conn = (*self.conn_by_seat.get(usize::from(seat))?)?;
        self.transport.path_info(conn)
    }

    /// Host self-input delay that matches the current lobby's connected
    /// clients: the largest client input lead (`ceil(RTT/2) + input period +
    /// default input margin`, capped at 160 ticks). Clients without a ping yet
    /// count as the client's assumed 100 ms RTT. Returns 0 with no clients.
    #[must_use]
    pub fn recommended_host_input_delay_ticks(&self) -> u64 {
        let margin = u64::from(crate::client::DEFAULT_INPUT_MARGIN_TICKS);
        let assumed_rtt_us = crate::client::DEFAULT_ASSUMED_RTT_TICKS * 2000;
        self.lobby
            .players()
            .iter()
            .skip(1)
            .filter(|player| player.connected)
            .map(|player| {
                let rtt_us = player
                    .ping_ms
                    .map_or(assumed_rtt_us, |ms| u64::from(ms) * 1000);
                crate::client::input_lead_ticks(Some(rtt_us), self.input_period_ticks, margin)
            })
            .max()
            .unwrap_or(0)
            .min(MAX_HOST_INPUT_DELAY_TICKS)
    }

    /// Resolved host self-input delay for the started race in engine ticks, or
    /// `None` before the race starts.
    #[must_use]
    pub fn host_input_delay_ticks(&self) -> Option<u64> {
        self.race.as_ref().map(|race| race.host_input_delay_ticks)
    }

    /// True when the start rule is satisfied (at least 2 players, all clients
    /// ready).
    #[must_use]
    pub fn can_start(&self) -> bool {
        self.phase == HostPhase::Lobby && self.lobby.can_start()
    }

    /// Replaces the host-picked setup. When the circuit changes, a geometry for
    /// the new circuit is required. Any real change clears every client's ready
    /// flag and broadcasts the lobby. Returns whether the setup changed.
    pub fn set_setup(
        &mut self,
        now: Duration,
        setup: LobbyConfig,
        track: Option<TrackGeometry>,
    ) -> Result<bool, HostError> {
        let _ = self.ensure_epoch(now);
        if self.phase != HostPhase::Lobby {
            return Err(HostError::AlreadyStarted);
        }
        let current = self.lobby.config();
        if setup == current {
            return Ok(false);
        }
        if let Some(track) = track {
            if !track_matches(&track, setup.circuit) {
                return Err(HostError::InvalidSetup);
            }
            self.track = track;
        } else if setup.circuit != current.circuit {
            return Err(HostError::InvalidSetup);
        }
        self.lobby.set_config(setup);
        self.broadcast_lobby(now, true);
        Ok(true)
    }

    /// Changes the host player's own car/scheme/calibration/Compound.
    pub fn set_host_choice(
        &mut self,
        now: Duration,
        team: u8,
        preset: Preset,
        calibration: SteeringCalibration,
        compound: Compound,
    ) -> Result<(), HostError> {
        let _ = self.ensure_epoch(now);
        if self.phase != HostPhase::Lobby {
            return Err(HostError::AlreadyStarted);
        }
        validate_choice(team, preset, calibration, compound)
            .map_err(|_| HostError::InvalidChoice)?;
        self.lobby
            .set_host_choice(PlayerChoice {
                team,
                preset,
                calibration,
                compound,
                ready: true,
            })
            .map_err(|_| HostError::InvalidChoice)?;
        self.broadcast_lobby(now, true);
        Ok(())
    }

    /// Starts the race when the start rule holds. Returns the host timeline tick
    /// of race tick 0 and queues `RaceStarted`.
    pub fn start_race(&mut self, now: Duration) -> Result<u64, HostError> {
        let now_us = self.ensure_epoch(now);
        let now_tick = now_us / 2000;
        if self.phase != HostPhase::Lobby {
            return Err(HostError::AlreadyStarted);
        }
        if !self.lobby.enough_players() {
            return Err(HostError::NotEnoughPlayers);
        }
        if !self.lobby.can_start() {
            return Err(HostError::NotAllReady);
        }
        let start_tick = now_tick
            .checked_add(self.start_lead_ticks)
            .ok_or(HostError::InvalidSetup)?;
        if start_tick > MAX_TICK {
            return Err(HostError::InvalidSetup);
        }
        let setup = self.lobby.config();
        let players = self.lobby.players().to_vec();
        let seats: Vec<SeatConfig> = players
            .iter()
            .map(|player| SeatConfig {
                team: player.team,
                preset: player.preset,
                calibration: player.calibration,
                compound: player.compound,
            })
            .collect();
        let host = &players[0];
        let race_config = engine::race::RaceConfig {
            preset: host.preset,
            calibration: host.calibration,
            substeps: DEFAULT_SUBSTEPS,
            seed: self.seed,
            weather: setup.weather,
            compound: host.compound,
            distance: setup.distance,
            difficulty: AiDifficulty::Pro,
            team: host.team,
            grid_slot: 0,
        };
        let host_input_delay_ticks = match self.host_input_delay {
            HostInputDelay::Off => 0,
            HostInputDelay::Ticks(ticks) => ticks.min(MAX_HOST_INPUT_DELAY_TICKS),
            HostInputDelay::Auto => self.recommended_host_input_delay_ticks(),
        };
        let session = RaceSession::new_live(self.track.clone(), race_config, &seats);
        let names: Vec<String> = players.iter().map(|player| player.name.clone()).collect();
        let count = seats.len();

        let start_bytes = encode_message(&Message::Start(Start {
            seed: self.seed,
            config: setup,
            start_tick,
        }))
        .map_err(|_| HostError::InvalidSetup)?;
        let host_snap = name_snapshot(&session.snapshot_for(0), &names);
        let mut buffer = SnapshotBuffer::new();
        buffer.insert(0, host_snap.tick, now_us, host_snap);
        let mut snapshots: Vec<(ConnId, Vec<u8>)> = Vec::new();
        let mut checkpoints: Vec<(ConnId, Vec<u8>)> = Vec::new();
        for seat in 1..count {
            let Some(conn) = self.conn_by_seat.get(seat).copied().flatten() else {
                continue;
            };
            let named = name_snapshot(&session.snapshot_for(seat as u8), &names);
            let Ok(message) = Snapshot::from_race(0, named.tick, named.tick, &named) else {
                continue;
            };
            let Ok(bytes) = encode_message(&Message::Snapshot(message)) else {
                continue;
            };
            snapshots.push((conn, bytes));
            if let Some(state) = session.export_human(seat as u8)
                && let Ok(bytes) = encode_message(&Message::Checkpoint(Checkpoint {
                    seat: seat as u8,
                    tick: named.tick,
                    state,
                }))
            {
                checkpoints.push((conn, bytes));
            }
        }
        self.race = Some(HostRace {
            session,
            start_tick,
            engine_tick: 0,
            seats: count,
            next_seq: 1,
            last_applied: vec![0; count],
            last_action: vec![ActionState::default(); count],
            pending_inputs: (0..count).map(|_| BTreeMap::new()).collect(),
            last_input_seen: vec![start_tick; count],
            host_block_next_start: 1,
            host_last_action: ActionState::default(),
            host_input_delay_ticks,
            host_scheduled: BTreeMap::new(),
            snapshot_buffer: buffer,
            final_snapshot: None,
            finished: false,
        });
        self.phase = HostPhase::Racing;
        let conns: Vec<ConnId> = self
            .conn_by_seat
            .iter()
            .skip(1)
            .filter_map(|conn| *conn)
            .collect();
        for conn in conns {
            let _ = self.transport.send_control(now, conn, &start_bytes);
        }
        for (conn, bytes) in snapshots {
            let _ = self.transport.send_datagram(now, conn, &bytes);
        }
        for (conn, bytes) in checkpoints {
            let _ = self.transport.send_datagram(now, conn, &bytes);
        }
        self.pending_events.push_back(HostEvent::RaceStarted {
            seed: self.seed,
            config: setup,
            start_tick,
        });
        Ok(start_tick)
    }

    /// Removes a client. In the lobby the seats renumber and remaining clients
    /// receive updated `Welcome` + `Lobby`; during a race the seat is withdrawn
    /// as DNF and the host keeps its seat number.
    pub fn kick(&mut self, now: Duration, seat: u8, reason: ByeReason) -> Result<(), HostError> {
        let now_us = self.ensure_epoch(now);
        let index = usize::from(seat);
        if index == 0 || index >= self.lobby.players().len() {
            return Err(HostError::UnknownSeat);
        }
        let conn = self.conn_by_seat.get(index).copied().flatten();
        if let Some(conn) = conn {
            if let Ok(bytes) = encode_message(&Message::Bye(Bye { reason })) {
                let _ = self.transport.send_control(now, conn, &bytes);
            }
            self.transport.close(now, conn, "removed");
            self.connections.remove(&conn);
        }
        self.remove_seat(now, now_us, seat, reason);
        Ok(())
    }

    /// Leaves the session: sends `Bye { HostLeft }` to every client, closes
    /// every connection and ends the race for everyone.
    pub fn leave(&mut self, now: Duration) {
        let _ = self.ensure_epoch(now);
        if self.phase == HostPhase::Closed {
            return;
        }
        if let Ok(bytes) = encode_message(&Message::Bye(Bye {
            reason: ByeReason::HostLeft,
        })) {
            let conns: Vec<ConnId> = self.connections.keys().copied().collect();
            for conn in conns {
                let _ = self.transport.send_control(now, conn, &bytes);
                self.transport.close(now, conn, "host left");
            }
        }
        self.connections.clear();
        self.conn_by_seat = vec![None; self.conn_by_seat.len()];
        self.phase = HostPhase::Closed;
    }

    /// Interpolated host view on the render clock `(prev, current, alpha)`.
    #[must_use]
    pub fn frame(&self, now: Duration) -> Option<SnapshotFrame<'_>> {
        let epoch = self.epoch?;
        let us = u64::try_from(now.saturating_sub(epoch).as_micros()).unwrap_or(u64::MAX);
        let race = self.race.as_ref()?;
        let host_ticks = us as f64 / 2000.0;
        let engine_tick = host_ticks - race.start_tick as f64;
        let render_tick = engine_tick - HOST_INTERPOLATION_DELAY_TICKS as f64;
        race.snapshot_buffer.frame_at(render_tick)
    }

    /// Latest host snapshot (tick 0 or the newest 20 Hz snapshot).
    #[must_use]
    pub fn latest_snapshot(&self) -> Option<&RaceSnapshot> {
        self.race
            .as_ref()
            .and_then(|race| race.snapshot_buffer.latest())
    }

    /// Final authoritative snapshot for the host's seat once the race ended.
    #[must_use]
    pub fn final_snapshot(&self) -> Option<&RaceSnapshot> {
        self.race
            .as_ref()
            .and_then(|race| race.final_snapshot.as_ref())
    }

    /// Diagnostic hook for headless tests (development builds only): direct
    /// mutable access to the authoritative race for final-sprint setup helpers
    /// such as `start_on_final_lap` and `place_human`.
    #[cfg(debug_assertions)]
    pub fn debug_race_mut(&mut self) -> Option<&mut RaceSession> {
        self.race.as_mut().map(|race| &mut race.session)
    }

    /// Pumps the transport, handles timers and steps the race up to `now`.
    /// `local_input` is called only at fixed input sampling boundaries (not on
    /// the render frame rate) and returns the host player's canonical actions.
    pub fn poll(
        &mut self,
        now: Duration,
        mut local_input: impl FnMut() -> ActionState,
    ) -> Vec<HostEvent> {
        let now_us = self.ensure_epoch(now);
        let now_tick = now_us / 2000;
        self.link_events.clear();
        self.transport.poll(now, &mut self.link_events);
        let events = std::mem::take(&mut self.link_events);
        for event in events {
            self.handle_link_event(now, now_us, now_tick, event);
        }
        self.check_handshake_timeouts(now, now_tick);
        self.advance_ticks(now, now_us, now_tick, &mut local_input);
        self.send_due_pings(now, now_us, now_tick);
        self.pending_events.drain(..).collect()
    }

    fn ensure_epoch(&mut self, now: Duration) -> u64 {
        let epoch = *self.epoch.get_or_insert(now);
        u64::try_from(now.saturating_sub(epoch).as_micros()).unwrap_or(u64::MAX)
    }

    fn seat_names(&self) -> Vec<String> {
        self.lobby
            .players()
            .iter()
            .map(|player| player.name.clone())
            .collect()
    }

    fn lobby_message(&self) -> Lobby {
        Lobby {
            config: self.lobby.config(),
            players: self.lobby.players().to_vec(),
        }
    }

    fn broadcast_lobby(&mut self, now: Duration, emit_event: bool) {
        let lobby = self.lobby_message();
        let Ok(bytes) = encode_message(&Message::Lobby(lobby.clone())) else {
            return;
        };
        let conns: Vec<ConnId> = self
            .connections
            .iter()
            .filter_map(|(&conn, state)| state.seat.map(|_| conn))
            .collect();
        for conn in conns {
            let _ = self.transport.send_control(now, conn, &bytes);
        }
        if emit_event {
            self.pending_events.push_back(HostEvent::Lobby(lobby));
        }
    }

    fn send_welcome(&mut self, now: Duration, conn: ConnId, seat: u8) {
        let welcome = Welcome {
            seat,
            config: self.lobby.config(),
            players: self.lobby.players().to_vec(),
            host_app_version: self.app_version.clone(),
        };
        if let Ok(bytes) = encode_message(&Message::Welcome(welcome)) {
            let _ = self.transport.send_control(now, conn, &bytes);
        }
    }

    fn send_reject_and_close(&mut self, now: Duration, conn: ConnId, reason: RejectReason) {
        if let Ok(bytes) = encode_message(&Message::Reject(Reject { reason })) {
            let _ = self.transport.send_control(now, conn, &bytes);
        }
        self.transport.close(now, conn, "rejected");
        self.pending_events
            .push_back(HostEvent::PlayerRejected { reason });
    }

    fn handle_link_event(
        &mut self,
        now: Duration,
        now_us: u64,
        now_tick: u64,
        event: TransportEvent,
    ) {
        match event {
            TransportEvent::Connected(conn) => {
                let pending = self
                    .connections
                    .values()
                    .filter(|state| state.seat.is_none())
                    .count();
                if pending >= MAX_PENDING_CONNECTIONS {
                    self.send_reject_and_close(now, conn, RejectReason::Busy);
                    return;
                }
                self.connections.insert(
                    conn,
                    ConnState {
                        seat: None,
                        tokens: CONTROL_RATE_BURST,
                        last_refill_tick: now_tick,
                        hello_deadline_tick: now_tick + HANDSHAKE_TIMEOUT_TICKS,
                        ping_sent: BTreeMap::new(),
                        ping_seq: 0,
                        ping_ms: None,
                        violations: 0,
                    },
                );
            }
            TransportEvent::Closed(conn) => {
                if self.connections.contains_key(&conn) {
                    self.handle_peer_gone(now, now_us, conn, ByeReason::Leaving);
                }
            }
            TransportEvent::Control(conn, bytes) => {
                self.handle_control(now, now_us, now_tick, conn, &bytes);
            }
            TransportEvent::Datagram(conn, bytes) => {
                self.handle_datagram(now_us, conn, &bytes);
            }
        }
    }

    fn check_handshake_timeouts(&mut self, now: Duration, now_tick: u64) {
        let expired: Vec<ConnId> = self
            .connections
            .iter()
            .filter(|(_, state)| state.seat.is_none() && now_tick >= state.hello_deadline_tick)
            .map(|(&conn, _)| conn)
            .collect();
        for conn in expired {
            self.connections.remove(&conn);
            self.send_reject_and_close(now, conn, RejectReason::Timeout);
        }
    }

    fn consume_control_token(&mut self, conn: ConnId, now_tick: u64) -> bool {
        let Some(state) = self.connections.get_mut(&conn) else {
            return false;
        };
        let elapsed = now_tick.saturating_sub(state.last_refill_tick);
        if elapsed >= CONTROL_RATE_REFILL_TICKS {
            let gained = (elapsed / CONTROL_RATE_REFILL_TICKS) as u32;
            state.tokens = (state.tokens + gained).min(CONTROL_RATE_BURST);
            state.last_refill_tick += u64::from(gained) * CONTROL_RATE_REFILL_TICKS;
        }
        if state.tokens == 0 {
            state.violations = state.violations.saturating_add(1);
            return false;
        }
        state.tokens -= 1;
        true
    }

    fn handle_control(
        &mut self,
        now: Duration,
        now_us: u64,
        now_tick: u64,
        conn: ConnId,
        bytes: &[u8],
    ) {
        if !self.consume_control_token(conn, now_tick) {
            let violations = self
                .connections
                .get(&conn)
                .map_or(0, |state| state.violations);
            if violations >= 32 {
                if let Ok(bye) = encode_message(&Message::Bye(Bye {
                    reason: ByeReason::RateLimited,
                })) {
                    let _ = self.transport.send_control(now, conn, &bye);
                }
                self.transport.close(now, conn, "rate limited");
                self.connections.remove(&conn);
                let seated = self
                    .conn_by_seat
                    .iter()
                    .position(|&entry| entry == Some(conn));
                if let Some(seat) = seated {
                    self.conn_by_seat[seat] = None;
                    self.remove_seat(now, now_us, seat as u8, ByeReason::RateLimited);
                }
            }
            return;
        }
        let Some(seat) = self.connections.get(&conn).map(|state| state.seat) else {
            return;
        };
        let message = match decode_message(bytes) {
            Ok(message) => message,
            Err(ProtocolError::UnsupportedVersion(_)) => {
                self.connections.remove(&conn);
                self.send_reject_and_close(now, conn, RejectReason::UnsupportedProtocol);
                return;
            }
            Err(_) => {
                self.connections.remove(&conn);
                match seat {
                    None => self.send_reject_and_close(now, conn, RejectReason::InvalidHello),
                    Some(seat) => {
                        self.transport.close(now, conn, "protocol error");
                        self.remove_seat(now, now_us, seat, ByeReason::Kicked);
                    }
                }
                return;
            }
        };
        match seat {
            None => match message {
                Message::Hello(hello) => self.accept_hello(now, conn, hello),
                _ => {
                    self.connections.remove(&conn);
                    self.send_reject_and_close(now, conn, RejectReason::InvalidHello);
                }
            },
            Some(seat) => self.handle_player_message(now, now_us, now_tick, conn, seat, message),
        }
    }

    fn accept_hello(&mut self, now: Duration, conn: ConnId, hello: Hello) {
        if hello.protocol != crate::codec::PROTOCOL_VERSION {
            self.connections.remove(&conn);
            self.send_reject_and_close(now, conn, RejectReason::UnsupportedProtocol);
            return;
        }
        if self.phase != HostPhase::Lobby {
            self.connections.remove(&conn);
            self.send_reject_and_close(now, conn, RejectReason::RaceInProgress);
            return;
        }
        let choice = PlayerChoice {
            team: hello.team,
            preset: hello.preset,
            calibration: hello.calibration,
            compound: hello.compound,
            ready: false,
        };
        let seat = match self.lobby.add_client(hello.name.clone(), choice) {
            Ok(seat) => seat,
            Err(reason) => {
                self.connections.remove(&conn);
                self.send_reject_and_close(now, conn, reason);
                return;
            }
        };
        if let Some(state) = self.connections.get_mut(&conn) {
            state.seat = Some(seat);
            state.hello_deadline_tick = u64::MAX;
        }
        while self.conn_by_seat.len() <= usize::from(seat) {
            self.conn_by_seat.push(None);
        }
        self.conn_by_seat[usize::from(seat)] = Some(conn);
        self.send_welcome(now, conn, seat);
        self.broadcast_lobby(now, false);
        self.pending_events.push_back(HostEvent::PlayerJoined {
            seat,
            name: hello.name,
        });
        let lobby = self.lobby_message();
        self.pending_events.push_back(HostEvent::Lobby(lobby));
    }

    fn handle_player_message(
        &mut self,
        now: Duration,
        now_us: u64,
        now_tick: u64,
        conn: ConnId,
        seat: u8,
        message: Message,
    ) {
        match message {
            Message::Ping(ping) => {
                let pong = Message::Pong(Pong {
                    seq: ping.seq,
                    host_tick: now_tick,
                });
                if let Ok(bytes) = encode_message(&pong) {
                    let _ = self.transport.send_control(now, conn, &bytes);
                }
            }
            Message::Pong(pong) => {
                let Some(state) = self.connections.get_mut(&conn) else {
                    return;
                };
                let Some(sent_us) = state.ping_sent.remove(&pong.seq) else {
                    return;
                };
                let rtt_us = now_us.saturating_sub(sent_us);
                let ping_ms = ((rtt_us + 500) / 1000).min(u64::from(u16::MAX)) as u16;
                let changed = state.ping_ms != Some(ping_ms);
                state.ping_ms = Some(ping_ms);
                self.lobby.set_ping(seat, Some(ping_ms));
                if changed {
                    self.pending_events
                        .push_back(HostEvent::PlayerPing { seat, ping_ms });
                }
            }
            Message::Bye(bye) => {
                self.connections.remove(&conn);
                self.transport.close(now, conn, "bye");
                self.remove_seat(now, now_us, seat, bye.reason);
            }
            Message::PlayerChoice(choice) => {
                if self.phase != HostPhase::Lobby {
                    return;
                }
                if self.lobby.set_choice(seat, choice) {
                    self.broadcast_lobby(now, true);
                }
            }
            _ => {}
        }
    }

    fn handle_datagram(&mut self, now_us: u64, conn: ConnId, bytes: &[u8]) {
        if self.phase != HostPhase::Racing {
            return;
        }
        let Some(seat) = self.connections.get(&conn).and_then(|state| state.seat) else {
            return;
        };
        let seat_index = usize::from(seat);
        if seat_index == 0 {
            return;
        }
        let Ok(Message::InputFrame(frame)) = decode_message(bytes) else {
            return;
        };
        self.apply_input_frame(now_us, seat_index, &frame);
    }

    fn apply_input_frame(&mut self, now_us: u64, seat: usize, frame: &InputFrame) {
        let now_tick = now_us / 2000;
        let Some(race) = self.race.as_mut() else {
            return;
        };
        if race.finished || seat >= race.seats {
            return;
        }
        if frame.start_tick != race.start_tick {
            return;
        }
        let count = frame.actions.len();
        if count == 0 || count > MAX_INPUT_FRAME_TICKS || frame.first_tick == 0 {
            return;
        }
        let current_engine = now_tick.saturating_sub(race.start_tick);
        let cap = current_engine.saturating_add(MAX_INPUT_FUTURE_TICKS);
        let last_applied = race.last_applied[seat];
        for (offset, action) in frame.actions.iter().enumerate() {
            let Some(tick) = frame.first_tick.checked_add(offset as u64) else {
                break;
            };
            if tick <= last_applied {
                continue;
            }
            if tick > cap || tick > MAX_TICK {
                break;
            }
            race.pending_inputs[seat].insert(tick, *action);
        }
        if now_tick > race.last_input_seen[seat] {
            race.last_input_seen[seat] = now_tick;
        }
    }

    fn advance_ticks(
        &mut self,
        now: Duration,
        now_us: u64,
        now_tick: u64,
        local_input: &mut impl FnMut() -> ActionState,
    ) {
        if self.phase != HostPhase::Racing {
            self.processed_tick = self.processed_tick.max(now_tick);
            return;
        }
        let Some(race) = self.race.as_ref() else {
            return;
        };
        let start_tick = race.start_tick;
        if now_tick <= self.processed_tick {
            return;
        }
        let mut tick = self.processed_tick + 1;
        if tick <= start_tick {
            if now_tick <= start_tick {
                self.processed_tick = now_tick;
                return;
            }
            tick = start_tick + 1;
        }
        for timeline_tick in tick..=now_tick {
            if self.phase != HostPhase::Racing {
                break;
            }
            self.step_race_tick(timeline_tick, now, now_us, local_input);
        }
        self.processed_tick = self.processed_tick.max(now_tick);
    }

    fn step_race_tick(
        &mut self,
        timeline_tick: u64,
        now: Duration,
        now_us: u64,
        local_input: &mut impl FnMut() -> ActionState,
    ) {
        let period = self.input_period_ticks;
        let timed_out: Vec<u8>;
        {
            let Some(race) = self.race.as_mut() else {
                return;
            };
            if race.finished || timeline_tick <= race.start_tick {
                return;
            }
            let engine_tick = timeline_tick - race.start_tick;
            let count = race.seats;
            let mut late_seats = Vec::new();
            for (seat, last_seen) in race.last_input_seen.iter().enumerate().skip(1) {
                if self.conn_by_seat.get(seat).copied().flatten().is_some()
                    && timeline_tick.saturating_sub(*last_seen) > HEARTBEAT_TIMEOUT_TICKS
                {
                    late_seats.push(seat as u8);
                }
            }
            for &seat in &late_seats {
                race.session.withdraw(seat);
            }
            timed_out = late_seats;
            let mut inputs = vec![ActionState::default(); count];
            if engine_tick == race.host_block_next_start {
                // Sample the host player's held keys on the fixed block timer;
                // apply the block immediately (delay 0) or at the same lead
                // clients' inputs have (`host_input_delay_ticks`).
                let sampled = ActionState::from_bits(local_input().bits());
                race.host_block_next_start = engine_tick + period;
                let first_tick = engine_tick + race.host_input_delay_ticks;
                for offset in 0..period {
                    let action = if offset == 0 {
                        sampled
                    } else {
                        hold_repeat(sampled)
                    };
                    race.host_scheduled.insert(first_tick + offset, action);
                }
            }
            inputs[0] = match race.host_scheduled.remove(&engine_tick) {
                Some(action) => {
                    race.host_last_action = action;
                    action
                }
                None => hold_repeat(race.host_last_action),
            };
            for seat in 1..count {
                inputs[seat] = if let Some(action) = race.pending_inputs[seat].remove(&engine_tick)
                {
                    race.last_action[seat] = action;
                    action
                } else {
                    hold_repeat(race.last_action[seat])
                };
                race.last_applied[seat] = engine_tick;
            }
            race.last_applied[0] = engine_tick;
            for map in &mut race.pending_inputs {
                *map = map.split_off(&(engine_tick + 1));
            }
            race.session.tick_many(&inputs);
            race.engine_tick = engine_tick;
        }
        let timed_out_any = !timed_out.is_empty();
        for seat in timed_out {
            self.handle_timeout(now, seat);
        }
        let snapshot_due = self
            .race
            .as_ref()
            .is_some_and(|race| race.engine_tick % SNAPSHOT_INTERVAL_TICKS == 0);
        if timed_out_any {
            self.check_race_finished_now(now, now_us);
        }
        if snapshot_due {
            self.emit_snapshot_event(now, now_us);
        }
    }

    fn handle_timeout(&mut self, now: Duration, seat: u8) {
        let name = self
            .lobby
            .players()
            .get(usize::from(seat))
            .map_or_else(String::new, |player| player.name.clone());
        if let Some(conn) = self
            .conn_by_seat
            .get_mut(usize::from(seat))
            .and_then(Option::take)
        {
            self.connections.remove(&conn);
            self.transport.close(now, conn, "heartbeat timeout");
        }
        self.lobby.mark_disconnected(seat);
        self.pending_events
            .push_back(HostEvent::PlayerTimedOut { seat, name });
    }

    fn handle_peer_gone(&mut self, now: Duration, now_us: u64, conn: ConnId, reason: ByeReason) {
        let seat = self.connections.get(&conn).and_then(|state| state.seat);
        self.connections.remove(&conn);
        if let Some(seat) = seat {
            if self.conn_by_seat.get(usize::from(seat)).copied().flatten() == Some(conn) {
                self.conn_by_seat[usize::from(seat)] = None;
            }
            self.remove_seat(now, now_us, seat, reason);
        }
    }

    /// Removes `seat` from the lobby or retires it from the race. The caller
    /// has already removed the seat's connection from `connections`.
    fn remove_seat(&mut self, now: Duration, now_us: u64, seat: u8, reason: ByeReason) {
        let Some(player) = self.lobby.players().get(usize::from(seat)).cloned() else {
            return;
        };
        match self.phase {
            HostPhase::Lobby => {
                if !self.lobby.remove(seat) {
                    return;
                }
                if usize::from(seat) < self.conn_by_seat.len() {
                    self.conn_by_seat.remove(usize::from(seat));
                }
                let mut shifted: Vec<ConnId> = Vec::new();
                for (&conn, state) in &mut self.connections {
                    if let Some(other) = state.seat
                        && other > seat
                    {
                        state.seat = Some(other - 1);
                        shifted.push(conn);
                    }
                }
                for conn in &shifted {
                    let Some(new_seat) = self.connections.get(conn).and_then(|state| state.seat)
                    else {
                        continue;
                    };
                    self.send_welcome(now, *conn, new_seat);
                }
                self.broadcast_lobby(now, false);
                self.pending_events.push_back(HostEvent::PlayerLeft {
                    seat,
                    name: player.name,
                    reason,
                });
                let lobby = self.lobby_message();
                self.pending_events.push_back(HostEvent::Lobby(lobby));
            }
            HostPhase::Racing | HostPhase::Finished => {
                if let Some(entry) = self.conn_by_seat.get_mut(usize::from(seat)) {
                    *entry = None;
                }
                self.lobby.mark_disconnected(seat);
                if self.phase == HostPhase::Racing {
                    if let Some(race) = self.race.as_mut() {
                        race.session.withdraw(seat);
                    }
                    self.check_race_finished_now(now, now_us);
                }
                self.pending_events.push_back(HostEvent::PlayerLeft {
                    seat,
                    name: player.name,
                    reason,
                });
            }
            HostPhase::Closed => {}
        }
    }

    fn check_race_finished_now(&mut self, now: Duration, now_us: u64) {
        if self.phase != HostPhase::Racing {
            return;
        }
        let Some(race) = self.race.as_ref() else {
            return;
        };
        if race.finished {
            return;
        }
        let snapshot = race.session.snapshot_for(0);
        if snapshot.phase.is_finished() {
            self.finalize_race(now, now_us, snapshot);
        }
    }

    fn emit_snapshot_event(&mut self, now: Duration, now_us: u64) {
        let Some(race) = self.race.as_ref() else {
            return;
        };
        if race.finished {
            return;
        }
        let host_snapshot = race.session.snapshot_for(0);
        if host_snapshot.phase.is_finished() {
            self.finalize_race(now, now_us, host_snapshot);
            return;
        }
        let seq = race.next_seq;
        let seats = race.seats;
        let names = self.seat_names();
        let host_named = name_snapshot(&host_snapshot, &names);
        if let Some(race) = self.race.as_mut() {
            race.next_seq = seq.wrapping_add(1);
            race.snapshot_buffer
                .insert(seq, host_named.tick, now_us, host_named);
        }
        for seat in 1..seats {
            let Some(conn) = self.conn_by_seat.get(seat).copied().flatten() else {
                continue;
            };
            if !self
                .lobby
                .players()
                .get(seat)
                .is_some_and(|player| player.connected)
            {
                continue;
            }
            let Some(race) = self.race.as_ref() else {
                break;
            };
            let snapshot = race.session.snapshot_for(seat as u8);
            let named = name_snapshot(&snapshot, &names);
            let tick = named.tick;
            let Ok(message) = Snapshot::from_race(seq, tick, tick, &named) else {
                continue;
            };
            let Ok(bytes) = encode_message(&Message::Snapshot(message)) else {
                continue;
            };
            let checkpoint = race.session.export_human(seat as u8).and_then(|state| {
                encode_message(&Message::Checkpoint(Checkpoint {
                    seat: seat as u8,
                    tick,
                    state,
                }))
                .ok()
            });
            let _ = self.transport.send_datagram(now, conn, &bytes);
            if let Some(checkpoint) = checkpoint {
                let _ = self.transport.send_datagram(now, conn, &checkpoint);
            }
        }
    }

    fn finalize_race(&mut self, now: Duration, now_us: u64, host_snapshot: RaceSnapshot) {
        let Some(race) = self.race.as_ref() else {
            return;
        };
        if race.finished {
            return;
        }
        let seq = race.next_seq;
        let seats = race.seats;
        let names = self.seat_names();
        let host_named = name_snapshot(&host_snapshot, &names);
        let mut messages: Vec<(ConnId, Vec<u8>)> = Vec::new();
        for seat in 1..seats {
            let Some(conn) = self.conn_by_seat.get(seat).copied().flatten() else {
                continue;
            };
            if !self
                .lobby
                .players()
                .get(seat)
                .is_some_and(|player| player.connected)
            {
                continue;
            }
            let snapshot = race.session.snapshot_for(seat as u8);
            let named = name_snapshot(&snapshot, &names);
            let Ok(over) = crate::codec::RaceOver::from_race(seq, named.tick, named.tick, &named)
            else {
                continue;
            };
            let Ok(bytes) = encode_message(&Message::RaceOver(over)) else {
                continue;
            };
            messages.push((conn, bytes));
        }
        if let Some(race) = self.race.as_mut() {
            race.finished = true;
            race.next_seq = seq.wrapping_add(1);
            race.snapshot_buffer
                .insert(seq, host_named.tick, now_us, host_named.clone());
            race.final_snapshot = Some(host_named.clone());
        }
        self.phase = HostPhase::Finished;
        for (conn, bytes) in messages {
            let _ = self.transport.send_control(now, conn, &bytes);
        }
        self.pending_events
            .push_back(HostEvent::RaceFinished(Box::new(host_named)));
    }

    fn send_due_pings(&mut self, now: Duration, now_us: u64, now_tick: u64) {
        if self.phase == HostPhase::Closed || now_tick < self.next_ping_tick {
            return;
        }
        self.next_ping_tick = now_tick + PING_INTERVAL_TICKS;
        let conns: Vec<(ConnId, u8)> = self
            .connections
            .iter()
            .filter_map(|(&conn, state)| state.seat.map(|seat| (conn, seat)))
            .collect();
        for (conn, _seat) in conns {
            let seq = if let Some(state) = self.connections.get_mut(&conn) {
                let seq = state.ping_seq;
                state.ping_seq = seq.wrapping_add(1);
                state.ping_sent.insert(seq, now_us);
                state
                    .ping_sent
                    .retain(|_, sent| now_us.saturating_sub(*sent) < 10_000_000);
                seq
            } else {
                continue;
            };
            if let Ok(bytes) = encode_message(&Message::Ping(Ping { seq })) {
                let _ = self.transport.send_control(now, conn, &bytes);
            }
        }
    }
}
