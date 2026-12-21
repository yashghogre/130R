//! Multiplayer transport seam, link tags and the debug-build deterministic
//! test transport.
//!
//! The CLI owns the tokio runtime for multiplayer (ADR 0003). The two
//! factory functions [`create_host_link`] and [`create_client_link`] are the
//! only places a `NetTransport` is constructed: ticket 36's iroh/Direct
//! backend plugs in there (bind the endpoint on the runtime handle, return
//! its ticket and a `PathReporter` backed by the transport's selected path).
//! Until that backend merges, non-test builds report a clear error.
//!
//! Debug builds with `130R_MP_TEST=host` or `130R_MP_TEST=client` use the
//! offline in-memory test transport in `test_net` (documented in
//! `docs/ui.md`): the host side runs scripted in-memory clients as the same
//! protocol peers, and the client side runs an embedded in-memory host with
//! optional scripted scenarios.

#[cfg(debug_assertions)]
use std::env;

use net::codec::RejectReason;
use net::{ByeReason, HostSession, NetTransport};

/// Message shown when the real transport backend is not wired in this build.
pub(crate) const TRANSPORT_NOT_WIRED: &str =
    "Multiplayer transport is not wired in this build yet.";

/// Which path carries a live connection's traffic (reported by ticket 36's
/// transport backend from the selected iroh path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "ticket 36's iroh transport constructs these variants from the selected path"
)]
pub(crate) enum LinkPath {
    Direct,
    Relayed,
}

impl LinkPath {
    /// Upper-case tag used in the live HUD: `DIRECT` or `RELAY`.
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::Direct => "DIRECT",
            Self::Relayed => "RELAY",
        }
    }

    /// Lobby label: `Direct` or `Relayed`.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct",
            Self::Relayed => "Relayed",
        }
    }
}

/// Live link tag shown in the lobby and race HUD: `DIRECT 8 ms` or
/// `RELAY 41 ms`. With no path report yet (ticket 36 not wired or the
/// transport does not expose it) it falls back to the RTT only: `8 ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkTag {
    pub path: Option<LinkPath>,
    pub rtt_ms: Option<u32>,
}

impl LinkTag {
    /// Formatted tag text, or `None` before any RTT is known.
    pub(crate) fn text(self) -> Option<String> {
        match (self.path, self.rtt_ms) {
            (Some(path), Some(ms)) => Some(format!("{} {ms} ms", path.tag())),
            (Some(path), None) => Some(format!("{} -- ms", path.tag())),
            (None, Some(ms)) => Some(format!("{ms} ms")),
            (None, None) => None,
        }
    }
}

/// Path report hook for the lobby and live HUD. `seat` is `None` for the
/// client's own connection and `Some(seat)` for a host's client connection.
/// Ticket 36's transport backend implements this from the selected iroh path;
/// the test transport returns the simulated `130R_MP_TEST_PATH` value.
pub(crate) trait PathReporter {
    fn path_for(&self, seat: Option<u8>) -> Option<LinkPath>;
}

/// Host-side transport bundle returned by the creation seam.
pub(crate) struct HostLink {
    pub transport: Box<dyn NetTransport>,
    pub ticket: String,
    pub paths: Box<dyn PathReporter>,
}

/// Client-side transport bundle returned by the creation seam.
pub(crate) struct ClientLink {
    pub transport: Box<dyn NetTransport>,
    pub paths: Box<dyn PathReporter>,
}

/// The tokio runtime the CLI creates when multiplayer is opened and drops
/// when it closes (ADR 0003). `net` itself never creates a runtime.
pub(crate) struct MpRuntime {
    runtime: tokio::runtime::Runtime,
}

impl MpRuntime {
    /// Creates the single-threaded runtime used by the multiplayer transport.
    pub(crate) fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|err| format!("could not start the multiplayer runtime: {err}"))?;
        Ok(Self { runtime })
    }

    /// Runtime handle for ticket 36's iroh transport tasks.
    #[allow(
        dead_code,
        reason = "ticket 36's iroh transport uses the CLI-owned runtime handle"
    )]
    pub(crate) fn handle(&self) -> tokio::runtime::Handle {
        self.runtime.handle().clone()
    }
}

