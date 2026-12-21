//! Shared frame source for the Textmode and 3D race loops.
//!
//! Both renderers read the same [`RaceSource`]: a local `RaceSession` stepped
//! by the existing 500 Hz accumulator (Quick Race, Grand Prix, Career races),
//! the host's `HostSession` (pumped once per rendered frame) or a client's
//! `ClientSession` (sampled inputs and snapshot buffer read on the render
//! clock). The Textmode loop and the 3D view loop keep their own rendering,
//! camera, presenter and animation code; they only share where frames come
//! from.

use std::time::Duration;

use engine::input::ActionState;
use engine::race::{RaceSession, RaceSnapshot};
use engine::sim::TickAccumulator;
use net::{
    ByeReason, ClientEvent, ClientPhase, ClientSession, HostPhase, HostSession, SnapshotFrame,
};

use crate::multiplayer::{LinkTag, PathReporter, bye_reason_text};

/// Why a live client stopped without results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveDisconnect {
    /// No snapshot arrived for the host-lost timeout (about 3 s).
    HostLost,
    /// The host sent `Bye` (host left, kicked, ...).
    HostClosed(ByeReason),
    /// The transport connection dropped.
    ConnectionLost,
}

impl LiveDisconnect {
    /// Clear message shown on the main menu when a live race ends this way.
    pub(crate) fn message(self) -> String {
        match self {
            Self::HostLost => "Host lost. Connection closed.".to_string(),
            Self::HostClosed(ByeReason::HostLeft) => "The host closed the race.".to_string(),
            Self::HostClosed(reason) => bye_reason_text(reason).to_string(),
            Self::ConnectionLost => "Connection lost.".to_string(),
        }
    }
}

struct LocalRace {
    race: RaceSession,
    accumulator: TickAccumulator,
    prev: RaceSnapshot,
    current: RaceSnapshot,
}

struct HostRace {
    host: HostSession,
    paths: Box<dyn PathReporter>,
}

struct ClientRace {
    client: ClientSession,
    paths: Box<dyn PathReporter>,
    disconnect: Option<LiveDisconnect>,
}

enum Backend {
    Local(Box<LocalRace>),
    Host(Box<HostRace>),
    Client(Box<ClientRace>),
}

/// The race frame source shared by the Textmode and 3D view loops.
pub(crate) struct RaceSource {
    backend: Backend,
}

impl RaceSource {
    /// Local source: steps a `RaceSession` with the 500 Hz accumulator and no
    /// network pump (Quick Race, Grand Prix, Career).
    pub(crate) fn local(race: RaceSession) -> Self {
        let current = race.snapshot();
        let prev = current.clone();
        Self {
            backend: Backend::Local(Box::new(LocalRace {
                race,
                accumulator: TickAccumulator::new(),
                prev,
                current,
            })),
        }
    }

    /// Host source: pumps the authoritative `HostSession` once per frame.
    pub(crate) fn host(host: HostSession, paths: Box<dyn PathReporter>) -> Self {
        Self {
            backend: Backend::Host(Box::new(HostRace { host, paths })),
        }
    }

    /// Client source: samples local inputs into the `ClientSession` and reads
    /// its snapshot buffer on the render clock.
    pub(crate) fn client(client: ClientSession, paths: Box<dyn PathReporter>) -> Self {
        Self {
            backend: Backend::Client(Box::new(ClientRace {
                client,
                paths,
                disconnect: None,
            })),
        }
    }

    /// True for host and client live races; false for a local race.
    pub(crate) fn is_live(&self) -> bool {
        !matches!(self.backend, Backend::Local(_))
    }

