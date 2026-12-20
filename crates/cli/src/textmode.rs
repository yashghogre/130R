//! Textmode cell-grid presenter: a reused cell grid, a palette that renders in
//! 24-bit colour or 256-colour fallback, and the static circuit map layer drawn
//! from any loaded track pack.

use std::env;
use std::f64::consts::PI;
use std::fmt::Write as _;

use engine::car::WeatherPreset;
use engine::session::{PitPhase, Pose, SessionSnapshot};
use engine::track::TrackGeometry;

/// Whether the terminal gets 24-bit colour or the 256-colour fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColourMode {
    TrueColor,
    Ansi256,
}

impl ColourMode {
    /// Reads the terminal environment: `COLORTERM` naming truecolor or 24bit
    /// selects 24-bit colour; anything else uses the 256-colour fallback.
    pub fn detect() -> Self {
        match env::var("COLORTERM") {
            Ok(value) => {
                let lower = value.to_ascii_lowercase();
                if lower.contains("truecolor") || lower.contains("24bit") {
                    ColourMode::TrueColor
                } else {
                    ColourMode::Ansi256
                }
            }
            Err(_) => ColourMode::Ansi256,
        }
    }
}

/// One palette entry with its 24-bit RGB value and nearest xterm-256 index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ink {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub c256: u8,
}

pub const INK_DEFAULT: Ink = Ink {
    r: 220,
    g: 225,
    b: 230,
    c256: 252,
};
pub const INK_LABEL: Ink = Ink {
    r: 120,
    g: 170,
    b: 210,
    c256: 110,
};
pub const INK_VALUE: Ink = Ink {
    r: 240,
    g: 244,
    b: 248,
    c256: 255,
};
pub const INK_ACCENT: Ink = Ink {
    r: 255,
    g: 215,
    b: 80,
    c256: 226,
};
pub const INK_GOOD: Ink = Ink {
    r: 90,
    g: 220,
    b: 120,
    c256: 82,
};
pub const INK_BAD: Ink = Ink {
    r: 255,
    g: 100,
    b: 100,
    c256: 196,
};
pub const INK_WARN: Ink = Ink {
    r: 255,
    g: 170,
    b: 70,
    c256: 208,
};
pub const INK_SECTOR: Ink = Ink {
    r: 90,
    g: 220,
    b: 255,
    c256: 51,
};
pub const INK_PURPLE: Ink = Ink {
    r: 205,
    g: 140,
    b: 255,
    c256: 141,
};
pub const INK_ROAD: Ink = Ink {
    r: 110,
    g: 120,
    b: 135,
    c256: 244,
};
/// Wet asphalt in Light rain and Heavy rain: darker and bluer than dry tarmac.
pub const INK_ROAD_WET: Ink = Ink {
    r: 58,
    g: 76,
    b: 102,
    c256: 60,
};
/// Rain marks scattered over the Textmode map in wet Weather presets.
pub const INK_RAIN: Ink = Ink {
    r: 140,
    g: 178,
    b: 220,
    c256: 110,
};
/// Tunnel spans are drawn in a cooler blue-grey so they stand out on the map.
pub const INK_TUNNEL: Ink = Ink {
    r: 70,
    g: 115,
    b: 175,
    c256: 67,
};
/// Pit lane tarmac on the Textmode map: lighter and warmer than the road.
pub const INK_PIT: Ink = Ink {
    r: 170,
    g: 180,
    b: 195,
    c256: 247,
};
pub const INK_START: Ink = Ink {
    r: 255,
    g: 255,
    b: 255,
    c256: 231,
};
pub const INK_CAR: Ink = Ink {
    r: 255,
    g: 230,
    b: 60,
    c256: 226,
};
/// AI car colours on the Textmode map, one per team palette index (0..=9) so
/// all ten fictional teams stand out from the yellow player car.
pub const INK_CAR_RED: Ink = Ink {
    r: 255,
    g: 80,
    b: 70,
    c256: 203,
};
pub const INK_CAR_BLUE: Ink = Ink {
    r: 90,
    g: 150,
    b: 255,
    c256: 75,
};
pub const INK_CAR_ORANGE: Ink = Ink {
    r: 255,
    g: 140,
    b: 50,
    c256: 208,
};
pub const INK_CAR_GREEN: Ink = Ink {
    r: 90,
    g: 220,
    b: 120,
    c256: 78,
};
pub const INK_CAR_PURPLE: Ink = Ink {
    r: 205,
    g: 140,
    b: 255,
    c256: 141,
};
pub const INK_CAR_TEAL: Ink = Ink {
    r: 70,
    g: 210,
    b: 210,
    c256: 80,
};
pub const INK_CAR_YELLOW: Ink = Ink {
    r: 240,
    g: 200,
    b: 70,
    c256: 221,
};
pub const INK_CAR_WHITE: Ink = Ink {
    r: 235,
    g: 235,
    b: 240,
    c256: 255,
};
pub const INK_CAR_SILVER: Ink = Ink {
    r: 150,
    g: 175,
    b: 210,
    c256: 152,
};
pub const INK_CAR_GOLD: Ink = Ink {
    r: 225,
    g: 180,
    b: 90,
    c256: 178,
};
/// Ghost car colour on the Textmode map: pale icy blue so it reads apart from
/// the yellow player car and every AI team colour.
pub const INK_GHOST: Ink = Ink {
    r: 170,
    g: 225,
    b: 240,
    c256: 153,
};
pub const INK_DIM: Ink = Ink {
    r: 120,
    g: 125,
    b: 135,
    c256: 242,
};

