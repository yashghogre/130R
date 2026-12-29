//! Gamepad input for the menus and every driving session.
//!
//! The simulation takes on/off actions, so the pad is turned into the same
//! action bits as the keys: the stick steers like the arrow keys, a trigger is
//! the half pedal when pressed partway and the full pedal when pressed far.
//! Nothing here reaches the simulation except through [`ActionState`].
//!
//! The pad is opened on first use and stays open until the game ends. Without
//! a pad, or without access to it, the game runs on the keyboard alone. The
//! state lives in one thread-local because every screen that reads terminal
//! events runs on the main thread and shares the one player's pad.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use crossterm::event;
use crossterm::event::{Event, KeyEventKind};
use engine::input::{Action, ActionState, Preset};

/// Stick travel at which steering starts, as a fraction of full travel.
const STEER_ON: f32 = 0.35;
/// Stick travel at which steering ends; lower than `STEER_ON` so that a stick
/// held at the edge of the dead zone does not flicker.
const STEER_OFF: f32 = 0.25;
/// The same pair for moving through menus and MFD rows.
const FLICK_ON: f32 = 0.6;
const FLICK_OFF: f32 = 0.4;
/// Trigger travel at which the half pedal starts and ends.
const HALF_ON: f32 = 0.12;
const HALF_OFF: f32 = 0.07;
/// Trigger travel at which the full pedal starts and ends.
const FULL_ON: f32 = 0.70;
const FULL_OFF: f32 = 0.60;
/// A held direction repeats after this time, then once per `REPEAT_PERIOD`.
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_PERIOD: Duration = Duration::from_millis(130);
/// Holding View this long resets the car; a shorter press cycles the camera.
/// The reset costs time, so no single tap can trigger it.
const RESET_HOLD: Duration = Duration::from_millis(700);
/// How often a waiting menu looks at the pad, and how often it looks for a new
/// one while none is connected.
const MENU_POLL: Duration = Duration::from_millis(10);
const HOTPLUG_POLL: Duration = Duration::from_millis(250);

/// Buttons by position, named after the Xbox layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadButton {
    A,
    B,
    X,
    Y,
    LeftShoulder,
    RightShoulder,
    /// Sent when it comes up again, unless it was held (see `ViewHeld`).
    View,
    ViewHeld,
    Start,
    RightStick,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    /// Right stick pushed to one side; repeats while held.
    FlickUp,
    FlickDown,
    FlickLeft,
    FlickRight,
}

/// What a pad does in a menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuButton {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    View,
}

/// One input for a menu.
pub enum MenuEvent {
    Terminal(Event),
    Pad(MenuButton),
    /// The pad was unplugged: the key hints change back.
    PadGone,
}

/// Controls that are held rather than pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    DpadLeft,
    DpadRight,
    DpadUp,
    DpadDown,
    A,
    B,
    View,
}

/// One change on a pad, independent of where it came from.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Connected,
    Disconnected,
    Pressed(PadButton),
    Hold(Held, bool),
    LeftTrigger(f32),
    RightTrigger(f32),
    LeftStickX(f32),
    LeftStickY(f32),
    RightStickX(f32),
    RightStickY(f32),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Pedal {
    #[default]
    Released,
    Half,
    Full,
}

impl Pedal {
    fn follow(self, travel: f32) -> Self {
        let full = travel >= FULL_ON || (self == Self::Full && travel >= FULL_OFF);
        let half = travel >= HALF_ON || (self != Self::Released && travel >= HALF_OFF);
        if full {
            Self::Full
        } else if half {
            Self::Half
        } else {
            Self::Released
        }
    }
}

/// Follows one stick axis as -1, 0 or 1 with a wider way in than out.
fn follow_stick(now: i8, travel: f32, on: f32, off: f32) -> i8 {
    let limit = if now == 0 { on } else { off };
    if travel >= limit && (now >= 0 || travel >= on) {
        1
    } else if travel <= -limit && (now <= 0 || travel <= -on) {
        -1
    } else {
        0
    }
}

/// Repeats a held direction.
#[derive(Debug, Clone, Copy)]
struct Repeat<T> {
    held: Option<(T, Instant)>,
}

impl<T: Copy + PartialEq> Repeat<T> {
    const fn new() -> Self {
        Self { held: None }
    }