    /// Advances the source to `now`: local ticks come from `elapsed_ns` and
    /// call `sampler` once per 500 Hz tick; host and client loops pass the
    /// monotonic clock to the net layer, which calls `sampler` at its fixed
    /// input-sampling boundaries. Returns true when a local snapshot changed.
    pub(crate) fn step(
        &mut self,
        now: Duration,
        elapsed_ns: u64,
        sampler: &mut dyn FnMut() -> ActionState,
    ) -> bool {
        match &mut self.backend {
            Backend::Local(local) => {
                let due = local.accumulator.frame(elapsed_ns);
                for _ in 0..due {
                    let actions = sampler();
                    local.race.tick(actions);
                }
                if due > 0 {
                    let next = local.race.snapshot();
                    local.prev = std::mem::replace(&mut local.current, next);
                    true
                } else {
                    false
                }
            }
            Backend::Host(host) => {
                let _ = host.host.poll(now, sampler);
                false
            }
            Backend::Client(client) => {
                let events = client.client.poll(now, sampler);
                for event in events {
                    if client.disconnect.is_some() {
                        break;
                    }
                    match event {
                        ClientEvent::HostLost => {
                            client.disconnect = Some(LiveDisconnect::HostLost);
                        }
                        ClientEvent::Bye(reason) => {
                            client.disconnect = Some(LiveDisconnect::HostClosed(reason));
                        }
                        ClientEvent::Disconnected => {
                            client.disconnect = Some(LiveDisconnect::ConnectionLost);
                        }
                        _ => {}
                    }
                }
                if client.disconnect.is_none() && client.client.phase() == ClientPhase::Lost {
                    client.disconnect = Some(LiveDisconnect::HostLost);
                }
                false
            }
        }
    }