/// Colour for an AI car's team palette index (0..=9); the player's car is
/// drawn on top in [`INK_CAR`].
pub fn team_ink(team: u8) -> Ink {
    match team {
        0 => INK_CAR_RED,
        1 => INK_CAR_BLUE,
        2 => INK_CAR_ORANGE,
        3 => INK_CAR_GREEN,
        4 => INK_CAR_YELLOW,
        5 => INK_CAR_PURPLE,
        6 => INK_CAR_TEAL,
        7 => INK_CAR_WHITE,
        8 => INK_CAR_SILVER,
        9 => INK_CAR_GOLD,
        _ => INK_DIM,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    ch: char,
    ink: Ink,
    bold: bool,
    /// Optional background colour; `None` keeps the terminal default.
    bg: Option<Ink>,
}

const BLANK: Cell = Cell {
    ch: ' ',
    ink: INK_DEFAULT,
    bold: false,
    bg: None,
};

/// Reusable cell grid. Cleared and rewritten each frame; resized only when the
/// terminal size changes.
pub struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![BLANK; cols * rows],
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        self.cells.clear();
        self.cells.resize(cols * rows, BLANK);
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn clear(&mut self) {
        self.cells.fill(BLANK);
    }

    pub fn put(&mut self, col: usize, row: usize, ch: char, ink: Ink, bold: bool) {
        if col < self.cols && row < self.rows {
            self.cells[row * self.cols + col] = Cell {
                ch,
                ink,
                bold,
                bg: None,
            };
        }
    }

    /// Writes one cell with a background colour; used by the Paddock selection
    /// bar and wordmark chip.
    pub fn put_bg(&mut self, col: usize, row: usize, ch: char, ink: Ink, bg: Ink, bold: bool) {
        if col < self.cols && row < self.rows {
            self.cells[row * self.cols + col] = Cell {
                ch,
                ink,
                bold,
                bg: Some(bg),
            };
        }
    }

    /// Writes text left to right from `col`; returns the column after the text.
    pub fn put_str(&mut self, col: usize, row: usize, text: &str, ink: Ink, bold: bool) -> usize {
        let mut at = col;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            self.put(at, row, ch, ink, bold);
            at += 1;
        }
        at
    }

    /// Renders the grid as ANSI cursor-addressed rows, switching colour only
    /// when the ink changes to keep each frame small.
    pub fn render(&self, mode: ColourMode, out: &mut String) {
        out.clear();
        out.push_str("\x1b[H");
        let mut current: Option<(Ink, bool, Option<Ink>)> = None;
        for row in 0..self.rows {
            if row > 0 {
                let _ = write!(out, "\x1b[{};1H", row + 1);
            }
            self.render_row(row, mode, &mut current, out);
        }
        out.push_str("\x1b[0m");
    }

    /// Renders only `rows` with absolute cursor addressing. The 3D view uses
    /// this to refresh the HUD rows above and below the image without touching
    /// the image's cell rectangle.
    pub fn render_rows(&self, mode: ColourMode, rows: &[usize], out: &mut String) {
        out.clear();
        let mut current: Option<(Ink, bool, Option<Ink>)> = None;
        for &row in rows {
            if row >= self.rows {
                continue;
            }
            let _ = write!(out, "\x1b[{};1H", row + 1);
            self.render_row(row, mode, &mut current, out);
        }
        out.push_str("\x1b[0m");
    }

    fn render_row(
        &self,
        row: usize,
        mode: ColourMode,
        current: &mut Option<(Ink, bool, Option<Ink>)>,
        out: &mut String,
    ) {
        for col in 0..self.cols {
            let cell = self.cells[row * self.cols + col];
            if *current != Some((cell.ink, cell.bold, cell.bg)) {
                out.push_str("\x1b[0m");
                match mode {
                    ColourMode::TrueColor => {
                        let _ = write!(
                            out,
                            "\x1b[38;2;{};{};{}m",
                            cell.ink.r, cell.ink.g, cell.ink.b
                        );
                    }
                    ColourMode::Ansi256 => {
                        let _ = write!(out, "\x1b[38;5;{}m", cell.ink.c256);
                    }
                }
                if let Some(bg) = cell.bg {
                    match mode {
                        ColourMode::TrueColor => {
                            let _ = write!(out, "\x1b[48;2;{};{};{}m", bg.r, bg.g, bg.b);
                        }
                        ColourMode::Ansi256 => {
                            let _ = write!(out, "\x1b[48;5;{}m", bg.c256);
                        }
                    }
                }
                if cell.bold {
                    out.push_str("\x1b[1m");
                }
                *current = Some((cell.ink, cell.bold, cell.bg));
            }
            out.push(cell.ch);
        }
    }
}

