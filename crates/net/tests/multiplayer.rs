//! Integration tests for the multiplayer protocol, codec, lobby and loops.
//! Everything runs on the deterministic in-memory transport: no sockets.

#![allow(
    clippy::unwrap_used,
    reason = "integration tests assert on known fixtures"
)]

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use engine::ai::AiDifficulty;
use engine::car::{AeroDamage, AeroMode, Compound, DiffPhase, EngineMap, WeatherPreset};
use engine::input::{ActionState, Preset, SteeringCalibration};
use engine::log::TrackId;
use engine::mfd::{MfdPage, MfdState};
use engine::race::{
    PenaltyKind, PenaltyNotice, RaceCarSnapshot, RaceDistance, RacePhase, RaceSnapshot,
};
use engine::roster::TEAMS;
use engine::session::{PitPhase, SessionSnapshot};
use engine::track::{TrackGeometry, TrackPack};
use net::codec::{
    HELD_ACTION_BITS, MAX_CHECKPOINT_BYTES, MAX_CONTROL_BYTES, MAX_INPUT_FRAME_TICKS,
    MAX_SNAPSHOT_BYTES, MAX_TICK, MAX_TIME_MS, PROTOCOL_VERSION,
};
use net::{
    Bye, ByeReason, Checkpoint, ClientConfig, ClientEvent, ClientPhase, ClientSession, ConnId,
    Hello, HostConfig, HostEvent, HostInputDelay, HostPhase, HostSession, InMemoryNetwork,
    InMemoryTransport, InputFrame, Lobby, LobbyConfig, Message, NetTransport, NetworkProfile, Ping,
    Player, PlayerChoice, Pong, ProtocolError, RejectReason, Snapshot, Start, TransportEvent,
    Welcome, decode_message, encode_message, hold_repeat, sanitise_display_name,
    validate_player_name,
};

const TICK: Duration = Duration::from_millis(2);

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

// ---------------------------------------------------------------------------
// Wire capture / scripted transport helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct WireLog {
    control: Rc<RefCell<Vec<Vec<u8>>>>,
    datagrams: Rc<RefCell<Vec<Vec<u8>>>>,
}

impl WireLog {
    fn controls(&self) -> Vec<Vec<u8>> {
        self.control.borrow().clone()
    }

    fn datagrams(&self) -> Vec<Vec<u8>> {
        self.datagrams.borrow().clone()
    }

    fn clear(&self) {
        self.control.borrow_mut().clear();
        self.datagrams.borrow_mut().clear();
    }
}

/// Wraps an in-memory transport, recording everything sent and optionally
/// holding back Start control messages until the release flag becomes true.
struct ProbeTransport {
    inner: InMemoryTransport,
    log: WireLog,
    release_start: Option<Rc<Cell<bool>>>,
    held: Vec<(ConnId, Vec<u8>)>,
    path: Option<net::PathInfo>,
}

impl ProbeTransport {
    fn new(inner: InMemoryTransport, log: WireLog, release_start: Option<Rc<Cell<bool>>>) -> Self {
        Self {
            inner,
            log,
            release_start,
            held: Vec::new(),
            path: None,
        }
    }

    fn set_path_info(&mut self, path: Option<net::PathInfo>) {
        self.path = path;
    }
}

impl NetTransport for ProbeTransport {
    fn dial(&mut self, ticket: &str) -> Result<(), net::NetError> {
        self.inner.dial(ticket)
    }

    fn poll(&mut self, now: Duration, events: &mut Vec<TransportEvent>) {
        let mut inner_events = Vec::new();
        self.inner.poll(now, &mut inner_events);
        if let Some(flag) = &self.release_start
            && flag.get()
        {
            for (conn, bytes) in self.held.drain(..) {
                events.push(TransportEvent::Control(conn, bytes));
            }
        }
        for event in inner_events {
            if let Some(flag) = &self.release_start
                && !flag.get()
                && let TransportEvent::Control(conn, bytes) = &event
                && matches!(decode_message(bytes), Ok(Message::Start(_)))
            {
                self.held.push((*conn, bytes.clone()));
                continue;
            }
            events.push(event);
        }
    }

    fn send_control(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), net::NetError> {
        self.log.control.borrow_mut().push(payload.to_vec());
        self.inner.send_control(now, conn, payload)
    }

    fn send_datagram(
        &mut self,
        now: Duration,
        conn: ConnId,
        payload: &[u8],
    ) -> Result<(), net::NetError> {
        self.log.datagrams.borrow_mut().push(payload.to_vec());
        self.inner.send_datagram(now, conn, payload)
    }

    fn max_datagram_size(&self) -> usize {
        self.inner.max_datagram_size()
    }

    fn path_info(&self, conn: ConnId) -> Option<net::PathInfo> {
        self.path.or_else(|| self.inner.path_info(conn))
    }

    fn close(&mut self, now: Duration, conn: ConnId, reason: &str) {
        self.inner.close(now, conn, reason);
    }
}

/// Transport whose events the test pushes by hand.
struct ScriptedTransport {
    inbox: Rc<RefCell<VecDeque<TransportEvent>>>,
    log: WireLog,
    dialed: bool,
    path: Option<net::PathInfo>,
}

impl ScriptedTransport {
    fn new() -> (Self, Rc<RefCell<VecDeque<TransportEvent>>>, WireLog) {
        let inbox = Rc::new(RefCell::new(VecDeque::new()));
        let log = WireLog::default();
        (
            Self {
                inbox: Rc::clone(&inbox),
                log: log.clone(),
                dialed: false,
                path: None,
            },
            inbox,
            log,
        )
    }

    fn set_path_info(&mut self, path: Option<net::PathInfo>) {
        self.path = path;
    }
}

impl NetTransport for ScriptedTransport {
    fn dial(&mut self, ticket: &str) -> Result<(), net::NetError> {
        if ticket.is_empty() {
            return Err(net::NetError::Connection("empty ticket".to_string()));
        }
        self.dialed = true;
        Ok(())
    }

    fn poll(&mut self, _now: Duration, events: &mut Vec<TransportEvent>) {
        if self.dialed {
            // Dial completion is injected by the test through `inbox`.
        }
        while let Some(event) = self.inbox.borrow_mut().pop_front() {
            events.push(event);
        }
    }

    fn send_control(
        &mut self,
        _now: Duration,
        _conn: ConnId,
        payload: &[u8],
    ) -> Result<(), net::NetError> {
        self.log.control.borrow_mut().push(payload.to_vec());
        Ok(())
    }

    fn send_datagram(
        &mut self,
        _now: Duration,
        _conn: ConnId,
        payload: &[u8],
    ) -> Result<(), net::NetError> {
        self.log.datagrams.borrow_mut().push(payload.to_vec());
        Ok(())
    }

    fn max_datagram_size(&self) -> usize {
        net::in_memory::IN_MEMORY_MAX_DATAGRAM_SIZE
    }

    fn path_info(&self, _conn: ConnId) -> Option<net::PathInfo> {
        self.path
    }

    fn close(&mut self, _now: Duration, _conn: ConnId, _reason: &str) {}
}

// ---------------------------------------------------------------------------
// Cluster harness
// ---------------------------------------------------------------------------

type StartFlags = Vec<Rc<Cell<bool>>>;
type ClusterProbe = ((Cluster, StartFlags), Vec<WireLog>);

struct Cluster {
    network: InMemoryNetwork,
    ticket: String,
    host_log: WireLog,
    now: Duration,
    host: HostSession,
    clients: Vec<ClientSession>,
    actions: Vec<ActionState>,
    host_events: Vec<HostEvent>,
    client_events: Vec<Vec<ClientEvent>>,
}

impl Cluster {
    fn new(profiles: &[NetworkProfile], names: &[&str]) -> Self {
        Self::with_probes(profiles, names, &[], false).0.0
    }

    /// `hold_start_for` lists client indices whose Start message is held back
    /// until the returned release flag switches to `true`.
    fn with_held_start(
        profiles: &[NetworkProfile],
        names: &[&str],
        hold_start_for: &[usize],
    ) -> (Self, Vec<Rc<Cell<bool>>>) {
        Self::with_probes(profiles, names, hold_start_for, true).0
    }

    fn with_probes(
        profiles: &[NetworkProfile],
        names: &[&str],
        hold_start_for: &[usize],
        probe_clients: bool,
    ) -> ClusterProbe {
        Self::with_probes_delay(
            profiles,
            names,
            hold_start_for,
            probe_clients,
            HostInputDelay::Off,
        )
    }

    fn with_host_delay(profiles: &[NetworkProfile], names: &[&str], delay: HostInputDelay) -> Self {
        let ((cluster, _flags), _logs) =
            Self::with_probes_delay(profiles, names, &[], false, delay);
        cluster
    }

    fn with_probes_delay(
        profiles: &[NetworkProfile],
        names: &[&str],
        hold_start_for: &[usize],
        probe_clients: bool,
        host_delay: HostInputDelay,
    ) -> ClusterProbe {
        assert_eq!(profiles.len(), names.len());
        let network = InMemoryNetwork::new();
        let (host_transport, ticket) = network.host(42);
        let host_log = WireLog::default();
        let host_transport = ProbeTransport::new(host_transport, host_log.clone(), None);
        let mut config = HostConfig::new(load_track("monza"), setup(), "Host", 130);
        config.host_input_delay = host_delay;
        let host = HostSession::new(Box::new(host_transport), config).unwrap();
        let mut clients = Vec::new();
        let mut flags = Vec::new();
        let mut logs = Vec::new();
        for (index, (profile, name)) in profiles.iter().zip(names.iter()).enumerate() {
            let transport = network.client(*profile, 1000 + index as u64);
            let log = WireLog::default();
            let release = if hold_start_for.contains(&index) {
                let flag = Rc::new(Cell::new(false));
                flags.push(Rc::clone(&flag));
                Some(flag)
            } else {
                None
            };
            let transport: Box<dyn NetTransport> = if probe_clients || release.is_some() {
                Box::new(ProbeTransport::new(transport, log.clone(), release))
            } else {
                Box::new(transport)
            };
            logs.push(log);
            let mut client_config = ClientConfig::new(&ticket, *name);
            client_config.team = ((index as u8) + 1) % 10;
            client_config.compound = match index % 3 {
                0 => Compound::Soft,
                1 => Compound::Medium,
                _ => Compound::Hard,
            };
            client_config.preset = if index % 2 == 0 {
                Preset::Beginner
            } else {
                Preset::Advanced
            };
            let client = ClientSession::new(transport, client_config).unwrap();
            clients.push(client);
        }
        let cluster = Self {
            network,
            ticket,
            host_log,
            now: Duration::ZERO,
            host,
            clients,
            actions: vec![ActionState::default(); profiles.len() + 1],
            host_events: Vec::new(),
            client_events: vec![Vec::new(); profiles.len()],
        };
        ((cluster, flags), logs)
    }

    fn poll_all(&mut self) {
        let mut host_action = self.actions[0];
        let host_events = self.host.poll(self.now, || host_action);
        self.host_events.extend(host_events);
        host_action = ActionState::default();
        let _ = host_action;
        for index in 0..self.clients.len() {
            let mut action = self.actions[index + 1];
            let events = self.clients[index].poll(self.now, || action);
            self.client_events[index].extend(events);
            action = ActionState::default();
            let _ = action;
        }
    }

    fn poll_except(&mut self, skip: &[usize]) {
        let mut host_action = self.actions[0];
        let host_events = self.host.poll(self.now, || host_action);
        self.host_events.extend(host_events);
        host_action = ActionState::default();
        let _ = host_action;
        for index in 0..self.clients.len() {
            if skip.contains(&index) {
                continue;
            }
            let mut action = self.actions[index + 1];
            let events = self.clients[index].poll(self.now, || action);
            self.client_events[index].extend(events);
            action = ActionState::default();
            let _ = action;
        }
    }

    fn step_except(&mut self, skip: &[usize]) {
        self.poll_except(skip);
        self.now += TICK;
    }

    fn step(&mut self) {
        self.poll_all();
        self.now += TICK;
    }

    fn run_ticks(&mut self, ticks: u64) {
        for _ in 0..ticks {
            self.step();
        }
    }

    fn run_until(&mut self, max_ticks: u64, mut done: impl FnMut(&Self) -> bool) -> bool {
        for _ in 0..max_ticks {
            if done(self) {
                return true;
            }
            self.step();
        }
        done(self)
    }

    fn join_all(&mut self) {
        assert!(
            self.run_until(6000, |cluster| {
                cluster
                    .clients
                    .iter()
                    .all(|client| client.phase() == ClientPhase::Lobby)
                    && cluster.host.lobby().players.len() == cluster.clients.len() + 1
            }),
            "all clients join the lobby"
        );
    }

    fn ready_all(&mut self) {
        let now = self.now;
        for client in &mut self.clients {
            client.set_ready(now, true).unwrap();
        }
        let count = self.clients.len();
        assert!(
            self.run_until(6000, |cluster| cluster.host.can_start()),
            "host sees all {count} clients ready"
        );
    }

    /// Enables own-car prediction on every client against the Monza pack.
    fn enable_prediction(&mut self) {
        let track = load_track("monza");
        for client in &mut self.clients {
            client.enable_prediction(track.clone());
        }
    }

    /// Starts the race, makes every car cross the line on its final lap almost
    /// immediately (debug diagnostic helper), and returns the start tick.
    fn start_final_sprint(&mut self) -> u64 {
        let start_tick = self.host.start_race(self.now).unwrap();
        let line = load_track("monza").length_m();
        {
            let race = self.host.debug_race_mut().unwrap();
            race.start_on_final_lap();
            for seat in 0..=self.clients.len() {
                let gap = 25.0 + seat as f64 * 8.0;
                race.place_human(seat as u8, line - gap, 0.0, 0.0, 30.0, 4);
            }
        }
        start_tick
    }

    /// Starts the race and skips the pre-start/lights sequence (debug hook).
    fn start_fast(&mut self) -> u64 {
        let start_tick = self.host.start_race(self.now).unwrap();
        {
            let race = self.host.debug_race_mut().unwrap();
            race.skip_start_sequence();
        }
        start_tick
    }

    fn all_race_over(&self) -> bool {
        self.host.phase() == HostPhase::Finished
            && self
                .clients
                .iter()
                .all(|client| client.phase() == ClientPhase::Finished && client.result().is_some())
    }

    fn seat_names(&self) -> Vec<String> {
        self.host
            .lobby()
            .players
            .iter()
            .map(|player| player.name.clone())
            .collect()
    }

    fn host_snapshot_for(&mut self, seat: u8) -> RaceSnapshot {
        let names = self.seat_names();
        let snapshot = {
            let race = self.host.debug_race_mut().unwrap();
            race.snapshot_for(seat)
        };
        with_names(snapshot, &names)
    }
}

fn with_names(mut snapshot: RaceSnapshot, names: &[String]) -> RaceSnapshot {
    for car in &mut snapshot.cars {
        if let Some(name) = names.get(usize::from(car.index)) {
            car.name = Cow::Owned(name.clone());
        }
    }
    snapshot
}

// ---------------------------------------------------------------------------
// Quantisation-aware snapshot comparison
// ---------------------------------------------------------------------------

fn close(got: f64, want: f64, tol: f64, name: &str) {
    assert!(
        (got - want).abs() <= tol,
        "{name}: got {got}, want {want} (tolerance {tol})"
    );
}

fn close32(got: f64, want: f64, name: &str) {
    let want32 = want as f32;
    let got32 = got as f32;
    let scale = want32.abs().max(1.0);
    assert!(
        (got32 - want32).abs() <= scale * 1e-6,
        "{name}: got {got} (f32 {got32}), want {want} (f32 {want32})"
    );
}

fn assert_session_close(got: &SessionSnapshot, want: &SessionSnapshot) {
    assert_eq!(got.tick, want.tick, "tick");
    assert_eq!(got.elapsed_ms, want.elapsed_ms, "elapsed_ms");
    close(got.speed_kmh, want.speed_kmh, 0.0051, "speed_kmh");
    close(got.rpm, want.rpm, 0.51, "rpm");
    assert_eq!(got.gear, want.gear, "gear");
    close(
        got.throttle,
        want.throttle,
        1.0 / 65535.0 + 1e-9,
        "throttle",
    );
    close(got.brake, want.brake, 1.0 / 65535.0 + 1e-9, "brake");
    close(
        got.assist_brake,
        want.assist_brake,
        1.0 / 65535.0 + 1e-9,
        "assist_brake",
    );
    close(
        got.help_throttle,
        want.help_throttle,
        1.0 / 65535.0 + 1e-9,
        "help_throttle",
    );
    close(
        got.help_brake,
        want.help_brake,
        1.0 / 65535.0 + 1e-9,
        "help_brake",
    );
    close(
        got.steer_input,
        want.steer_input,
        1.5 / 32767.0 + 1e-9,
        "steer_input",
    );
    close(got.steer_angle, want.steer_angle, 5.1e-5, "steer_angle");
    close(
        got.steer_lock_rad,
        want.steer_lock_rad,
        5.1e-5,
        "steer_lock_rad",
    );
    close(got.lateral_g, want.lateral_g, 0.0051, "lateral_g");
    close(
        got.longitudinal_g,
        want.longitudinal_g,
        0.0051,
        "longitudinal_g",
    );
    assert_eq!(got.wheelspin, want.wheelspin, "wheelspin");
    assert_eq!(got.front_lock, want.front_lock, "front_lock");
    assert_eq!(got.rear_lock, want.rear_lock, "rear_lock");
    assert_eq!(got.off_track, want.off_track, "off_track");
    close(got.x, want.x, 0.00051, "x");
    close(got.z, want.z, 0.00051, "z");
    close(got.yaw, want.yaw, 5.1e-5, "yaw");
    close(got.s_m, want.s_m, 0.00051, "s_m");
    close(got.d_m, want.d_m, 0.00051, "d_m");
    close(
        got.kerb_contact,
        want.kerb_contact,
        1.0 / 65535.0 + 1e-9,
        "kerb",
    );
    assert_eq!(got.shift_cut, want.shift_cut, "shift_cut");
    assert_eq!(got.aero_mode, want.aero_mode, "aero_mode");
    assert_eq!(got.weather, want.weather, "weather");
    assert_eq!(got.compound, want.compound, "compound");
    close(
        got.tyre_wear,
        want.tyre_wear,
        1.0 / 65535.0 + 1e-9,
        "tyre_wear",
    );
    assert_eq!(
        got.high_wear_warning, want.high_wear_warning,
        "high_wear_warning"
    );
    assert_eq!(got.aero_damage, want.aero_damage, "aero_damage");
    close32(got.downforce_n, want.downforce_n, "downforce_n");
    close32(got.drag_n, want.drag_n, "drag_n");
    assert_eq!(got.pit_phase, want.pit_phase, "pit_phase");
    assert_eq!(got.pit_limiter_on, want.pit_limiter_on, "pit_limiter_on");
    close(
        got.pit_limit_kmh,
        want.pit_limit_kmh,
        0.051,
        "pit_limit_kmh",
    );
    assert_eq!(got.pit_box_slot, want.pit_box_slot, "pit_box_slot");
    assert_eq!(got.pit_compound, want.pit_compound, "pit_compound");
    assert_eq!(
        got.pit_stop_remaining_ms, want.pit_stop_remaining_ms,
        "pit_stop_remaining_ms"
    );
    close(got.battery_pct, want.battery_pct, 0.0051, "battery_pct");
    close32(got.battery_j, want.battery_j, "battery_j");
    close32(
        got.battery_capacity_j,
        want.battery_capacity_j,
        "battery_capacity_j",
    );
    assert_eq!(got.boost_active, want.boost_active, "boost_active");
    close(
        got.brake_bias,
        want.brake_bias,
        1.0 / 65535.0 + 1e-9,
        "brake_bias",
    );
    assert_eq!(got.brake_migration, want.brake_migration, "brake_migration");
    assert_eq!(got.diff_entry, want.diff_entry, "diff_entry");
    assert_eq!(got.diff_mid, want.diff_mid, "diff_mid");
    assert_eq!(got.diff_exit, want.diff_exit, "diff_exit");
    assert_eq!(got.diff_phase, want.diff_phase, "diff_phase");
    assert_eq!(got.engine_map, want.engine_map, "engine_map");
    close32(got.deploy_power_w, want.deploy_power_w, "deploy_power_w");
    close32(got.harvest_power_w, want.harvest_power_w, "harvest_power_w");
    close32(got.power_w, want.power_w, "power_w");
    close(got.fuel_used_kg, want.fuel_used_kg, 0.00051, "fuel_used_kg");
    assert_eq!(
        got.overtake_available, want.overtake_available,
        "overtake_available"
    );
    assert_eq!(got.overtake_active, want.overtake_active, "overtake_active");
    assert_eq!(
        got.overtake_pending, want.overtake_pending,
        "overtake_pending"
    );
    assert_eq!(
        got.leader_crossed_detection, want.leader_crossed_detection,
        "leader_crossed_detection"
    );
    assert_eq!(got.mfd, want.mfd, "mfd");
    assert_eq!(got.lap, want.lap, "lap");
    assert_eq!(got.current_lap_ms, want.current_lap_ms, "current_lap_ms");
    assert_eq!(got.last_lap_ms, want.last_lap_ms, "last_lap_ms");
    assert_eq!(got.best_lap_ms, want.best_lap_ms, "best_lap_ms");
    assert_eq!(got.current_sector, want.current_sector, "current_sector");
    assert_eq!(got.sector_times, want.sector_times, "sector_times");
    assert_eq!(
        got.last_sector_times, want.last_sector_times,
        "last_sector_times"
    );
    assert_eq!(
        got.best_sector_times, want.best_sector_times,
        "best_sector_times"
    );
    match (got.delta_ms, want.delta_ms) {
        (None, None) => {}
        (Some(got), Some(want)) => close(got, want, 0.51, "delta_ms"),
        other => panic!("delta_ms mismatch: {other:?}"),
    }
    assert_eq!(got.lap_invalid, want.lap_invalid, "lap_invalid");
    assert_eq!(
        got.last_lap_invalid, want.last_lap_invalid,
        "last_lap_invalid"
    );
    assert_eq!(got.resets, want.resets, "resets");
    assert_eq!(got.paused, want.paused, "paused");
    assert_eq!(got.preset, want.preset, "preset");
    assert_eq!(got.calibration, want.calibration, "calibration");
    assert_eq!(got.launch_bog, want.launch_bog, "launch_bog");
    assert_eq!(
        got.launch_wheelspin, want.launch_wheelspin,
        "launch_wheelspin"
    );
    assert!(got.ghost.is_none(), "Ghost is never carried on the wire");
}