    /// Returns `direction` when it is new and again each time it is due.
    fn follow(&mut self, direction: Option<T>, now: Instant) -> Option<T> {
        let Some(direction) = direction else {
            self.held = None;
            return None;
        };
        match &mut self.held {
            Some((held, due)) if *held == direction => {
                if now < *due {
                    return None;
                }
                *due = now + REPEAT_PERIOD;
            }
            _ => self.held = Some((direction, now + REPEAT_DELAY)),
        }
        Some(direction)
    }
}

/// The pad as the game sees it.
struct PadState {
    connected: bool,
    /// The last input came from the pad, so the hints show its buttons.
    in_use: bool,
    /// The terminal window has the focus; other windows get no driving input.
    focused: bool,
    throttle: Pedal,
    brake: Pedal,
    steer: i8,
    menu_x: i8,
    menu_y: i8,
    flick_x: i8,
    flick_y: i8,
    dpad_left: bool,
    dpad_right: bool,
    dpad_up: bool,
    dpad_down: bool,
    boost: bool,
    look_back: bool,
    /// Since when View is held; `None` once the hold has been used.
    view: Option<Instant>,
    pressed: VecDeque<PadButton>,
    menu_repeat: Repeat<MenuButton>,
    flick_repeat: Repeat<PadButton>,
    gone: bool,
}

impl PadState {
    fn new() -> Self {
        Self {
            connected: false,
            in_use: false,
            focused: true,
            throttle: Pedal::Released,
            brake: Pedal::Released,
            steer: 0,
            menu_x: 0,
            menu_y: 0,
            flick_x: 0,
            flick_y: 0,
            dpad_left: false,
            dpad_right: false,
            dpad_up: false,
            dpad_down: false,
            boost: false,
            look_back: false,
            view: None,
            pressed: VecDeque::new(),
            menu_repeat: Repeat::new(),
            flick_repeat: Repeat::new(),
            gone: false,
        }
    }

    fn change(&mut self, change: Change, now: Instant) {
        let before = (self.held(), self.menu_x, self.menu_y);
        let flick_before = (self.flick_x, self.flick_y);
        match change {
            Change::Connected => self.connected = true,
            Change::Disconnected => {
                // A pad that is gone sends no releases: let go of everything.
                let focused = self.focused;
                *self = Self::new();
                self.focused = focused;
                self.gone = true;
                return;
            }
            Change::Pressed(button) => self.pressed.push_back(button),
            Change::Hold(held, down) => self.hold(held, down, now),
            Change::LeftTrigger(travel) => self.brake = self.brake.follow(travel),
            Change::RightTrigger(travel) => self.throttle = self.throttle.follow(travel),
            Change::LeftStickX(travel) => {
                self.steer = follow_stick(self.steer, travel, STEER_ON, STEER_OFF);
                self.menu_x = follow_stick(self.menu_x, travel, FLICK_ON, FLICK_OFF);
            }
            Change::LeftStickY(travel) => {
                self.menu_y = follow_stick(self.menu_y, travel, FLICK_ON, FLICK_OFF);
            }
            Change::RightStickX(travel) => {
                self.flick_x = follow_stick(self.flick_x, travel, FLICK_ON, FLICK_OFF);
            }
            Change::RightStickY(travel) => {
                self.flick_y = follow_stick(self.flick_y, travel, FLICK_ON, FLICK_OFF);
            }
        }
        // Stick noise inside the dead zone does not count as using the pad.
        let after = (self.held(), self.menu_x, self.menu_y);
        if before != after
            || flick_before != (self.flick_x, self.flick_y)
            || matches!(change, Change::Pressed(_) | Change::Hold(_, true))
        {
            self.connected = true;
            self.in_use = true;
        }
    }

    fn hold(&mut self, held: Held, down: bool, now: Instant) {
        match held {
            Held::DpadLeft => {
                self.dpad_left = down;
                if down {
                    self.pressed.push_back(PadButton::DpadLeft);
                }
            }
            Held::DpadRight => {
                self.dpad_right = down;
                if down {
                    self.pressed.push_back(PadButton::DpadRight);
                }
            }
            Held::DpadUp => {
                self.dpad_up = down;
                if down {
                    self.pressed.push_back(PadButton::DpadUp);
                }
            }
            Held::DpadDown => {
                self.dpad_down = down;
                if down {
                    self.pressed.push_back(PadButton::DpadDown);
                }
            }
            Held::A => {
                self.boost = down;
                if down {
                    self.pressed.push_back(PadButton::A);
                }
            }
            Held::B => {
                self.look_back = down;
                if down {
                    self.pressed.push_back(PadButton::B);
                }
            }
            Held::View if down => self.view = Some(now),
            Held::View => {
                if self.view.take().is_some() {
                    self.pressed.push_back(PadButton::View);
                }
            }
        }
    }

