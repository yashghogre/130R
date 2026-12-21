//! Host-side lobby state machine: seats, choices, ready flags and start rule.
//!
//! The lobby holds contiguous seats `0..players.len()`: seat 0 is the host,
//! further seats are joined clients in lobby order (also the grid order).
//! There are 2 to 8 humans, no AI cars and no grid-slot picker. The host picks
//! the circuit, Race distance and Weather preset; changing any of them clears
//! every client's ready flag. The race can start when at least two players are
//! connected and every client is ready (the host is implicitly ready).

use engine::race::{MAX_LIVE_SEATS, MIN_LIVE_SEATS};

use crate::codec::{
    LobbyConfig, Player, PlayerChoice, ProtocolError, RejectReason, validate_choice,
};

pub(crate) struct LobbyState {
    config: LobbyConfig,
    players: Vec<Player>,
}

impl LobbyState {
    pub(crate) fn new(
        config: LobbyConfig,
        host_name: String,
        host_choice: PlayerChoice,
    ) -> Result<Self, ProtocolError> {
        validate_choice(
            host_choice.team,
            host_choice.preset,
            host_choice.calibration,
            host_choice.compound,
        )?;
        let host = Player {
            seat: 0,
            name: host_name,
            team: host_choice.team,
            preset: host_choice.preset,
            calibration: host_choice.calibration,
            compound: host_choice.compound,
            ready: true,
            connected: true,
            ping_ms: None,
        };
        Ok(Self {
            config,
            players: vec![host],
        })
    }

    pub(crate) fn config(&self) -> LobbyConfig {
        self.config
    }

    pub(crate) fn players(&self) -> &[Player] {
        &self.players
    }

    /// Adds a joined client at the next seat. The host checks protocol, phase
    /// and full/racing rejects before calling this.
    pub(crate) fn add_client(
        &mut self,
        name: String,
        choice: PlayerChoice,
    ) -> Result<u8, RejectReason> {
        if self.players.len() >= MAX_LIVE_SEATS {
            return Err(RejectReason::Full);
        }
        validate_choice(
            choice.team,
            choice.preset,
            choice.calibration,
            choice.compound,
        )
        .map_err(|_| RejectReason::InvalidHello)?;
        let seat = self.players.len() as u8;
        self.players.push(Player {
            seat,
            name,
            team: choice.team,
            preset: choice.preset,
            calibration: choice.calibration,
            compound: choice.compound,
            ready: false,
            connected: true,
            ping_ms: None,
        });
        Ok(seat)
    }

    /// Removes a client seat and compacts the seats above it. Returns `false`
    /// for the host seat or an unknown seat.
    pub(crate) fn remove(&mut self, seat: u8) -> bool {
        let index = usize::from(seat);
        if index == 0 || index >= self.players.len() {
            return false;
        }
        self.players.remove(index);
        for (new_index, player) in self.players.iter_mut().enumerate().skip(index) {
            player.seat = new_index as u8;
        }
        true
    }

    /// Applies a client's `PlayerChoice`; returns `false` for an unknown seat.
    pub(crate) fn set_choice(&mut self, seat: u8, choice: PlayerChoice) -> bool {
        let Some(player) = self.players.get_mut(usize::from(seat)) else {
            return false;
        };
        if usize::from(seat) == 0 {
            return false;
        }
        if validate_choice(
            choice.team,
            choice.preset,
            choice.calibration,
            choice.compound,
        )
        .is_err()
        {
            return false;
        }
        player.team = choice.team;
        player.preset = choice.preset;
        player.calibration = choice.calibration;
        player.compound = choice.compound;
        player.ready = choice.ready;
        true
    }

    /// Updates the host's own car choice (the host stays ready).
    pub(crate) fn set_host_choice(&mut self, choice: PlayerChoice) -> Result<(), ProtocolError> {
        validate_choice(
            choice.team,
            choice.preset,
            choice.calibration,
            choice.compound,
        )?;
        let host = &mut self.players[0];
        host.team = choice.team;
        host.preset = choice.preset;
        host.calibration = choice.calibration;
        host.compound = choice.compound;
        host.ready = true;
        Ok(())
    }

    /// Replaces the host setup. Returns `true` and clears every client's ready
    /// flag when the setup changed.
    pub(crate) fn set_config(&mut self, config: LobbyConfig) -> bool {
        if config == self.config {
            return false;
        }
        self.config = config;
        for player in self.players.iter_mut().skip(1) {
            player.ready = false;
        }
        true
    }

    /// Start rule: at least 2 connected players and every client ready.
    pub(crate) fn can_start(&self) -> bool {
        self.players.len() >= MIN_LIVE_SEATS
            && self.players.iter().all(|player| player.connected)
            && self.players.iter().skip(1).all(|player| player.ready)
    }

    /// True when every connected client is ready but fewer than two players
    /// are present.
    pub(crate) fn enough_players(&self) -> bool {
        self.players.len() >= MIN_LIVE_SEATS
    }

    pub(crate) fn set_ping(&mut self, seat: u8, ping_ms: Option<u16>) {
        if let Some(player) = self.players.get_mut(usize::from(seat)) {
            player.ping_ms = ping_ms;
        }
    }

    pub(crate) fn mark_disconnected(&mut self, seat: u8) {
        if let Some(player) = self.players.get_mut(usize::from(seat)) {
            player.connected = false;
            player.ready = false;
        }
    }
}