fn assert_car_close(got: &RaceCarSnapshot, want: &RaceCarSnapshot) {
    assert_eq!(got.index, want.index, "car index");
    assert_eq!(got.is_player, want.is_player, "is_player");
    assert_eq!(got.name, want.name, "name");
    assert_eq!(got.team, want.team, "team");
    assert_eq!(got.team_name, want.team_name, "team_name");
    close(got.x, want.x, 0.00051, "car x");
    close(got.z, want.z, 0.00051, "car z");
    close(got.yaw, want.yaw, 5.1e-5, "car yaw");
    close(got.s_m, want.s_m, 0.00051, "car s_m");
    close(got.d_m, want.d_m, 0.0051, "car d_m");
    close(got.speed_kmh, want.speed_kmh, 0.0051, "car speed");
    close(got.steer_angle, want.steer_angle, 5.1e-5, "car steer");
    assert_eq!(got.gear, want.gear, "car gear");
    assert_eq!(got.compound, want.compound, "car compound");
    close(
        got.tyre_wear,
        want.tyre_wear,
        1.0 / 65535.0 + 1e-9,
        "car tyre wear",
    );
    assert_eq!(got.aero_mode, want.aero_mode, "car aero_mode");
    assert_eq!(got.laps_completed, want.laps_completed, "laps_completed");
    assert_eq!(got.position, want.position, "position");
    assert_eq!(got.finished, want.finished, "finished");
    assert_eq!(got.finish_time_ms, want.finish_time_ms, "finish_time_ms");
    assert_eq!(got.penalty_ms, want.penalty_ms, "penalty_ms");
    assert_eq!(got.final_time_ms, want.final_time_ms, "final_time_ms");
    assert_eq!(got.track_limit_strikes, want.track_limit_strikes, "strikes");
    assert_eq!(got.last_lap_ms, want.last_lap_ms, "last_lap_ms");
    assert_eq!(got.best_lap_ms, want.best_lap_ms, "best_lap_ms");
    assert_eq!(got.gap_ahead_ms, want.gap_ahead_ms, "gap_ahead_ms");
    assert_eq!(got.pit_phase, want.pit_phase, "pit_phase");
    assert_eq!(got.pit_stops, want.pit_stops, "pit_stops");
    assert_eq!(got.in_pit_lane, want.in_pit_lane, "in_pit_lane");
    assert_eq!(got.off_track, want.off_track, "car off_track");
    assert_eq!(got.off_track_ticks, want.off_track_ticks, "off_track_ticks");
    assert_eq!(got.wheelspin, want.wheelspin, "car wheelspin");
    assert_eq!(got.front_lock, want.front_lock, "car front_lock");
    assert_eq!(got.aero_damage, want.aero_damage, "car aero_damage");
    assert_eq!(got.high_wear, want.high_wear, "high_wear");
    assert_eq!(got.mistakes, want.mistakes, "mistakes");
    assert_eq!(got.contacts, want.contacts, "contacts");
    assert_eq!(got.dnf, want.dnf, "dnf");
}

fn assert_race_close(got: &RaceSnapshot, want: &RaceSnapshot) {
    assert_eq!(got.tick, want.tick, "race tick");
    assert_eq!(got.phase, want.phase, "phase");
    assert_eq!(got.race_time_ms, want.race_time_ms, "race_time_ms");
    assert_eq!(got.total_laps, want.total_laps, "total_laps");
    assert_eq!(got.distance, want.distance, "distance");
    assert_eq!(got.difficulty, want.difficulty, "difficulty");
    assert_eq!(got.weather, want.weather, "race weather");
    assert_session_close(&got.player, &want.player);
    assert_eq!(got.cars.len(), want.cars.len(), "car count");
    for (got_car, want_car) in got.cars.iter().zip(want.cars.iter()) {
        assert_car_close(got_car, want_car);
    }
    assert_eq!(got.order, want.order, "order");
    assert_eq!(got.player_position, want.player_position, "player_position");
    assert_eq!(
        got.player_gap_ahead_ms, want.player_gap_ahead_ms,
        "player_gap_ahead_ms"
    );
    assert_eq!(got.lights_lit, want.lights_lit, "lights_lit");
    assert_eq!(
        got.pre_start_remaining_ms, want.pre_start_remaining_ms,
        "pre_start_remaining_ms"
    );
    close(got.launch_rpm, want.launch_rpm, 0.51, "launch_rpm");
    assert_eq!(got.launch_band, want.launch_band, "launch_band");
    assert_eq!(got.jump_start, want.jump_start, "jump_start");
    assert_eq!(got.jump_start_tick, want.jump_start_tick, "jump_start_tick");
    assert_eq!(got.fastest_lap_ms, want.fastest_lap_ms, "fastest_lap_ms");
    assert_eq!(got.fastest_lap_car, want.fastest_lap_car, "fastest_lap_car");
    assert_eq!(got.last_notice, want.last_notice, "last_notice");
}

// ---------------------------------------------------------------------------
// Sentinel snapshots covering every wire field
// ---------------------------------------------------------------------------

fn sentinel_session() -> SessionSnapshot {
    SessionSnapshot {
        tick: 1000,
        elapsed_ms: 5678,
        speed_kmh: 123.45,
        rpm: 9876.0,
        gear: 4,
        throttle: 0.5,
        brake: 0.25,
        assist_brake: 0.125,
        help_throttle: 0.75,
        help_brake: 0.375,
        steer_input: -0.25,
        steer_angle: 0.075,
        steer_lock_rad: 0.305,
        lateral_g: 1.23,
        longitudinal_g: -0.87,
        wheelspin: true,
        front_lock: false,
        rear_lock: true,
        off_track: true,
        x: -1234.567,
        z: 2345.678,
        yaw: 1.2345,
        s_m: 3456.789,
        d_m: -1.234,
        kerb_contact: 0.6,
        shift_cut: true,
        aero_mode: AeroMode::Straight,
        weather: WeatherPreset::LightRain,
        compound: Compound::Intermediate,
        tyre_wear: 0.42,
        high_wear_warning: true,
        aero_damage: AeroDamage {
            front_wing: true,
            floor: false,
        },
        downforce_n: 1234.5,
        drag_n: 987.6,
        pit_phase: PitPhase::Stopped,
        pit_limiter_on: true,
        pit_limit_kmh: 60.0,
        pit_box_slot: 10,
        pit_compound: Compound::Wet,
        pit_stop_remaining_ms: 1200,
        battery_pct: 63.5,
        battery_j: 2_345_678.0,
        battery_capacity_j: 4_000_000.0,
        boost_active: true,
        brake_bias: 0.57,
        brake_migration: 3,
        diff_entry: 1,
        diff_mid: 2,
        diff_exit: 3,
        diff_phase: DiffPhase::Exit,
        engine_map: EngineMap::Push,
        deploy_power_w: 120_000.0,
        harvest_power_w: 45_000.0,
        power_w: 750_000.0,
        fuel_used_kg: 12.345,
        overtake_available: true,
        overtake_active: false,
        overtake_pending: true,
        leader_crossed_detection: true,
        mfd: MfdState {
            open: true,
            page: MfdPage::Differential,
            row: 2,
        },
        lap: 3,
        current_lap_ms: 45_678,
        last_lap_ms: Some(89_012),
        best_lap_ms: Some(88_123),
        current_sector: 2,
        sector_times: [Some(28_000), None, None],
        last_sector_times: Some([28_100, 30_200, 30_712]),
        best_sector_times: [Some(27_900), Some(29_950), Some(30_400)],
        delta_ms: Some(-123.4),
        lap_invalid: false,
        last_lap_invalid: true,
        resets: 2,
        paused: false,
        preset: Preset::Advanced,
        calibration: SteeringCalibration::Y,
        launch_bog: true,
        launch_wheelspin: false,
        ghost: None,
    }
}

fn sentinel_race(car_count: usize, names: &[String]) -> RaceSnapshot {
    assert!((2..=8).contains(&car_count));
    let viewer = 1usize;
    let order: Vec<u8> = (0..car_count)
        .map(|i| ((i + 1) % car_count) as u8)
        .collect();
    let mut cars: Vec<RaceCarSnapshot> = Vec::new();
    for index in 0..car_count {
        let rank = order
            .iter()
            .position(|&car| usize::from(car) == index)
            .unwrap();
        let team = (index % 10) as u8;
        let dnf = index == car_count - 1;
        let finished = index % 2 == 0 && !dnf;
        let penalty_ms = if index == 0 {
            5_000
        } else {
            index as u64 * 1_000
        };
        let finish_time_ms = if finished {
            Some(200_000 + index as u64 * 1_000)
        } else {
            None
        };
        let final_time_ms = finish_time_ms.map(|ms| ms + penalty_ms);
        let compound = [
            Compound::Soft,
            Compound::Medium,
            Compound::Hard,
            Compound::Intermediate,
            Compound::Wet,
        ][index % 5];
        cars.push(RaceCarSnapshot {
            index: index as u8,
            is_player: index == viewer,
            name: Cow::Owned(names[index].clone()),
            team,
            team_name: TEAMS[index % 10].name,
            x: 100.0 + index as f64 * 11.111,
            z: -200.0 + index as f64 * 7.777,
            yaw: -1.0 + index as f64 * 0.1234,
            s_m: 1000.0 + index as f64 * 123.456,
            d_m: -2.0 + index as f64 * 0.75,
            speed_kmh: 80.0 + index as f64 * 13.37,
            steer_angle: -0.1 + index as f64 * 0.011,
            gear: (index as i8 + 2).min(8),
            compound,
            tyre_wear: 0.1 * index as f64 + 0.05,
            aero_mode: if index % 2 == 0 {
                AeroMode::Corner
            } else {
                AeroMode::Straight
            },
            laps_completed: index as u32 + 1,
            position: (rank + 1) as u8,
            finished,
            finish_time_ms,
            penalty_ms,
            final_time_ms,
            track_limit_strikes: index as u32,
            last_lap_ms: if index % 3 == 0 {
                Some(90_000 + index as u64 * 101)
            } else {
                None
            },
            best_lap_ms: if index % 2 == 0 {
                Some(89_000 + index as u64 * 111)
            } else {
                None
            },
            gap_ahead_ms: if rank == 0 {
                None
            } else {
                Some(1_000 + rank as u64 * 250)
            },
            pit_phase: [
                PitPhase::OnTrack,
                PitPhase::InLane,
                PitPhase::Stopped,
                PitPhase::Released,
            ][index % 4],
            pit_stops: (index % 3) as u8,
            in_pit_lane: index == 2,
            off_track: index % 2 == 1,
            off_track_ticks: index as u64 * 17,
            wheelspin: index == 0,
            front_lock: index == 1,
            aero_damage: AeroDamage {
                front_wing: index % 2 == 0,
                floor: index % 3 == 1,
            },
            high_wear: index % 2 == 1,
            mistakes: index as u32 * 2,
            contacts: index as u32 * 3,
            dnf,
        });
    }
    let viewer_car = &cars[viewer];
    let player_position = viewer_car.position;
    let player_gap_ahead_ms = viewer_car.gap_ahead_ms;
    RaceSnapshot {
        tick: 1234,
        phase: RacePhase::Racing,
        race_time_ms: 234_567,
        total_laps: 5,
        distance: RaceDistance::Standard,
        difficulty: AiDifficulty::Legend,
        weather: WeatherPreset::HeavyRain,
        player: sentinel_session(),
        cars,
        order,
        player_position,
        player_gap_ahead_ms,
        lights_lit: 0,
        pre_start_remaining_ms: 0,
        launch_rpm: 10_500.0,
        launch_band: true,
        jump_start: false,
        jump_start_tick: None,
        fastest_lap_ms: Some(88_123),
        fastest_lap_car: Some(1),
        last_notice: Some(PenaltyNotice {
            kind: PenaltyKind::Collision,
            car: 0,
            time_ms: 5_000,
            tick: 1_200,
        }),
    }
}

fn sentinel_names(count: usize) -> Vec<String> {
    [
        "Alex", "Blair", "Casey", "Devon", "Emery", "Finley", "Gray", "Harper",
    ]
    .iter()
    .take(count)
    .map(|name| (*name).to_string())
    .collect()
}

#[test]
fn join_ticket_longer_than_4kib_is_rejected_before_parsing() {
    let huge = "a".repeat(net::MAX_TICKET_BYTES + 1);
    let err = net::JoinInfo::parse(&huge).unwrap_err();
    assert!(matches!(err, net::NetError::JoinInfo(_)));
    assert!(err.to_string().contains("4096"));
    // A realistic ticket-sized string still goes to the ticket parser.
    let short = "not-a-ticket";
    assert!(matches!(
        net::JoinInfo::parse(short),
        Err(net::NetError::JoinInfo(_))
    ));
}

// ---------------------------------------------------------------------------
// Codec tests
// ---------------------------------------------------------------------------

#[test]
fn control_messages_round_trip_and_stay_within_caps() {
    let names = sentinel_names(8);
    let players: Vec<Player> = names
        .iter()
        .enumerate()
        .map(|(index, name)| Player {
            seat: index as u8,
            name: name.clone(),
            team: (index as u8 * 3) % 10,
            preset: if index % 2 == 0 {
                Preset::Beginner
            } else {
                Preset::Advanced
            },
            calibration: if index % 3 == 0 {
                SteeringCalibration::X
            } else {
                SteeringCalibration::Y
            },
            compound: match index % 3 {
                0 => Compound::Soft,
                1 => Compound::Medium,
                _ => Compound::Hard,
            },
            ready: index % 2 == 1,
            connected: index != 7,
            ping_ms: if index == 0 {
                None
            } else {
                Some(index as u16 * 11)
            },
        })
        .collect();
    let messages = vec![
        Message::Hello(Hello {
            protocol: PROTOCOL_VERSION,
            app_version: "0.1.0".to_string(),
            name: "Alex".to_string(),
            team: 3,
            preset: Preset::Advanced,
            calibration: SteeringCalibration::Y,
            compound: Compound::Soft,
        }),
        Message::Welcome(Welcome {
            seat: 1,
            config: setup(),
            players: players.clone(),
            host_app_version: "0.1.0".to_string(),
        }),
        Message::Reject(net::Reject {
            reason: RejectReason::RaceInProgress,
        }),
        Message::Lobby(Lobby {
            config: setup(),
            players: players.clone(),
        }),
        Message::PlayerChoice(PlayerChoice {
            team: 9,
            preset: Preset::Beginner,
            calibration: SteeringCalibration::X,
            compound: Compound::Hard,
            ready: true,
        }),
        Message::Start(Start {
            seed: 123_456_789,
            config: setup(),
            start_tick: 5_000,
        }),
        Message::Ping(Ping { seq: 77 }),
        Message::Pong(Pong {
            seq: 77,
            host_tick: 5_000,
        }),
        Message::Bye(Bye {
            reason: ByeReason::HostLeft,
        }),
    ];
    for message in &messages {
        let bytes = encode_message(message).unwrap();
        assert!(
            bytes.len() <= MAX_CONTROL_BYTES,
            "{message:?} is {} bytes, cap {MAX_CONTROL_BYTES}",
            bytes.len()
        );
        assert_eq!(&bytes[..2], &PROTOCOL_VERSION.to_le_bytes());
        let decoded = decode_message(&bytes).unwrap();
        assert_eq!(&decoded, message, "round trip {message:?}");
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(decode_message(&trailing), Err(ProtocolError::TrailingBytes));
    }
    // Measured lobby sizes with 8 players.
    let welcome_len = encode_message(&messages[1]).unwrap().len();
    let lobby_len = encode_message(&messages[3]).unwrap().len();
    println!(
        "control sizes: Welcome(8)={welcome_len} B, Lobby(8)={lobby_len} B, cap={MAX_CONTROL_BYTES} B"
    );
    assert!(welcome_len < 400 && lobby_len < 400);
}

#[test]
fn snapshot_sentinel_round_trips_every_field_within_quantisation() {
    for count in 2..=8usize {
        let names = sentinel_names(count);
        let race = sentinel_race(count, &names);
        let snapshot = Snapshot::from_race(42, race.tick, race.tick, &race).unwrap();
        let bytes = encode_message(&Message::Snapshot(snapshot)).unwrap();
        assert!(bytes.len() <= MAX_SNAPSHOT_BYTES);
        let Message::Snapshot(decoded) = decode_message(&bytes).unwrap() else {
            panic!("expected snapshot");
        };
        assert_eq!(decoded.seq(), 42);
        assert_eq!(decoded.tick(), race.tick);
        assert_eq!(decoded.ack_input_tick(), race.tick);
        assert_eq!(decoded.car_count(), count);
        let reconstructed = decoded.to_race(&names).unwrap();
        assert_race_close(&reconstructed, &race);
        assert!(reconstructed.player.ghost.is_none());
        println!("sentinel snapshot ({} cars): {} bytes", count, bytes.len());
    }
}

#[test]
fn snapshot_bytes_fit_datagram_for_two_to_eight_humans() {
    // Real host snapshots at every lobby size, captured from the host loop.
    let mut sizes = Vec::new();
    for client_count in 1..=7usize {
        let names: Vec<String> = (0..client_count)
            .map(|index| format!("Player{}", index + 1))
            .collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut cluster = Cluster::new(&vec![NetworkProfile::clean(); client_count], &name_refs);
        cluster.join_all();
        cluster.ready_all();
        cluster.start_final_sprint();
        cluster.run_ticks(30);
        let snapshot = cluster.host_snapshot_for(1);
        let message = Snapshot::from_race(7, snapshot.tick, snapshot.tick, &snapshot).unwrap();
        let bytes = encode_message(&Message::Snapshot(message)).unwrap();
        sizes.push((client_count + 1, bytes.len()));
        assert!(
            bytes.len() <= net::in_memory::IN_MEMORY_MAX_DATAGRAM_SIZE,
            "{} humans: snapshot is {} bytes",
            client_count + 1,
            bytes.len()
        );
    }
    println!("measured real snapshots (humans -> bytes): {sizes:?}");
    for count in 2..=8usize {
        let names = sentinel_names(count);
        let race = sentinel_race(count, &names);
        let snapshot = Snapshot::from_race(0, race.tick, race.tick, &race).unwrap();
        let bytes = encode_message(&Message::Snapshot(snapshot)).unwrap();
        assert!(
            bytes.len() <= net::in_memory::IN_MEMORY_MAX_DATAGRAM_SIZE,
            "sentinel {count} cars: {} bytes exceeds the 1351-byte datagram limit",
            bytes.len()
        );
    }
}