/// Glyph drawn on the map for the racing line in Beginner (render-only).
const RACING_LINE_GLYPH: char = '•';
/// Longitudinal deceleration below which the racing line is drawn as braking,
/// m/s^2, from the slope of the track's speed profile (render-only; the pack
/// profile brakes at about -30 m/s^2 and accelerates at about +11 m/s^2).
const RACING_LINE_BRAKE_ACCEL_MS2: f64 = -3.0;
/// Longitudinal acceleration above which the racing line is drawn as full
/// throttle, m/s^2 (render-only; corners sit near zero).
const RACING_LINE_THROTTLE_ACCEL_MS2: f64 = 1.0;

/// Heading arrows in 45 degree steps starting at `+x` (east, screen right).
const ARROWS: [char; 8] = ['→', '↗', '↑', '↖', '←', '↙', '↓', '↘'];

/// Arrow character for a heading in radians, counter-clockwise from `+x`.
pub fn heading_arrow(yaw: f64) -> char {
    let octant = (yaw / (PI / 4.0)).round() as i32;
    ARROWS[octant.rem_euclid(8) as usize]
}

/// How world axes map onto the terminal grid. North-up uses east to the right
/// and north up; Rotated turns the map a quarter turn so a long north-south
/// circuit (such as Monza) uses the width of the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MapOrientation {
    NorthUp,
    Rotated,
}