    /// Interpolated frame `(prev, current, alpha)` at `now` for the renderer.
    /// `paused` freezes the local blend factor at 0.0; live sources never
    /// pause, so they ignore it.
    pub(crate) fn frame(&self, now: Duration, paused: bool) -> Option<SnapshotFrame<'_>> {
        match &self.backend {
            Backend::Local(local) => Some(SnapshotFrame {
                prev: &local.prev,
                current: &local.current,
                alpha: if paused {
                    0.0
                } else {
                    local.accumulator.alpha()
                },
            }),
            Backend::Host(host) => host.host.frame(now),
            Backend::Client(client) => client.client.frame(now),
        }
    }

    /// True when the race has ended and a final classification snapshot is
    /// available.
    pub(crate) fn is_finished(&self) -> bool {
        match &self.backend {
            Backend::Local(local) => local.current.phase.is_finished(),
            Backend::Host(host) => {
                host.host.final_snapshot().is_some()
                    || matches!(host.host.phase(), HostPhase::Finished)
            }
            Backend::Client(client) => {
                client.client.result().is_some() || client.client.phase() == ClientPhase::Finished
            }
        }
    }

    /// Authoritative final classification snapshot once finished.
    pub(crate) fn final_snapshot(&self) -> Option<&RaceSnapshot> {
        match &self.backend {
            Backend::Local(local) => local.current.phase.is_finished().then_some(&local.current),
            Backend::Host(host) => host.host.final_snapshot(),
            Backend::Client(client) => client.client.result(),
        }
    }

    /// Set when the client lost the host or the connection during the race.
    pub(crate) fn disconnect(&self) -> Option<LiveDisconnect> {
        match &self.backend {
            Backend::Client(client) => client.disconnect,
            Backend::Local(_) | Backend::Host(_) => None,
        }
    }

    /// Own-car prediction counters for a remote client source, or `None` for
    /// local/host sources and clients without prediction enabled.
    #[cfg(test)]
    pub(crate) fn prediction_stats(&self) -> Option<net::PredictionStats> {
        match &self.backend {
            Backend::Client(client) => client.client.prediction_stats(),
            Backend::Local(_) | Backend::Host(_) => None,
        }
    }

    /// Leaves a live session: the host sends `Bye { HostLeft }` and closes
    /// every connection; the client withdraws (its seat becomes DNF on the
    /// host). Local sources ignore it.
    pub(crate) fn leave(&mut self, now: Duration) {
        match &mut self.backend {
            Backend::Local(_) => {}
            Backend::Host(host) => host.host.leave(now),
            Backend::Client(client) => client.client.leave(now, ByeReason::Leaving),
        }
    }

    /// `DIRECT 8 ms` / `RELAY 41 ms` tag for the live HUD, or `None` for a
    /// local race or before any RTT is known. The host shows the highest
    /// client ping in its lobby; the client shows its own link.
    pub(crate) fn link_tag(&self) -> Option<String> {
        match &self.backend {
            Backend::Local(_) => None,
            Backend::Host(host) => {
                let lobby = host.host.lobby();
                let slowest = lobby
                    .players
                    .iter()
                    .skip(1)
                    .filter(|player| player.connected)
                    .filter_map(|player| player.ping_ms.map(|ms| (ms, player.seat)))
                    .max_by_key(|&(ms, _)| ms);
                slowest.and_then(|(ms, seat)| {
                    LinkTag {
                        path: host.paths.path_for(Some(seat)),
                        rtt_ms: Some(u32::from(ms)),
                    }
                    .text()
                })
            }
            Backend::Client(client) => LinkTag {
                path: client.paths.path_for(None),
                rtt_ms: client.client.rtt_ms(),
            }
            .text(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset};
    use engine::log::TrackId;
    use engine::race::{RaceConfig, RaceDistance, RaceSession};
    use engine::sim::TickAccumulator;
    use net::{
        ClientConfig, ClientPhase, ClientSession, HostConfig, HostSession, InMemoryNetwork,
        LobbyConfig, NetworkProfile,
    };

    use super::{LiveDisconnect, RaceSource};
    use crate::multiplayer::{LinkPath, PathReporter};
    use crate::session_ui::load_track;

    struct TestPaths {
        path: Option<LinkPath>,
    }

    impl PathReporter for TestPaths {
        fn path_for(&self, _seat: Option<u8>) -> Option<LinkPath> {
            self.path
        }
    }

    fn monza() -> engine::track::TrackGeometry {
        load_track(TrackId::Monza).expect("Monza pack loads")
    }

    fn throttle() -> ActionState {
        ActionState::default().with(ActionState::THROTTLE, true)
    }

    fn race_config() -> RaceConfig {
        RaceConfig {
            preset: Preset::Beginner,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
            distance: RaceDistance::Short,
            team: 0,
            ..RaceConfig::default()
        }
    }

    /// Host and client sessions on the in-memory network, joined and (when
    /// `start` is true) started with a 64 ms lead and a fast final-lap setup.
    fn joined_pair(start: bool) -> (HostSession, ClientSession, Duration) {
        let track = monza();
        let network = InMemoryNetwork::new();
        let (host_transport, ticket) = network.host(130);
        let setup = LobbyConfig {
            circuit: TrackId::Monza,
            distance: RaceDistance::Short,
            weather: WeatherPreset::Dry,
        };
        let mut host_config = HostConfig::new(track, setup, "Host", 130);
        host_config.preset = Preset::Beginner;
        host_config.start_lead_ticks = 32;
        let mut host =
            HostSession::new(Box::new(host_transport), host_config).expect("host session builds");
        let mut client_config = ClientConfig::new(ticket, "Guest");
        client_config.preset = Preset::Beginner;
        client_config.team = 4;
        let client_transport = network.client(NetworkProfile::clean(), 200);
        let mut client = ClientSession::new(Box::new(client_transport), client_config)
            .expect("client session builds");
        let mut now = Duration::ZERO;
        for _ in 0..200 {
            let _ = host.poll(now, ActionState::default);
            let _ = client.poll(now, ActionState::default);
            if client.phase() == ClientPhase::Lobby && host.lobby().players.len() == 2 {
                client.set_ready(now, true).expect("client readies");
                for _ in 0..10 {
                    now += Duration::from_millis(10);
                    let _ = host.poll(now, ActionState::default);
                    let _ = client.poll(now, ActionState::default);
                    if host.can_start() {
                        break;
                    }
                }
                break;
            }
            now += Duration::from_millis(10);
        }
        assert!(host.can_start(), "the host may start the live race");
        if start {
            host.start_race(now).expect("host starts the live race");
            #[cfg(debug_assertions)]
            if let Some(race) = host.debug_race_mut() {
                race.start_on_final_lap();
                race.skip_start_sequence();
                let line = race.track().length_m() - 20.0;
                race.place_human(0, line, 0.0, 0.0, 30.0, 4);
                race.place_human(1, line - 8.0, 0.0, 0.0, 30.0, 4);
            }
            for _ in 0..4 {
                now += Duration::from_millis(4);
                let _ = host.poll(now, throttle);
                let _ = client.poll(now, throttle);
            }
        }
        (host, client, now)
    }

    #[test]
    fn local_source_steps_the_session_like_a_direct_race_session() {
        let track = monza();
        let config = race_config();
        let mut direct = RaceSession::new(track.clone(), config);
        let mut source = RaceSource::local(RaceSession::new(track, config));
        assert!(!source.is_live());
        let mut direct_accumulator = TickAccumulator::new();
        let mut calls = 0usize;
        let frame_ns = 16_000_000u64;
        for frame_index in 0..180u64 {
            let due = direct_accumulator.frame(frame_ns);
            for _ in 0..due {
                direct.tick(throttle());
            }
            let mut sampler = || -> ActionState {
                calls += 1;
                throttle()
            };
            let now = Duration::from_nanos(frame_index * frame_ns);
            let changed = source.step(now, frame_ns, &mut sampler);
            assert_eq!(changed, due > 0, "frame {frame_index} changed");
            let view = source.frame(now, false).expect("local frame");
            let snapshot = direct.snapshot();
            assert_eq!(view.current.tick, snapshot.tick);
            assert_eq!(view.current.phase, snapshot.phase);
            assert!(
                (view.alpha - direct_accumulator.alpha()).abs() < 1e-12,
                "blend factor matches the accumulator"
            );
        }
        assert!(calls > 0, "local source sampled input each tick");
        assert_eq!(
            source
                .frame(Duration::ZERO, false)
                .expect("local frame")
                .current
                .tick,
            direct.snapshot().tick
        );
        let paused = source.frame(Duration::ZERO, true).expect("paused frame");
        assert_eq!(paused.alpha, 0.0, "paused frames freeze the blend factor");
    }

    #[test]
    fn host_source_pumps_the_host_and_samples_host_input_at_the_fixed_rate() {
        let (host, mut client, mut now) = joined_pair(true);
        let mut source = RaceSource::host(
            host,
            Box::new(TestPaths {
                path: Some(LinkPath::Direct),
            }),
        );
        assert!(source.is_live());
        let frame = Duration::from_millis(16);
        let mut host_calls = 0usize;
        let mut frames = 0usize;
        let mut saw_interpolated = false;
        for _ in 0..120 {
            now += frame;
            let mut sampler = || -> ActionState {
                host_calls += 1;
                throttle()
            };
            source.step(now, 0, &mut sampler);
            let _ = client.poll(now, throttle);
            frames += 1;
            if let Some(view) = source.frame(now, false) {
                assert_eq!(view.current.cars.len(), 2);
                if view.prev.tick != view.current.tick {
                    saw_interpolated = true;
                }
            }
            if source.is_finished() {
                break;
            }
        }
        assert!(source.is_finished(), "fast-start live race finished");
        assert!(saw_interpolated, "host received more than one snapshot");
        // The 64 ms start lead is the only time the race does not sample.
        let racing_s = ((frames * 16) as f64 / 1000.0 - 0.064).max(0.0);
        let expected = racing_s * 125.0;
        assert!(
            (host_calls as f64 - expected).abs() <= 16.0,
            "host sampler ran at the fixed ~125 Hz rate: {host_calls} calls in {racing_s:.2} s of racing (expected ~{expected:.0})"
        );
        let final_snapshot = source.final_snapshot().expect("host final snapshot");
        assert_eq!(final_snapshot.cars.len(), 2);
        assert!(final_snapshot.phase.is_finished());
    }

    #[test]
    fn client_source_interpolates_snapshots_and_samples_inputs_while_host_pumps() {
        let (mut host, client, mut now) = joined_pair(true);
        let mut source = RaceSource::client(
            client,
            Box::new(TestPaths {
                path: Some(LinkPath::Relayed),
            }),
        );
        assert!(source.is_live());
        let frame = Duration::from_millis(16);
        let mut calls = 0usize;
        let mut saw_frame = false;
        for _ in 0..200 {
            now += frame;
            let _ = host.poll(now, throttle);
            let mut sampler = || -> ActionState {
                calls += 1;
                throttle()
            };
            source.step(now, 0, &mut sampler);
            if let Some(view) = source.frame(now, false) {
                saw_frame = true;
                assert_eq!(view.current.cars.len(), 2);
                assert!((0.0..=1.0).contains(&view.alpha));
                let own = view.current.player_car().expect("own car marked");
                assert_eq!(own.index, 1, "client's own seat is seat 1");
            }
            if source.is_finished() {
                break;
            }
        }
        assert!(saw_frame, "client source produced frames");
        assert!(
            calls >= 20,
            "client sampler ran at its fixed input rate, got {calls} calls"
        );
        assert!(source.is_finished(), "client received RaceOver");
        let final_snapshot = source.final_snapshot().expect("client final result");
        assert_eq!(final_snapshot.cars.len(), 2);
        let tag = source.link_tag().expect("client link tag");
        assert!(tag.starts_with("RELAY "), "client HUD tag: {tag}");
    }

    #[test]
    fn client_source_reports_host_lost_after_the_snapshot_timeout() {
        let (mut host, mut client, mut now) = joined_pair(false);
        host.start_race(now).expect("host starts the race");
        // Let the client receive Start and the tick-0 snapshot.
        for _ in 0..20 {
            now += Duration::from_millis(5);
            let _ = host.poll(now, throttle);
            let _ = client.poll(now, throttle);
            if client.phase() == ClientPhase::Racing && client.latest_snapshot().is_some() {
                break;
            }
        }
        assert_eq!(client.phase(), ClientPhase::Racing);
        assert!(client.latest_snapshot().is_some());
        let mut source = RaceSource::client(client, Box::new(TestPaths { path: None }));
        // Stop polling the host: no snapshot arrives for over 3 s.
        let mut samples = 0usize;
        for _ in 0..80 {
            now += Duration::from_millis(50);
            let mut sampler = || -> ActionState {
                samples += 1;
                ActionState::default()
            };
            source.step(now, 0, &mut sampler);
            if source.disconnect().is_some() {
                break;
            }
        }
        assert_eq!(source.disconnect(), Some(LiveDisconnect::HostLost));
        assert!(!source.is_finished(), "host lost is not a race result");
        assert_eq!(
            source.disconnect().expect("disconnect").message(),
            "Host lost. Connection closed."
        );
        assert!(samples > 0, "client kept sampling inputs while waiting");
    }

    #[test]
    fn client_leaving_mid_race_marks_its_seat_dnf_and_the_host_continues() {
        let (host, client, mut now) = joined_pair(true);
        let mut host_source = RaceSource::host(host, Box::new(TestPaths { path: None }));
        let mut client_source = RaceSource::client(client, Box::new(TestPaths { path: None }));
        let frame = Duration::from_millis(16);
        for _ in 0..10 {
            now += frame;
            let mut host_sampler = || throttle();
            let mut client_sampler = || throttle();
            host_source.step(now, 0, &mut host_sampler);
            client_source.step(now, 0, &mut client_sampler);
        }
        assert!(!host_source.is_finished());
        // The client chooses Leave in the leave confirmation: Bye { Leaving }.
        client_source.leave(now);
        let mut finished = false;
        for _ in 0..200 {
            now += frame;
            let mut host_sampler = || throttle();
            host_source.step(now, 0, &mut host_sampler);
            if host_source.is_finished() {
                finished = true;
                break;
            }
        }
        assert!(
            finished,
            "the host race finishes without the departed client"
        );
        let final_snapshot = host_source.final_snapshot().expect("host final snapshot");
        assert_eq!(final_snapshot.cars.len(), 2);
        assert!(
            final_snapshot.cars[1].dnf,
            "the departed client seat is classified DNF"
        );
        assert!(!final_snapshot.cars[0].dnf, "the host car keeps racing");
        assert_eq!(final_snapshot.order.first(), Some(&0));
        assert_eq!(final_snapshot.order.get(1), Some(&1));
    }
}

#[cfg(test)]
mod tests_support {
    use std::time::Duration;

    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset};
    use engine::log::TrackId;
    use engine::race::RaceDistance;
    use engine::track::TrackGeometry;
    use net::{
        ClientConfig, ClientPhase, ClientSession, HostConfig, HostSession, InMemoryNetwork,
        LobbyConfig, NetworkProfile,
    };

    use crate::multiplayer::{LinkPath, PathReporter};
    use crate::session_ui::load_track;

    pub(super) struct NoPaths;

    impl PathReporter for NoPaths {
        fn path_for(&self, _seat: Option<u8>) -> Option<LinkPath> {
            None
        }
    }

    pub(super) fn load_monza() -> TrackGeometry {
        load_track(TrackId::Monza).expect("Monza pack loads")
    }

    pub(super) fn throttle() -> ActionState {
        ActionState::default().with(ActionState::THROTTLE, true)
    }

    /// Host/client pair on the in-memory network, joined and (when `start`)
    /// started on the final lap with both cars rolling 8 m apart.
    pub(super) fn joined_pair(start: bool) -> (HostSession, ClientSession, Duration) {
        let track = load_monza();
        let network = InMemoryNetwork::new();
        let (host_transport, ticket) = network.host(130);
        let setup = LobbyConfig {
            circuit: TrackId::Monza,
            distance: RaceDistance::Short,
            weather: WeatherPreset::Dry,
        };
        let mut host_config = HostConfig::new(track, setup, "Host", 130);
        host_config.preset = Preset::Beginner;
        host_config.start_lead_ticks = 32;
        let mut host =
            HostSession::new(Box::new(host_transport), host_config).expect("host session builds");
        let mut client_config = ClientConfig::new(ticket, "Guest");
        client_config.preset = Preset::Beginner;
        client_config.team = 4;
        client_config.compound = Compound::Medium;
        let client_transport = network.client(NetworkProfile::clean(), 200);
        let mut client = ClientSession::new(Box::new(client_transport), client_config)
            .expect("client session builds");
        let mut now = Duration::ZERO;
        for _ in 0..200 {
            let _ = host.poll(now, ActionState::default);
            let _ = client.poll(now, ActionState::default);
            if client.phase() == ClientPhase::Lobby && host.lobby().players.len() == 2 {
                client.set_ready(now, true).expect("client readies");
                for _ in 0..10 {
                    now += Duration::from_millis(10);
                    let _ = host.poll(now, ActionState::default);
                    let _ = client.poll(now, ActionState::default);
                    if host.can_start() {
                        break;
                    }
                }
                break;
            }
            now += Duration::from_millis(10);
        }
        assert!(host.can_start(), "the host may start the live race");
        if start {
            host.start_race(now).expect("host starts the live race");
            #[cfg(debug_assertions)]
            if let Some(race) = host.debug_race_mut() {
                race.start_on_final_lap();
                race.skip_start_sequence();
                let line = race.track().length_m() - 20.0;
                race.place_human(0, line, 0.0, 0.0, 30.0, 4);
                race.place_human(1, line - 8.0, 0.0, 0.0, 30.0, 4);
            }
            for _ in 0..4 {
                now += Duration::from_millis(4);
                let _ = host.poll(now, throttle);
                let _ = client.poll(now, throttle);
            }
        }
        (host, client, now)
    }
}