#[test]
fn input_frame_round_trip_and_caps() {
    let actions: Vec<ActionState> = (0..MAX_INPUT_FRAME_TICKS)
        .map(|index| {
            ActionState::default()
                .with(ActionState::THROTTLE, index % 2 == 0)
                .with(ActionState::STEER_LEFT, index % 3 == 0)
        })
        .collect();
    let frame = InputFrame {
        start_tick: 500,
        first_tick: 10,
        actions,
    };
    let bytes = encode_message(&Message::InputFrame(frame.clone())).unwrap();
    assert!(bytes.len() <= net::codec::MAX_INPUT_FRAME_BYTES);
    println!(
        "max InputFrame ({} actions): {} bytes",
        MAX_INPUT_FRAME_TICKS,
        bytes.len()
    );
    assert_eq!(decode_message(&bytes).unwrap(), Message::InputFrame(frame));
    // Count zero and oversized counts are rejected on both ends.
    let empty = InputFrame {
        start_tick: 500,
        first_tick: 10,
        actions: Vec::new(),
    };
    assert!(matches!(
        encode_message(&Message::InputFrame(empty)),
        Err(ProtocolError::BadCount(_))
    ));
    let too_many = InputFrame {
        start_tick: 500,
        first_tick: 10,
        actions: vec![ActionState::default(); MAX_INPUT_FRAME_TICKS + 1],
    };
    assert!(matches!(
        encode_message(&Message::InputFrame(too_many)),
        Err(ProtocolError::BadCount(_))
    ));
    // Wrong version, unknown kind and truncation.
    let mut bad_version = bytes.clone();
    bad_version[0] = 2;
    assert_eq!(
        decode_message(&bad_version),
        Err(ProtocolError::UnsupportedVersion(2))
    );
    let mut unknown = bytes.clone();
    unknown[2] = 250;
    assert_eq!(
        decode_message(&unknown),
        Err(ProtocolError::UnknownKind(250))
    );
    assert_eq!(
        decode_message(&bytes[..bytes.len() - 1]),
        Err(ProtocolError::Truncated)
    );
    assert_eq!(decode_message(&[]), Err(ProtocolError::Truncated));
    // Oversized control payload fails before decoding.
    let mut huge = vec![0u8; MAX_CONTROL_BYTES + 1];
    huge[..2].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    huge[2] = 0;
    assert!(matches!(
        decode_message(&huge),
        Err(ProtocolError::TooLarge { .. })
    ));
}

#[test]
fn malformed_snapshots_are_rejected_without_panic() {
    let names = sentinel_names(2);
    let race = sentinel_race(2, &names);
    let valid = Snapshot::from_race(3, race.tick, race.tick, &race).unwrap();
    let valid_bytes = encode_message(&Message::Snapshot(valid)).unwrap();
    // Every single-byte mutation must decode to Ok or Err without panicking.
    let mut rejected = 0usize;
    let mut first_error: Option<ProtocolError> = None;
    for index in 0..valid_bytes.len() {
        for value in [0u8, 1, 7, 0x7f, 0x80, 0xff] {
            let mut mutated = valid_bytes.clone();
            mutated[index] = value;
            match decode_message(&mutated) {
                Ok(_) => {}
                Err(err) => {
                    rejected += 1;
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
    }
    assert!(rejected > 50, "most mutations are rejected, got {rejected}");
    assert!(first_error.is_some());
    // Random bytes never panic.
    let mut seed = 0x1234_5678_9abc_def0u64;
    for _ in 0..2000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let len = (seed as usize) % 80;
        let mut bytes = Vec::with_capacity(len);
        let mut state = seed;
        for _ in 0..len {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            bytes.push((state >> 33) as u8);
        }
        if bytes.len() >= 3 {
            bytes[..2].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
            bytes[2] = 7;
        }
        let _ = decode_message(&bytes);
    }

    // Locate the order bytes by diffing two valid snapshots that only differ
    // in their running order, then duplicate an index.
    let mut swapped = race.clone();
    swapped.order = vec![0, 1];
    let swapped_bytes = encode_message(&Message::Snapshot(
        Snapshot::from_race(3, swapped.tick, swapped.tick, &swapped).unwrap(),
    ))
    .unwrap();
    let order_offsets: Vec<usize> = (0..valid_bytes.len())
        .filter(|&index| valid_bytes[index] != swapped_bytes[index])
        .collect();
    assert_eq!(order_offsets.len(), 2, "two order bytes differ");
    let mut bad_order = valid_bytes.clone();
    bad_order[order_offsets[0]] = 0;
    bad_order[order_offsets[1]] = 0;
    assert_eq!(decode_message(&bad_order), Err(ProtocolError::BadOrder));

    // fastest_lap_car out of range.
    let mut other_fastest = race.clone();
    other_fastest.fastest_lap_car = Some(0);
    let other_bytes = encode_message(&Message::Snapshot(
        Snapshot::from_race(3, other_fastest.tick, other_fastest.tick, &other_fastest).unwrap(),
    ))
    .unwrap();
    let fastest_offsets: Vec<usize> = (0..valid_bytes.len())
        .filter(|&index| valid_bytes[index] != other_bytes[index])
        .collect();
    assert_eq!(fastest_offsets.len(), 1, "one fastest_lap_car byte differs");
    let mut bad_fastest = valid_bytes.clone();
    bad_fastest[fastest_offsets[0]] = 2;
    assert!(matches!(
        decode_message(&bad_fastest),
        Err(ProtocolError::BadValue("fastest_lap_car"))
    ));

    // Tick beyond MAX_TICK: find the tick varint offset by diffing tick 100
    // and tick 101 snapshots (same varint length), then splice a long varint.
    let mut probe = race.clone();
    probe.tick = 100;
    probe.player.tick = 0;
    let probe_bytes = encode_message(&Message::Snapshot(
        Snapshot::from_race(3, 100, 0, &probe).unwrap(),
    ))
    .unwrap();
    probe.tick = 101;
    let probe_next = encode_message(&Message::Snapshot(
        Snapshot::from_race(3, 101, 0, &probe).unwrap(),
    ))
    .unwrap();
    assert_eq!(probe_bytes.len(), probe_next.len());
    let tick_offsets: Vec<usize> = (0..probe_bytes.len())
        .filter(|&index| probe_bytes[index] != probe_next[index])
        .collect();
    assert_eq!(tick_offsets.len(), 1, "one tick varint byte differs");
    let tick_offset = tick_offsets[0];
    let mut big_tick = Vec::new();
    let mut value = MAX_TICK + 1;
    loop {
        let low = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            big_tick.push(low);
            break;
        }
        big_tick.push(low | 0x80);
    }
    let mut bad_tick = Vec::new();
    bad_tick.extend_from_slice(&probe_bytes[..tick_offset]);
    bad_tick.extend_from_slice(&big_tick);
    bad_tick.extend_from_slice(&probe_bytes[tick_offset + 1..]);
    assert!(matches!(
        decode_message(&bad_tick),
        Err(ProtocolError::BadTick(_))
    ));

    // Encoder side: `Snapshot::from_race` rejects an invalid source snapshot.
    let mut invalid = race.clone();
    invalid.order = vec![0, 0];
    assert_eq!(
        Snapshot::from_race(1, invalid.tick, invalid.tick, &invalid),
        Err(ProtocolError::BadOrder)
    );
    let mut invalid_fastest = race.clone();
    invalid_fastest.fastest_lap_car = Some(2);
    assert!(matches!(
        Snapshot::from_race(
            1,
            invalid_fastest.tick,
            invalid_fastest.tick,
            &invalid_fastest
        ),
        Err(ProtocolError::BadValue("fastest_lap_car"))
    ));
    let mut invalid_tick = race.clone();
    invalid_tick.tick = MAX_TICK + 1;
    assert!(matches!(
        Snapshot::from_race(1, invalid_tick.tick, invalid_tick.tick, &invalid_tick),
        Err(ProtocolError::BadTick(_))
    ));
    // to_race requires a name for every seat.
    let snapshot = Snapshot::from_race(1, race.tick, race.tick, &race).unwrap();
    assert!(matches!(
        snapshot.to_race(&names[..1]),
        Err(ProtocolError::BadValue("names"))
    ));
}

#[test]
fn names_follow_profile_plus_ascii_rules_and_sanitise_before_display() {
    assert_eq!(validate_player_name("  Yash  ").unwrap(), "Yash");
    assert_eq!(validate_player_name("A B").unwrap(), "A B");
    assert_eq!(validate_player_name("1234567890123456").unwrap().len(), 16);
    for bad in [
        "",
        "   ",
        "12345678901234567",
        "esc\u{1b}[31m",
        "zero\u{200b}width",
        "bidi\u{202e}text",
        "tab\tname",
        "emoji\u{1f600}",
        "line\nbreak",
    ] {
        assert_eq!(
            validate_player_name(bad),
            Err(ProtocolError::BadName),
            "{bad:?} must be rejected"
        );
    }
    assert_eq!(sanitise_display_name("  A\u{1b}\u{200b}B  "), "AB");
    assert_eq!(sanitise_display_name("\u{1b}\u{202e}"), "Player");
    let cleaned = sanitise_display_name("X".repeat(100).as_str());
    assert_eq!(cleaned.chars().count(), 16);
    assert!(cleaned.is_ascii());

    // Both ends: an encoded Lobby with a control character fails to decode.
    let mut players = vec![
        Player {
            seat: 0,
            name: "Host".to_string(),
            team: 0,
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            compound: Compound::Medium,
            ready: true,
            connected: true,
            ping_ms: None,
        },
        Player {
            seat: 1,
            name: "Alex".to_string(),
            team: 1,
            preset: Preset::Beginner,
            calibration: SteeringCalibration::Y,
            compound: Compound::Soft,
            ready: false,
            connected: true,
            ping_ms: Some(25),
        },
    ];
    let lobby = Message::Lobby(Lobby {
        config: setup(),
        players: players.clone(),
    });
    let bytes = encode_message(&lobby).unwrap();
    let position = bytes
        .windows(4)
        .position(|window| window == b"Alex")
        .expect("client name is on the wire");
    let mut poisoned = bytes.clone();
    poisoned[position] = 0x1b;
    assert_eq!(decode_message(&poisoned), Err(ProtocolError::BadName));
    players[1].name = "\u{202e}".to_string();
    assert_eq!(
        encode_message(&Message::Lobby(Lobby {
            config: setup(),
            players,
        })),
        Err(ProtocolError::BadName)
    );
    // The client sanitises seat names again when materialising a snapshot.
    let names = vec!["Host".to_string(), "Guest".to_string()];
    let race = sentinel_race(2, &names);
    let snapshot = Snapshot::from_race(0, race.tick, race.tick, &race).unwrap();
    let hostile = vec!["Bad\u{1b}[31mName".to_string(), "E\u{202e}vil".to_string()];
    let decoded = snapshot.to_race(&hostile).unwrap();
    assert_eq!(decoded.cars[0].name, "Bad[31mName");
    assert_eq!(decoded.cars[1].name, "Evil");
    assert!(decoded.cars.iter().all(|car| car.name.is_ascii()));
}

#[test]
fn choices_validate_team_and_dry_compound() {
    let ok = PlayerChoice {
        team: 9,
        preset: Preset::Advanced,
        calibration: SteeringCalibration::Y,
        compound: Compound::Hard,
        ready: true,
    };
    let bytes = encode_message(&Message::PlayerChoice(ok)).unwrap();
    assert_eq!(decode_message(&bytes).unwrap(), Message::PlayerChoice(ok));
    for bad in [
        PlayerChoice { team: 10, ..ok },
        PlayerChoice {
            compound: Compound::Intermediate,
            ..ok
        },
        PlayerChoice {
            compound: Compound::Wet,
            ..ok
        },
    ] {
        assert_eq!(
            encode_message(&Message::PlayerChoice(bad)),
            Err(ProtocolError::BadChoice)
        );
    }
    // A PlayerChoice has no seat field: flip the ready byte invalid (2).
    let mut bad_ready = bytes.clone();
    let last = bad_ready.len() - 1;
    bad_ready[last] = 2;
    assert_eq!(
        decode_message(&bad_ready),
        Err(ProtocolError::BadValue("bool"))
    );
}

// ---------------------------------------------------------------------------
// Raw host harness (host session plus hand-driven in-memory transports)
// ---------------------------------------------------------------------------

struct HostHarness {
    network: InMemoryNetwork,
    ticket: String,
    now: Duration,
    host: HostSession,
    events: Vec<HostEvent>,
}

impl HostHarness {
    fn new() -> Self {
        let network = InMemoryNetwork::new();
        let (transport, ticket) = network.host(42);
        let config = HostConfig::new(load_track("monza"), setup(), "Host", 130);
        let host = HostSession::new(Box::new(transport), config).unwrap();
        Self {
            network,
            ticket,
            now: Duration::ZERO,
            host,
            events: Vec::new(),
        }
    }

    fn poll(&mut self) {
        let events = self.host.poll(self.now, ActionState::default);
        self.events.extend(events);
    }

    fn raw_client(&self, seed: u64) -> InMemoryTransport {
        let mut transport = self.network.client(NetworkProfile::clean(), seed);
        transport.dial(&self.ticket).unwrap();
        transport
    }

    fn poll_raw(&mut self, raw: &mut InMemoryTransport) -> Vec<TransportEvent> {
        let mut events = Vec::new();
        raw.poll(self.now, &mut events);
        events
    }

    /// Runs host and one raw transport together, collecting raw events.
    fn pump_raw(&mut self, raw: &mut InMemoryTransport, ticks: u64) -> Vec<TransportEvent> {
        let mut collected = Vec::new();
        for _ in 0..ticks {
            self.poll();
            collected.extend(self.poll_raw(raw));
            self.now += TICK;
        }
        collected
    }
}

fn hello_bytes(name: &str, team: u8) -> Vec<u8> {
    encode_message(&Message::Hello(Hello {
        protocol: PROTOCOL_VERSION,
        app_version: "0.1.0".to_string(),
        name: name.to_string(),
        team,
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        compound: Compound::Medium,
    }))
    .unwrap()
}

/// Connects a raw client and returns its connection id and the raw events seen
/// up to and including `Connected`.
fn raw_connect(harness: &mut HostHarness, raw: &mut InMemoryTransport) -> ConnId {
    for _ in 0..200 {
        harness.poll();
        let events = harness.poll_raw(raw);
        for event in events {
            if let TransportEvent::Connected(conn) = event {
                harness.now += TICK;
                return conn;
            }
        }
        harness.now += TICK;
    }
    panic!("raw client never connected");
}

/// Connects, sends Hello and waits for Welcome; returns connection id and
/// remaining raw events.
fn raw_join(
    harness: &mut HostHarness,
    raw: &mut InMemoryTransport,
    name: &str,
) -> (ConnId, Vec<TransportEvent>) {
    let conn = raw_connect(harness, raw);
    raw.send_control(harness.now, conn, &hello_bytes(name, 1))
        .unwrap();
    let mut seen = Vec::new();
    for _ in 0..200 {
        seen.extend(harness.pump_raw(raw, 1));
        if seen.iter().any(|event| {
            matches!(event, TransportEvent::Control(_, bytes)
                if matches!(decode_message(bytes), Ok(Message::Welcome(_))))
        }) {
            return (conn, seen);
        }
    }
    panic!("raw client never welcomed");
}

fn raw_join_ready(harness: &mut HostHarness, raw: &mut InMemoryTransport, name: &str) -> ConnId {
    let (conn, _) = raw_join(harness, raw, name);
    let choice = PlayerChoice {
        team: 1,
        preset: Preset::Advanced,
        calibration: SteeringCalibration::X,
        compound: Compound::Medium,
        ready: true,
    };
    raw.send_control(
        harness.now,
        conn,
        &encode_message(&Message::PlayerChoice(choice)).unwrap(),
    )
    .unwrap();
    harness.pump_raw(raw, 3);
    conn
}

fn raw_start_race(harness: &mut HostHarness) -> u64 {
    let start_tick = harness.host.start_race(harness.now).unwrap();
    harness.host.debug_race_mut().unwrap().skip_start_sequence();
    start_tick
}

fn connect_session(
    network: &InMemoryNetwork,
    ticket: &str,
    profile: NetworkProfile,
    seed: u64,
    name: &str,
) -> ClientSession {
    let transport = network.client(profile, seed);
    let mut config = ClientConfig::new(ticket, name);
    config.team = (seed % 10) as u8;
    ClientSession::new(Box::new(transport), config).unwrap()
}

#[test]
fn config_validation_rejects_bad_settings() {
    let track = load_track("monza");
    let network = InMemoryNetwork::new();

    let mut host_config = HostConfig::new(track.clone(), setup(), "Host", 1);
    host_config.input_period_ticks = 3;
    let (transport, _) = network.host(10);
    assert_eq!(
        HostSession::new(Box::new(transport), host_config).err(),
        Some(ProtocolError::BadValue("input_period_ticks"))
    );
    let mut host_config = HostConfig::new(track.clone(), setup(), "Host", 1);
    host_config.input_period_ticks = 9;
    let (transport, _) = network.host(10);
    assert_eq!(
        HostSession::new(Box::new(transport), host_config).err(),
        Some(ProtocolError::BadValue("input_period_ticks"))
    );
    let mut host_config = HostConfig::new(track.clone(), setup(), "Host", 1);
    host_config.start_lead_ticks = 4;
    let (transport, _) = network.host(10);
    assert_eq!(
        HostSession::new(Box::new(transport), host_config).err(),
        Some(ProtocolError::BadValue("start_lead_ticks"))
    );
    let mut host_config = HostConfig::new(track.clone(), setup(), "Host", 1);
    host_config.team = 10;
    let (transport, _) = network.host(10);
    assert_eq!(
        HostSession::new(Box::new(transport), host_config).err(),
        Some(ProtocolError::BadChoice)
    );
    let wrong_circuit = LobbyConfig {
        circuit: TrackId::Suzuka,
        ..setup()
    };
    let host_config = HostConfig::new(track, wrong_circuit, "Host", 1);
    let (transport, _) = network.host(10);
    assert_eq!(
        HostSession::new(Box::new(transport), host_config).err(),
        Some(ProtocolError::BadValue("circuit"))
    );

    let mut client_config = ClientConfig::new("ticket", "Guest");
    client_config.input_period_ticks = 9;
    let transport = network.client(NetworkProfile::clean(), 1);
    assert_eq!(
        ClientSession::new(Box::new(transport), client_config).err(),
        Some(ProtocolError::BadValue("input_period_ticks"))
    );
    let mut client_config = ClientConfig::new("ticket", "Guest");
    client_config.input_margin_ticks = 65;
    let transport = network.client(NetworkProfile::clean(), 1);
    assert_eq!(
        ClientSession::new(Box::new(transport), client_config).err(),
        Some(ProtocolError::BadValue("input_margin_ticks"))
    );
    let client_config = ClientConfig::new("   ", "Guest");
    let transport = network.client(NetworkProfile::clean(), 1);
    assert_eq!(
        ClientSession::new(Box::new(transport), client_config).err(),
        Some(ProtocolError::BadValue("ticket"))
    );
    let client_config = ClientConfig::new("ticket", "Bad\u{1b}Name");
    let transport = network.client(NetworkProfile::clean(), 1);
    assert_eq!(
        ClientSession::new(Box::new(transport), client_config).err(),
        Some(ProtocolError::BadName)
    );
    let mut client_config = ClientConfig::new("ticket", "Guest");
    client_config.compound = Compound::Wet;
    let transport = network.client(NetworkProfile::clean(), 1);
    assert_eq!(
        ClientSession::new(Box::new(transport), client_config).err(),
        Some(ProtocolError::BadChoice)
    );
}

// ---------------------------------------------------------------------------
// Lobby tests
// ---------------------------------------------------------------------------

#[test]
fn lobby_join_ready_reset_and_start_rule() {
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::round_trip_ms(20)],
        &["Alex", "Blair"],
    );
    // Host alone cannot start.
    let now = cluster.now;
    assert_eq!(
        cluster.host.start_race(now),
        Err(net::HostError::NotEnoughPlayers)
    );
    cluster.join_all();
    let lobby = cluster.host.lobby();
    assert_eq!(lobby.players.len(), 3);
    assert_eq!(lobby.players[0].name, "Host");
    assert_eq!(lobby.players[1].name, "Alex");
    assert_eq!(lobby.players[2].name, "Blair");
    assert!(lobby.players[0].ready && lobby.players[0].connected);
    assert!(lobby.players.iter().skip(1).all(|p| !p.ready));
    assert_eq!(lobby.config, setup());
    // Not ready yet, even with two players connected.
    let now = cluster.now;
    assert_eq!(
        cluster.host.start_race(now),
        Err(net::HostError::NotAllReady)
    );
    // Duplicate teams are allowed and host choice changes broadcast Lobby.
    let now = cluster.now;
    cluster.clients[0]
        .set_choice(
            now,
            PlayerChoice {
                team: 0,
                preset: Preset::Advanced,
                calibration: SteeringCalibration::Y,
                compound: Compound::Hard,
                ready: false,
            },
        )
        .unwrap();
    cluster.run_ticks(5);
    let lobby = cluster.host.lobby();
    assert_eq!(lobby.players[0].team, 0);
    assert_eq!(lobby.players[1].team, 0);
    assert_eq!(lobby.players[1].calibration, SteeringCalibration::Y);
    assert_eq!(lobby.players[1].compound, Compound::Hard);
    let now = cluster.now;
    cluster
        .host
        .set_host_choice(
            now,
            4,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Soft,
        )
        .unwrap();
    cluster.run_ticks(5);
    let lobby = cluster.host.lobby();
    assert_eq!(lobby.players[0].team, 4);
    assert_eq!(lobby.players[0].preset, Preset::Beginner);
    let now = cluster.now;
    assert_eq!(
        cluster.host.set_host_choice(
            now,
            12,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Soft
        ),
        Err(net::HostError::InvalidChoice)
    );
    assert_eq!(
        cluster.host.set_host_choice(
            now,
            4,
            Preset::Beginner,
            SteeringCalibration::X,
            Compound::Wet
        ),
        Err(net::HostError::InvalidChoice)
    );
    cluster.ready_all();
    assert!(cluster.host.can_start());

    // Changing the setup resets every client's ready flag.
    let now = cluster.now;
    let changed = cluster.host.set_setup(
        now,
        LobbyConfig {
            weather: WeatherPreset::LightRain,
            ..setup()
        },
        None,
    );
    assert_eq!(changed, Ok(true));
    assert!(!cluster.host.can_start());
    assert!(
        cluster
            .host
            .lobby()
            .players
            .iter()
            .skip(1)
            .all(|p| !p.ready)
    );
    cluster.run_ticks(20);
    assert!(cluster.clients.iter().all(|client| {
        client
            .lobby()
            .unwrap()
            .players
            .iter()
            .skip(1)
            .all(|p| !p.ready)
    }));
    assert!(matches!(
        cluster.host.start_race(cluster.now),
        Err(net::HostError::NotAllReady)
    ));
    // Same setup is a no-op and keeps ready flags.
    cluster.ready_all();
    let now = cluster.now;
    let same = cluster.host.set_setup(
        now,
        LobbyConfig {
            weather: WeatherPreset::LightRain,
            ..setup()
        },
        None,
    );
    assert_eq!(same, Ok(false));
    assert!(cluster.host.can_start());
    // Circuit change requires matching geometry.
    let now = cluster.now;
    let suzuka = LobbyConfig {
        circuit: TrackId::Suzuka,
        distance: RaceDistance::Standard,
        weather: WeatherPreset::Dry,
    };
    assert_eq!(
        cluster.host.set_setup(now, suzuka, None),
        Err(net::HostError::InvalidSetup)
    );
    assert_eq!(
        cluster
            .host
            .set_setup(now, suzuka, Some(load_track("monza"))),
        Err(net::HostError::InvalidSetup)
    );
    assert_eq!(
        cluster
            .host
            .set_setup(now, suzuka, Some(load_track("suzuka"))),
        Ok(true)
    );
    assert!(!cluster.host.can_start());
    // Back to Monza for the rest of the test.
    let now = cluster.now;
    assert_eq!(
        cluster
            .host
            .set_setup(now, setup(), Some(load_track("monza"))),
        Ok(true)
    );
    cluster.ready_all();
    let now = cluster.now;
    let start_tick = cluster.host.start_race(now).unwrap();
    let now_tick = (now.as_micros() / 2000) as u64;
    assert!(start_tick > now_tick + 30, "start carries lead time");
    cluster.run_ticks(15);
    assert_eq!(cluster.host.phase(), HostPhase::Racing);
    assert!(
        cluster
            .host_events
            .iter()
            .any(|event| matches!(event, HostEvent::RaceStarted { start_tick: tick, .. } if *tick == start_tick))
    );
    for client in &cluster.clients {
        assert_eq!(client.phase(), ClientPhase::Racing);
    }
    assert!(cluster.host.debug_race_mut().unwrap().snapshot().cars.len() == 3);
    // Commands after the start are refused.
    let now = cluster.now;
    assert_eq!(
        cluster.host.set_setup(now, setup(), None),
        Err(net::HostError::AlreadyStarted)
    );
    assert_eq!(
        cluster.host.start_race(now),
        Err(net::HostError::AlreadyStarted)
    );
}