/// Static track map rasterised once per terminal size from any track pack's
/// centreline, plus the transform from world metres to cells for drawing the
/// car. Bridges (the Suzuka overpass) are marked with a `╬` glyph and tunnel
/// spans use the tunnel ink.
pub struct TrackMap {
    cols: usize,
    map_rows: usize,
    row_offset: usize,
    orientation: MapOrientation,
    center_u: f64,
    center_v: f64,
    cell_w: f64,
    base: Vec<Cell>,
    /// Map grid cell of every pit box, in slot order.
    pit_box_cells: Vec<(usize, usize)>,
}

impl TrackMap {
    /// Builds the map layer for terminal rows `row_offset..screen_rows - 1`
    /// (the last row is reserved for the hint line). `racing_line` draws the
    /// Beginner racing line over the road in braking/coast/throttle colours.
    /// Wet Weather presets draw darker wet asphalt and rain marks.
    pub fn new(
        track: &TrackGeometry,
        cols: usize,
        screen_rows: usize,
        racing_line: bool,
        weather: WeatherPreset,
    ) -> Self {
        let row_offset = 5usize.min(screen_rows.saturating_sub(1));
        let map_rows = screen_rows.saturating_sub(row_offset + 1).max(1);
        Self::build(track, cols, map_rows, row_offset, racing_line, weather)
    }

    /// Builds a small standalone map for a Paddock info card, drawn directly
    /// into a `cols` × `rows` cell region with no reserved HUD rows.
    pub fn mini(track: &TrackGeometry, cols: usize, rows: usize, weather: WeatherPreset) -> Self {
        Self::build(track, cols.max(1), rows.max(1), 0, false, weather)
    }

    fn build(
        track: &TrackGeometry,
        cols: usize,
        map_rows: usize,
        row_offset: usize,
        racing_line: bool,
        weather: WeatherPreset,
    ) -> Self {
        let frames = track.samples().frames();
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_z = f64::INFINITY;
        let mut max_z = f64::NEG_INFINITY;
        for frame in frames {
            min_x = min_x.min(frame.x);
            max_x = max_x.max(frame.x);
            min_z = min_z.min(frame.z);
            max_z = max_z.max(frame.z);
        }
        if !min_x.is_finite() || !min_z.is_finite() {
            min_x = -1.0;
            max_x = 1.0;
            min_z = -1.0;
            max_z = 1.0;
        }
        let center_x = 0.5 * (min_x + max_x);
        let center_z = 0.5 * (min_z + max_z);
        let x_range = (max_x - min_x).max(1.0);
        let z_range = (max_z - min_z).max(1.0);
        let avail_cols = cols.saturating_sub(2).max(1) as f64;
        let avail_rows = map_rows.saturating_sub(1).max(1) as f64;
        // Character cells are about twice as tall as wide.
        let cell_w_north = (x_range / avail_cols).max(z_range / (2.0 * avail_rows));
        let cell_w_rotated = (z_range / avail_cols).max(x_range / (2.0 * avail_rows));
        let (orientation, center_u, center_v, cell_w) = if cell_w_rotated < cell_w_north {
            (MapOrientation::Rotated, center_z, center_x, cell_w_rotated)
        } else {
            (MapOrientation::NorthUp, center_x, center_z, cell_w_north)
        };
        let mut map = Self {
            cols,
            map_rows,
            row_offset,
            orientation,
            center_u,
            center_v,
            cell_w: cell_w.max(1e-6),
            base: vec![BLANK; cols * map_rows],
            pit_box_cells: Vec::new(),
        };

        // Road ribbon: centreline polyline, closing the loop.
        let pack = track.pack();
        let road_ink = if weather.is_wet() {
            INK_ROAD_WET
        } else {
            INK_ROAD
        };
        for index in 0..frames.len() {
            let a = frames[index];
            let b = frames[(index + 1) % frames.len()];
            map.line(a.x, a.z, b.x, b.z, road_ink);
        }

        // Pit lane: the open path from entry to exit drawn in a lighter ink
        // and block shade so it reads beside the main straight.
        let pit_path = &pack.pit_lane.path;
        for index in 0..pit_path.len().saturating_sub(1) {
            let a = pit_path[index];
            let b = pit_path[index + 1];
            map.line_with(a[0], a[1], b[0], b[1], '▓', INK_PIT);
        }
        map.pit_box_cells = pack
            .pit_lane
            .boxes
            .iter()
            .map(|slot| map.cell_of(slot.x, slot.z))
            .collect();

        // Tunnel spans recoloured so features such as the Monaco tunnel read.
        for tunnel in &pack.features.tunnels {
            for frame in frames {
                let inside = if tunnel.start_s_m <= tunnel.end_s_m {
                    frame.s_m >= tunnel.start_s_m && frame.s_m <= tunnel.end_s_m
                } else {
                    frame.s_m >= tunnel.start_s_m || frame.s_m <= tunnel.end_s_m
                };
                if inside {
                    let (col, row) = map.cell_of(frame.x, frame.z);
                    map.put_base(col, row, '█', INK_TUNNEL, false);
                }
            }
        }
        if racing_line {
            map.draw_racing_line(track);
        }

        // Start/finish line and the two sector lines across the track width.
        map.cross_line(track, 0.0, INK_START, 'S');
        for (index, sector) in pack.sectors.iter().enumerate().take(2) {
            let marker = char::from_digit(index as u32 + 1, 10).unwrap_or('|');
            map.cross_line(track, sector.end_s_m, INK_SECTOR, marker);
        }
        // Mark each bridge at the middle of its span so the figure of eight
        // reads as an overpass on the map.
        for bridge in &pack.features.bridges {
            let frame = track.frame(0.5 * (bridge.start_s_m + bridge.end_s_m));
            let (col, row) = map.cell_of(frame.x, frame.z);
            map.put_base(col, row, '╬', INK_WARN, true);
        }
        map.sprinkle_rain(weather);
        map
    }

