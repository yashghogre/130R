//! Multiplayer transport seam, link tags and the debug-build deterministic
//! test transport.
//!
//! The CLI owns the tokio runtime for multiplayer (ADR 0003). The two
//! factory functions [`create_host_link`] and [`create_client_link`] are the
//! only places a `NetTransport` is constructed: real builds bind
//! `net::IrohTransport` endpoints on the CLI runtime ([`MpRuntime`]), and
//! debug builds with `130R_MP_TEST=host` or `130R_MP_TEST=client` use the
//! offline in-memory test transport in `test_net` (documented in
//! `docs/ui.md`): the host side runs scripted in-memory clients as the same
//! protocol peers, and the client side runs an embedded in-memory host with
//! optional scripted scenarios.

use std::env;
use std::io;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use engine::car::Compound;
use engine::input::{Preset, SteeringCalibration};
use engine::track::TrackGeometry;
use net::codec::RejectReason;
use net::{
    ByeReason, ClientSession, HostConfig, HostInputDelay, HostSession, IrohTransport, LobbyConfig,
    NetError, NetTransport, PathInfo, RelayChoice, TransportConfig,
};

/// How long a host waits for its join ticket (for example a home relay in
/// Online mode) before the lobby setup shows an inline error.
const JOIN_INFO_TIMEOUT: Duration = Duration::from_secs(5);
/// Time given to transport tasks after the session drops so queued final
/// control frames (`Bye`) flush and endpoints close before runtime shutdown.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(300);
/// Environment override: a self-hosted relay URL for Online mode and clients.
pub(crate) const RELAY_URL_ENV: &str = "130R_MP_RELAY_URL";
/// Debug-build test hook: forces Online hosts and clients to
/// `RelayChoice::RelayOnly` so the relayed-path test uses the N0 public relay
/// with IP transports disabled. Release builds ignore it.
#[cfg(debug_assertions)]
const RELAY_ONLY_ENV: &str = "130R_MP_RELAY_ONLY";

fn relay_only_hook_enabled() -> bool {
    #[cfg(debug_assertions)]
    {
        env::var(RELAY_ONLY_ENV).ok().as_deref() == Some("1")
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// Applies the debug relay-only hook to a public-relay config. Direct and
/// custom-relay configs are left unchanged.
fn relay_only_probe_config(mut config: TransportConfig, force: bool) -> TransportConfig {
    if force && matches!(config.relay, RelayChoice::Public) {
        config.relay = RelayChoice::RelayOnly;
    }
    config
}

/// Connection mode picked on the Host setup screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HostConnection {
    /// Internet play: N0 public relays with direct paths preferred.
    #[default]
    Online,
    /// Relays and address lookup off: direct addresses only (LAN or VPN).
    Direct,
}

impl HostConnection {
    /// Choices in Host setup row order.
    pub(crate) const ALL: [Self; 2] = [Self::Online, Self::Direct];

    /// Value text shown on the Host setup Connection row.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Online => "Online (relay fallback)",
            Self::Direct => "Direct (LAN or VPN)",
        }
    }
}

/// Builds the host session config used by the app's live lobby: the host
/// drives with the Player profile name and team, Beginner scheme, steering
/// calibration X and Medium starting Compound. `host_input_delay` is `Auto`
/// so the host's own input takes the same lead as the connected clients'
/// (measured from lobby RTT) instead of giving the host a head start. The
/// `net` library default stays `Off`.
pub(crate) fn app_host_config(
    track: TrackGeometry,
    setup: LobbyConfig,
    name: String,
    team: u8,
    seed: u64,
) -> HostConfig {
    let mut config = HostConfig::new(track, setup, name, seed);
    config.team = team;
    config.preset = Preset::Beginner;
    config.calibration = SteeringCalibration::X;
    config.compound = Compound::Medium;
    config.host_input_delay = HostInputDelay::Auto;
    config
}

/// Which path carries a live connection's traffic, reported by the real
/// transport from the selected iroh path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
/// `RELAY 41 ms`. Before a selected path is known (or on a transport without
/// path stats) it falls back to the RTT only: `8 ms`.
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