    /// Adds the presses that depend on time: held View and stick repeats.
    fn tick(&mut self, now: Instant) {
        if self
            .view
            .is_some_and(|since| now.saturating_duration_since(since) >= RESET_HOLD)
        {
            self.view = None;
            self.pressed.push_back(PadButton::ViewHeld);
        }
        let flick = match (self.flick_x, self.flick_y) {
            (_, 1) => Some(PadButton::FlickUp),
            (_, -1) => Some(PadButton::FlickDown),
            (1, _) => Some(PadButton::FlickRight),
            (-1, _) => Some(PadButton::FlickLeft),
            _ => None,
        };
        if let Some(button) = self.flick_repeat.follow(flick, now) {
            self.pressed.push_back(button);
        }
    }

    /// The driving controls held right now, as action bits.
    fn held(&self) -> ActionState {
        if !self.focused {
            return ActionState::default();
        }
        let left = self.steer < 0 || self.dpad_left;
        let right = self.steer > 0 || self.dpad_right;
        ActionState::default()
            .with(ActionState::THROTTLE, self.throttle == Pedal::Full)
            .with(ActionState::HALF_THROTTLE, self.throttle == Pedal::Half)
            .with(ActionState::BRAKE, self.brake == Pedal::Full)
            .with(ActionState::HALF_BRAKE, self.brake == Pedal::Half)
            .with(ActionState::STEER_LEFT, left)
            .with(ActionState::STEER_RIGHT, right)
            .with(ActionState::BOOST, self.boost)
    }

    fn menu_button(&mut self, now: Instant) -> Option<MenuButton> {
        // Presses first: a quick tap may be over before the menu looks.
        while let Some(button) = self.pressed.pop_front() {
            let direction = match button {
                PadButton::A | PadButton::Start => return Some(MenuButton::Confirm),
                PadButton::B => return Some(MenuButton::Back),
                PadButton::View => return Some(MenuButton::View),
                PadButton::DpadUp => MenuButton::Up,
                PadButton::DpadDown => MenuButton::Down,
                PadButton::DpadLeft => MenuButton::Left,
                PadButton::DpadRight => MenuButton::Right,
                _ => continue,
            };
            self.menu_repeat.held = Some((direction, now + REPEAT_DELAY));
            return Some(direction);
        }
        let direction = if self.dpad_up || self.menu_y > 0 {
            Some(MenuButton::Up)
        } else if self.dpad_down || self.menu_y < 0 {
            Some(MenuButton::Down)
        } else if self.dpad_left || self.menu_x < 0 {
            Some(MenuButton::Left)
        } else if self.dpad_right || self.menu_x > 0 {
            Some(MenuButton::Right)
        } else {
            None
        };
        self.menu_repeat.follow(direction, now)
    }

    /// Forgets presses and held buttons; pedals and steering stay as they are.
    fn drop_buttons(&mut self) {
        self.pressed.clear();
        self.boost = false;
        self.look_back = false;
        self.view = None;
    }
}

/// Where the changes come from.
enum Source {
    None,
    Gilrs(Box<gilrs::Gilrs>),
    #[cfg(debug_assertions)]
    Script(Script),
}

impl Source {
    fn open() -> Self {
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("130R_TEST_GAMEPAD") {
            return Self::Script(Script::new(path.into()));
        }
        if std::env::var_os("130R_NO_GAMEPAD").is_some_and(|value| value == "1") {
            return Self::None;
        }
        match gilrs::Gilrs::new() {
            Ok(gilrs) => Self::Gilrs(Box::new(gilrs)),
            Err(err) => {
                crate::debug_log::log(&format!("gamepad: not available: {err}"));
                Self::None
            }
        }
    }

    fn has_pad(&self) -> bool {
        let Self::Gilrs(gilrs) = self else {
            return false;
        };
        let mut found = false;
        for (_, pad) in gilrs.gamepads() {
            let usable = is_usable(&pad);
            found |= usable;
            crate::debug_log::log(&format!("gamepad: {} usable={usable}", pad.name()));
        }
        found
    }