    /// Scatters rain marks over empty map cells in wet Weather presets: sparse
    /// `'` in Light rain, denser `/` in Heavy rain. Deterministic per cell, so
    /// the map redraws identically every frame.
    fn sprinkle_rain(&mut self, weather: WeatherPreset) {
        let (glyph, period) = match weather {
            WeatherPreset::Dry => return,
            WeatherPreset::LightRain => ('\'', 13usize),
            WeatherPreset::HeavyRain => ('/', 6usize),
        };
        for row in 0..self.map_rows {
            for col in 0..self.cols {
                let index = row * self.cols + col;
                if self.base[index].ch == ' ' && (col * 37 + row * 61 + 11) % period == 0 {
                    self.base[index] = Cell {
                        ch: glyph,
                        ink: INK_RAIN,
                        bold: false,
                        bg: None,
                    };
                }
            }
        }
    }

    fn uv(&self, x: f64, z: f64) -> (f64, f64) {
        match self.orientation {
            MapOrientation::NorthUp => (x, z),
            MapOrientation::Rotated => (z, x),
        }
    }

    fn cell_of(&self, x: f64, z: f64) -> (usize, usize) {
        let (u, v) = self.uv(x, z);
        let cell_h = 2.0 * self.cell_w;
        let col_f = ((u - self.center_u) / self.cell_w + (self.cols as f64 - 1.0) / 2.0).round();
        let row_f = ((self.center_v - v) / cell_h + (self.map_rows as f64 - 1.0) / 2.0).round();
        let col = (col_f as isize).clamp(0, self.cols.saturating_sub(1) as isize) as usize;
        let row = (row_f as isize).clamp(0, self.map_rows.saturating_sub(1) as isize) as usize;
        (col, row)
    }