#[test]
fn max_eight_players_and_ninth_rejected_full() {
    let network = InMemoryNetwork::new();
    let (transport, ticket) = network.host(42);
    let config = HostConfig::new(load_track("monza"), setup(), "Host", 130);
    let mut host = HostSession::new(Box::new(transport), config).unwrap();
    let mut clients: Vec<ClientSession> = (0..8)
        .map(|index| {
            connect_session(
                &network,
                &ticket,
                NetworkProfile::clean(),
                2000 + index as u64,
                &format!("P{}", index + 1),
            )
        })
        .collect();
    let mut now = Duration::ZERO;
    let mut host_events = Vec::new();
    let mut last_events: Vec<Vec<ClientEvent>> = vec![Vec::new(); clients.len()];
    for _ in 0..2000 {
        host_events.extend(host.poll(now, ActionState::default));
        for (index, client) in clients.iter_mut().enumerate() {
            let events = client.poll(now, ActionState::default);
            last_events[index].extend(events);
            // Ready every accepted player as soon as it is in the lobby.
            if client.phase() == ClientPhase::Lobby && client.seat().is_some() {
                let _ = client.set_ready(now, false);
            }
        }
        now += TICK;
        if host.lobby().players.len() == 8
            && clients[..7].iter().all(|client| client.seat().is_some())
        {
            break;
        }
    }
    let lobby = host.lobby();
    assert_eq!(lobby.players.len(), 8, "host plus seven clients is full");
    assert_eq!(
        lobby.players.iter().map(|p| p.seat).collect::<Vec<_>>(),
        (0..8).collect::<Vec<u8>>()
    );
    assert_eq!(clients[7].phase(), ClientPhase::Rejected);
    assert!(
        last_events[7]
            .iter()
            .any(|event| matches!(event, ClientEvent::Rejected(RejectReason::Full))),
        "ninth player gets Reject Full"
    );
    // Seven clients + host can start once all seven are ready.
    let mut ready = 0;
    for client in clients.iter_mut().take(7) {
        if client.phase() == ClientPhase::Lobby {
            client.set_ready(now, true).unwrap();
            ready += 1;
        }
    }
    assert_eq!(ready, 7);
    for _ in 0..400 {
        host_events.extend(host.poll(now, ActionState::default));
        for client in clients.iter_mut().take(7) {
            let _ = client.poll(now, ActionState::default);
        }
        now += TICK;
        if host.can_start() {
            break;
        }
    }
    assert!(host.can_start());
    let start_tick = host.start_race(now).unwrap();
    host.debug_race_mut().unwrap().skip_start_sequence();
    assert!(start_tick > 0);
    let snapshot = {
        let race = host.debug_race_mut().unwrap();
        race.snapshot_for(0)
    };
    assert_eq!(snapshot.cars.len(), 8);
    assert!(
        snapshot
            .cars
            .iter()
            .all(|car| !car.is_player || car.index == 0)
    );
}

#[test]
fn late_join_during_race_is_rejected() {
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::clean()],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(20);
    assert_eq!(cluster.host.phase(), HostPhase::Racing);
    let mut late = connect_session(
        &cluster.network,
        &cluster.ticket,
        NetworkProfile::clean(),
        9000,
        "Late",
    );
    let mut late_events = Vec::new();
    for _ in 0..300 {
        cluster.poll_all();
        let events = late.poll(cluster.now, ActionState::default);
        late_events.extend(events);
        cluster.now += TICK;
        if late.phase() == ClientPhase::Rejected {
            break;
        }
    }
    assert_eq!(late.phase(), ClientPhase::Rejected);
    assert!(
        late_events
            .iter()
            .any(|event| matches!(event, ClientEvent::Rejected(RejectReason::RaceInProgress)))
    );
    assert!(cluster.host_events.iter().any(|event| matches!(
        event,
        HostEvent::PlayerRejected {
            reason: RejectReason::RaceInProgress
        }
    )));
    assert_eq!(
        cluster.host.lobby().players.len(),
        3,
        "late join adds no seat"
    );
}

#[test]
fn host_kick_lobby_client_compacts_seats_and_bye() {
    let mut cluster = Cluster::new(
        &[
            NetworkProfile::clean(),
            NetworkProfile::clean(),
            NetworkProfile::clean(),
        ],
        &["Alex", "Blair", "Casey"],
    );
    cluster.join_all();
    // Alex seat 1, Blair seat 2, Casey seat 3.
    assert_eq!(cluster.clients[1].seat(), Some(2));
    assert_eq!(cluster.clients[2].seat(), Some(3));
    let now = cluster.now;
    assert_eq!(
        cluster.host.kick(now, 0, ByeReason::Kicked),
        Err(net::HostError::UnknownSeat)
    );
    assert_eq!(
        cluster.host.kick(now, 9, ByeReason::Kicked),
        Err(net::HostError::UnknownSeat)
    );
    cluster.host.kick(now, 2, ByeReason::Kicked).unwrap();
    cluster.run_ticks(10);
    assert!(
        cluster.client_events[1]
            .iter()
            .any(|event| matches!(event, ClientEvent::Bye(ByeReason::Kicked)))
    );
    assert_eq!(cluster.clients[1].phase(), ClientPhase::Lost);
    // Remaining players keep contiguous seats; Casey moved from 3 to 2.
    assert_eq!(cluster.clients[0].seat(), Some(1));
    assert_eq!(cluster.clients[2].seat(), Some(2));
    let lobby = cluster.host.lobby();
    assert_eq!(lobby.players.len(), 3);
    assert_eq!(
        lobby
            .players
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Host", "Alex", "Casey"]
    );
    assert_eq!(
        lobby.players.iter().map(|p| p.seat).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert_eq!(cluster.clients[2].lobby().unwrap().players[2].name, "Casey");
    // The compacted seats still map to the right connections through a race.
    let now = cluster.now;
    cluster.clients[0].set_ready(now, true).unwrap();
    cluster.clients[2].set_ready(now, true).unwrap();
    assert!(cluster.run_until(2000, |cluster| cluster.host.can_start()));
    cluster.start_final_sprint();
    assert!(cluster.run_until(20_000, |cluster| {
        cluster.host.phase() == HostPhase::Finished
            && cluster.clients[0].phase() == ClientPhase::Finished
            && cluster.clients[2].phase() == ClientPhase::Finished
    }));
    let names = cluster.seat_names();
    for (client_index, seat) in [(0usize, 1usize), (2usize, 2usize)] {
        let result = cluster.clients[client_index].result().unwrap().clone();
        assert_eq!(
            result
                .cars
                .iter()
                .find(|car| car.is_player)
                .unwrap()
                .name
                .as_ref(),
            names[seat]
        );
        let expected = cluster.host_snapshot_for(seat as u8);
        assert_race_close(&result, &expected);
    }
}

#[test]
fn handshake_timeout_rejects_silent_connection() {
    let mut harness = HostHarness::new();
    let mut raw = harness.raw_client(7);
    let _conn = raw_connect(&mut harness, &mut raw);
    // Never send Hello; after the handshake deadline (3 s) the host rejects.
    let mut events = Vec::new();
    for _ in 0..(net::host::HANDSHAKE_TIMEOUT_TICKS + 20) {
        events.extend(harness.pump_raw(&mut raw, 1));
    }
    assert!(
        events.iter().any(|event| matches!(event, TransportEvent::Control(_, bytes)
            if matches!(decode_message(bytes), Ok(Message::Reject(reject)) if reject.reason == RejectReason::Timeout))),
        "silent connection receives Reject Timeout"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TransportEvent::Closed(_)))
    );
    assert!(harness.events.iter().any(|event| matches!(
        event,
        HostEvent::PlayerRejected {
            reason: RejectReason::Timeout
        }
    )));
}

#[test]
fn pending_connection_cap_rejects_extra_with_busy() {
    let mut harness = HostHarness::new();
    let mut raws: Vec<InMemoryTransport> = Vec::new();
    for index in 0..net::host::MAX_PENDING_CONNECTIONS {
        let mut raw = harness.raw_client(100 + index as u64);
        let _conn = raw_connect(&mut harness, &mut raw);
        raws.push(raw);
    }
    // All pending connections are connected and waiting for Hello.
    for raw in &mut raws {
        let events = harness.pump_raw(raw, 1);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, TransportEvent::Closed(_))),
            "the first 16 pending connections stay open"
        );
    }
    let mut extra = harness.raw_client(999);
    let mut events = Vec::new();
    for _ in 0..20 {
        events.extend(harness.pump_raw(&mut extra, 1));
    }
    assert!(
        events.iter().any(|event| matches!(event, TransportEvent::Control(_, bytes)
            if matches!(decode_message(bytes), Ok(Message::Reject(reject)) if reject.reason == RejectReason::Busy))),
        "17th pending connection gets Reject Busy"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TransportEvent::Closed(_)))
    );
    assert!(harness.events.iter().any(|event| matches!(
        event,
        HostEvent::PlayerRejected {
            reason: RejectReason::Busy
        }
    )));
}

#[test]
fn control_rate_limit_drops_flood_and_closes_after_repeats() {
    let mut harness = HostHarness::new();
    let mut raw = harness.raw_client(55);
    let (conn, _) = raw_join(&mut harness, &mut raw, "Flood");
    let choice = PlayerChoice {
        team: 2,
        preset: Preset::Beginner,
        calibration: SteeringCalibration::X,
        compound: Compound::Soft,
        ready: false,
    };
    let bytes = encode_message(&Message::PlayerChoice(choice)).unwrap();
    let flood = net::host::CONTROL_RATE_BURST + 40;
    for _ in 0..flood {
        raw.send_control(harness.now, conn, &bytes).unwrap();
    }
    let mut events = harness.pump_raw(&mut raw, 20);
    let lobby_events = harness
        .events
        .iter()
        .filter(|event| matches!(event, HostEvent::Lobby(_)))
        .count();
    assert!(
        lobby_events <= net::host::CONTROL_RATE_BURST as usize + 2,
        "accepted choices are rate limited, got {lobby_events} lobby broadcasts"
    );
    assert!(lobby_events >= 1);
    assert!(harness.events.iter().any(|event| matches!(
        event,
        HostEvent::PlayerLeft {
            reason: ByeReason::RateLimited,
            ..
        }
    )));
    events.extend(harness.pump_raw(&mut raw, 20));
    assert!(events.iter().any(|event| matches!(event, TransportEvent::Control(_, bytes)
        if matches!(decode_message(bytes), Ok(Message::Bye(bye)) if bye.reason == ByeReason::RateLimited))));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TransportEvent::Closed(_)))
    );
    assert_eq!(
        harness.host.lobby().players.len(),
        1,
        "flooding client removed"
    );
}

#[test]
fn invalid_hello_and_choice_bytes_are_rejected() {
    let mut harness = HostHarness::new();
    // Invalid Hello team range: flip the team byte to 99.
    let mut raw = harness.raw_client(11);
    let conn = raw_connect(&mut harness, &mut raw);
    let mut hello = hello_bytes("Good", 1);
    let team_index = hello.len() - 4;
    hello[team_index] = 99;
    raw.send_control(harness.now, conn, &hello).unwrap();
    let events = harness.pump_raw(&mut raw, 20);
    assert!(events.iter().any(|event| matches!(event, TransportEvent::Control(_, bytes)
        if matches!(decode_message(bytes), Ok(Message::Reject(reject)) if reject.reason == RejectReason::InvalidHello))));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TransportEvent::Closed(_)))
    );
    assert_eq!(harness.host.lobby().players.len(), 1);

    // Invalid Hello name (escape character in place of the first letter).
    let mut raw = harness.raw_client(12);
    let conn = raw_connect(&mut harness, &mut raw);
    let mut hello = hello_bytes("Alex", 1);
    let name_index = hello
        .windows(4)
        .position(|window| window == b"Alex")
        .expect("name bytes are on the wire");
    hello[name_index] = 0x1b;
    raw.send_control(harness.now, conn, &hello).unwrap();
    let events = harness.pump_raw(&mut raw, 20);
    assert!(events.iter().any(|event| matches!(event, TransportEvent::Control(_, bytes)
        if matches!(decode_message(bytes), Ok(Message::Reject(reject)) if reject.reason == RejectReason::InvalidHello))));
    assert_eq!(harness.host.lobby().players.len(), 1);

    // Valid join; later a PlayerChoice with an invalid team is rejected and
    // the connection closed without touching host state.
    let mut raw = harness.raw_client(13);
    let (conn, _) = raw_join(&mut harness, &mut raw, "Casey");
    assert_eq!(harness.host.lobby().players.len(), 2);
    let choice = PlayerChoice {
        team: 3,
        preset: Preset::Advanced,
        calibration: SteeringCalibration::Y,
        compound: Compound::Hard,
        ready: true,
    };
    let mut bad_choice = encode_message(&Message::PlayerChoice(choice)).unwrap();
    let team_index = bad_choice.len() - 5;
    bad_choice[team_index] = 42;
    raw.send_control(harness.now, conn, &bad_choice).unwrap();
    let events = harness.pump_raw(&mut raw, 20);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TransportEvent::Closed(_)))
    );
    assert!(harness.events.iter().any(|event| matches!(
        event,
        HostEvent::PlayerLeft {
            reason: ByeReason::Kicked,
            ..
        }
    )));
    assert_eq!(harness.host.lobby().players.len(), 1);

    // Unsupported protocol version: the host answers Reject UnsupportedProtocol.
    let mut raw = harness.raw_client(14);
    let conn = raw_connect(&mut harness, &mut raw);
    let mut wrong_version = hello_bytes("Dana", 1);
    wrong_version[..2].copy_from_slice(&2u16.to_le_bytes());
    raw.send_control(harness.now, conn, &wrong_version).unwrap();
    let events = harness.pump_raw(&mut raw, 20);
    assert!(events.iter().any(|event| matches!(event, TransportEvent::Control(_, bytes)
        if matches!(decode_message(bytes), Ok(Message::Reject(reject)) if reject.reason == RejectReason::UnsupportedProtocol))));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TransportEvent::Closed(_)))
    );
}

// ---------------------------------------------------------------------------
// Client-side validation via a scripted transport
// ---------------------------------------------------------------------------

fn test_players() -> Vec<Player> {
    vec![
        Player {
            seat: 0,
            name: "Host".to_string(),
            team: 0,
            preset: Preset::Advanced,
            calibration: SteeringCalibration::X,
            compound: Compound::Medium,
            ready: true,
            connected: true,
            ping_ms: None,
        },
        Player {
            seat: 1,
            name: "Guest".to_string(),
            team: 2,
            preset: Preset::Beginner,
            calibration: SteeringCalibration::Y,
            compound: Compound::Hard,
            ready: false,
            connected: true,
            ping_ms: Some(30),
        },
    ]
}