    fn read(&mut self, changes: &mut Vec<Change>) {
        match self {
            Self::None => {}
            Self::Gilrs(gilrs) => read_gilrs(gilrs, changes),
            #[cfg(debug_assertions)]
            Self::Script(script) => script.read(changes),
        }
    }
}

/// Pads with a known layout. Some mice and keyboards also report themselves as
/// joysticks; without a known layout their buttons would mean nothing.
fn is_usable(pad: &gilrs::Gamepad<'_>) -> bool {
    pad.mapping_source() == gilrs::MappingSource::SdlMappings
        || (pad.button_code(gilrs::Button::South).is_some()
            && pad.axis_code(gilrs::Axis::LeftStickX).is_some())
}

fn read_gilrs(gilrs: &mut gilrs::Gilrs, changes: &mut Vec<Change>) {
    use gilrs::{Axis, Button, EventType};

    while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
        if !is_usable(&gilrs.gamepad(id)) {
            continue;
        }
        let (button, down) = match event {
            EventType::Connected => {
                crate::debug_log::log(&format!("gamepad: {}", gilrs.gamepad(id).name()));
                changes.push(Change::Connected);
                continue;
            }
            EventType::Disconnected => {
                changes.push(Change::Disconnected);
                continue;
            }
            // Triggers without travel report 0 and 1 here.
            EventType::ButtonChanged(Button::LeftTrigger2, travel, _) => {
                changes.push(Change::LeftTrigger(travel));
                continue;
            }
            EventType::ButtonChanged(Button::RightTrigger2, travel, _) => {
                changes.push(Change::RightTrigger(travel));
                continue;
            }
            EventType::AxisChanged(axis, travel, _) => {
                changes.extend(match axis {
                    Axis::LeftStickX => Some(Change::LeftStickX(travel)),
                    Axis::LeftStickY => Some(Change::LeftStickY(travel)),
                    Axis::RightStickX => Some(Change::RightStickX(travel)),
                    Axis::RightStickY => Some(Change::RightStickY(travel)),
                    _ => None,
                });
                continue;
            }
            EventType::ButtonPressed(button, _) => (button, true),
            EventType::ButtonReleased(button, _) => (button, false),
            _ => continue,
        };
        let held = match button {
            Button::DPadLeft => Some(Held::DpadLeft),
            Button::DPadRight => Some(Held::DpadRight),
            Button::DPadUp => Some(Held::DpadUp),
            Button::DPadDown => Some(Held::DpadDown),
            Button::South => Some(Held::A),
            Button::East => Some(Held::B),
            Button::Select => Some(Held::View),
            _ => None,
        };
        let pressed = match button {
            Button::West => Some(PadButton::X),
            Button::North => Some(PadButton::Y),
            Button::LeftTrigger => Some(PadButton::LeftShoulder),
            Button::RightTrigger => Some(PadButton::RightShoulder),
            Button::Start => Some(PadButton::Start),
            Button::RightThumb => Some(PadButton::RightStick),
            _ => None,
        };
        if let Some(held) = held {
            changes.push(Change::Hold(held, down));
        } else if let Some(button) = pressed
            && down
        {
            changes.push(Change::Pressed(button));
        }
    }
}

/// Test seam: `130R_TEST_GAMEPAD` names a file that PTY tests append changes
/// to, one per line. Compiled out of release builds.
#[cfg(debug_assertions)]
struct Script {
    path: std::path::PathBuf,
    read: usize,
}

#[cfg(debug_assertions)]
impl Script {
    fn new(path: std::path::PathBuf) -> Self {
        Self { path, read: 0 }
    }

    fn read(&mut self, changes: &mut Vec<Change>) {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        // Only whole lines: the test may still be writing the last one.
        let whole = text.rfind('\n').map_or(0, |end| end + 1);
        if let Some(new) = text.get(self.read..whole) {
            changes.extend(new.lines().map(|line| {
                Self::parse(line).unwrap_or_else(|| panic!("unknown test gamepad line {line:?}"))
            }));
            self.read = whole;
        }
    }