    fn screen_yaw(&self, yaw: f64) -> f64 {
        match self.orientation {
            MapOrientation::NorthUp => yaw,
            // u = z (right) and v = x (up): screen angle is pi/2 - yaw.
            MapOrientation::Rotated => std::f64::consts::FRAC_PI_2 - yaw,
        }
    }

    fn put_base(&mut self, col: usize, row: usize, ch: char, ink: Ink, bold: bool) {
        if col < self.cols && row < self.map_rows {
            self.base[row * self.cols + col] = Cell {
                ch,
                ink,
                bold,
                bg: None,
            };
        }
    }

    fn line(&mut self, x0: f64, z0: f64, x1: f64, z1: f64, ink: Ink) {
        self.line_with(x0, z0, x1, z1, '█', ink);
    }

    fn line_with(&mut self, x0: f64, z0: f64, x1: f64, z1: f64, ch: char, ink: Ink) {
        let (c0, r0) = self.cell_of(x0, z0);
        let (c1, r1) = self.cell_of(x1, z1);
        let (c0, r0, c1, r1) = (c0 as isize, r0 as isize, c1 as isize, r1 as isize);
        let steps = (c1 - c0).abs().max((r1 - r0).abs()).max(1);
        for step in 0..=steps {
            let t = step as f64 / steps as f64;
            let col = c0 + ((c1 - c0) as f64 * t).round() as isize;
            let row = r0 + ((r1 - r0) as f64 * t).round() as isize;
            if col >= 0 && row >= 0 {
                self.put_base(col as usize, row as usize, ch, ink, false);
            }
        }
    }

    /// Draws the racing line over the road cells: braking segments red, full
    /// throttle green and coasting or steady-corner segments amber, classified
    /// from the slope of the pack's speed profile.
    fn draw_racing_line(&mut self, track: &TrackGeometry) {
        let pack = track.pack();
        let frames = track.samples().frames();
        let offsets = &pack.racing_line.offset_m;
        let speeds = &pack.racing_line.speed_kmh;
        let count = frames.len();
        if count == 0 || offsets.len() != count || speeds.len() != count {
            return;
        }
        let length = track.length_m();
        for index in 0..count {
            let next = (index + 1) % count;
            let frame = frames[index];
            let end_s = if next == 0 {
                frames[next].s_m + length
            } else {
                frames[next].s_m
            };
            let ds = (end_s - frame.s_m).max(1e-6);
            let v0 = speeds[index] / 3.6;
            let v1 = speeds[next] / 3.6;
            let accel = (v1 * v1 - v0 * v0) / (2.0 * ds);
            let ink = if accel < RACING_LINE_BRAKE_ACCEL_MS2 {
                INK_BAD
            } else if accel > RACING_LINE_THROTTLE_ACCEL_MS2 {
                INK_GOOD
            } else {
                INK_WARN
            };
            let x = frame.x + frame.left_x * offsets[index];
            let z = frame.z + frame.left_z * offsets[index];
            let (col, row) = self.cell_of(x, z);
            self.put_base(col, row, RACING_LINE_GLYPH, ink, true);
        }
    }

    /// Draws a short gate perpendicular to the track at `s_m`: a line of cells
    /// with a marker character at the centre. At this map scale the track is
    /// one cell wide, so a fixed-size gate keeps the line readable.
    fn cross_line(&mut self, track: &TrackGeometry, s_m: f64, ink: Ink, marker: char) {
        let frame = track.frame(s_m);
        let (col, row) = self.cell_of(frame.x, frame.z);
        let (du, dv) = match self.orientation {
            MapOrientation::NorthUp => (frame.tangent_x, frame.tangent_z),
            MapOrientation::Rotated => (frame.tangent_z, frame.tangent_x),
        };
        // Direction of travel in cell coordinates (columns, rows), including
        // the 2:1 cell aspect; its perpendicular gives the gate direction.
        let tangent_c = du;
        let tangent_r = -0.5 * dv;
        let length = tangent_c.hypot(tangent_r).max(1e-9);
        let perp_c = tangent_r / length;
        let perp_r = -tangent_c / length;
        for offset in [-1.0_f64, 0.0, 1.0] {
            let c = col as isize + (perp_c * offset).round() as isize;
            let r = row as isize + (perp_r * offset).round() as isize;
            if c < 0 || r < 0 {
                continue;
            }
            let (c, r) = (c as usize, r as usize);
            if offset == 0.0 {
                self.put_base(c, r, marker, ink, true);
            } else {
                self.put_base(c, r, '▓', ink, false);
            }
        }
    }