/// Path source for lobby rows and the live link tag.
///
/// Real transports report the selected iroh path through the live session
/// (`HostSession::player_path` / `ClientSession::host_path`), which
/// [`path_kind`] maps to a [`LinkPath`]. Debug builds with `130R_MP_TEST` can
/// force a simulated kind through `130R_MP_TEST_PATH`; with no override the
/// in-memory transport reports no path and tags fall back to the RTT only.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PathReporter {
    simulated: Option<LinkPath>,
}

impl PathReporter {
    /// Real transport: follow the live session's selected path.
    pub(crate) fn real() -> Self {
        Self::default()
    }

    /// Test transport with an optional simulated path kind.
    #[cfg(any(debug_assertions, test))]
    pub(crate) fn simulated(path: Option<LinkPath>) -> Self {
        Self { simulated: path }
    }

    /// Path to the client in `seat` of a host lobby, when known.
    pub(crate) fn host_path(&self, host: &HostSession, seat: u8) -> Option<LinkPath> {
        self.simulated
            .or_else(|| host.player_path(seat).map(path_kind))
    }

    /// Path from a client to its host, when known.
    pub(crate) fn client_path(&self, client: &ClientSession) -> Option<LinkPath> {
        self.simulated.or_else(|| client.host_path().map(path_kind))
    }
}

/// Maps iroh's selected path snapshot to the lobby/HUD path kind.
pub(crate) fn path_kind(info: PathInfo) -> LinkPath {
    if info.is_relay {
        LinkPath::Relayed
    } else {
        LinkPath::Direct
    }
}

/// Host-side transport bundle returned by the creation seam.
pub(crate) struct HostLink {
    pub transport: Box<dyn NetTransport>,
    pub ticket: String,
    pub paths: PathReporter,
}

/// Client-side transport bundle returned by the creation seam.
pub(crate) struct ClientLink {
    pub transport: Box<dyn NetTransport>,
    pub paths: PathReporter,
}

/// The tokio runtime the CLI owns from opening Multiplayer until it closes
/// (ADR 0003). `net` itself never creates a runtime or thread.
///
/// One worker thread runs the iroh endpoint driver tasks and their connection
/// tasks; the CLI thread keeps polling `HostSession`/`ClientSession`
/// synchronously. `block_on` runs bind and join-info waits on the CLI thread
/// while that worker keeps making progress.
pub(crate) struct MpRuntime {
    runtime: tokio::runtime::Runtime,
}

impl MpRuntime {
    /// Creates the I/O + timer runtime used by the multiplayer transport.
    pub(crate) fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("130r-mp")
            .enable_all()
            .build()
            .map_err(|err| format!("could not start the multiplayer runtime: {err}"))?;
        Ok(Self { runtime })
    }

    fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    /// Gives dropped transports a bounded grace period to flush their final
    /// control frames and close endpoints, then shuts the runtime down.
    /// Sessions must be dropped before this runs.
    pub(crate) fn shutdown(self) {
        self.runtime.block_on(async {
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        });
    }
}

/// Creates the host transport for a live lobby on `runtime`.
///
/// Debug builds with `130R_MP_TEST=host` use the in-memory test transport;
/// otherwise this binds a real `IrohTransport` with the setup connection mode
/// (`130R_MP_RELAY_URL` swaps the Online relay for a self-hosted one), waits
/// up to [`JOIN_INFO_TIMEOUT`] for its ticket, and returns the ticket string
/// with a reporter that reads the live session's selected path.
pub(crate) fn create_host_link(
    runtime: &MpRuntime,
    connection: HostConnection,
) -> Result<HostLink, String> {
    #[cfg(debug_assertions)]
    if env::var("130R_MP_TEST").ok().as_deref() == Some("host") {
        return test_net::host_link();
    }
    let relay_url = std::env::var(RELAY_URL_ENV).ok();
    let config = host_transport_config(connection, relay_url.as_deref())?;
    let force_relay_only = connection == HostConnection::Online && relay_only_hook_enabled();
    let config = relay_only_probe_config(config, force_relay_only);
    let (transport, join) = runtime.block_on(async {
        let transport = match IrohTransport::bind_host(config).await {
            Ok(transport) => transport,
            Err(err) => return Err(bind_error(&err)),
        };
        match transport.wait_join_info(JOIN_INFO_TIMEOUT).await {
            Ok(join) => Ok((transport, join)),
            Err(err) => {
                // Dropping the handle makes the driver close the endpoint in
                // the background; waiting here could stall the setup screen.
                drop(transport);
                Err(join_error(connection, &err))
            }
        }
    })?;
    Ok(HostLink {
        transport: Box::new(transport),
        ticket: join.to_string(),
        paths: PathReporter::real(),
    })
}