#[cfg(test)]
mod prediction_tests {
    use std::time::{Duration, Instant};

    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset};
    use engine::log::TrackId;
    use engine::race::RaceDistance;
    use net::{
        ClientConfig, ClientPhase, ClientSession, HostConfig, HostSession, InMemoryNetwork,
        LobbyConfig, NetworkProfile,
    };

    use super::tests_support::*;
    use super::*;

    fn run_client_frames(
        predicted: bool,
        frames: usize,
        measure_cpu: bool,
    ) -> (Vec<(f64, f64, bool)>, f64, Option<net::PredictionStats>) {
        let frame_dt = Duration::from_millis(16);
        let (mut host, mut client, mut now) = joined_pair(true);
        if predicted {
            client.enable_prediction(load_monza());
        }
        let mut source = RaceSource::client(client, Box::new(NoPaths));
        let mut samples = Vec::new();
        let mut cpu = Duration::ZERO;
        let mut ran = 0usize;
        let mut last_stats = None;
        let mut saw_own_pose_match = true;
        for _ in 0..frames {
            now += frame_dt;
            let _ = host.poll(now, throttle);
            let mut sampler = || throttle();
            let start = Instant::now();
            source.step(now, 0, &mut sampler);
            let frame = source.frame(now, false).map(|frame| {
                (
                    frame.current.player.speed_kmh,
                    frame.current.player_car().expect("own car").speed_kmh,
                )
            });
            if measure_cpu {
                cpu += start.elapsed();
            }
            ran += 1;
            if let Some((player_speed, car_speed)) = frame {
                if (player_speed - car_speed).abs() > 1e-9 {
                    saw_own_pose_match = false;
                }
                let active = source.prediction_stats().is_some_and(|stats| stats.active);
                samples.push((player_speed, car_speed, active));
            }
            if let Some(stats) = source.prediction_stats() {
                last_stats = Some(stats);
            }
            if source.is_finished() {
                break;
            }
        }
        assert!(saw_own_pose_match, "own race-car pose follows the HUD");
        let avg_us = if measure_cpu && ran > 0 {
            cpu.as_secs_f64() * 1e6 / ran as f64
        } else {
            0.0
        };
        (samples, avg_us, last_stats)
    }

    #[test]
    fn client_source_overlays_predicted_own_car_and_hud_then_cleans_up_on_leave() {
        let (baseline, _, _) = run_client_frames(false, 80, false);
        let (predicted, _, _) = run_client_frames(true, 80, false);
        assert!(
            predicted.iter().any(|sample| sample.2),
            "prediction becomes active in the client RaceSource"
        );
        let mut saw_ahead = false;
        for ((pred_speed, _, _), (base_speed, _, _)) in predicted.iter().zip(baseline.iter()) {
            if *pred_speed > *base_speed + 0.05 {
                saw_ahead = true;
            }
        }
        assert!(
            saw_ahead,
            "predicted own car outruns the 100 ms-delayed host snapshot overlay"
        );
        assert!(
            baseline.iter().all(|sample| !sample.2),
            "baseline has no prediction"
        );

        // Leave cleans prediction state.
        let (mut host, mut client, mut now) = joined_pair(true);
        client.enable_prediction(load_monza());
        let mut source = RaceSource::client(client, Box::new(NoPaths));
        let frame_dt = Duration::from_millis(16);
        for _ in 0..12 {
            now += frame_dt;
            let _ = host.poll(now, throttle);
            let mut sampler = || throttle();
            source.step(now, 0, &mut sampler);
        }
        assert!(source.prediction_stats().is_some());
        source.leave(now);
        assert_eq!(source.prediction_stats(), None);
    }

    #[test]
    fn predicted_client_source_host_lost_clears_prediction_state() {
        let (mut host, mut client, mut now) = joined_pair(true);
        client.enable_prediction(load_monza());
        let mut source = RaceSource::client(client, Box::new(NoPaths));
        let frame_dt = Duration::from_millis(16);
        for _ in 0..12 {
            now += frame_dt;
            let _ = host.poll(now, throttle);
            let mut sampler = || throttle();
            source.step(now, 0, &mut sampler);
        }
        assert!(
            source.prediction_stats().is_some_and(|stats| stats.active),
            "prediction active before the host goes silent"
        );
        for _ in 0..260 {
            now += frame_dt;
            let mut sampler = || throttle();
            source.step(now, 0, &mut sampler);
            if source.disconnect().is_some() {
                break;
            }
        }
        assert_eq!(source.disconnect(), Some(LiveDisconnect::HostLost));
        assert_eq!(source.prediction_stats(), None);
    }

    fn normal_pair(predicted: bool) -> (HostSession, ClientSession, Duration) {
        let track = load_monza();
        let network = InMemoryNetwork::new();
        let (host_transport, ticket) = network.host(130);
        let setup = LobbyConfig {
            circuit: TrackId::Monza,
            distance: RaceDistance::Short,
            weather: WeatherPreset::Dry,
        };
        let mut host_config = HostConfig::new(track, setup, "Host", 130);
        host_config.preset = Preset::Beginner;
        host_config.start_lead_ticks = 32;
        let mut host =
            HostSession::new(Box::new(host_transport), host_config).expect("host builds");
        let mut client_config = ClientConfig::new(ticket, "Guest");
        client_config.preset = Preset::Beginner;
        client_config.team = 4;
        client_config.compound = Compound::Medium;
        let transport = network.client(NetworkProfile::clean(), 200);
        let mut client =
            ClientSession::new(Box::new(transport), client_config).expect("client builds");
        let mut now = Duration::ZERO;
        for _ in 0..200 {
            let _ = host.poll(now, ActionState::default);
            let _ = client.poll(now, ActionState::default);
            if client.phase() == ClientPhase::Lobby && host.lobby().players.len() == 2 {
                client.set_ready(now, true).expect("client readies");
                for _ in 0..10 {
                    now += Duration::from_millis(10);
                    let _ = host.poll(now, ActionState::default);
                    let _ = client.poll(now, ActionState::default);
                    if host.can_start() {
                        break;
                    }
                }
                break;
            }
            now += Duration::from_millis(10);
        }
        assert!(host.can_start());
        host.start_race(now).expect("host starts");
        if predicted {
            client.enable_prediction(load_monza());
        }
        (host, client, now)
    }

    fn run_normal(predicted: bool, frames: usize) -> (usize, f64, u64) {
        let frame_dt = Duration::from_millis(16);
        let (mut host, client, mut now) = normal_pair(predicted);
        let mut source = RaceSource::client(client, Box::new(NoPaths));
        let mut active_at = None;
        let mut cpu = Duration::ZERO;
        let mut measured = 0usize;
        let mut simulated = 0u64;
        let measure_frames = 250usize;
        for frame in 0..frames {
            now += frame_dt;
            let _ = host.poll(now, throttle);
            let mut sampler = || throttle();
            let start = Instant::now();
            source.step(now, 0, &mut sampler);
            let _ = source.frame(now, false);
            let elapsed = start.elapsed();
            let now_active = source.prediction_stats().is_some_and(|stats| stats.active);
            if predicted && active_at.is_none() && now_active {
                active_at = Some(frame);
            }
            if let Some(active_frame) = active_at {
                if frame > active_frame && frame <= active_frame + measure_frames {
                    cpu += elapsed;
                    measured += 1;
                    simulated = source
                        .prediction_stats()
                        .map_or(simulated, |stats| stats.simulated_ticks);
                }
            } else if !predicted && frame + measure_frames >= frames {
                cpu += elapsed;
                measured += 1;
            }
            if source.is_finished() {
                break;
            }
        }
        let avg = if measured > 0 {
            cpu.as_secs_f64() * 1e6 / measured as f64
        } else {
            0.0
        };
        (active_at.unwrap_or(usize::MAX), avg, simulated)
    }

    #[test]
    fn client_source_prediction_fits_the_frame_budget_measured() {
        // No debug hooks: start a real race (pre-start, lights, then driving).
        let probe_frames = 1500usize;
        let (active_at, pred_us, simulated) = run_normal(true, probe_frames);
        assert!(
            active_at < probe_frames,
            "prediction became active at frame {active_at}"
        );
        let (_, base_us, _) = run_normal(false, active_at + 260);
        let predicted_frames = simulated; // keep the measured tick counter visible
        println!(
            "RaceSource client poll+frame CPU: host snapshots {base_us:.1} us/frame, with prediction {pred_us:.1} us/frame over 250 frames after activation at frame {active_at} ({predicted_frames} simulated predicted Session ticks total)"
        );
        assert!(
            pred_us < 8_000.0,
            "predicted client frame source stays inside the 16 ms 60 fps budget: {pred_us:.1} us"
        );
    }
}