#[test]
fn client_validates_malformed_host_messages_and_stays_alive() {
    let (transport, inbox, log) = ScriptedTransport::new();
    let mut client =
        ClientSession::new(Box::new(transport), ClientConfig::new("ticket-1", "Guest")).unwrap();
    let mut now = Duration::ZERO;
    let _ = client.poll(now, ActionState::default);
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Connected(ConnId(1)));
    now += TICK;
    let events = client.poll(now, ActionState::default);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::Connected))
    );
    assert_eq!(client.phase(), ClientPhase::Handshaking);
    let hello = decode_message(&log.controls().pop().unwrap()).unwrap();
    assert!(matches!(hello, Message::Hello(_)));
    now += TICK;
    let welcome = encode_message(&Message::Welcome(Welcome {
        seat: 1,
        config: setup(),
        players: test_players(),
        host_app_version: "0.1.0".to_string(),
    }))
    .unwrap();
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Control(ConnId(1), welcome));
    let events = client.poll(now, ActionState::default);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::Joined { seat: 1, .. }))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::Lobby(_)))
    );
    assert_eq!(client.phase(), ClientPhase::Lobby);
    now += TICK;
    let _ = client.poll(now, ActionState::default);

    // A Lobby with a control character in a name is rejected by the decoder
    // and ignored by the client.
    let lobby_bytes = encode_message(&Message::Lobby(Lobby {
        config: setup(),
        players: test_players(),
    }))
    .unwrap();
    let guest_index = lobby_bytes
        .windows(5)
        .position(|window| window == b"Guest")
        .unwrap();
    let mut poisoned = lobby_bytes.clone();
    poisoned[guest_index] = 0x1b;
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Control(ConnId(1), poisoned));
    now += TICK;
    let events = client.poll(now, ActionState::default);
    assert!(events.is_empty(), "malformed Lobby is ignored");
    assert_eq!(client.lobby().unwrap().players[1].name, "Guest");

    // Wrong protocol version and random garbage control frames are ignored.
    let mut wrong_version = lobby_bytes.clone();
    wrong_version[0] = 9;
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Control(ConnId(1), wrong_version));
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Control(ConnId(1), vec![1, 2, 3, 4, 5]));
    now += TICK;
    let events = client.poll(now, ActionState::default);
    assert!(events.is_empty());
    assert_eq!(client.phase(), ClientPhase::Lobby);

    // Start the race with a valid Start; malformed datagrams do not panic.
    let start = encode_message(&Message::Start(Start {
        seed: 7,
        config: setup(),
        start_tick: 1000,
    }))
    .unwrap();
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Control(ConnId(1), start));
    now += TICK;
    let events = client.poll(now, ActionState::default);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::Started { .. }))
    );
    assert_eq!(client.phase(), ClientPhase::Racing);
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Datagram(ConnId(1), vec![0u8; 17]));
    // A valid snapshot for this viewer, then a corrupted copy with trailing bytes.
    let names = vec!["Host".to_string(), "Guest".to_string()];
    let mut race = sentinel_race(2, &names);
    race.tick = 1200;
    race.player.tick = 1000;
    let snapshot = Snapshot::from_race(5, race.tick, race.tick, &race).unwrap();
    let snapshot_bytes = encode_message(&Message::Snapshot(snapshot)).unwrap();
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Datagram(ConnId(1), snapshot_bytes.clone()));
    let mut corrupted = snapshot_bytes;
    corrupted.push(0xff);
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Datagram(ConnId(1), corrupted));
    now += TICK;
    let _ = client.poll(now, ActionState::default);
    assert_eq!(client.latest_snapshot().unwrap().tick, 1200);
    assert_eq!(client.latest_snapshot().unwrap().cars.len(), 2);

    // Reply to the client's periodic Ping so clock sync has a sample.
    let ping = log
        .controls()
        .into_iter()
        .filter_map(|bytes| match decode_message(&bytes).ok() {
            Some(Message::Ping(ping)) => Some(ping.seq),
            _ => None,
        })
        .next();
    if let Some(seq) = ping {
        let pong = encode_message(&Message::Pong(Pong {
            seq,
            host_tick: 1000,
        }))
        .unwrap();
        inbox
            .borrow_mut()
            .push_back(TransportEvent::Control(ConnId(1), pong));
        now += TICK;
        let _ = client.poll(now, ActionState::default);
    }
    // The client keeps running without panicking.
    for _ in 0..10 {
        now += TICK;
        let _ = client.poll(now, ActionState::default);
    }
    assert!(matches!(
        client.phase(),
        ClientPhase::Racing | ClientPhase::Lost
    ));
}

// ---------------------------------------------------------------------------
// Clock sync, input sampling and snapshot cadence
// ---------------------------------------------------------------------------

#[test]
fn race_clock_sync_rtt_matches_simulated_profile() {
    let profiles = [
        NetworkProfile::clean(),
        NetworkProfile::round_trip_ms(50),
        NetworkProfile::round_trip_ms(100).with_jitter(Duration::from_millis(4)),
    ];
    let mut cluster = Cluster::new(&profiles, &["Alex", "Blair", "Casey"]);
    cluster.join_all();
    cluster.run_ticks(450);
    let rtts: Vec<u32> = cluster
        .clients
        .iter()
        .map(|client| client.rtt_ms().unwrap_or(999))
        .collect();
    println!("client RTT estimates for 0/50/100 ms links: {rtts:?} ms");
    assert!(rtts[0] <= 6, "0 ms link measures {rtts:?}");
    assert!((44..=58).contains(&rtts[1]), "50 ms link measures {rtts:?}");
    assert!(
        (88..=112).contains(&rtts[2]),
        "100 ms link measures {rtts:?}"
    );
    let lobby = cluster.host.lobby();
    let host_pings: Vec<u16> = lobby
        .players
        .iter()
        .skip(1)
        .map(|player| player.ping_ms.expect("host pings every client"))
        .collect();
    println!("host-side ping estimates: {host_pings:?} ms");
    assert!(host_pings[0] <= 8, "0 ms host ping {host_pings:?}");
    assert!(
        (40..=70).contains(&host_pings[1]),
        "50 ms host ping {host_pings:?}"
    );
    assert!(
        (80..=135).contains(&host_pings[2]),
        "100 ms host ping {host_pings:?}"
    );
    // Pongs also update the host player list in Lobby broadcasts.
    cluster.run_ticks(150);
    assert!(cluster.host.lobby().players[1].ping_ms.is_some());
    assert!(
        cluster
            .host_events
            .iter()
            .any(|event| matches!(event, HostEvent::PlayerPing { .. }))
    );
}

#[test]
fn input_sampling_is_fixed_rate_and_frames_trim_to_ack() {
    let round = Cluster::with_probes(&[NetworkProfile::round_trip_ms(50)], &["Alex"], &[], true);
    let ((mut cluster, _), logs) = round;
    cluster.join_all();
    cluster.ready_all();
    let start_tick = cluster.start_fast();
    cluster.run_ticks(400);
    logs[0].clear();
    cluster.run_ticks(500);
    let frames: Vec<InputFrame> = logs[0]
        .datagrams()
        .into_iter()
        .map(|bytes| match decode_message(&bytes) {
            Ok(Message::InputFrame(frame)) => frame,
            other => panic!("client sent non-input datagram: {other:?}"),
        })
        .collect();
    println!(
        "InputFrames sent in 500 racing ticks at 125 Hz: {}",
        frames.len()
    );
    assert!(
        (110..=130).contains(&frames.len()),
        "about 125 sample blocks per simulated second (occasionally batched into one frame), got {}",
        frames.len()
    );
    let mut max_bytes = 0usize;
    let mut newest_min = u64::MAX;
    let mut newest_max = 0u64;
    for frame in &frames {
        assert_eq!(frame.start_tick, start_tick);
        assert!(!frame.actions.is_empty() && frame.actions.len() <= MAX_INPUT_FRAME_TICKS);
        let bytes = encode_message(&Message::InputFrame(frame.clone())).unwrap();
        assert!(bytes.len() <= net::codec::MAX_INPUT_FRAME_BYTES);
        max_bytes = max_bytes.max(bytes.len());
        let newest = frame.first_tick + frame.actions.len() as u64 - 1;
        newest_min = newest_min.min(newest);
        newest_max = newest_max.max(newest);
    }
    println!("largest InputFrame in the run: {max_bytes} bytes");
    assert!(max_bytes <= net::codec::MAX_INPUT_FRAME_BYTES);
    assert!(
        (480..=520).contains(&(newest_max - newest_min)),
        "engine ticks advance by 500 in 500 ticks: {}..{newest_max}",
        newest_min
    );
    // After the client learns the host acked tick A, resends start above A.
    let ack = cluster.clients[0].latest_snapshot().unwrap().tick;
    assert!(ack > 0);
    logs[0].clear();
    cluster.run_ticks(8);
    for bytes in logs[0].datagrams() {
        if let Ok(Message::InputFrame(frame)) = decode_message(&bytes) {
            assert!(
                frame.first_tick > ack,
                "frame starts at {} but ack is {ack}",
                frame.first_tick
            );
        }
    }
}

#[test]
fn sampling_stays_fixed_at_125_hz_under_16ms_frame_polling() {
    let network = InMemoryNetwork::new();
    let (host_transport, ticket) = network.host(42);
    let config = HostConfig::new(load_track("monza"), setup(), "Host", 130);
    let mut host = HostSession::new(Box::new(host_transport), config).unwrap();
    let client_log = WireLog::default();
    let client_transport = ProbeTransport::new(
        network.client(NetworkProfile::clean(), 7),
        client_log.clone(),
        None,
    );
    let mut client = ClientSession::new(
        Box::new(client_transport),
        ClientConfig::new(&ticket, "Alex"),
    )
    .unwrap();
    let mut now = Duration::ZERO;
    for _ in 0..400 {
        let _ = host.poll(now, ActionState::default);
        let _ = client.poll(now, ActionState::default);
        now += TICK;
        if client.phase() == ClientPhase::Lobby && host.lobby().players.len() == 2 {
            break;
        }
    }
    client.set_ready(now, true).unwrap();
    for _ in 0..400 {
        let _ = host.poll(now, ActionState::default);
        let _ = client.poll(now, ActionState::default);
        now += TICK;
        if host.can_start() {
            break;
        }
    }
    let start_tick = host.start_race(now).unwrap();
    host.debug_race_mut().unwrap().skip_start_sequence();
    // Poll only at 16 ms frames (8 ticks), like a 60 fps render loop.
    let frame = Duration::from_millis(16);
    let start_now = now;
    while now < start_now + Duration::from_millis((start_tick + 5) * 2) {
        let _ = host.poll(now, ActionState::default);
        let _ = client.poll(now, ActionState::default);
        now += frame;
    }
    client_log.clear();
    let client_calls = Rc::new(Cell::new(0u32));
    let host_calls = Rc::new(Cell::new(0u32));
    let count_from = now;
    while now < count_from + Duration::from_secs(1) {
        let host_count = Rc::clone(&host_calls);
        let _ = host.poll(now, move || {
            host_count.set(host_count.get() + 1);
            ActionState::default()
        });
        let client_count = Rc::clone(&client_calls);
        let _ = client.poll(now, move || {
            client_count.set(client_count.get() + 1);
            ActionState::default()
        });
        now += frame;
    }
    let client_rate = client_calls.get();
    let host_rate = host_calls.get();
    println!("sampler calls in 1 s at 16 ms polling: client {client_rate}, host {host_rate}");
    assert!(
        (122..=128).contains(&client_rate),
        "client sampled at 125 Hz despite 60 fps polling: {client_rate}"
    );
    assert!(
        (122..=128).contains(&host_rate),
        "host sampled at 125 Hz despite 60 fps polling: {host_rate}"
    );
    let frames = client_log
        .datagrams()
        .iter()
        .filter(|bytes| matches!(decode_message(bytes), Ok(Message::InputFrame(_))))
        .count();
    assert!(
        (56..=70).contains(&frames),
        "one InputFrame per 16 ms frame, got {frames}"
    );
}

// ---------------------------------------------------------------------------
// Host input application and held-bit repeats (raw InputFrames)
// ---------------------------------------------------------------------------

fn racing_raw() -> (HostHarness, InMemoryTransport, ConnId, u64) {
    let mut harness = HostHarness::new();
    let mut raw = harness.raw_client(77);
    let conn = raw_join_ready(&mut harness, &mut raw, "Alex");
    assert!(harness.host.can_start());
    let start_tick = raw_start_race(&mut harness);
    (harness, raw, conn, start_tick)
}

fn run_raw_until_poll_tick(
    harness: &mut HostHarness,
    raw: &mut InMemoryTransport,
    target_tick: u64,
) {
    while harness.now.as_micros() as u64 / 2000 < target_tick {
        harness.poll();
        let _ = harness.poll_raw(raw);
        harness.now += TICK;
    }
    assert_eq!(harness.now.as_micros() as u64 / 2000, target_tick);
}

fn send_input_at_now(
    harness: &HostHarness,
    raw: &mut InMemoryTransport,
    conn: ConnId,
    start_tick: u64,
    first_tick: u64,
    actions: &[ActionState],
) {
    let bytes = encode_message(&Message::InputFrame(InputFrame {
        start_tick,
        first_tick,
        actions: actions.to_vec(),
    }))
    .unwrap();
    raw.send_datagram(harness.now, conn, &bytes).unwrap();
}

fn raw_car_penalty(harness: &mut HostHarness) -> u64 {
    let snapshot = harness.host.debug_race_mut().unwrap().snapshot_for(1);
    snapshot.cars[1].penalty_ms
}

#[test]
fn host_applies_only_new_ticks_and_caps_future_inputs() {
    let (mut harness, mut raw, conn, start_tick) = racing_raw();
    // Steady poll every tick from now on; advance so engine ticks 1..=9 ran.
    run_raw_until_poll_tick(&mut harness, &mut raw, start_tick + 10);
    while harness.now.as_micros() as u64 / 2000 < start_tick + 9 {
        harness.poll();
        let _ = harness.poll_raw(&mut raw);
        harness.now += TICK;
    }
    // Engine ticks 1..=9 have been simulated without input.
    assert_eq!(raw_car_penalty(&mut harness), 0);
    let reset = ActionState::default().with(ActionState::RESET, true);
    // Wrong start_tick, past tick and far-future tick all arrive at tick 10.
    let current_engine = 10u64;
    send_input_at_now(&harness, &mut raw, conn, start_tick + 1, 10, &[reset]);
    send_input_at_now(&harness, &mut raw, conn, start_tick, 1, &[reset]);
    let far_future = start_tick + current_engine + net::host::MAX_INPUT_FUTURE_TICKS + 30;
    send_input_at_now(&harness, &mut raw, conn, start_tick, far_future, &[reset]);
    // Poll at timeline tick start_tick + 10 (engine tick 10).
    harness.poll();
    let _ = harness.poll_raw(&mut raw);
    harness.now += TICK;
    assert_eq!(
        raw_car_penalty(&mut harness),
        0,
        "wrong start_tick, past ticks and beyond-cap future ticks are ignored"
    );
    // A valid tick is applied once; resending the same frame is ignored.
    run_raw_until_poll_tick(&mut harness, &mut raw, start_tick + 20);
    let action = ActionState::default()
        .with(ActionState::RESET, true)
        .with(ActionState::THROTTLE, true);
    send_input_at_now(&harness, &mut raw, conn, start_tick, 20, &[action]);
    harness.poll();
    let _ = harness.poll_raw(&mut raw);
    harness.now += TICK;
    assert_eq!(raw_car_penalty(&mut harness), 5_000);
    send_input_at_now(&harness, &mut raw, conn, start_tick, 20, &[action]);
    harness.poll();
    let _ = harness.poll_raw(&mut raw);
    harness.now += TICK;
    assert_eq!(
        raw_car_penalty(&mut harness),
        5_000,
        "duplicate tick is ignored"
    );
    // Advance past the dropped far-future tick; if it had been buffered its
    // RESET would add another 5 s penalty.
    run_raw_until_poll_tick(&mut harness, &mut raw, start_tick + far_future + 2);
    while harness.now.as_micros() as u64 / 2000 <= start_tick + far_future + 2 {
        harness.poll();
        let _ = harness.poll_raw(&mut raw);
        harness.now += TICK;
    }
    assert_eq!(
        raw_car_penalty(&mut harness),
        5_000,
        "future ticks beyond host_tick + cap were never stored"
    );
}

#[test]
fn missing_input_ticks_repeat_held_bits_only_never_reset_or_toggles() {
    let all = ActionState::from_bits(ActionState::ALL_BITS);
    let repeated = hold_repeat(all);
    assert_eq!(repeated.bits(), HELD_ACTION_BITS, "only held bits repeat");
    assert!(repeated.throttle() && repeated.brake() && repeated.boost());
    assert!(!repeated.reset() && !repeated.aero_toggle() && !repeated.shift_up());
    assert!(!repeated.mfd_open() && !repeated.pit_limiter() && !repeated.bias_forward());
    let (mut harness, mut raw, conn, start_tick) = racing_raw();
    run_raw_until_poll_tick(&mut harness, &mut raw, start_tick + 5);
    let action = ActionState::default()
        .with(ActionState::RESET, true)
        .with(ActionState::THROTTLE, true)
        .with(ActionState::MFD_OPEN, true);
    send_input_at_now(&harness, &mut raw, conn, start_tick, 5, &[action]);
    harness.poll();
    let _ = harness.poll_raw(&mut raw);
    harness.now += TICK;
    let after_action = harness.host.debug_race_mut().unwrap().snapshot_for(1);
    assert_eq!(after_action.cars[1].penalty_ms, 5_000);
    assert!(after_action.player.mfd.open, "MFD_OPEN acted once");
    // No more frames for 150 ticks: missing ticks repeat THROTTLE only.
    for _ in 0..150 {
        harness.poll();
        let _ = harness.poll_raw(&mut raw);
        harness.now += TICK;
    }
    let after_silence = harness.host.debug_race_mut().unwrap().snapshot_for(1);
    assert_eq!(
        after_silence.cars[1].penalty_ms, 5_000,
        "RESET bit never repeated on missing ticks"
    );
    assert!(
        after_silence.player.mfd.open,
        "MFD_OPEN toggle never repeated on missing ticks"
    );
    assert!(
        after_silence.cars[1].speed_kmh > 5.0,
        "held THROTTLE kept repeating, speed {}",
        after_silence.cars[1].speed_kmh
    );
}

#[test]
fn out_of_order_future_frames_are_applied_by_tick() {
    let (mut harness, mut raw, conn, start_tick) = racing_raw();
    run_raw_until_poll_tick(&mut harness, &mut raw, start_tick + 30);
    let throttle = ActionState::default().with(ActionState::THROTTLE, true);
    let reset = ActionState::default()
        .with(ActionState::THROTTLE, true)
        .with(ActionState::RESET, true);
    // Tick 33 arrives before tick 31; tick 32 is missing.
    send_input_at_now(&harness, &mut raw, conn, start_tick, 33, &[reset]);
    send_input_at_now(&harness, &mut raw, conn, start_tick, 31, &[throttle]);
    for _ in 0..4 {
        harness.poll();
        let _ = harness.poll_raw(&mut raw);
        harness.now += TICK;
    }
    let snapshot = harness.host.debug_race_mut().unwrap().snapshot_for(1);
    assert_eq!(
        snapshot.cars[1].penalty_ms, 5_000,
        "tick 33 RESET applied once"
    );
    assert!(snapshot.cars[1].speed_kmh > 0.0, "tick 31 THROTTLE applied");
    // An older duplicate frame covering past ticks 31..=33 is ignored.
    send_input_at_now(
        &harness,
        &mut raw,
        conn,
        start_tick,
        31,
        &[reset, reset, reset],
    );
    for _ in 0..4 {
        harness.poll();
        let _ = harness.poll_raw(&mut raw);
        harness.now += TICK;
    }
    let snapshot = harness.host.debug_race_mut().unwrap().snapshot_for(1);
    assert_eq!(
        snapshot.cars[1].penalty_ms, 5_000,
        "duplicate past ticks ignored"
    );
}

// ---------------------------------------------------------------------------
// Snapshots: decode equality, cadence, interpolation and late Start
// ---------------------------------------------------------------------------