/// Creates the host transport for a live lobby.
///
/// **Transport seam (ticket 36):** replace the error fallback below with the
/// iroh/Direct `IrohTransport` bound on `runtime.handle()` and return its
/// ticket plus a [`PathReporter`] that reads the selected path. The test
/// branch is compiled only into debug builds and needs `130R_MP_TEST=host`.
pub(crate) fn create_host_link(runtime: &MpRuntime) -> Result<HostLink, String> {
    let _ = runtime;
    #[cfg(debug_assertions)]
    if env::var("130R_MP_TEST").ok().as_deref() == Some("host") {
        return test_net::host_link();
    }
    Err(TRANSPORT_NOT_WIRED.to_string())
}

/// Creates the client transport for a join ticket.
///
/// **Transport seam (ticket 36):** dial with the iroh/Direct backend on
/// `runtime.handle()` here. The test branch is compiled only into debug
/// builds and needs `130R_MP_TEST=client`; its ticket must look like
/// `inmem:1`.
pub(crate) fn create_client_link(runtime: &MpRuntime) -> Result<ClientLink, String> {
    let _ = runtime;
    #[cfg(debug_assertions)]
    if env::var("130R_MP_TEST").ok().as_deref() == Some("client") {
        return test_net::client_link();
    }
    Err(TRANSPORT_NOT_WIRED.to_string())
}

/// Validates and trims a pasted ticket or Direct address for the join screen.
pub(crate) fn validate_ticket(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Paste the host's ticket first.".to_string());
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("A ticket cannot contain spaces.".to_string());
    }
    if trimmed.len() > net::MAX_TICKET_BYTES {
        return Err("That ticket is too long.".to_string());
    }
    #[cfg(debug_assertions)]
    if env::var("130R_MP_TEST").ok().as_deref() == Some("client") {
        let valid = trimmed
            .strip_prefix("inmem:")
            .is_some_and(|id| id.parse::<u64>().is_ok());
        return if valid {
            Ok(trimmed.to_string())
        } else {
            Err("That is not a valid ticket or Direct address.".to_string())
        };
    }
    net::JoinInfo::parse(trimmed)
        .map(|_| trimmed.to_string())
        .map_err(|_| "That is not a valid ticket or Direct address.".to_string())
}

/// Plain-English reason shown when a host rejects a join request.
pub(crate) fn reject_reason_text(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::UnsupportedProtocol => "This host runs a different 130R version.",
        RejectReason::Full => "The lobby is full.",
        RejectReason::RaceInProgress => "The race is already in progress.",
        RejectReason::InvalidHello => "The host rejected the join request.",
        RejectReason::Busy => "The host is busy. Try again.",
        RejectReason::Timeout => "The host did not answer in time.",
    }
}

/// Plain-English reason shown when the host sends `Bye` or closes.
pub(crate) fn bye_reason_text(reason: ByeReason) -> &'static str {
    match reason {
        ByeReason::Leaving => "The host left the lobby.",
        ByeReason::Kicked => "The host removed you from the lobby.",
        ByeReason::HostLeft => "The host closed the lobby.",
        ByeReason::InvalidChoice => "The host rejected a car choice.",
        ByeReason::Timeout => "The host timed out.",
        ByeReason::RateLimited => "The host rate-limited this connection.",
    }
}