    fn parse(line: &str) -> Option<Change> {
        let mut words = line.split(' ');
        let name = words.next()?;
        let value: f32 = words.next().map_or(Some(1.0), |word| word.parse().ok())?;
        let held = |held| Some(Change::Hold(held, value > 0.5));
        match name {
            "connect" => Some(Change::Connected),
            "disconnect" => Some(Change::Disconnected),
            "lt" => Some(Change::LeftTrigger(value)),
            "rt" => Some(Change::RightTrigger(value)),
            "lx" => Some(Change::LeftStickX(value)),
            "ly" => Some(Change::LeftStickY(value)),
            "rx" => Some(Change::RightStickX(value)),
            "ry" => Some(Change::RightStickY(value)),
            "left" => held(Held::DpadLeft),
            "right" => held(Held::DpadRight),
            "up" => held(Held::DpadUp),
            "down" => held(Held::DpadDown),
            "a" => held(Held::A),
            "b" => held(Held::B),
            "view" => held(Held::View),
            "x" => Some(Change::Pressed(PadButton::X)),
            "y" => Some(Change::Pressed(PadButton::Y)),
            "lb" => Some(Change::Pressed(PadButton::LeftShoulder)),
            "rb" => Some(Change::Pressed(PadButton::RightShoulder)),
            "start" => Some(Change::Pressed(PadButton::Start)),
            "r3" => Some(Change::Pressed(PadButton::RightStick)),
            _ => None,
        }
    }
}

struct Gamepad {
    source: Source,
    state: PadState,
    changes: Vec<Change>,
}

impl Gamepad {
    fn open() -> Self {
        let source = Source::open();
        let mut state = PadState::new();
        // Only a pad that is plugged in later reports that it is there.
        state.connected = source.has_pad();
        Self {
            source,
            state,
            changes: Vec::new(),
        }
    }

    fn update(&mut self) {
        let now = Instant::now();
        self.source.read(&mut self.changes);
        for change in self.changes.drain(..) {
            self.state.change(change, now);
        }
        self.state.tick(now);
    }

    /// How long a menu may wait for the terminal before it looks here again;
    /// `None` when no pad can ever turn up.
    fn menu_wait(&self) -> Option<Duration> {
        match self.source {
            Source::None => None,
            _ if self.state.connected => Some(MENU_POLL),
            #[cfg(debug_assertions)]
            Source::Script(_) => Some(MENU_POLL),
            Source::Gilrs(_) => Some(HOTPLUG_POLL),
        }
    }
}

thread_local! {
    static GAMEPAD: RefCell<Gamepad> = RefCell::new(Gamepad::open());
}

fn with_pad<T>(run: impl FnOnce(&mut Gamepad) -> T) -> T {
    GAMEPAD.with_borrow_mut(run)
}

/// Waits for the next menu input, at most for `timeout`; without one until an
/// input arrives. Returns `None` when the time is up.
pub fn next_event(timeout: Option<Duration>) -> io::Result<Option<MenuEvent>> {
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    loop {
        let (input, wait) = with_pad(|pad| {
            pad.update();
            let input = if std::mem::take(&mut pad.state.gone) {
                Some(MenuEvent::PadGone)
            } else {
                pad.state.menu_button(Instant::now()).map(MenuEvent::Pad)
            };
            (input, pad.menu_wait())
        });
        if input.is_some() {
            return Ok(input);
        }
        let remaining = deadline.map(|at| at.saturating_duration_since(Instant::now()));
        let slice = match (remaining, wait) {
            (Some(remaining), Some(wait)) => Some(remaining.min(wait)),
            (remaining, wait) => remaining.or(wait),
        };
        let ready = match slice {
            Some(slice) => event::poll(slice)?,
            None => true,
        };
        if ready {
            return Ok(Some(MenuEvent::Terminal(read_event()?)));
        }
        if remaining.is_some_and(|remaining| Some(remaining) == slice) {
            return Ok(None);
        }
    }
}

/// Reads the next terminal event. A key press turns the hints back to keys,
/// and the pad only drives while the terminal window has the focus.
pub fn read_event() -> io::Result<Event> {
    let event = event::read()?;
    with_pad(|pad| match &event {
        Event::Key(key) if key.kind == KeyEventKind::Press => pad.state.in_use = false,
        Event::FocusLost => pad.state.focused = false,
        Event::FocusGained => pad.state.focused = true,
        _ => {}
    });
    Ok(event)
}

/// Starts a driving session: nothing pressed in the menu carries over.
pub fn start_session() {
    with_pad(|pad| {
        pad.state.drop_buttons();
        pad.state.focused = true;
    });
}

/// Forgets presses and held buttons, for example when a dialog closes.
pub fn drop_buttons() {
    with_pad(|pad| pad.state.drop_buttons());
}