#[test]
fn snapshot_decode_matches_host_snapshot_on_every_field_ui_reads() {
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::round_trip_ms(50)],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.actions[0] = ActionState::default().with(ActionState::THROTTLE, true);
    cluster.start_final_sprint();
    let names = cluster.seat_names();
    let mut compared = 0usize;
    let mut seen_phase = Vec::new();
    for _ in 0..4000 {
        cluster.host_log.clear();
        cluster.poll_all();
        let messages: Vec<Vec<u8>> = cluster.host_log.datagrams();
        for bytes in messages {
            let Ok(Message::Snapshot(snapshot)) = decode_message(&bytes) else {
                continue;
            };
            let decoded = snapshot.to_race(&names).unwrap();
            let viewer = decoded
                .cars
                .iter()
                .find(|car| car.is_player)
                .expect("one viewer car")
                .index;
            let expected = cluster.host_snapshot_for(viewer);
            assert_race_close(&decoded, &expected);
            seen_phase.push(decoded.phase);
            compared += 1;
        }
        cluster.now += TICK;
        if compared >= 12 {
            break;
        }
    }
    assert!(compared >= 12, "decoded and compared {compared} snapshots");
    assert!(
        seen_phase.iter().any(|phase| phase.is_pre_start())
            || seen_phase.iter().any(|phase| phase.is_lights()),
        "pre-start snapshots were compared too: {seen_phase:?}"
    );
}

#[test]
fn snapshot_cadence_is_20_hz_with_monotonic_seq_and_no_pause() {
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::clean()],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(300);
    cluster.host_log.clear();
    cluster.run_ticks(500);
    let names = cluster.seat_names();
    let mut by_seq: std::collections::BTreeMap<u32, Vec<(u64, u8)>> =
        std::collections::BTreeMap::new();
    let mut datagram_count = 0usize;
    let mut max_bytes = 0usize;
    for bytes in cluster.host_log.datagrams() {
        max_bytes = max_bytes.max(bytes.len());
        let Ok(Message::Snapshot(snapshot)) = decode_message(&bytes) else {
            continue;
        };
        let decoded = snapshot.to_race(&names).unwrap();
        assert!(!decoded.player.paused, "multiplayer never pauses");
        assert_eq!(decoded.cars.len(), 3);
        let viewer = decoded.cars.iter().find(|car| car.is_player).unwrap().index;
        assert_eq!(
            snapshot.ack_input_tick(),
            snapshot.tick(),
            "ack_input_tick is the last simulated tick"
        );
        by_seq
            .entry(snapshot.seq())
            .or_default()
            .push((snapshot.tick(), viewer));
        datagram_count += 1;
    }
    assert!(datagram_count >= 30);
    let seqs: Vec<u32> = by_seq.keys().copied().collect();
    for pair in seqs.windows(2) {
        assert_eq!(pair[1], pair[0] + 1, "sequence numbers are consecutive");
    }
    let ticks: Vec<u64> = by_seq
        .values()
        .map(|entries| {
            assert_eq!(entries.len(), 2, "one snapshot datagram per client");
            assert_ne!(entries[0].1, entries[1].1, "each seat gets its own viewer");
            entries[0].0
        })
        .collect();
    for pair in ticks.windows(2) {
        assert_eq!(
            pair[1] - pair[0],
            25,
            "snapshot cadence is 25 ticks (20 Hz)"
        );
    }
    assert!(
        (19..=21).contains(&ticks.len()),
        "about 20 snapshot events per simulated second, got {}",
        ticks.len()
    );
    assert!(
        max_bytes <= net::in_memory::IN_MEMORY_MAX_DATAGRAM_SIZE,
        "snapshot datagram size {max_bytes}"
    );
}

#[test]
fn client_frame_exposes_prev_current_alpha_on_render_clock() {
    let mut cluster = Cluster::new(&[NetworkProfile::round_trip_ms(50)], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(300);
    assert!(cluster.clients[0].frame(cluster.now).is_some());
    let mut last: Option<(u64, u64, f64)> = None;
    let mut saw_progress = false;
    let mut saw_25_tick_pair = false;
    for _ in 0..400 {
        cluster.step();
        let now = cluster.now;
        if let Some(frame) = cluster.clients[0].frame(now) {
            assert!(frame.prev.tick <= frame.current.tick);
            assert!((0.0..=1.0).contains(&frame.alpha));
            if frame.current.tick - frame.prev.tick == 25 {
                saw_25_tick_pair = true;
            }
            if let Some((prev_tick, current_tick, prev_alpha)) = last
                && prev_tick == frame.prev.tick
                && current_tick == frame.current.tick
            {
                assert!(
                    frame.alpha + 1e-9 >= prev_alpha,
                    "alpha moves forward with the render clock"
                );
                if frame.alpha > prev_alpha + 1e-6 {
                    saw_progress = true;
                }
            }
            last = Some((frame.prev.tick, frame.current.tick, frame.alpha));
        }
    }
    assert!(saw_progress, "alpha advances between two snapshots");
    assert!(saw_25_tick_pair, "interpolates between 20 Hz snapshots");
}

#[test]
fn late_start_is_buffered_and_aligned_from_snapshots() {
    let (mut cluster, release) =
        Cluster::with_held_start(&[NetworkProfile::round_trip_ms(50)], &["Alex"], &[0]);
    cluster.join_all();
    cluster.ready_all();
    let start_tick = cluster.start_final_sprint();
    // The tick-0 snapshot reaches the client while Start is still held.
    assert!(cluster.run_until(60, |cluster| cluster.clients[0].latest_snapshot().is_some()));
    assert_eq!(cluster.clients[0].phase(), ClientPhase::Lobby);
    let buffered = cluster.clients[0].latest_snapshot().unwrap();
    assert_eq!(buffered.tick, 0);
    assert!(buffered.phase.is_pre_start());
    let target = Duration::from_millis((start_tick + 100) * 2);
    assert!(
        cluster.run_until(3000, |cluster| cluster.now >= target),
        "host runs ahead while Start is held"
    );
    assert_eq!(cluster.clients[0].phase(), ClientPhase::Lobby);
    assert!(
        cluster.clients[0].latest_snapshot().is_some(),
        "snapshots that arrive before Start are buffered"
    );
    assert!(
        !cluster.client_events[0]
            .iter()
            .any(|event| matches!(event, ClientEvent::Started { .. })),
        "Start was still held"
    );
    release[0].set(true);
    assert!(
        cluster.run_until(30_000, |cluster| cluster.host.phase()
            == HostPhase::Finished
            && cluster.clients[0].phase() == ClientPhase::Finished),
        "client finishes after the late Start"
    );
    assert!(
        cluster.client_events[0]
            .iter()
            .any(|event| matches!(event, ClientEvent::Started { .. }))
    );
    assert!(
        !cluster.client_events[0]
            .iter()
            .any(|event| matches!(event, ClientEvent::HostLost | ClientEvent::Bye(_))),
        "no host-lost or bye events on a late Start"
    );
    assert!(
        !cluster
            .host_events
            .iter()
            .any(|event| matches!(event, HostEvent::PlayerTimedOut { .. })),
        "late client was not timed out"
    );
    let result = cluster.clients[0].result().unwrap().clone();
    let expected = cluster.host_snapshot_for(1);
    assert_race_close(&result, &expected);
}

// ---------------------------------------------------------------------------
// Disconnects, host leave, host lost, authoritative RaceOver
// ---------------------------------------------------------------------------

#[test]
fn host_heartbeat_timeout_dnfs_silent_seat_with_correct_classification() {
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::clean()],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(350);
    // Silence client 0 (seat 1): keep polling host and client 1 only.
    let silent_from = cluster.now;
    let mut timed_out_tick = None;
    for _ in 0..980 {
        cluster.step_except(&[0]);
    }
    assert!(
        !cluster
            .host_events
            .iter()
            .any(|event| matches!(event, HostEvent::PlayerTimedOut { .. })),
        "no timeout before 2 s of silence"
    );
    for step in 0..80u64 {
        cluster.step_except(&[0]);
        if timed_out_tick.is_none()
            && cluster
                .host_events
                .iter()
                .any(|event| matches!(event, HostEvent::PlayerTimedOut { seat: 1, .. }))
        {
            timed_out_tick = Some(step);
        }
    }
    let timeout_after =
        silent_from.as_micros() as u64 / 2000 + 980 + timed_out_tick.unwrap_or(9999);
    let silent_from_tick = silent_from.as_micros() as u64 / 2000;
    assert!(
        timed_out_tick.is_some(),
        "silent seat is withdrawn after about 2 s"
    );
    let elapsed = timeout_after - silent_from_tick;
    assert!(
        (960..=1040).contains(&elapsed),
        "heartbeat timeout at about 1000 host ticks, got {elapsed}"
    );
    let snapshot = cluster.host_snapshot_for(0);
    assert!(snapshot.cars[1].dnf, "seat 1 is DNF");
    assert!(!snapshot.cars[0].dnf && !snapshot.cars[2].dnf);
    // Finish the remaining cars; the withdrawn car is classified last.
    let line = load_track("monza").length_m();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        race.start_on_final_lap();
        race.place_human(0, line - 25.0, 0.0, 0.0, 30.0, 4);
        race.place_human(2, line - 40.0, 0.0, 0.0, 30.0, 4);
    }
    assert!(cluster.run_until(5000, |cluster| {
        cluster.host.phase() == HostPhase::Finished
            && cluster.clients[1].phase() == ClientPhase::Finished
    }));
    let final_snapshot = cluster.host.final_snapshot().unwrap();
    assert_eq!(final_snapshot.order, vec![0, 2, 1]);
    assert!(final_snapshot.cars[1].dnf);
    assert_eq!(final_snapshot.cars[1].final_time_ms, None);
    assert_eq!(final_snapshot.cars[1].position, 3);
    let result = cluster.clients[1].result().unwrap().clone();
    let expected = cluster.host_snapshot_for(2);
    assert_race_close(&result, &expected);
    assert_eq!(result.order, vec![0, 2, 1]);
}

#[test]
fn client_bye_withdraws_immediately_and_host_leave_ends_race() {
    // Bye applies immediately (no 2 s heartbeat wait).
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::clean()],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(100);
    let now = cluster.now;
    cluster.clients[0].leave(now, ByeReason::Leaving);
    cluster.step();
    assert!(
        cluster.host_events.iter().any(|event| matches!(
            event,
            HostEvent::PlayerLeft {
                seat: 1,
                reason: ByeReason::Leaving,
                ..
            }
        )),
        "host withdraws the seat on Bye in the same tick"
    );
    assert!(
        !cluster
            .host_events
            .iter()
            .any(|event| matches!(event, HostEvent::PlayerTimedOut { .. }))
    );
    let snapshot = cluster.host_snapshot_for(0);
    assert!(snapshot.cars[1].dnf);
    let line = load_track("monza").length_m();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        race.start_on_final_lap();
        race.place_human(0, line - 25.0, 0.0, 0.0, 30.0, 4);
        race.place_human(2, line - 40.0, 0.0, 0.0, 30.0, 4);
    }
    assert!(cluster.run_until(5000, |cluster| {
        cluster.host.phase() == HostPhase::Finished
            && cluster.clients[1].phase() == ClientPhase::Finished
    }));
    let final_snapshot = cluster.host.final_snapshot().unwrap();
    assert_eq!(final_snapshot.order, vec![0, 2, 1]);
    assert!(final_snapshot.cars[1].dnf);
    assert_eq!(cluster.clients[0].phase(), ClientPhase::Closed);

    // Host leave ends the race for everyone with Bye { HostLeft }.
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::round_trip_ms(20)],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(50);
    let now = cluster.now;
    cluster.host.leave(now);
    assert_eq!(cluster.host.phase(), HostPhase::Closed);
    cluster.run_ticks(30);
    for (index, client) in cluster.clients.iter().enumerate() {
        assert_eq!(client.phase(), ClientPhase::Lost);
        assert!(
            cluster.client_events[index]
                .iter()
                .any(|event| matches!(event, ClientEvent::Bye(ByeReason::HostLeft))),
            "client {index} receives Bye HostLeft"
        );
        assert!(
            !cluster.client_events[index]
                .iter()
                .any(|event| matches!(event, ClientEvent::RaceOver(_))),
            "host leave sends no RaceOver"
        );
    }
}

#[test]
fn client_shows_host_lost_after_three_seconds_without_snapshots() {
    let mut cluster = Cluster::new(&[NetworkProfile::clean()], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    cluster.run_ticks(350);
    assert_eq!(cluster.clients[0].phase(), ClientPhase::Racing);
    // Poll only the client while the host stops sending snapshots. The last
    // snapshot arrived at host engine tick 100, 25 ticks before the stop.
    for _ in 0..1300 {
        let mut action = ActionState::default();
        let events = cluster.clients[0].poll(cluster.now, || action);
        cluster.client_events[0].extend(events);
        action = ActionState::default();
        let _ = action;
        cluster.now += TICK;
    }
    assert_eq!(
        cluster.clients[0].phase(),
        ClientPhase::Racing,
        "still racing 2.6 s after the last snapshot"
    );
    assert!(
        !cluster.client_events[0]
            .iter()
            .any(|event| matches!(event, ClientEvent::HostLost))
    );
    let mut lost_at = None;
    for step in 0..350u64 {
        let mut action = ActionState::default();
        let events = cluster.clients[0].poll(cluster.now, || action);
        cluster.client_events[0].extend(events);
        action = ActionState::default();
        let _ = action;
        cluster.now += TICK;
        if lost_at.is_none()
            && cluster.client_events[0]
                .iter()
                .any(|event| matches!(event, ClientEvent::HostLost))
        {
            lost_at = Some(step);
        }
    }
    let lost_step = lost_at.expect("client reports host lost after about 3 s");
    let lost_after_ticks = 1300 + lost_step;
    assert!(
        (1440..=1510).contains(&lost_after_ticks),
        "host lost after about 3 s (1500 ticks from the last snapshot, 25 ticks before the stop), got {lost_after_ticks} ticks after the stop"
    );
    assert_eq!(cluster.clients[0].phase(), ClientPhase::Lost);
    cluster.now += TICK;
    let _ = cluster.clients[0].poll(cluster.now, ActionState::default);
    let host_lost_events = cluster.client_events[0]
        .iter()
        .filter(|event| matches!(event, ClientEvent::HostLost))
        .count();
    assert_eq!(host_lost_events, 1, "HostLost is reported once");
    assert!(cluster.clients[0].frame(cluster.now).is_some());
}

#[test]
fn race_over_maps_to_final_snapshot_with_penalties_dnf_and_fastest_lap() {
    let mut cluster = Cluster::new(
        &[NetworkProfile::clean(), NetworkProfile::clean()],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    let start_tick = cluster.host.start_race(cluster.now).unwrap();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        race.skip_start_sequence();
        race.start_on_final_lap();
    }
    // Host presses RESET on the first host block boundary (engine tick 1),
    // which awards a +5 s penalty to seat 0.
    cluster.actions[0] = ActionState::default().with(ActionState::RESET, true);
    let current_tick = cluster.now.as_micros() as u64 / 2000;
    let steps_to_tick_one = start_tick + 1 - current_tick + 1;
    cluster.run_ticks(steps_to_tick_one);
    cluster.actions[0] = ActionState::default();
    {
        let snapshot = cluster.host.debug_race_mut().unwrap().snapshot_for(0);
        assert_eq!(snapshot.cars[0].penalty_ms, 5_000);
    }
    // Place the three cars for a final sprint; seat 2 leaves (DNF) before the
    // line. Seat 0 crosses first but its +5 s penalty hands the win to seat 1.
    let line = load_track("monza").length_m();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        for seat in 0..3usize {
            let gap = 25.0 + seat as f64 * 8.0;
            race.place_human(seat as u8, line - gap, 0.0, 0.0, 30.0, 4);
        }
    }
    let now = cluster.now;
    cluster.clients[1].leave(now, ByeReason::Leaving);
    assert!(cluster.run_until(6000, |cluster| {
        cluster.host.phase() == HostPhase::Finished
            && cluster.clients[0].phase() == ClientPhase::Finished
    }));
    let host_final = cluster.host.final_snapshot().unwrap().clone();
    assert_eq!(host_final.phase, RacePhase::Finished);
    assert_eq!(
        host_final.order,
        vec![1, 0, 2],
        "penalty changes the winner"
    );
    let car0 = &host_final.cars[0];
    let car1 = &host_final.cars[1];
    let car2 = &host_final.cars[2];
    assert_eq!(car0.penalty_ms, 5_000);
    assert_eq!(car0.finish_time_ms, Some(car0.finish_time_ms.unwrap()));
    assert_eq!(car0.final_time_ms, car0.finish_time_ms.map(|ms| ms + 5_000));
    assert_eq!(car1.penalty_ms, 0);
    assert_eq!(car1.final_time_ms, car1.finish_time_ms);
    assert!(car2.dnf && !car2.finished);
    assert_eq!(car2.finish_time_ms, None);
    assert_eq!(car2.final_time_ms, None);
    assert_eq!(car2.position, 3);
    let fastest = host_final
        .fastest_lap_ms
        .expect("a fastest lap is recorded");
    assert_eq!(host_final.fastest_lap_car, Some(0));
    assert!(car0.best_lap_ms == Some(fastest));
    assert_eq!(car0.position, 2);
    assert_eq!(car1.position, 1);
    // The host final equals the seat-0 authoritative snapshot.
    let expected_host = cluster.host_snapshot_for(0);
    assert_race_close(&host_final, &expected_host);
    assert_eq!(host_final.player_position, 2);
    // The remaining client's RaceOver matches the host's seat-1 snapshot on
    // every field and carries the same authoritative order and penalties.
    let result = cluster.clients[0].result().unwrap().clone();
    let expected_seat1 = cluster.host_snapshot_for(1);
    assert_race_close(&result, &expected_seat1);
    assert_eq!(result.order, host_final.order);
    assert_eq!(result.player_position, 1);
    assert!(
        result
            .cars
            .iter()
            .find(|car| car.is_player)
            .is_some_and(|car| car.index == 1)
    );
    assert_eq!(result.cars[0].penalty_ms, 5_000);
    assert!(result.cars[2].dnf);
    assert_eq!(result.fastest_lap_ms, Some(fastest));
    assert_eq!(result.fastest_lap_car, Some(0));
    assert!(
        cluster.client_events[0]
            .iter()
            .any(|event| matches!(event, ClientEvent::RaceOver(_)))
    );
    assert!(cluster.host_events.iter().any(|event| matches!(
        event,
        HostEvent::PlayerLeft {
            seat: 2,
            reason: ByeReason::Leaving,
            ..
        }
    )));
}

// ---------------------------------------------------------------------------
// Simulated network stress and determinism
// ---------------------------------------------------------------------------

struct ScenarioResult {
    order: Vec<u8>,
    state_hash: u64,
    host_final: RaceSnapshot,
    client_results: Vec<RaceSnapshot>,
    host_events: Vec<HostEvent>,
}

fn run_final_sprint_scenario(profiles: &[NetworkProfile], names: &[&str]) -> ScenarioResult {
    let mut cluster = Cluster::new(profiles, names);
    cluster.join_all();
    cluster.ready_all();
    cluster.start_final_sprint();
    let finished = cluster.run_until(25_000, |cluster| cluster.all_race_over());
    assert!(
        finished,
        "race finishes under {:?}; host phase {:?}, clients {:?}",
        profiles,
        cluster.host.phase(),
        cluster
            .clients
            .iter()
            .map(ClientSession::phase)
            .collect::<Vec<_>>()
    );
    let host_final = cluster.host.final_snapshot().unwrap().clone();
    let seats = profiles.len() + 1;
    let expected_order: Vec<u8> = (0..seats as u8).collect();
    assert_eq!(
        host_final.order, expected_order,
        "host order follows the staggered final sprint"
    );
    let state_hash = cluster.host.debug_race_mut().unwrap().state_hash();
    let mut client_results = Vec::new();
    let mut by_seat: Vec<(u8, RaceSnapshot)> = cluster
        .clients
        .iter()
        .map(|client| {
            let seat = client.seat().expect("client has a seat");
            (seat, client.result().unwrap().clone())
        })
        .collect();
    by_seat.sort_by_key(|(seat, _)| *seat);
    assert_eq!(
        by_seat.iter().map(|(seat, _)| *seat).collect::<Vec<_>>(),
        (1..seats as u8).collect::<Vec<_>>(),
        "clients hold seats 1..N in lobby order"
    );
    for (seat, result) in by_seat {
        let expected = cluster.host_snapshot_for(seat);
        assert_race_close(&result, &expected);
        assert_eq!(result.order, expected_order);
        assert_eq!(result.phase, RacePhase::Finished);
        client_results.push(result);
    }
    for events in &cluster.client_events {
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ClientEvent::RaceOver(_)))
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ClientEvent::HostLost))
        );
    }
    assert!(
        !cluster
            .host_events
            .iter()
            .any(|event| matches!(event, HostEvent::PlayerTimedOut { .. })),
        "no seat stalls long enough to time out"
    );
    ScenarioResult {
        order: host_final.order.clone(),
        state_hash,
        host_final,
        client_results,
        host_events: cluster.host_events.clone(),
    }
}