/// Creates the client transport on `runtime`. The session dials the validated
/// ticket through this transport (`ClientSession::new`).
///
/// Debug builds with `130R_MP_TEST=client` use the in-memory test transport
/// (tickets must look like `inmem:1`); otherwise this binds a real
/// `IrohTransport` that can dial both Online relay tickets and Direct tickets.
pub(crate) fn create_client_link(runtime: &MpRuntime) -> Result<ClientLink, String> {
    #[cfg(debug_assertions)]
    if env::var("130R_MP_TEST").ok().as_deref() == Some("client") {
        return test_net::client_link();
    }
    let relay_url = std::env::var(RELAY_URL_ENV).ok();
    let config = client_transport_config(relay_url.as_deref())?;
    let config = relay_only_probe_config(config, relay_only_hook_enabled());
    let transport = runtime
        .block_on(IrohTransport::bind_client(config))
        .map_err(|err| bind_error(&err))?;
    Ok(ClientLink {
        transport: Box::new(transport),
        paths: PathReporter::real(),
    })
}

/// Host endpoint config from the setup Connection row and the optional custom
/// relay URL. Direct ignores the relay URL because relays are off.
fn host_transport_config(
    connection: HostConnection,
    relay_url: Option<&str>,
) -> Result<TransportConfig, String> {
    let relay = match connection {
        HostConnection::Direct => RelayChoice::Direct,
        HostConnection::Online => match non_empty(relay_url) {
            Some(url) => RelayChoice::custom(url).map_err(|_| invalid_relay_url())?,
            None => RelayChoice::Public,
        },
    };
    Ok(TransportConfig {
        relay,
        bind_addr: None,
    })
}