/// Looks at the pad and returns the buttons pressed since the last call.
pub fn pressed() -> VecDeque<PadButton> {
    with_pad(|pad| {
        pad.update();
        pad.state.gone = false;
        let pressed = std::mem::take(&mut pad.state.pressed);
        if pad.state.focused {
            pressed
        } else {
            VecDeque::new()
        }
    })
}

/// The driving controls held at the last look, as action bits.
pub fn held() -> ActionState {
    with_pad(|pad| pad.state.held())
}

/// True while the Look back button is held.
pub fn look_back() -> bool {
    with_pad(|pad| pad.state.focused && pad.state.look_back)
}

/// True when the last input came from the pad: hints show its buttons.
pub fn in_use() -> bool {
    with_pad(|pad| pad.state.in_use)
}

/// The one-shot action of a button while driving. `A` (Boost) and `B` (Look
/// back) are held controls instead.
pub fn action(button: PadButton) -> Option<Action> {
    match button {
        PadButton::X => Some(Action::ActiveAero),
        PadButton::Y => Some(Action::OvertakeMode),
        PadButton::LeftShoulder => Some(Action::GearDown),
        PadButton::RightShoulder => Some(Action::GearUp),
        PadButton::View => Some(Action::CameraCycle),
        PadButton::ViewHeld => Some(Action::ResetToTrack),
        PadButton::Start => Some(Action::Pause),
        PadButton::DpadUp => Some(Action::MfdOpen),
        PadButton::DpadDown => Some(Action::PitLimiter),
        PadButton::RightStick => Some(Action::MfdNextPage),
        PadButton::FlickUp => Some(Action::MfdSelectUp),
        PadButton::FlickDown => Some(Action::MfdSelectDown),
        PadButton::FlickLeft => Some(Action::MfdAdjustDown),
        PadButton::FlickRight => Some(Action::MfdAdjustUp),
        PadButton::A | PadButton::B | PadButton::DpadLeft | PadButton::DpadRight => None,
    }
}

/// Name of the control for `action` in hints and prompts.
pub fn label(action: Action) -> &'static str {
    match action {
        Action::Throttle | Action::HalfThrottle => "RT",
        Action::Brake | Action::HalfBrake => "LT",
        Action::SteerLeft | Action::SteerRight => "Stick",
        Action::GearUp => "RB",
        Action::GearDown => "LB",
        Action::Boost => "A",
        Action::OvertakeMode => "Y",
        Action::ActiveAero => "X",
        Action::PitLimiter => "D-pad down",
        Action::MfdOpen => "D-pad up",
        Action::MfdNextPage => "R3",
        Action::MfdAdjustDown
        | Action::MfdAdjustUp
        | Action::MfdSelectUp
        | Action::MfdSelectDown => "Right stick",
        Action::ResetToTrack => "Hold View",
        Action::Pause => "Start",
        Action::CameraCycle => "View",
        Action::LookBack => "B",
        Action::Neutral
        | Action::BrakeBiasRearward
        | Action::BrakeBiasForward
        | Action::HudDetail
        | Action::Radio => "-",
    }
}

/// Hint row of a driving session for the pad.
pub fn session_hints(preset: Preset, live: bool) -> String {
    let leave = if live { "leave race" } else { "pause" };
    match preset {
        Preset::Beginner => {
            format!(" RT throttle  LT brake  Stick steer  A Boost  Start {leave}  View camera")
        }
        Preset::Advanced => format!(
            " Start {leave}  LB/RB shift  X aero  Y overtake  A Boost  D-pad up MFD  D-pad down limiter  View camera (hold: reset)"
        ),
    }
}

/// Footer hints of a menu: with the pad in use, its buttons instead of keys.
/// Keys without a button keep their name.
pub fn menu_hints(hints: &str) -> Cow<'_, str> {
    if in_use() {
        Cow::Owned(pad_menu_hints(hints))
    } else {
        Cow::Borrowed(hints)
    }
}

fn pad_menu_hints(hints: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for part in hints.split("  ").map(str::trim).filter(|p| !p.is_empty()) {
        let part = match part {
            // The Career screens ask with letters.
            "N new Career" => "View new Career".to_string(),
            "Y new Career" => "A new Career".to_string(),
            "N keep Career" => continue,
            _ => part
                .split(' ')
                .map(|word| match word {
                    "Enter" => "A",
                    "Esc" | "Esc/Q" => "B",
                    word => word,
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        parts.push(part);
    }
    parts.join("   ")
}