#[test]
fn two_clients_at_zero_and_50ms_rtt_finish_with_host_order() {
    let profiles = [NetworkProfile::clean(), NetworkProfile::round_trip_ms(50)];
    let result = run_final_sprint_scenario(&profiles, &["Alex", "Blair"]);
    println!(
        "2 clients (0/50 ms RTT): order {:?}, state hash {:x}",
        result.order, result.state_hash
    );
}

#[test]
fn three_clients_with_jitter_loss_and_reorder_finish_with_host_order() {
    let profiles = [
        NetworkProfile::clean(),
        NetworkProfile::round_trip_ms(50)
            .with_jitter(Duration::from_millis(3))
            .with_loss_permille(20)
            .with_reorder(20, Duration::from_millis(3)),
        NetworkProfile::round_trip_ms(100)
            .with_jitter(Duration::from_millis(5))
            .with_loss_permille(50)
            .with_reorder(50, Duration::from_millis(5))
            .with_duplicates(10),
    ];
    let result = run_final_sprint_scenario(&profiles, &["Alex", "Blair", "Casey"]);
    println!(
        "3 clients (0/50/100 ms, jitter, 2-5% loss/reorder/dup): order {:?}, state hash {:x}",
        result.order, result.state_hash
    );
}

#[test]
fn four_clients_with_loss_reorder_and_jitter_finish_with_host_order() {
    let profiles = [
        NetworkProfile::clean()
            .with_loss_permille(10)
            .with_reorder(10, Duration::from_millis(2)),
        NetworkProfile::round_trip_ms(50)
            .with_jitter(Duration::from_millis(2))
            .with_loss_permille(30)
            .with_reorder(20, Duration::from_millis(4)),
        NetworkProfile::round_trip_ms(100)
            .with_jitter(Duration::from_millis(4))
            .with_loss_permille(50)
            .with_reorder(50, Duration::from_millis(4)),
        NetworkProfile::round_trip_ms(50)
            .with_jitter(Duration::from_millis(3))
            .with_loss_permille(30)
            .with_duplicates(20),
    ];
    let result = run_final_sprint_scenario(&profiles, &["Alex", "Blair", "Casey", "Devon"]);
    println!(
        "4 clients (0/50/100/50 ms, 1-5% loss, reorder, jitter): order {:?}, state hash {:x}",
        result.order, result.state_hash
    );
}

#[test]
fn lossy_network_replay_is_deterministic() {
    let profiles = [
        NetworkProfile::round_trip_ms(50)
            .with_jitter(Duration::from_millis(3))
            .with_loss_permille(30)
            .with_reorder(20, Duration::from_millis(3)),
        NetworkProfile::round_trip_ms(100)
            .with_jitter(Duration::from_millis(4))
            .with_loss_permille(50)
            .with_reorder(30, Duration::from_millis(4))
            .with_duplicates(10),
    ];
    let first = run_final_sprint_scenario(&profiles, &["Alex", "Blair"]);
    let second = run_final_sprint_scenario(&profiles, &["Alex", "Blair"]);
    assert_eq!(first.order, second.order);
    assert_eq!(
        first.state_hash, second.state_hash,
        "same seed and poll schedule reproduce the host simulation"
    );
    assert_eq!(first.host_final.tick, second.host_final.tick);
    assert_race_close(&first.host_final, &second.host_final);
    assert_eq!(first.client_results.len(), second.client_results.len());
    for (left, right) in first
        .client_results
        .iter()
        .zip(second.client_results.iter())
    {
        assert_race_close(left, right);
    }
    assert_eq!(
        first.host_events.len(),
        second.host_events.len(),
        "event count is deterministic"
    );
}

// ---------------------------------------------------------------------------
// Real-transport-facing session behaviour (no sockets)
// ---------------------------------------------------------------------------

#[test]
fn client_reports_disconnected_when_dial_fails_before_connected() {
    let (transport, inbox, _log) = ScriptedTransport::new();
    let mut client =
        ClientSession::new(Box::new(transport), ClientConfig::new("ticket-1", "Guest")).unwrap();
    let mut now = Duration::ZERO;
    let _ = client.poll(now, ActionState::default);
    assert_eq!(client.phase(), ClientPhase::Handshaking);

    inbox
        .borrow_mut()
        .push_back(TransportEvent::Closed(ConnId(1)));
    now += TICK;
    let events = client.poll(now, ActionState::default);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::Disconnected)),
        "a failed dial before Connected is reported as Disconnected"
    );
    assert_eq!(client.phase(), ClientPhase::Closed);
}

#[test]
fn client_host_path_exposes_transport_path_info() {
    let (mut transport, inbox, _log) = ScriptedTransport::new();
    let path = net::PathInfo {
        is_relay: true,
        is_selected: true,
        rtt: Duration::from_millis(185),
    };
    transport.set_path_info(Some(path));
    let mut client =
        ClientSession::new(Box::new(transport), ClientConfig::new("ticket-1", "Guest")).unwrap();
    let mut now = Duration::ZERO;
    assert_eq!(client.host_path(), None, "no connection yet");
    let _ = client.poll(now, ActionState::default);

    inbox
        .borrow_mut()
        .push_back(TransportEvent::Connected(ConnId(1)));
    now += TICK;
    let _ = client.poll(now, ActionState::default);
    assert_eq!(
        client.host_path(),
        Some(path),
        "path shown while handshaking"
    );

    let welcome = encode_message(&Message::Welcome(Welcome {
        seat: 1,
        config: setup(),
        players: test_players(),
        host_app_version: "0.1.0".to_string(),
    }))
    .unwrap();
    inbox
        .borrow_mut()
        .push_back(TransportEvent::Control(ConnId(1), welcome));
    now += TICK;
    let _ = client.poll(now, ActionState::default);
    assert_eq!(client.phase(), ClientPhase::Lobby);
    assert_eq!(client.host_path(), Some(path));
}

#[test]
fn host_player_path_reports_client_path_and_none_for_host_seat() {
    let network = InMemoryNetwork::new();
    let (inner, ticket) = network.host(42);
    let path = net::PathInfo {
        is_relay: false,
        is_selected: true,
        rtt: Duration::from_millis(7),
    };
    let mut host_transport = ProbeTransport::new(inner, WireLog::default(), None);
    host_transport.set_path_info(Some(path));
    let config = HostConfig::new(load_track("monza"), setup(), "Host", 130);
    let mut host = HostSession::new(Box::new(host_transport), config).unwrap();
    let mut raw = network.client(NetworkProfile::clean(), 7);
    raw.dial(&ticket).unwrap();
    let mut now = Duration::ZERO;
    for _ in 0..400 {
        let _ = host.poll(now, ActionState::default);
        let mut events = Vec::new();
        raw.poll(now, &mut events);
        for event in events {
            if let TransportEvent::Connected(conn) = event {
                raw.send_control(now, conn, &hello_bytes("Guest", 1))
                    .unwrap();
            }
        }
        if host.lobby().players.len() == 2 {
            break;
        }
        now += TICK;
    }
    assert_eq!(host.lobby().players.len(), 2, "client joined the lobby");
    assert_eq!(host.player_path(0), None, "host has no remote path");
    assert_eq!(host.player_path(1), Some(path));
    assert_eq!(host.player_path(2), None, "unknown seat");
}

// ---------------------------------------------------------------------------
// Ticket 38: own-car prediction, checkpoints, reconciliation, host fairness
// ---------------------------------------------------------------------------

fn mask_delta(mut snapshot: SessionSnapshot) -> SessionSnapshot {
    snapshot.delta_ms = None;
    snapshot
}

fn throttle() -> ActionState {
    ActionState::default().with(ActionState::THROTTLE, true)
}

#[test]
fn checkpoint_round_trips_exactly_and_fits_datagram_for_two_to_eight_humans() {
    let mut measured = Vec::new();
    let mut sentinel_max = 0usize;
    for clients in 1..=7usize {
        let profiles = vec![NetworkProfile::clean(); clients];
        let names: Vec<String> = (0..clients).map(|i| format!("P{}", i + 1)).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut cluster = Cluster::new(&profiles, &refs);
        cluster.join_all();
        cluster.ready_all();
        cluster.start_fast();
        cluster.run_ticks(300);
        cluster.host_log.clear();
        cluster.run_ticks(120);
        let mut max_size = 0usize;
        let mut count = 0usize;
        let mut sample: Option<Checkpoint> = None;
        for bytes in cluster.host_log.datagrams() {
            let Ok(Message::Checkpoint(checkpoint)) = decode_message(&bytes) else {
                continue;
            };
            assert!((1..=clients as u8).contains(&checkpoint.seat));
            let reencoded = encode_message(&Message::Checkpoint(checkpoint.clone())).unwrap();
            assert_eq!(reencoded, bytes, "checkpoint encoding is canonical");
            max_size = max_size.max(bytes.len());
            count += 1;
            sample = Some(checkpoint);
        }
        assert!(
            count >= clients,
            "{clients} clients received per-seat checkpoints, got {count}"
        );
        assert!(max_size <= MAX_CHECKPOINT_BYTES);
        assert!(max_size <= net::in_memory::IN_MEMORY_MAX_DATAGRAM_SIZE);
        assert!(max_size <= 1288, "smallest measured relay datagram limit");
        measured.push((clients + 1, max_size));

        // Sentinel optional fields (largest varint values) still round-trip
        // exactly and stay inside the cap.
        let mut sentinel = sample.expect("a checkpoint was seen");
        sentinel.tick = MAX_TICK;
        sentinel.state.session.sim.tick = MAX_TICK;
        sentinel.state.session.sim.lap_start_tick = 0;
        sentinel.state.session.sim.last_lap_ms = Some(MAX_TIME_MS);
        sentinel.state.session.sim.best_lap_ms = Some(MAX_TIME_MS);
        sentinel.state.session.sim.best_lap_ms = Some(MAX_TIME_MS);
        sentinel.state.session.sim.limiter_kmh = Some(80.0);
        sentinel.state.session.sim.off_track_ticks = u64::MAX;
        sentinel.state.session.sector_times = [Some(MAX_TIME_MS); 3];
        sentinel.state.session.last_sector_times = Some([MAX_TIME_MS; 3]);
        sentinel.state.session.best_sector_times = [Some(MAX_TIME_MS); 3];
        sentinel.state.session.car_ahead_gap_s = Some(1.25);
        sentinel.state.session.grid_start_tick = MAX_TICK;
        sentinel.state.finish_time_ms = Some(MAX_TIME_MS);
        sentinel.state.jump_start_tick = Some(MAX_TICK);
        sentinel.state.contacts = u32::MAX;
        sentinel.state.penalty.penalty_ms = MAX_TIME_MS;
        sentinel.state.penalty.track_limit_strikes = u32::MAX;
        let sentinel_bytes = encode_message(&Message::Checkpoint(sentinel.clone())).unwrap();
        assert_eq!(
            decode_message(&sentinel_bytes).unwrap(),
            Message::Checkpoint(sentinel)
        );
        assert!(sentinel_bytes.len() <= MAX_CHECKPOINT_BYTES);
        assert!(sentinel_bytes.len() <= net::in_memory::IN_MEMORY_MAX_DATAGRAM_SIZE);
        sentinel_max = sentinel_max.max(sentinel_bytes.len());
    }
    println!("checkpoint bytes (cars, max): {measured:?}; sentinel max {sentinel_max}");
}