    /// Copies the static map into the frame grid.
    pub fn blit(&self, grid: &mut Grid) {
        self.blit_at(grid, 0, self.row_offset);
    }

    /// Copies the static map into the frame grid with its top-left cell at
    /// (`left`, `top`); used by the Paddock mini map.
    pub fn blit_at(&self, grid: &mut Grid, left: usize, top: usize) {
        for row in 0..self.map_rows {
            let screen_row = top + row;
            if screen_row >= grid.rows {
                break;
            }
            for col in 0..self.cols {
                let screen_col = left + col;
                if screen_col >= grid.cols {
                    break;
                }
                let cell = self.base[row * self.cols + col];
                if cell.ch != ' ' {
                    grid.put(screen_col, screen_row, cell.ch, cell.ink, cell.bold);
                }
            }
        }
    }

    /// Draws the player's car at an interpolated pose with its heading arrow
    /// in the yellow player colour.
    pub fn draw_car(&self, grid: &mut Grid, pose: &Pose) {
        self.draw_car_with_ink(grid, pose, INK_CAR);
    }

    /// Draws a car at an interpolated pose with its heading arrow in `ink`;
    /// AI cars use their team colour so they stand out from the player.
    pub fn draw_car_with_ink(&self, grid: &mut Grid, pose: &Pose, ink: Ink) {
        let (col, row) = self.cell_of(pose.x, pose.z);
        let screen_row = self.row_offset + row;
        if screen_row < grid.rows {
            grid.put(
                col,
                screen_row,
                heading_arrow(self.screen_yaw(pose.yaw)),
                ink,
                true,
            );
        }
    }

    /// Marks the player's pit box on the map: amber normally, red while the
    /// car is stopped in it for service, green after the stop is complete and
    /// the car is released. Drawn over the car so the box state reads at stop.
    pub fn draw_pit_box(&self, grid: &mut Grid, snapshot: &SessionSnapshot) {
        let Some(&(col, row)) = self
            .pit_box_cells
            .get(usize::from(snapshot.pit_box_slot.saturating_sub(1)))
        else {
            return;
        };
        let screen_row = self.row_offset + row;
        if screen_row >= grid.rows {
            return;
        }
        let (ink, bold) = match snapshot.pit_phase {
            PitPhase::OnTrack | PitPhase::InLane => (INK_ACCENT, false),
            PitPhase::Stopped => (INK_BAD, true),
            PitPhase::Released => (INK_GOOD, true),
        };
        grid.put(col, screen_row, '▣', ink, bold);
    }
}

#[cfg(test)]
mod tests {
    use super::{INK_BAD, INK_GOOD, INK_PIT, TrackMap};
    use crate::session_ui::load_track;
    use engine::SteeringCalibration;
    use engine::TrackId;
    use engine::car::{Compound, WeatherPreset};
    use engine::input::{ActionState, Preset};
    use engine::session::{PIT_STOP_TICKS, PitPhase, Session, SessionConfig};