/// Client endpoint config: N0 public defaults, or the custom relay URL so a
/// hosted game behind a self-hosted relay can be joined with the same env.
fn client_transport_config(relay_url: Option<&str>) -> Result<TransportConfig, String> {
    let relay = match non_empty(relay_url) {
        Some(url) => RelayChoice::custom(url).map_err(|_| invalid_relay_url())?,
        None => RelayChoice::Public,
    };
    Ok(TransportConfig {
        relay,
        bind_addr: None,
    })
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn invalid_relay_url() -> String {
    format!("{RELAY_URL_ENV} is not a valid relay URL (expected https://host).")
}

fn bind_error(err: &NetError) -> String {
    format!("Could not open the multiplayer connection: {err}. Check your network and try again.")
}

fn join_error(connection: HostConnection, err: &NetError) -> String {
    match (err, connection) {
        (NetError::Timeout, HostConnection::Online) => format!(
            "No relay answered within {} s. Check your internet connection, or pick Direct (LAN or VPN).",
            JOIN_INFO_TIMEOUT.as_secs()
        ),
        (NetError::Timeout, HostConnection::Direct) => {
            "The direct endpoint did not become ready. Check your network and try again."
                .to_string()
        }
        _ => {
            format!("Could not prepare the lobby ticket: {err}. Check your network and try again.")
        }
    }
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

/// OSC 52 clipboard sequence for the exact ticket:
/// `ESC ] 52 ; c ; <base64(ticket)> BEL`.
pub(crate) fn ticket_clipboard_sequence(ticket: &str) -> String {
    format!("\x1b]52;c;{}\x07", BASE64.encode(ticket.as_bytes()))
}

/// True only on macOS Terminal.app, which ignores OSC 52 and needs `pbcopy`.
fn needs_pbcopy(macos: bool, term_program: Option<&str>) -> bool {
    macos && term_program == Some("Apple_Terminal")
}

/// Combines the OSC 52 write and the optional Terminal.app `pbcopy` result.
/// The copy succeeds when the applicable path succeeds; on Terminal.app a
/// `pbcopy` failure is an error because the terminal ignores OSC 52.
fn combine_copy_results(
    osc: Result<(), String>,
    fallback: Option<Result<(), String>>,
) -> Result<(), String> {
    match fallback {
        Some(Ok(())) => Ok(()),
        Some(Err(fallback_err)) => Err(match osc {
            Ok(()) => fallback_err,
            Err(osc_err) => format!("{osc_err}; {fallback_err}"),
        }),
        None => osc,
    }
}

fn write_osc52(sequence: &str) -> Result<(), String> {
    let mut out = io::stdout().lock();
    out.write_all(sequence.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|err| format!("terminal clipboard write failed: {err}"))
}

fn pbcopy(ticket: &str) -> Result<(), String> {
    let mut child = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("pbcopy could not start: {err}"))?;
    let write_result = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(ticket.as_bytes()),
        None => Ok(()),
    };
    let status = child
        .wait()
        .map_err(|err| format!("pbcopy did not finish: {err}"))?;
    write_result.map_err(|err| format!("pbcopy could not read the ticket: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("pbcopy exited with {status}"))
    }
}

/// Copies the exact unwrapped ticket to the terminal clipboard through
/// OSC 52. On macOS Terminal.app, which ignores OSC 52, the ticket is also
/// piped to `pbcopy`; other terminals and tests never call `pbcopy`.
pub(crate) fn copy_ticket(ticket: &str) -> Result<(), String> {
    let osc = write_osc52(&ticket_clipboard_sequence(ticket));
    let term_program = env::var("TERM_PROGRAM").ok();
    let fallback =
        needs_pbcopy(cfg!(target_os = "macos"), term_program.as_deref()).then(|| pbcopy(ticket));
    combine_copy_results(osc, fallback)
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
/// `130R_MP_FAST_START_LEAD_M` overrides the 20 m lead (for slow CI setups).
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
        let lead_m = env::var("130R_MP_FAST_START_LEAD_M")
            .ok()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(20.0);
        let line = race.track().length_m() - lead_m;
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
            paths: PathReporter::simulated(test_path()),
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
            paths: PathReporter::simulated(test_path()),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset, SteeringCalibration};
    use engine::log::TrackId;
    use engine::race::{RaceDistance, RaceSnapshot};
    use net::{
        ByeReason, ClientConfig, ClientPhase, ClientSession, HostConfig, HostInputDelay, HostPhase,
        HostSession, LobbyConfig, PathInfo, RelayChoice,
    };

    use super::{
        ClientLink, HostConnection, HostLink, LinkPath, LinkTag, MpRuntime, RELAY_URL_ENV,
        app_host_config, client_transport_config, combine_copy_results, create_client_link,
        create_host_link, host_transport_config, needs_pbcopy, path_kind, relay_only_probe_config,
        ticket_clipboard_sequence,
    };
    use crate::session_ui::load_track;

    fn path_info(is_relay: bool, rtt_ms: u64) -> PathInfo {
        PathInfo {
            is_relay,
            is_selected: true,
            rtt: Duration::from_millis(rtt_ms),
        }
    }

    #[test]
    fn ticket_clipboard_sequence_frames_exact_ticket_as_osc52_base64() {
        let sequence = ticket_clipboard_sequence("inmem:130");
        assert_eq!(sequence, "\x1b]52;c;aW5tZW06MTMw\x07");
        let payload = sequence
            .strip_prefix("\x1b]52;c;")
            .and_then(|rest| rest.strip_suffix("\x07"))
            .expect("OSC 52 prefix and BEL suffix");
        assert_eq!(
            BASE64.decode(payload).expect("base64 payload"),
            b"inmem:130"
        );
    }

    #[test]
    fn ticket_clipboard_sequence_round_trips_a_long_ticket_on_one_line() {
        let ticket = format!("endpoint-{}-TAIL", "a".repeat(240));
        let sequence = ticket_clipboard_sequence(&ticket);
        let payload = sequence
            .strip_prefix("\x1b]52;c;")
            .and_then(|rest| rest.strip_suffix("\x07"))
            .expect("OSC 52 prefix and BEL suffix");
        assert!(!payload.contains('\n') && !payload.contains('\r'));
        assert_eq!(
            BASE64.decode(payload).expect("base64 payload"),
            ticket.as_bytes()
        );
    }

    #[test]
    fn pbcopy_fallback_is_used_only_for_apple_terminal_on_macos() {
        assert!(needs_pbcopy(true, Some("Apple_Terminal")));
        assert!(!needs_pbcopy(true, Some("ghostty")));
        assert!(!needs_pbcopy(true, Some("apple_terminal")));
        assert!(!needs_pbcopy(true, None));
        assert!(!needs_pbcopy(false, Some("Apple_Terminal")));
    }

    #[test]
    fn copy_result_reports_only_a_failed_applicable_clipboard_path() {
        assert!(combine_copy_results(Ok(()), None).is_ok());
        assert_eq!(
            combine_copy_results(Err("osc failed".to_string()), None).unwrap_err(),
            "osc failed"
        );
        assert!(combine_copy_results(Err("osc failed".to_string()), Some(Ok(()))).is_ok());
        assert_eq!(
            combine_copy_results(Ok(()), Some(Err("pbcopy failed".to_string()))).unwrap_err(),
            "pbcopy failed"
        );
        assert_eq!(
            combine_copy_results(
                Err("osc failed".to_string()),
                Some(Err("pbcopy failed".to_string()))
            )
            .unwrap_err(),
            "osc failed; pbcopy failed"
        );
    }

    #[test]
    fn path_kind_maps_selected_iroh_path_to_direct_or_relayed() {
        assert_eq!(path_kind(path_info(false, 3)), LinkPath::Direct);
        assert_eq!(path_kind(path_info(true, 190)), LinkPath::Relayed);
        assert_eq!(LinkPath::Direct.label(), "Direct");
        assert_eq!(LinkPath::Relayed.label(), "Relayed");
    }

    #[test]
    fn link_tag_shows_path_with_rtt_and_falls_back_to_rtt_only() {
        let direct = LinkTag {
            path: Some(LinkPath::Direct),
            rtt_ms: Some(8),
        };
        assert_eq!(direct.text().as_deref(), Some("DIRECT 8 ms"));
        let relayed = LinkTag {
            path: Some(LinkPath::Relayed),
            rtt_ms: Some(41),
        };
        assert_eq!(relayed.text().as_deref(), Some("RELAY 41 ms"));
        let waiting = LinkTag {
            path: Some(LinkPath::Direct),
            rtt_ms: None,
        };
        assert_eq!(waiting.text().as_deref(), Some("DIRECT -- ms"));
        let rtt_only = LinkTag {
            path: None,
            rtt_ms: Some(12),
        };
        assert_eq!(rtt_only.text().as_deref(), Some("12 ms"));
        let nothing = LinkTag {
            path: None,
            rtt_ms: None,
        };
        assert_eq!(nothing.text(), None);
    }

    #[test]
    fn app_host_config_uses_profile_car_defaults_and_auto_host_delay() {
        let setup = LobbyConfig {
            circuit: TrackId::Monza,
            distance: RaceDistance::Short,
            weather: WeatherPreset::Dry,
        };
        let config = app_host_config(monza().unwrap(), setup, "Host".to_string(), 6, 130);
        assert_eq!(config.name, "Host");
        assert_eq!(config.team, 6);
        assert_eq!(config.preset, Preset::Beginner);
        assert_eq!(config.calibration, SteeringCalibration::X);
        assert_eq!(config.compound, Compound::Medium);
        assert_eq!(config.setup, setup);
        assert_eq!(config.seed, 130);
        assert_eq!(config.host_input_delay, HostInputDelay::Auto);
    }

    #[test]
    fn connection_choices_select_public_direct_and_custom_relay_configs() {
        let online = host_transport_config(HostConnection::Online, None).unwrap();
        assert_eq!(online.relay, RelayChoice::Public);
        assert_eq!(online.bind_addr, None);

        let direct =
            host_transport_config(HostConnection::Direct, Some("https://relay.example.test"))
                .unwrap();
        assert_eq!(direct.relay, RelayChoice::Direct);

        let custom =
            host_transport_config(HostConnection::Online, Some(" https://relay.example.test "))
                .unwrap();
        assert_eq!(
            custom.relay,
            RelayChoice::custom("https://relay.example.test").unwrap()
        );
        let blank = host_transport_config(HostConnection::Online, Some("   ")).unwrap();
        assert_eq!(blank.relay, RelayChoice::Public);

        let host_error =
            host_transport_config(HostConnection::Online, Some("not a relay")).unwrap_err();
        assert!(host_error.contains(RELAY_URL_ENV), "message: {host_error}");

        let client_public = client_transport_config(None).unwrap();
        assert_eq!(client_public.relay, RelayChoice::Public);
        let client_custom = client_transport_config(Some("https://relay.example.test")).unwrap();
        assert!(matches!(
            client_custom.relay,
            RelayChoice::Custom(ref urls) if urls.len() == 1
        ));
        let client_error = client_transport_config(Some("not a relay")).unwrap_err();
        assert!(
            client_error.contains(RELAY_URL_ENV),
            "message: {client_error}"
        );
    }

    fn throttle() -> ActionState {
        ActionState::default().with(ActionState::THROTTLE, true)
    }

    /// Debug-only engine diagnostic setup for the real-transport probes: final
    /// lap, lights skipped, both human cars 20 m and 28 m before the line at
    /// 30 m/s so the race finishes in about a second.
    #[cfg(debug_assertions)]
    fn fast_start(host: &mut HostSession) -> Result<(), String> {
        let race = host
            .debug_race_mut()
            .ok_or("the live race is missing after Start")?;
        race.start_on_final_lap();
        race.skip_start_sequence();
        let line = race.track().length_m() - 20.0;
        race.place_human(0, line, 0.0, 0.0, 30.0, 4);
        race.place_human(1, line - 8.0, 0.0, 0.0, 30.0, 4);
        Ok(())
    }

    #[test]
    fn relay_only_probe_hook_switches_only_public_relay_configs() {
        let public = host_transport_config(HostConnection::Online, None).unwrap();
        let forced = relay_only_probe_config(public, true);
        assert_eq!(forced.relay, RelayChoice::RelayOnly);

        let public = host_transport_config(HostConnection::Online, None).unwrap();
        assert_eq!(
            relay_only_probe_config(public, false).relay,
            RelayChoice::Public
        );

        let direct = host_transport_config(HostConnection::Direct, None).unwrap();
        assert_eq!(
            relay_only_probe_config(direct, true).relay,
            RelayChoice::Direct
        );

        let custom =
            host_transport_config(HostConnection::Online, Some("https://relay.example.test"))
                .unwrap();
        assert!(matches!(
            relay_only_probe_config(custom, true).relay,
            RelayChoice::Custom(_)
        ));
    }

    fn monza() -> Result<engine::track::TrackGeometry, String> {
        load_track(TrackId::Monza)
    }

    /// Timings and final state from one real-transport host + client run.
    #[derive(Debug)]
    struct RealFlow {
        ticket_len: usize,
        bind: Duration,
        joined: Duration,
        started: Duration,
        finished: Duration,
        total: Duration,
        shutdown: Duration,
        host_path: Option<LinkPath>,
        client_path: Option<LinkPath>,
        tag: Option<String>,
        host_snapshot: Option<RaceSnapshot>,
        client_snapshot: Option<RaceSnapshot>,
    }

    /// Drives one real iroh host and one real iroh client through the same
    /// `create_host_link`/`create_client_link` seam the CLI uses: lobby, ready,
    /// fast-started final-lap race and final snapshots, then leave + shutdown.
    fn run_real_flow(connection: HostConnection, timeout: Duration) -> Result<RealFlow, String> {
        let started = Instant::now();
        let runtime = MpRuntime::new()?;
        let HostLink {
            transport: host_transport,
            ticket,
            paths: host_paths,
        } = create_host_link(&runtime, connection)?;
        let ticket_len = ticket.len();
        if !ticket.starts_with("endpoint") {
            return Err("a real host ticket starts with `endpoint`".to_string());
        }
        let bind = started.elapsed();

        let track = monza()?;
        let setup = LobbyConfig {
            circuit: TrackId::Monza,
            distance: RaceDistance::Short,
            weather: WeatherPreset::Dry,
        };
        let mut host_config = HostConfig::new(track, setup, "Host", 130);
        host_config.preset = Preset::Beginner;
        host_config.calibration = SteeringCalibration::X;
        host_config.compound = Compound::Medium;
        host_config.start_lead_ticks = net::host::MIN_START_LEAD_TICKS;
        let mut host =
            HostSession::new(host_transport, host_config).map_err(|err| err.to_string())?;

        let ClientLink {
            transport: client_transport,
            paths: client_paths,
        } = create_client_link(&runtime)?;
        let mut client_config = ClientConfig::new(ticket, "Guest");
        client_config.team = 4;
        client_config.preset = Preset::Beginner;
        client_config.calibration = SteeringCalibration::X;
        client_config.compound = Compound::Medium;
        let mut client =
            ClientSession::new(client_transport, client_config).map_err(|err| err.to_string())?;

        let clock = Instant::now();
        let mut ready_sent = false;
        let mut race_started = false;
        let mut joined = None;
        let mut start_at = None;
        let mut finish_at = None;
        let mut host_path = None;
        let mut client_path = None;
        let mut failure = None;
        loop {
            let now = clock.elapsed();
            let host_racing = host.phase() == HostPhase::Racing;
            let _ = host.poll(now, || {
                if host_racing {
                    throttle()
                } else {
                    ActionState::default()
                }
            });
            let client_racing = client.phase() == ClientPhase::Racing;
            let _ = client.poll(now, || {
                if client_racing {
                    throttle()
                } else {
                    ActionState::default()
                }
            });
            if joined.is_none() && client.phase() == ClientPhase::Lobby {
                joined = Some(started.elapsed());
            }
            host_path = host_path.or_else(|| host_paths.host_path(&host, 1));
            client_path = client_path.or_else(|| client_paths.client_path(&client));
            if !ready_sent && client.phase() == ClientPhase::Lobby && client.lobby().is_some() {
                client.set_ready(now, true).map_err(|err| err.to_string())?;
                ready_sent = true;
            }
            if !race_started && host.can_start() {
                host.start_race(now).map_err(|err| err.to_string())?;
                #[cfg(debug_assertions)]
                fast_start(&mut host)?;
                race_started = true;
                start_at = Some(started.elapsed());
            }
            if host.final_snapshot().is_some() && client.result().is_some() {
                finish_at = Some(started.elapsed());
                break;
            }
            if now > timeout {
                failure = Some(format!(
                    "timed out after {timeout:?}: host phase {:?}, client phase {:?}, ready sent {ready_sent}, started {race_started}",
                    host.phase(),
                    client.phase()
                ));
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        let host_snapshot = host.final_snapshot().cloned();
        let client_snapshot = client.result().cloned();
        let tag = LinkTag {
            path: client_path,
            rtt_ms: client.rtt_ms(),
        }
        .text();
        let leave_now = clock.elapsed();
        host.leave(leave_now);
        client.leave(leave_now, ByeReason::Leaving);
        drop(client);
        drop(host);
        let shutdown_started = Instant::now();
        runtime.shutdown();
        let shutdown = shutdown_started.elapsed();
        if let Some(message) = failure {
            return Err(message);
        }
        Ok(RealFlow {
            ticket_len,
            bind,
            joined: joined.ok_or("client never reached the lobby")?,
            started: start_at.ok_or("host never started the race")?,
            finished: finish_at.ok_or("race never finished on both ends")?,
            total: started.elapsed(),
            shutdown,
            host_path,
            client_path,
            tag,
            host_snapshot,
            client_snapshot,
        })
    }

    /// Real-transport Direct flow on this machine (UDP loopback/all
    /// interfaces, relays disabled). Ignored and env-gated like the net probes:
    /// run with `130R_NET_PROBE=1`.
    #[test]
    #[ignore = "opens real UDP sockets; run with 130R_NET_PROBE=1"]
    fn real_transport_direct_lobby_race_results_and_path_tags() {
        if std::env::var("130R_NET_PROBE").ok().as_deref() != Some("1") {
            return;
        }
        if !cfg!(debug_assertions) {
            eprintln!("real transport CLI probe needs a debug build for the fast-start hook");
            return;
        }
        let flow = run_real_flow(HostConnection::Direct, Duration::from_secs(20))
            .expect("real Direct transport flow finishes");
        let host_final = flow.host_snapshot.expect("host final snapshot");
        let client_final = flow.client_snapshot.expect("client final snapshot");
        assert_eq!(
            host_final.order, client_final.order,
            "host and client agree on the order"
        );
        assert_eq!(host_final.cars.len(), 2);
        assert_eq!(client_final.cars.len(), 2);
        assert_eq!(
            flow.host_path,
            Some(LinkPath::Direct),
            "host sees a direct path"
        );
        assert_eq!(
            flow.client_path,
            Some(LinkPath::Direct),
            "client sees a direct path"
        );
        let tag = flow.tag.expect("client link tag text");
        assert!(tag.starts_with("DIRECT "), "client HUD tag: {tag}");
        eprintln!(
            "real transport Direct: ticket {} chars, bind+ticket {:.1} ms, join {:.1} ms, start {:.1} ms, finish {:.1} ms, shutdown {:.1} ms, total {:.1} ms, tag {tag}",
            flow.ticket_len,
            flow.bind.as_secs_f64() * 1000.0,
            flow.joined.as_secs_f64() * 1000.0,
            flow.started.as_secs_f64() * 1000.0,
            flow.finished.as_secs_f64() * 1000.0,
            flow.shutdown.as_secs_f64() * 1000.0,
            flow.total.as_secs_f64() * 1000.0,
        );
    }

    /// Real-transport Online (N0 public relay + direct preferred) flow. Needs
    /// internet access to the N0 relays; ignored and env-gated like the net
    /// probes: run with `130R_NET_PROBE=1`.
    #[test]
    #[ignore = "opens real UDP sockets and contacts N0 relays; run with 130R_NET_PROBE=1"]
    fn real_transport_online_n0_lobby_race_results_and_path_tags() {
        if std::env::var("130R_NET_PROBE").ok().as_deref() != Some("1") {
            return;
        }
        if !cfg!(debug_assertions) {
            eprintln!("real transport CLI probe needs a debug build for the fast-start hook");
            return;
        }
        let flow = run_real_flow(HostConnection::Online, Duration::from_secs(30))
            .expect("real Online transport flow finishes");
        let host_final = flow.host_snapshot.expect("host final snapshot");
        let client_final = flow.client_snapshot.expect("client final snapshot");
        assert_eq!(
            host_final.order, client_final.order,
            "host and client agree on the order"
        );
        assert_eq!(host_final.cars.len(), 2);
        assert_eq!(client_final.cars.len(), 2);
        assert!(
            flow.host_path.is_some() && flow.client_path.is_some(),
            "both ends report the selected path once connected"
        );
        assert_eq!(
            flow.host_path, flow.client_path,
            "both ends select the same path kind"
        );
        let tag = flow.tag.expect("client link tag text");
        assert!(
            tag.starts_with("DIRECT ") || tag.starts_with("RELAY "),
            "client HUD tag: {tag}"
        );
        eprintln!(
            "real transport Online: ticket {} chars, bind+ticket {:.1} ms, join {:.1} ms, start {:.1} ms, finish {:.1} ms, shutdown {:.1} ms, total {:.1} ms, path {:?}, tag {tag}",
            flow.ticket_len,
            flow.bind.as_secs_f64() * 1000.0,
            flow.joined.as_secs_f64() * 1000.0,
            flow.started.as_secs_f64() * 1000.0,
            flow.finished.as_secs_f64() * 1000.0,
            flow.shutdown.as_secs_f64() * 1000.0,
            flow.total.as_secs_f64() * 1000.0,
            flow.client_path,
        );
    }
}