#[test]
fn checkpoint_datagram_carries_exact_host_human_state_at_its_tick() {
    let mut cluster = Cluster::new(&[NetworkProfile::clean()], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    let mut compared = 0usize;
    for _ in 0..800 {
        cluster.host_log.clear();
        cluster.step();
        let datagrams = cluster.host_log.datagrams();
        for bytes in datagrams {
            let Ok(Message::Checkpoint(checkpoint)) = decode_message(&bytes) else {
                continue;
            };
            let race = cluster.host.debug_race_mut().unwrap();
            let host_state = race.export_human(checkpoint.seat).unwrap();
            assert_eq!(
                checkpoint.state, host_state,
                "wire checkpoint equals host export at tick {}",
                checkpoint.tick
            );
            assert_eq!(checkpoint.tick, race.snapshot().tick);
            compared += 1;
        }
        if compared >= 4 {
            break;
        }
    }
    assert!(compared >= 4, "compared {compared} checkpoints");
}

#[test]
fn predicted_own_car_reacts_to_input_on_the_next_tick_at_100ms_rtt() {
    let profile = NetworkProfile::round_trip_ms(100)
        .with_jitter(Duration::from_millis(5))
        .with_loss_permille(40)
        .with_reorder(30, Duration::from_millis(3))
        .with_duplicates(20);
    let mut cluster = Cluster::new(&[profile], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    assert!(
        cluster.run_until(4000, |cluster| {
            cluster.clients[0]
                .prediction_stats()
                .is_some_and(|stats| stats.active)
        }),
        "prediction becomes active once host snapshots reach Racing"
    );
    cluster.run_ticks(120);
    let baseline = cluster.clients[0]
        .frame(cluster.now)
        .expect("client frame")
        .current
        .player;
    cluster.actions[1] = throttle();
    let mut reaction = None;
    for ticks in 1..=100u64 {
        cluster.step();
        let frame = cluster.clients[0].frame(cluster.now).expect("client frame");
        let own = frame.current.player;
        let moved = (own.x - baseline.x).hypot(own.z - baseline.z) > 0.005;
        if own.speed_kmh > baseline.speed_kmh + 0.02
            || moved
            || own.throttle > baseline.throttle + 0.01
        {
            reaction = Some(ticks);
            break;
        }
    }
    let ticks = reaction.expect("predicted own car reacts to throttle");
    let reaction_ms = ticks * 2;
    let stats = cluster.clients[0].prediction_stats().unwrap();
    println!(
        "predicted own-car reaction: {ticks} ticks ({reaction_ms} ms) at 100 ms RTT + jitter + 4% loss; simulated {} ticks, {} rebases",
        stats.simulated_ticks, stats.rebases
    );
    assert!(
        reaction_ms <= 12,
        "own input changes the predicted car within one input block + next tick, got {reaction_ms} ms"
    );
    assert!(stats.rebases > 0);
    assert!(stats.simulated_ticks > 0);
}

#[test]
fn predicted_state_converges_to_host_checkpoints_when_inputs_settle() {
    let profile = NetworkProfile::round_trip_ms(100)
        .with_jitter(Duration::from_millis(5))
        .with_loss_permille(50)
        .with_reorder(30, Duration::from_millis(3))
        .with_duplicates(20);
    let mut cluster = Cluster::new(&[profile], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        // Park the host car far away so no contact can perturb the target.
        race.place_human(0, 2500.0, 0.0, 0.0, 0.0, 1);
    }
    assert!(cluster.run_until(4000, |cluster| {
        cluster.clients[0]
            .prediction_stats()
            .is_some_and(|stats| stats.active)
    }));
    let script = |tick: u64| {
        let mut action = ActionState::default();
        if tick < 120 || (200..300).contains(&tick) || tick >= 420 {
            action = action.with(ActionState::THROTTLE, true);
        }
        if (120..160).contains(&tick) {
            action = action.with(ActionState::THROTTLE, true);
            action = action.with(ActionState::STEER_LEFT, true);
        }
        if (160..200).contains(&tick) {
            action = action.with(ActionState::BRAKE, true);
        }
        if tick == 300 {
            action = action.with(ActionState::RESET, true);
        }
        if (320..420).contains(&tick) {
            action = action.with(ActionState::THROTTLE, true);
            if (360..380).contains(&tick) {
                action = action.with(ActionState::STEER_RIGHT, true);
            }
        }
        action
    };
    let mut host_truth: std::collections::BTreeMap<u64, SessionSnapshot> =
        std::collections::BTreeMap::new();
    for drive_tick in 0..1200u64 {
        cluster.actions[1] = script(drive_tick);
        cluster.step();
        let race = cluster.host.debug_race_mut().unwrap();
        let snapshot = race.snapshot_for(1);
        if snapshot.phase.is_racing() {
            host_truth.insert(snapshot.tick, mask_delta(snapshot.player));
        }
    }
    // Inputs are constant from here on: checkpoints must agree with the
    // prediction and stop producing corrections.
    let before = cluster.clients[0].prediction_stats().unwrap();
    let mut settled_ticks = 0u64;
    for _ in 0..500 {
        cluster.actions[1] = throttle();
        settled_ticks += 1;
        cluster.step();
        let race = cluster.host.debug_race_mut().unwrap();
        let snapshot = race.snapshot_for(1);
        if snapshot.phase.is_racing() {
            host_truth.insert(snapshot.tick, mask_delta(snapshot.player));
        }
    }
    let after = cluster.clients[0].prediction_stats().unwrap();
    assert!(after.active);
    assert!(after.rebases > before.rebases, "checkpoints kept arriving");
    assert_eq!(
        after.smoothed_corrections, before.smoothed_corrections,
        "settled inputs replay exactly; no smoothing corrections"
    );
    assert_eq!(
        after.snapped_corrections, before.snapped_corrections,
        "settled inputs never need a snap"
    );
    assert!(
        after.max_correction_m <= before.max_correction_m + 1e-9,
        "no new corrections after settling: {} -> {}",
        before.max_correction_m,
        after.max_correction_m
    );
    // Predicted historical states for recent host ticks equal host truth at
    // the same ticks exactly (all fields except trace-derived live delta).
    let host_now = host_truth.keys().next_back().copied().unwrap();
    let mut compared = 0usize;
    for tick in (host_now.saturating_sub(40))..=host_now {
        let Some(expected) = host_truth.get(&tick) else {
            continue;
        };
        let Some(predicted) = cluster.clients[0].predicted_snapshot_at(tick) else {
            continue;
        };
        assert_eq!(
            mask_delta(predicted),
            *expected,
            "predicted snapshot at engine tick {tick} matches host truth"
        );
        compared += 1;
    }
    assert!(
        compared >= 10,
        "compared {compared} recent predicted ticks against host truth"
    );
    println!(
        "settled prediction: {settled_ticks} ticks, {} rebases, {} simulated ticks, max correction {:.4} m, {compared} exact host-truth ticks",
        after.rebases, after.simulated_ticks, after.max_correction_m
    );
}

#[test]
fn contact_correction_is_bounded_smoothed_and_never_frozen_or_double_driven() {
    let target_profile = NetworkProfile::round_trip_ms(100)
        .with_jitter(Duration::from_millis(4))
        .with_loss_permille(40)
        .with_reorder(20, Duration::from_millis(3));
    let mut cluster = Cluster::new(
        &[target_profile, NetworkProfile::clean()],
        &["Alex", "Blair"],
    );
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    let target_seat = cluster.clients[0].seat().expect("target client has a seat");
    let other_seat = cluster.clients[1].seat().expect("other client has a seat");
    assert_ne!(target_seat, other_seat);
    {
        let race = cluster.host.debug_race_mut().unwrap();
        // Park the host car far away so only the injected contact intervenes.
        race.place_human(0, 2500.0, 0.0, 0.0, 0.0, 1);
    }
    assert!(cluster.run_until(4000, |cluster| {
        cluster.clients[0]
            .prediction_stats()
            .is_some_and(|stats| stats.active)
    }));
    cluster.actions[1] = throttle();
    cluster.actions[2] = ActionState::default();
    // Let the target accelerate; the other client's car stays on its grid slot.
    cluster.run_ticks(120);
    let before_contact = cluster.clients[0].prediction_stats().unwrap();
    let host_now = cluster
        .host
        .debug_race_mut()
        .unwrap()
        .snapshot_for(target_seat)
        .tick;
    let target = cluster
        .host
        .debug_race_mut()
        .unwrap()
        .snapshot_for(target_seat)
        .player;
    assert!(target.speed_kmh > 1.0, "target accelerated before contact");
    // Inject an external contact: put the other client's car just behind the
    // target car closing slightly faster, which the target's prediction
    // cannot foresee.
    {
        let target_speed_ms = target.speed_kmh / 3.6;
        let race = cluster.host.debug_race_mut().unwrap();
        let length = race.track().length_m();
        let behind = (target.s_m - 5.5).rem_euclid(length);
        race.place_human(
            other_seat,
            behind,
            target.d_m,
            0.0,
            target_speed_ms + 2.0,
            target.gear.max(1),
        );
    }
    // Lift off both cars so the gentle contact does not repeat into a long
    // push; the target coasts on its own from here.
    cluster.actions[1] = ActionState::default();
    cluster.actions[2] = ActionState::default();
    let mut host_truth: std::collections::BTreeMap<u64, SessionSnapshot> =
        std::collections::BTreeMap::new();
    let mut saw_notice = false;
    let mut pose_changed_after = false;
    let mut previous_pose = target;
    for _ in 0..450 {
        cluster.step();
        let race = cluster.host.debug_race_mut().unwrap();
        let snapshot = race.snapshot_for(target_seat);
        if snapshot.phase.is_racing() {
            host_truth.insert(snapshot.tick, mask_delta(snapshot.player));
        }
        if let Some(frame) = cluster.clients[0].frame(cluster.now) {
            if frame.current.last_notice.is_some() || frame.current.current_notice().is_some() {
                saw_notice = true;
            }
            let pose = frame.current.player;
            if (pose.x - previous_pose.x).hypot(pose.z - previous_pose.z) > 0.001 {
                pose_changed_after = true;
            }
            previous_pose = pose;
        }
    }
    let after = cluster.clients[0].prediction_stats().unwrap();
    assert!(after.rebases > before_contact.rebases);
    assert!(
        after.smoothed_corrections > before_contact.smoothed_corrections,
        "contact correction is blended smoothly (smoothed {} -> {}, snapped {} -> {})",
        before_contact.smoothed_corrections,
        after.smoothed_corrections,
        before_contact.snapped_corrections,
        after.snapped_corrections
    );
    assert!(
        after.max_correction_m > 0.0001
            && after.max_correction_m <= net::PREDICTION_SNAP_DISTANCE_M,
        "contact correction size {} m stays inside the smooth bound (last {} m)",
        after.max_correction_m,
        after.last_correction_m
    );
    assert!(
        after.max_correction_m <= net::PREDICTION_SNAP_DISTANCE_M,
        "every contact correction stayed small enough to blend: {} m",
        after.max_correction_m
    );
    assert!(
        after.residual_offset_m < 0.05,
        "blend decays: {}",
        after.residual_offset_m
    );
    assert!(after.predicted_tick > host_now);
    assert!(pose_changed_after, "predicted car kept moving, not frozen");
    assert!(
        saw_notice,
        "host contact/penalty notice reaches the client HUD"
    );
    // No double-driving: once the contact has settled, predicted state at
    // recent ticks matches host truth exactly.
    let host_tick = host_truth.keys().next_back().copied().unwrap();
    let mut compared = 0;
    for tick in host_tick.saturating_sub(35)..=host_tick {
        let (Some(expected), Some(predicted)) = (
            host_truth.get(&tick),
            cluster.clients[0].predicted_snapshot_at(tick),
        ) else {
            continue;
        };
        assert_eq!(mask_delta(predicted), *expected, "tick {tick}");
        compared += 1;
    }
    assert!(compared >= 10, "compared {compared} reconciled ticks");
    println!(
        "contact correction: last {:.3} m, max {:.3} m, residual {:.5} m, {} rebases, {compared} reconciled host-truth ticks",
        after.last_correction_m, after.max_correction_m, after.residual_offset_m, after.rebases
    );

    // A huge host-truth jump (teleport/reset) snaps instead of blending, then
    // the car keeps racing from the authoritative state.
    let before_snap = cluster.clients[0].prediction_stats().unwrap();
    let station = (target.s_m + 150.0) % load_track("monza").length_m();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        race.place_human(target_seat, station, 0.0, 0.0, 20.0, 3);
    }
    cluster.actions[1] = throttle();
    cluster.run_ticks(350);
    let after_snap = cluster.clients[0].prediction_stats().unwrap();
    assert!(
        after_snap.snapped_corrections > before_snap.snapped_corrections,
        "large host correction snaps (snapped {} -> {})",
        before_snap.snapped_corrections,
        after_snap.snapped_corrections
    );
    assert!(
        after_snap.max_correction_m > net::PREDICTION_SNAP_DISTANCE_M,
        "snap distance recorded: {} m",
        after_snap.max_correction_m
    );
    assert!(
        after_snap.predicted_tick > after.predicted_tick + 300,
        "prediction kept advancing after the snap"
    );
}

fn lobby_ping_ready(cluster: &mut Cluster) {
    assert!(
        cluster.run_until(2000, |cluster| {
            cluster
                .host
                .lobby()
                .players
                .get(1)
                .is_some_and(|player| player.connected && player.ping_ms.is_some_and(|ms| ms >= 90))
        }),
        "host measured a ~100 ms client ping before starting"
    );
}

fn probe_host_authoritative_latency(delay: HostInputDelay, profile: NetworkProfile) -> (u64, u64) {
    let mut cluster = Cluster::with_host_delay(&[profile], &["Alex"], delay);
    cluster.join_all();
    lobby_ping_ready(&mut cluster);
    cluster.ready_all();
    let expected = match delay {
        HostInputDelay::Off => 0,
        HostInputDelay::Ticks(ticks) => ticks.min(net::host::MAX_HOST_INPUT_DELAY_TICKS),
        HostInputDelay::Auto => cluster.host.recommended_host_input_delay_ticks(),
    };
    cluster.start_fast();
    let resolved = cluster
        .host
        .host_input_delay_ticks()
        .expect("delay resolved at race start");
    assert_eq!(
        resolved, expected,
        "delay matches the lobby RTT recommendation"
    );
    assert!(cluster.run_until(3000, |cluster| {
        cluster
            .host
            .latest_snapshot()
            .is_some_and(|snapshot| snapshot.tick >= 80)
    }));
    cluster.actions[0] = throttle();
    for ticks in 1..=200u64 {
        cluster.step();
        let host_car = cluster
            .host
            .debug_race_mut()
            .unwrap()
            .snapshot_for(0)
            .player;
        if host_car.throttle > 0.0 {
            return (ticks, resolved);
        }
    }
    panic!("host car never reacted to host throttle");
}

fn probe_client_authoritative_latency(
    delay: HostInputDelay,
    profile: NetworkProfile,
) -> (u64, u64, u64) {
    let mut cluster = Cluster::with_host_delay(&[profile], &["Alex"], delay);
    cluster.join_all();
    lobby_ping_ready(&mut cluster);
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    assert!(cluster.run_until(3000, |cluster| {
        cluster
            .host
            .latest_snapshot()
            .is_some_and(|snapshot| snapshot.tick >= 80)
            && cluster.clients[0]
                .prediction_stats()
                .is_some_and(|stats| stats.active)
    }));
    let baseline = cluster.clients[0]
        .frame(cluster.now)
        .expect("client frame")
        .current
        .player;
    cluster.actions[1] = throttle();
    let mut predicted_ticks = None;
    let mut authoritative_ticks = None;
    for ticks in 1..=200u64 {
        cluster.step();
        if predicted_ticks.is_none()
            && let Some(frame) = cluster.clients[0].frame(cluster.now)
        {
            let own = frame.current.player;
            if own.throttle > baseline.throttle + 0.01
                || own.speed_kmh > baseline.speed_kmh + 0.02
                || (own.x - baseline.x).hypot(own.z - baseline.z) > 0.005
            {
                predicted_ticks = Some(ticks);
            }
        }
        let host_car = cluster
            .host
            .debug_race_mut()
            .unwrap()
            .snapshot_for(1)
            .player;
        if host_car.throttle > 0.0 {
            authoritative_ticks = Some(ticks);
        }
        if predicted_ticks.is_some() && authoritative_ticks.is_some() {
            break;
        }
    }
    let resolved = cluster.host.host_input_delay_ticks().unwrap_or(0);
    (
        predicted_ticks.expect("predicted own car reacted"),
        authoritative_ticks.expect("host applied client input"),
        resolved,
    )
}

#[test]
fn host_input_delay_matches_client_lead_and_leaves_prediction_quick() {
    let profile = NetworkProfile::round_trip_ms(100);
    let (host_off, resolved_off) = probe_host_authoritative_latency(HostInputDelay::Off, profile);
    assert_eq!(resolved_off, 0, "Off is the default and applies no delay");
    let (host_auto, resolved_auto) =
        probe_host_authoritative_latency(HostInputDelay::Auto, profile);
    assert!(
        (30..=40).contains(&resolved_auto),
        "100 ms RTT auto delay matches the client lead (~34 ticks), got {resolved_auto}"
    );
    let (host_fixed, resolved_fixed) =
        probe_host_authoritative_latency(HostInputDelay::Ticks(resolved_auto), profile);
    assert_eq!(resolved_fixed, resolved_auto);
    let (client_predicted, client_authoritative, _client_resolved_off) =
        probe_client_authoritative_latency(HostInputDelay::Off, profile);
    let (client_predicted_auto, client_authoritative_auto, _client_resolved_auto) =
        probe_client_authoritative_latency(HostInputDelay::Auto, profile);

    let host_off_ms = host_off * 2;
    let host_auto_ms = host_auto * 2;
    let client_auth_ms = client_authoritative * 2;
    let client_auth_auto_ms = client_authoritative_auto * 2;
    let predicted_ms = client_predicted * 2;
    let predicted_auto_ms = client_predicted_auto * 2;
    println!(
        "host delay at 100 ms RTT: off host auth {host_off_ms} ms, auto ({resolved_auto} ticks) host auth {host_auto_ms} ms, fixed {host_fixed} ticks; guest auth {client_auth_ms} / {client_auth_auto_ms} ms; guest predicted {predicted_ms} / {predicted_auto_ms} ms"
    );
    assert!(
        host_auto > host_off + resolved_auto.saturating_sub(4),
        "auto delay visibly delays the host car (off {host_off}, auto {host_auto}, delay {resolved_auto})"
    );
    assert!(
        host_auto.abs_diff(client_authoritative_auto) <= 4,
        "with Auto delay host authoritative latency ({host_auto} ticks) matches guest authoritative latency ({client_authoritative_auto} ticks) within one input period"
    );
    assert!(
        host_auto.abs_diff(host_fixed) <= 1,
        "fixed delay matches Auto (auto {host_auto}, fixed {host_fixed})"
    );
    assert!(
        host_off.abs_diff(client_authoritative) >= 10,
        "without delay the host car is far quicker than a 100 ms guest (host {host_off}, guest {client_authoritative})"
    );
    assert!(
        predicted_ms <= 12 && predicted_auto_ms <= 12,
        "guest predicted reaction stays local with delay on/off ({predicted_ms} / {predicted_auto_ms} ms)"
    );
}

#[test]
fn predicted_race_finishes_with_host_order_and_identical_results_then_cleans_up() {
    let profiles = [
        NetworkProfile::round_trip_ms(50)
            .with_jitter(Duration::from_millis(3))
            .with_loss_permille(30)
            .with_reorder(20, Duration::from_millis(3)),
        NetworkProfile::round_trip_ms(100)
            .with_jitter(Duration::from_millis(5))
            .with_loss_permille(50)
            .with_reorder(40, Duration::from_millis(4))
            .with_duplicates(10),
    ];
    let mut cluster = Cluster::new(&profiles, &["Alex", "Blair"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_final_sprint();
    let mut saw_active = false;
    let finished = cluster.run_until(25_000, |cluster| {
        saw_active |= cluster
            .clients
            .iter()
            .any(|client| client.prediction_stats().is_some_and(|stats| stats.active));
        cluster.all_race_over()
    });
    assert!(
        finished,
        "predicted live race finishes under loss and jitter"
    );
    assert!(saw_active, "prediction was active during the race");
    for client in &cluster.clients {
        assert_eq!(
            client.prediction_stats(),
            None,
            "RaceOver cleans up prediction state"
        );
        assert_eq!(client.phase(), ClientPhase::Finished);
    }
    let host_final = cluster.host.final_snapshot().unwrap().clone();
    assert_eq!(host_final.order, vec![0, 1, 2]);
    assert!(host_final.phase.is_finished());
    let mut results: Vec<(u8, RaceSnapshot)> = cluster
        .clients
        .iter()
        .map(|client| {
            (
                client.seat().unwrap(),
                client.result().expect("client result").clone(),
            )
        })
        .collect();
    results.sort_by_key(|(seat, _)| *seat);
    assert_eq!(results.len(), 2);
    for (seat, result) in results {
        let expected = cluster.host_snapshot_for(seat);
        assert_race_close(&result, &expected);
        assert_eq!(result.order, host_final.order);
    }
}

#[test]
fn client_without_prediction_keeps_host_snapshots_and_cleanup_drops_state() {
    // No enable_prediction: stats are absent and frames are plain host
    // snapshots; a normal live race still works.
    let mut cluster = Cluster::new(&[NetworkProfile::round_trip_ms(50)], &["Alex"]);
    assert_eq!(cluster.clients[0].prediction_stats(), None);
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    assert!(cluster.run_until(3000, |cluster| {
        cluster.clients[0]
            .latest_snapshot()
            .is_some_and(|snapshot| snapshot.phase.is_racing())
    }));
    assert_eq!(cluster.clients[0].prediction_stats(), None);
    let frame = cluster.clients[0].frame(cluster.now).expect("frame");
    assert_eq!(frame.current.player_car().unwrap().index, 1);
    let latest = cluster.clients[0].latest_snapshot().unwrap();
    assert_eq!(frame.current.tick, latest.tick);

    // Leave clears prediction state and stops host-lost from keeping a
    // predicted session alive.
    let mut cluster = Cluster::new(&[NetworkProfile::round_trip_ms(100)], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    assert!(cluster.run_until(4000, |cluster| {
        cluster.clients[0]
            .prediction_stats()
            .is_some_and(|stats| stats.active)
    }));
    let now = cluster.now;
    cluster.clients[0].leave(now, ByeReason::Leaving);
    assert_eq!(cluster.clients[0].prediction_stats(), None);
    assert_eq!(cluster.clients[0].predicted_snapshot_at(1), None);
}

#[test]
fn lost_host_keeps_prediction_moving_then_cleans_up_on_host_lost() {
    let profile = NetworkProfile::round_trip_ms(100)
        .with_jitter(Duration::from_millis(4))
        .with_loss_permille(30);
    let mut cluster = Cluster::new(&[profile], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    assert!(cluster.run_until(4000, |cluster| {
        cluster.clients[0]
            .prediction_stats()
            .is_some_and(|stats| stats.active)
    }));
    {
        let race = cluster.host.debug_race_mut().unwrap();
        race.place_human(0, 2500.0, 0.0, 0.0, 0.0, 1);
    }
    cluster.actions[1] = throttle();
    cluster.run_ticks(80);
    let before = cluster.clients[0].prediction_stats().unwrap();
    let before_pose = cluster.clients[0]
        .frame(cluster.now)
        .expect("client frame")
        .current
        .player;
    // Stop polling the host: no more snapshots or checkpoints arrive.
    let mut now = cluster.now;
    let mut events = Vec::new();
    for step in 0..1700 {
        now += TICK;
        let action = throttle();
        events.extend(cluster.clients[0].poll(now, || action));
        if step == 450 {
            let mid = cluster.clients[0].prediction_stats().unwrap();
            let pose = cluster.clients[0]
                .frame(now)
                .expect("client frame while host silent")
                .current
                .player;
            assert!(mid.active, "prediction stays active while Racing");
            assert!(
                mid.predicted_tick > before.predicted_tick + 300,
                "predicted ticks keep advancing without host snapshots: {} -> {}",
                before.predicted_tick,
                mid.predicted_tick
            );
            assert!(
                (pose.x - before_pose.x).hypot(pose.z - before_pose.z) > 0.5,
                "predicted car keeps moving instead of freezing"
            );
        }
    }
    assert_eq!(cluster.clients[0].phase(), ClientPhase::Lost);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::HostLost)),
        "host-lost timeout still fires"
    );
    assert_eq!(
        cluster.clients[0].prediction_stats(),
        None,
        "host-lost clears prediction state"
    );
    assert_eq!(
        cluster.clients[0].predicted_snapshot_at(before.predicted_tick),
        None
    );
}

#[test]
fn malformed_checkpoints_are_rejected_without_panic() {
    let mut cluster = Cluster::new(&[NetworkProfile::clean()], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.start_fast();
    let mut encoded = None;
    for _ in 0..400 {
        cluster.host_log.clear();
        cluster.step();
        if let Some(bytes) = cluster
            .host_log
            .datagrams()
            .into_iter()
            .find(|bytes| matches!(decode_message(bytes), Ok(Message::Checkpoint(_))))
        {
            encoded = Some(bytes);
            break;
        }
    }
    let bytes = encoded.expect("a checkpoint datagram was captured");
    assert_eq!(
        decode_message(&bytes[..bytes.len() - 1]),
        Err(ProtocolError::Truncated)
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(decode_message(&trailing), Err(ProtocolError::TrailingBytes));
    let mut bad_seat = bytes.clone();
    bad_seat[3] = 99;
    assert!(decode_message(&bad_seat).is_err());
    let mut huge = bytes.clone();
    huge[0] = 99;
    assert!(matches!(
        decode_message(&huge),
        Err(ProtocolError::UnsupportedVersion(_))
    ));
    let mut garbage = bytes.clone();
    for byte in &mut garbage[4..] {
        *byte = 0xff;
    }
    assert!(
        decode_message(&garbage).is_err(),
        "garbage payload is rejected"
    );
    let Message::Checkpoint(mut checkpoint) = decode_message(&bytes).unwrap() else {
        panic!("expected checkpoint");
    };
    checkpoint.state.session.sim.car.state.x = f64::NAN;
    assert!(
        encode_message(&Message::Checkpoint(checkpoint)).is_err(),
        "NaN is rejected on encode"
    );
}

#[test]
fn predicted_ticks_and_pose_advance_smoothly_across_changing_frame_rates() {
    let mut cluster = Cluster::new(&[NetworkProfile::round_trip_ms(50)], &["Alex"]);
    cluster.join_all();
    cluster.ready_all();
    cluster.enable_prediction();
    cluster.start_fast();
    {
        let race = cluster.host.debug_race_mut().unwrap();
        race.place_human(0, 2500.0, 0.0, 0.0, 0.0, 1);
    }
    cluster.actions[1] = throttle();
    assert!(cluster.run_until(4000, |cluster| {
        cluster.clients[0]
            .prediction_stats()
            .is_some_and(|stats| stats.active)
    }));
    let mut now = cluster.now;
    let frame_ms = [8u64, 16, 17, 16, 16, 16, 17, 33, 16, 16, 8, 16, 16, 16];
    let mut previous_tick = cluster.clients[0]
        .prediction_stats()
        .unwrap()
        .predicted_tick;
    let mut previous_pose = cluster.clients[0]
        .frame(now)
        .expect("client frame")
        .current
        .player;
    let mut frames = 0usize;
    let mut moved_frames = 0usize;
    for step in 0..70 {
        let dt_ms = frame_ms[step % frame_ms.len()];
        // Poll the host every 2 ms tick while the client is polled only once
        // per rendered frame, like the real app loop.
        let ticks = dt_ms / 2;
        for _ in 0..ticks {
            now += TICK;
            let _ = cluster.host.poll(now, ActionState::default);
        }
        let action = throttle();
        let _ = cluster.clients[0].poll(now, || action);
        let stats = cluster.clients[0].prediction_stats().unwrap();
        let frame = cluster.clients[0].frame(now).expect("client frame");
        let own = frame.current.player;
        let tick_delta = stats.predicted_tick - previous_tick;
        assert!(
            stats.active,
            "prediction stays active across frame rate changes"
        );
        assert!(
            tick_delta + 1 >= ticks && tick_delta <= ticks + 2,
            "frame {step} ({dt_ms} ms): predicted ticks advanced {tick_delta}, expected about {ticks}"
        );
        let moved = (own.x - previous_pose.x).hypot(own.z - previous_pose.z);
        assert!(
            moved >= 0.0,
            "predicted pose never jumps backwards unexpectedly"
        );
        if moved > 0.001 {
            moved_frames += 1;
        }
        assert!(
            own.speed_kmh + 0.01 >= previous_pose.speed_kmh,
            "speed stays monotonic under throttle at frame {step}"
        );
        previous_tick = stats.predicted_tick;
        previous_pose = own;
        frames += 1;
    }
    assert_eq!(frames, 70);
    assert!(
        moved_frames >= 60,
        "predicted own car moved on {moved_frames} of {frames} varying-length frames"
    );
}
