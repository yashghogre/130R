# 130R

130R is a terminal racing game about driving formula cars on real-world circuits. It is named after the 130R corner at Suzuka.

## Display

**3D view**:
The display path that streams GPU-rendered frames into the terminal. It needs Ghostty 1.4+ or kitty on the same machine.
_Avoid_: Graphics mode, pixel mode, Kitty mode

**Textmode**:
The display path that draws the game with Unicode block characters. It runs in every truecolour terminal and replaces the 3D view automatically when the 3D view is unavailable.
_Avoid_: ASCII mode, retro mode, fallback mode

## Control schemes

**Beginner**:
The control scheme for new players: driving aids stay on and the car is driven with a small set of keys.
_Avoid_: Easy, Casual, Arcade

**Advanced**:
The control scheme for experienced players: driving aids are off and the driver manages the car's full set of controls, including gears, aerodynamics, energy, brakes, differential and pit duties.
_Avoid_: Real, Expert, Manual, Simulation, Pro

## Modes

**Time Trial**:
A solo session against the clock with no opponents. Its best lap is saved as a Ghost.
_Avoid_: Hot lap, practice, solo mode

**Quick Race**:
A race-only session: the player picks circuit, race distance, AI difficulty and grid slot, then goes straight to lights-out.
_Avoid_: Single race, exhibition, instant race

**Grand Prix**:
A qualifying session followed by a race, with the grid set by qualifying order.
_Avoid_: Race weekend, weekend, GP

**Qualifying**:
The single-lap timed session of a Grand Prix: one out-lap and one timed flying lap, with each AI car posting a generated time.
_Avoid_: Quali, hot lap, time attack

**Career**:
A single season of five Grand Prix rounds. The player drives for one fictional team and scores points toward the drivers' and teams' standings.
_Avoid_: Championship, Season mode, My Team

## Timing and records

**Ghost**:
A non-colliding car that replays a recorded lap, used in Time Trial to show the player's best lap.
_Avoid_: Replay, recording, shadow

**Player profile**:
The single local save that holds the player's name, settings, records, ghosts and career progress.
_Avoid_: Account, user, login

## Car and tyres

**Steering response**:
The solo steering setting: Normal uses calibration X and Calm uses the slower, lower-lock calibration Y. New profiles default to Calm; multiplayer lobbies still call them X and Y.
_Avoid_: Steering sensitivity, steering mode

**Spec car**:
A car with the same performance as every other car. Teams differ only in name and colour.
_Avoid_: Team car, constructor car, upgraded car

**Compound**:
One of the five tyre types: soft, medium, hard, intermediate and wet. Each has its own grip level and wear rate.
_Avoid_: Tyre type, slicks

**Tyre wear**:
The loss of grip a tyre builds up over laps. A fresh set is fitted at a pit stop.
_Avoid_: Degradation, deg, tyre life

**Aero damage**:
The loss of downforce and added drag caused by hitting a wall or another car. It affects the front wing or the floor and is repaired during a pit stop.
_Avoid_: Crash damage, body damage

## Race rules

**Race distance**:
One of three lengths for a race or a Career season: Short (3 laps), Standard (5 laps) or Full (the circuit's official lap count).
_Avoid_: Race length, sprint

**Weather preset**:
One of three conditions fixed for a session: Dry, Light rain or Heavy rain.
_Avoid_: Weather mode, conditions

## AI drivers

**AI difficulty**:
One of four presets — Rookie, Pro, Expert and Legend — that scales AI base pace and consistency.
_Avoid_: Difficulty level, skill level

## Cameras

**Chase camera**:
The default 3D camera, placed behind and above the car.
_Avoid_: Third-person camera

**T-cam**:
The 3D camera above the airbox; the classic broadcast view.
_Avoid_: Onboard, roof camera

**Look back**:
The temporary 3D camera view from ahead of the car looking backward at the player's car and pursuing cars; holding `B` activates it and releasing returns to the chosen camera.
_Avoid_: Rear-view mirror, mirror camera, reverse camera

**Cockpit camera**:
The 3D camera at the driver's eye position, behind the halo.
_Avoid_: First-person camera, onboard