/// Debug-build diagnostic hook for live-race terminal tests:
/// `130R_MP_FAST_START=1` starts the authoritative live race on its final lap
/// with the lights skipped and every human car 20 m before the line at
/// 30 m/s, so a two-to-eight player live race finishes in about a second.
/// Compiled out of release builds; production play never calls it.
pub(crate) fn apply_live_fast_start(host: &mut HostSession) {
    #[cfg(debug_assertions)]
    if env::var_os("130R_MP_FAST_START").is_some() {
        let seats = host.lobby().players.len();
        let Some(race) = host.debug_race_mut() else {
            return;
        };
        race.start_on_final_lap();
        race.skip_start_sequence();
        let line = race.track().length_m() - 20.0;
        for seat in 0..seats {
            race.place_human(seat as u8, line - 8.0 * seat as f64, 0.0, 0.0, 30.0, 4);
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = host;
}

#[cfg(debug_assertions)]
mod test_net {
    use std::time::Duration;

    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset, SteeringCalibration};
    use engine::log::TrackId;
    use engine::race::RaceDistance;
    use net::{
        ClientConfig, ClientPhase, ClientSession, HostConfig, HostPhase, HostSession,
        InMemoryNetwork, InMemoryTransport, LobbyConfig, NetError, NetTransport, NetworkProfile,
        TransportEvent,
    };

    use super::{ClientLink, HostLink, LinkPath, PathReporter, apply_live_fast_start};

    const HOST_NAME: &str = "Host";
    const HOST_TEAM: u8 = 0;
    const BOT_NAMES: [&str; 7] = [
        "Guest One",
        "Guest Two",
        "Guest Three",
        "Guest Four",
        "Guest Five",
        "Guest Six",
        "Guest Seven",
    ];

    /// Simulated transport path kind for tests: `130R_MP_TEST_PATH=direct`
    /// or `relay`; unset means the transport does not report a path.
    fn test_path() -> Option<LinkPath> {
        match std::env::var("130R_MP_TEST_PATH").ok().as_deref() {
            Some("direct") => Some(LinkPath::Direct),
            Some("relay") => Some(LinkPath::Relayed),
            _ => None,
        }
    }

    struct TestPaths {
        path: Option<LinkPath>,
    }

    impl PathReporter for TestPaths {
        fn path_for(&self, _seat: Option<u8>) -> Option<LinkPath> {
            self.path
        }
    }

    fn bot_team(index: usize) -> u8 {
        ((index + 4) % 10) as u8
    }

    fn new_bot(
        network: &InMemoryNetwork,
        ticket: &str,
        index: usize,
        seed: u64,
    ) -> Result<ClientSession, String> {
        let name = BOT_NAMES[index % BOT_NAMES.len()];
        let mut config = ClientConfig::new(ticket, name);
        config.team = bot_team(index);
        config.preset = Preset::Beginner;
        config.calibration = SteeringCalibration::X;
        config.compound = Compound::Medium;
        let transport = network.client(NetworkProfile::clean(), seed);
        ClientSession::new(Box::new(transport), config).map_err(|err| err.to_string())
    }

    fn throttle() -> ActionState {
        ActionState::default().with(ActionState::THROTTLE, true)
    }

    /// Polls one scripted in-memory client and readies it while it waits in
    /// the lobby. In the race the bot holds throttle so it crosses the line.
    fn pump_bot(bot: &mut ClientSession, now: Duration) {
        let racing = bot.phase() == ClientPhase::Racing;
        let _ = bot.poll(now, || {
            if racing {
                throttle()
            } else {
                ActionState::default()
            }
        });
        if bot.phase() == ClientPhase::Lobby {
            let seat = bot.seat().map(usize::from).unwrap_or(usize::MAX);
            let needs_ready = bot
                .lobby()
                .is_some_and(|lobby| lobby.players.get(seat).is_some_and(|p| !p.ready));
            if needs_ready {
                let _ = bot.set_ready(now, true);
            }
        }
    }

    /// Host-side debug test transport: an in-memory host endpoint plus
    /// scripted in-memory clients that join, ready up and drive.
    pub(super) struct TestHostTransport {
        host: InMemoryTransport,
        bots: Vec<ClientSession>,
    }

    impl TestHostTransport {
        fn new() -> Result<(Self, String), String> {
            let network = InMemoryNetwork::new();
            let (host, ticket) = network.host(130);
            let count = std::env::var("130R_MP_TEST_BOTS")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, BOT_NAMES.len());
            let mut bots = Vec::with_capacity(count);
            for index in 0..count {
                bots.push(new_bot(&network, &ticket, index, 130 + index as u64)?);
            }
            Ok((Self { host, bots }, ticket))
        }
    }

    impl NetTransport for TestHostTransport {
        fn dial(&mut self, _ticket: &str) -> Result<(), NetError> {
            Err(NetError::Connection(
                "a host transport cannot dial".to_string(),
            ))
        }

        fn poll(&mut self, now: Duration, events: &mut Vec<TransportEvent>) {
            for bot in &mut self.bots {
                pump_bot(bot, now);
            }
            self.host.poll(now, events);
        }

        fn send_control(
            &mut self,
            now: Duration,
            conn: net::ConnId,
            payload: &[u8],
        ) -> Result<(), NetError> {
            self.host.send_control(now, conn, payload)
        }

        fn send_datagram(
            &mut self,
            now: Duration,
            conn: net::ConnId,
            payload: &[u8],
        ) -> Result<(), NetError> {
            self.host.send_datagram(now, conn, payload)
        }

        fn max_datagram_size(&self) -> usize {
            self.host.max_datagram_size()
        }

        fn close(&mut self, now: Duration, conn: net::ConnId, reason: &str) {
            self.host.close(now, conn, reason);
        }
    }

    pub(super) fn host_link() -> Result<HostLink, String> {
        let (transport, ticket) = TestHostTransport::new()?;
        Ok(HostLink {
            transport: Box::new(transport),
            ticket,
            paths: Box::new(TestPaths { path: test_path() }),
        })
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ClientScenario {
        Ok,
        Full,
        Racing,
        HostLeavesLobby,
        HostLeavesRace,
    }

    impl ClientScenario {
        fn from_env() -> Self {
            match std::env::var("130R_MP_TEST_HOST").ok().as_deref() {
                Some("full") => Self::Full,
                Some("racing") => Self::Racing,
                Some("host-leaves") => Self::HostLeavesLobby,
                Some("race-host-leaves") => Self::HostLeavesRace,
                _ => Self::Ok,
            }
        }
    }

    /// Client-side debug test transport: a client in-memory endpoint plus an
    /// embedded scripted host (and prefill bots) in the same network.
    pub(super) struct TestClientTransport {
        client: InMemoryTransport,
        host: HostSession,
        bots: Vec<ClientSession>,
        scenario: ClientScenario,
        started: bool,
        lobby_since: Option<Duration>,
        ready_since: Option<Duration>,
        leave_at: Option<Duration>,
    }

    impl TestClientTransport {
        fn new() -> Result<Self, String> {
            let network = InMemoryNetwork::new();
            let (host_transport, ticket) = network.host(130);
            let scenario = ClientScenario::from_env();
            let track = crate::session_ui::load_track(TrackId::Monza)?;
            let setup = LobbyConfig {
                circuit: TrackId::Monza,
                distance: RaceDistance::Short,
                weather: WeatherPreset::Dry,
            };
            let mut config = HostConfig::new(track, setup, HOST_NAME, 130);
            config.team = HOST_TEAM;
            config.preset = Preset::Beginner;
            config.calibration = SteeringCalibration::X;
            config.compound = Compound::Medium;
            let host = HostSession::new(Box::new(host_transport), config)
                .map_err(|err| err.to_string())?;
            let bot_count = match scenario {
                ClientScenario::Full => 7,
                ClientScenario::Racing => 1,
                ClientScenario::Ok
                | ClientScenario::HostLeavesLobby
                | ClientScenario::HostLeavesRace => 0,
            };
            let mut bots = Vec::with_capacity(bot_count);
            for index in 0..bot_count {
                bots.push(new_bot(&network, &ticket, index, 130 + index as u64)?);
            }
            let mut rig = Self {
                client: network.client(NetworkProfile::clean(), 999),
                host,
                bots,
                scenario,
                started: false,
                lobby_since: None,
                ready_since: None,
                leave_at: None,
            };
            // Prefill a full or racing host before the real client dials, so
            // the join is rejected straight away. Playable scenarios start at
            // the shared virtual time zero.
            if matches!(scenario, ClientScenario::Full | ClientScenario::Racing) {
                let mut now = Duration::ZERO;
                for _ in 0..300 {
                    rig.pump_embedded(now);
                    now += Duration::from_millis(10);
                    let ready = match scenario {
                        ClientScenario::Full => rig.host.lobby().players.len() >= 8,
                        ClientScenario::Racing => rig.started,
                        _ => true,
                    };
                    if ready {
                        break;
                    }
                }
            }
            Ok(rig)
        }

        fn pump_embedded(&mut self, now: Duration) {
            for bot in &mut self.bots {
                pump_bot(bot, now);
            }
            let _ = self.host.poll(now, throttle);
            let players = self.host.lobby().players.len();
            match self.scenario {
                ClientScenario::HostLeavesLobby => {
                    if players >= 2 && self.lobby_since.is_none() {
                        self.lobby_since = Some(now);
                        self.leave_at = Some(now + Duration::from_millis(900));
                    }
                    if self.leave_at.is_some_and(|at| now >= at) {
                        self.host.leave(now);
                        self.leave_at = None;
                        self.lobby_since = None;
                    }
                }
                ClientScenario::Ok | ClientScenario::HostLeavesRace => {
                    if self.host.phase() == HostPhase::Lobby && self.host.can_start() {
                        if self.ready_since.is_none() {
                            self.ready_since = Some(now);
                        }
                        if !self.started
                            && self
                                .ready_since
                                .is_some_and(|since| now >= since + Duration::from_millis(700))
                            && self.host.start_race(now).is_ok()
                        {
                            apply_live_fast_start(&mut self.host);
                            self.started = true;
                            if self.scenario == ClientScenario::HostLeavesRace {
                                self.leave_at = Some(now + Duration::from_millis(350));
                            }
                        }
                    } else if !self.started {
                        self.ready_since = None;
                    }
                    if self.scenario == ClientScenario::HostLeavesRace
                        && self.started
                        && self.leave_at.is_some_and(|at| now >= at)
                    {
                        self.host.leave(now);
                        self.leave_at = None;
                    }
                }
                ClientScenario::Racing => {
                    if !self.started && self.host.can_start() && self.host.start_race(now).is_ok() {
                        apply_live_fast_start(&mut self.host);
                        self.started = true;
                    }
                }
                ClientScenario::Full => {}
            }
        }
    }

    impl NetTransport for TestClientTransport {
        fn dial(&mut self, ticket: &str) -> Result<(), NetError> {
            self.client.dial(ticket)
        }

        fn poll(&mut self, now: Duration, events: &mut Vec<TransportEvent>) {
            self.pump_embedded(now);
            self.client.poll(now, events);
        }

        fn send_control(
            &mut self,
            now: Duration,
            conn: net::ConnId,
            payload: &[u8],
        ) -> Result<(), NetError> {
            self.client.send_control(now, conn, payload)
        }

        fn send_datagram(
            &mut self,
            now: Duration,
            conn: net::ConnId,
            payload: &[u8],
        ) -> Result<(), NetError> {
            self.client.send_datagram(now, conn, payload)
        }

        fn max_datagram_size(&self) -> usize {
            self.client.max_datagram_size()
        }

        fn close(&mut self, now: Duration, conn: net::ConnId, reason: &str) {
            self.client.close(now, conn, reason);
        }
    }

    pub(super) fn client_link() -> Result<ClientLink, String> {
        let transport = TestClientTransport::new()?;
        Ok(ClientLink {
            transport: Box::new(transport),
            paths: Box::new(TestPaths { path: test_path() }),
        })
    }
}