    #[test]
    fn ten_team_inks_are_distinct_and_none_is_the_player_colour() {
        let mut inks: std::collections::BTreeSet<(u8, u8, u8, u8)> =
            std::collections::BTreeSet::new();
        let player = (
            super::INK_CAR.r,
            super::INK_CAR.g,
            super::INK_CAR.b,
            super::INK_CAR.c256,
        );
        for team in 0..engine::roster::TEAM_COUNT as u8 {
            let ink = super::team_ink(team);
            assert!(
                inks.insert((ink.r, ink.g, ink.b, ink.c256)),
                "team {team} ink must be distinct"
            );
            assert_ne!(
                (ink.r, ink.g, ink.b, ink.c256),
                player,
                "team {team} ink must differ from the player marker"
            );
        }
        assert_eq!(super::team_ink(200), super::INK_DIM);
    }

    #[test]
    fn pit_lane_and_box_are_drawn_and_coloured_by_pit_phase() {
        let track = load_track(TrackId::Monza).expect("Monza pack");
        let map = TrackMap::new(&track, 120, 30, false, WeatherPreset::Dry);
        assert_eq!(map.pit_box_cells.len(), track.pack().pit_lane.boxes.len());
        let pit_cells = map
            .base
            .iter()
            .filter(|cell| cell.ch == '▓' && cell.ink == INK_PIT)
            .count();
        assert!(
            pit_cells > 0,
            "the pit lane path should be drawn on the map"
        );

        // Park the car stationary in the player's box.
        let config = SessionConfig {
            preset: Preset::Beginner,
            calibration: SteeringCalibration::X,
            substeps: 4,
            seed: 130,
            weather: WeatherPreset::Dry,
            compound: Compound::Medium,
        };
        let mut session = Session::new(track.clone(), config);
        let slot = session.snapshot().pit_box_slot;
        let box_s = track
            .pit_box_lane_s_m(slot)
            .expect("player box lane station");
        let frame = track.pit_lane_frame(box_s);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        session.place_car(frame.x, frame.z, yaw, 0.0, 1);
        session.tick(ActionState::default()); // OnTrack -> InLane
        session.tick(ActionState::default()); // InLane -> Stopped
        let stopped = session.snapshot();
        assert_eq!(stopped.pit_phase, PitPhase::Stopped);

        let mut grid = super::Grid::new(120, 30);
        map.blit(&mut grid);
        map.draw_pit_box(&mut grid, &stopped);
        let (col, row) = map.pit_box_cells[usize::from(slot - 1)];
        let screen_row = map.row_offset + row;
        let cell = grid.cells[screen_row * grid.cols + col];
        assert_eq!(cell.ch, '▣');
        assert_eq!(cell.ink, INK_BAD, "stopped box marker is red");

        for _ in 0..PIT_STOP_TICKS {
            session.tick(ActionState::default());
        }
        let released = session.snapshot();
        assert_eq!(released.pit_phase, PitPhase::Released);
        map.draw_pit_box(&mut grid, &released);
        let cell = grid.cells[screen_row * grid.cols + col];
        assert_eq!(cell.ch, '▣');
        assert_eq!(cell.ink, INK_GOOD, "released box marker is green");
    }

    #[test]
    fn ghost_car_is_drawn_on_the_textmode_map_in_the_ghost_ink() {
        use super::INK_GHOST;
        use engine::session::Pose;
        let track = load_track(TrackId::Monza).expect("Monza pack");
        let map = TrackMap::new(&track, 120, 30, false, WeatherPreset::Dry);
        let mut grid = super::Grid::new(120, 30);
        map.blit(&mut grid);
        let frame = track.frame(300.0);
        let pose = Pose {
            x: frame.x,
            z: frame.z,
            yaw: frame.tangent_z.atan2(frame.tangent_x),
        };
        map.draw_car_with_ink(&mut grid, &pose, INK_GHOST);
        let ghost_cells = grid
            .cells
            .iter()
            .filter(|cell| cell.ink == INK_GHOST && cell.ch != ' ')
            .count();
        assert_eq!(
            ghost_cells, 1,
            "the Ghost car draws one coloured arrow cell"
        );
        assert_ne!(
            INK_GHOST,
            super::INK_CAR,
            "Ghost ink differs from the player's"
        );
    }
}
