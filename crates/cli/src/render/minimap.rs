//! CPU minimap overlay drawn inside the 3D view image after GPU readback.
//!
//! The static track tile (dark panel, centreline outline, start/finish and
//! sector ticks) is cached per frame size and rebuilt only when the
//! resolution tier changes. Each frame copies that tile into the top-right
//! corner of the RGBA buffer and stamps fixed-size, `Copy` markers on top:
//! the yellow player arrow, icy-blue Ghost dot and team-coloured AI dots.
//! Render-only: no simulation, input or multiplayer state reads this module.

use std::f32::consts::FRAC_PI_2;

use engine::track::TrackGeometry;

use crate::textmode::{INK_CAR, INK_GHOST, INK_SECTOR, INK_START, Ink, team_ink};

/// Largest marker count in one frame: a 20-car race grid.
pub const MAX_MARKERS: usize = 20;
/// Panel side as a fraction of frame height (`frame_height / 4`).
const PANEL_HEIGHT_DIVISOR: u32 = 4;
/// Panel margin from the top and right image edges (`frame_height / 40`).
const PANEL_MARGIN_DIVISOR: u32 = 40;
/// Inner map padding as a fraction of the panel side.
const PANEL_PADDING_FRACTION: f32 = 0.09;
/// Smallest map padding inside the panel, pixels.
const MIN_PANEL_PADDING_PX: f32 = 2.0;
/// Largest share of the panel side used for padding on one side.
const MAX_PANEL_PADDING_FRACTION: f32 = 0.25;
/// Map stroke thickness relative to panel side (1.4-3 px across tiers).
const STROKE_DIVISOR: f32 = 64.0;
/// Dot radius relative to panel side (2.0-3.4 px across tiers).
const DOT_RADIUS_DIVISOR: f32 = 54.0;
/// Player arrow length relative to panel side (5-11 px across tiers).
const ARROW_SIZE_FRACTION: f32 = 0.065;
/// Anti-aliasing sub-samples per axis for the player arrow triangle.
const ARROW_SUPERSAMPLE: usize = 4;

/// Dark translucent panel background.
const PANEL_BG: [u8; 4] = [8, 12, 20, 235];
/// Subtle slate panel border.
const PANEL_BORDER: [u8; 4] = [88, 104, 130, 255];
/// Track centreline outline on the dark panel.
const TRACK_INK: [u8; 4] = [196, 206, 222, 255];

/// One marker drawn on the minimap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarkerRole {
    /// The viewer's car: a yellow heading arrow.
    Player,
    /// The Time Trial Ghost: an icy-blue dot.
    Ghost,
    /// Another car: a dot in its team's colour.
    Opponent(u8),
}

/// World position and heading of one minimap marker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Marker {
    pub x: f32,
    pub z: f32,
    pub yaw: f32,
    pub role: MarkerRole,
}

const EMPTY_MARKER: Marker = Marker {
    x: 0.0,
    z: 0.0,
    yaw: 0.0,
    role: MarkerRole::Player,
};

/// Fixed-size, `Copy` marker list carried with a pending frame so the minimap
/// drawn on presentation matches the frame rendered one iteration earlier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerSet {
    markers: [Marker; MAX_MARKERS],
    len: usize,
}

impl MarkerSet {
    pub const EMPTY: Self = Self {
        markers: [EMPTY_MARKER; MAX_MARKERS],
        len: 0,
    };

    /// Appends a marker; extra markers beyond [`MAX_MARKERS`] are ignored.
    pub fn push(&mut self, marker: Marker) {
        if self.len < MAX_MARKERS {
            self.markers[self.len] = marker;
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[Marker] {
        &self.markers[..self.len]
    }
}

impl Default for MarkerSet {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Screen-space rectangle of the minimap panel inside a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelRect {
    pub x: u32,
    pub y: u32,
    pub side: u32,
}

impl PanelRect {
    /// Top-right square panel for a `width`×`height` frame, clipped to fit
    /// inside small frames.
    pub fn for_frame(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let side = (height / PANEL_HEIGHT_DIVISOR)
            .max(1)
            .min(width)
            .min(height);
        let margin = (height / PANEL_MARGIN_DIVISOR).max(1);
        let margin_x = margin.min(width - side);
        let margin_y = margin.min(height - side);
        Some(Self {
            x: width - side - margin_x,
            y: margin_y,
            side,
        })
    }
}

/// How world axes map onto the panel: North-up keeps +z (north) at the top;
/// Rotated turns the map a quarter turn so a tall circuit runs across the
/// panel, exactly like the wide-terminal Textmode map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    NorthUp,
    Rotated,
}

/// World-metres to panel-pixel mapping for one frame size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapTransform {
    pub rect: PanelRect,
    pub orientation: Orientation,
    pub scale: f32,
    center_px: f32,
    center_u: f32,
    center_v: f32,
}

impl MapTransform {
    /// Fits the track's centreline bounds inside `rect` using the Textmode
    /// `TrackMap` fit rule: compare the scale both orientations need and pick
    /// the smaller. The square panel fits both equally, so a tall circuit
    /// breaks the tie toward Rotated (Textmode on a wide terminal rotates it
    /// for the same reason).
    pub fn for_track(track: &TrackGeometry, rect: PanelRect) -> Self {
        let frames = track.samples().frames();
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for frame in frames {
            let x = frame.x as f32;
            let z = frame.z as f32;
            if x.is_finite() && z.is_finite() {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_z = min_z.min(z);
                max_z = max_z.max(z);
            }
        }
        if !min_x.is_finite() || !max_x.is_finite() || !min_z.is_finite() || !max_z.is_finite() {
            min_x = -1.0;
            max_x = 1.0;
            min_z = -1.0;
            max_z = 1.0;
        }
        let center_x = 0.5 * (min_x + max_x);
        let center_z = 0.5 * (min_z + max_z);
        let x_range = (max_x - min_x).max(1.0);
        let z_range = (max_z - min_z).max(1.0);
        let side = rect.side as f32;
        let pad = (side * PANEL_PADDING_FRACTION)
            .max(MIN_PANEL_PADDING_PX)
            .min(side * MAX_PANEL_PADDING_FRACTION);
        let avail = (side - 2.0 * pad).max(1.0);
        let north_required = (x_range / avail).max(z_range / avail);
        let rotated_required = (z_range / avail).max(x_range / avail);
        let orientation = if rotated_required < north_required
            || (z_range > x_range && rotated_required <= north_required)
        {
            Orientation::Rotated
        } else {
            Orientation::NorthUp
        };
        let (center_u, center_v, scale) = match orientation {
            Orientation::NorthUp => (center_x, center_z, (avail / x_range).min(avail / z_range)),
            Orientation::Rotated => (center_z, center_x, (avail / z_range).min(avail / x_range)),
        };
        Self {
            rect,
            orientation,
            scale: scale.max(1e-6),
            center_px: side * 0.5,
            center_u,
            center_v,
        }
    }

    /// World position to panel-local pixel coordinates (origin at the panel's
    /// top-left corner).
    pub fn world_to_local(&self, x: f32, z: f32) -> (f32, f32) {
        let (u, v) = match self.orientation {
            Orientation::NorthUp => (x, z),
            Orientation::Rotated => (z, x),
        };
        (
            self.center_px + (u - self.center_u) * self.scale,
            self.center_px - (v - self.center_v) * self.scale,
        )
    }

    /// World position to frame pixel coordinates.
    pub fn world_to_frame(&self, x: f32, z: f32) -> (f32, f32) {
        let (local_x, local_y) = self.world_to_local(x, z);
        (self.rect.x as f32 + local_x, self.rect.y as f32 + local_y)
    }

    /// Screen heading in radians counter-clockwise from screen right (`+x`),
    /// with screen up positive before pixel y is flipped.
    pub fn screen_yaw(&self, yaw: f32) -> f32 {
        match self.orientation {
            Orientation::NorthUp => yaw,
            Orientation::Rotated => FRAC_PI_2 - yaw,
        }
    }
}

struct CachedTile {
    width: u32,
    height: u32,
    rect: PanelRect,
    transform: MapTransform,
    tile: Vec<u8>,
    dot_radius: f32,
    arrow_size: f32,
}

/// Cached minimap for one circuit; call [`Minimap::compose`] once per
/// presented frame.
pub struct Minimap<'a> {
    track: &'a TrackGeometry,
    cache: Option<CachedTile>,
}

impl<'a> Minimap<'a> {
    pub fn new(track: &'a TrackGeometry) -> Self {
        Self { track, cache: None }
    }

    /// Draws the minimap and its markers over a `width`×`height` RGBA frame.
    /// Pixels outside the panel rectangle are never modified. Allocates only
    /// when the frame size changes (the cached track tile is rebuilt).
    pub fn compose(&mut self, pixels: &mut [u8], width: u32, height: u32, markers: &MarkerSet) {
        if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
            return;
        }
        let stale = self
            .cache
            .as_ref()
            .is_none_or(|cache| cache.width != width || cache.height != height);
        if stale {
            let Some(rect) = PanelRect::for_frame(width, height) else {
                return;
            };
            let transform = MapTransform::for_track(self.track, rect);
            let tile = build_tile(self.track, &transform);
            let side = rect.side as f32;
            self.cache = Some(CachedTile {
                width,
                height,
                rect,
                transform,
                tile,
                dot_radius: (side / DOT_RADIUS_DIVISOR).clamp(2.0, 3.4),
                arrow_size: (side * ARROW_SIZE_FRACTION).clamp(5.0, 11.0),
            });
        }
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        blit_tile(pixels, width, cache);
        let clip = Clip {
            x0: cache.rect.x as i32,
            y0: cache.rect.y as i32,
            x1: cache.rect.x.saturating_add(cache.rect.side) as i32,
            y1: cache.rect.y.saturating_add(cache.rect.side) as i32,
        };
        // Non-player markers first, then the player arrow on top.
        for player_pass in [false, true] {
            for marker in markers.as_slice() {
                let is_player = matches!(marker.role, MarkerRole::Player);
                if is_player != player_pass {
                    continue;
                }
                draw_marker(pixels, width, height, clip, cache, marker);
            }
        }
    }
}

fn ink_rgba(ink: Ink) -> [u8; 4] {
    [ink.r, ink.g, ink.b, 255]
}

fn marker_colour(role: MarkerRole) -> [u8; 4] {
    match role {
        MarkerRole::Player => ink_rgba(INK_CAR),
        MarkerRole::Ghost => ink_rgba(INK_GHOST),
        MarkerRole::Opponent(team) => ink_rgba(team_ink(team)),
    }
}

fn blit_tile(pixels: &mut [u8], width: u32, cache: &CachedTile) {
    let frame_stride = width as usize;
    let side = cache.rect.side as usize;
    for row in 0..side {
        let dst_start = ((cache.rect.y as usize + row) * frame_stride + cache.rect.x as usize) * 4;
        let src_start = row * side * 4;
        for col in 0..side {
            let src_index = src_start + col * 4;
            let dst_index = dst_start + col * 4;
            let Some(dst) = pixels.get_mut(dst_index..dst_index + 4) else {
                continue;
            };
            blit_over(dst, &cache.tile[src_index..src_index + 4]);
        }
    }
}

/// Composites an RGBA tile pixel over an opaque frame pixel.
fn blit_over(dst: &mut [u8], src: &[u8]) {
    let alpha = u32::from(src[3]);
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        dst[..3].copy_from_slice(&src[..3]);
        dst[3] = 255;
        return;
    }
    let inv = 255 - alpha;
    for channel in 0..3 {
        let blended = (u32::from(src[channel]) * alpha + u32::from(dst[channel]) * inv + 127) / 255;
        dst[channel] = blended as u8;
    }
    dst[3] = 255;
}

/// Builds the cached square panel: background, border, track outline,
/// start/finish tick and sector ticks.
fn build_tile(track: &TrackGeometry, transform: &MapTransform) -> Vec<u8> {
    let side = transform.rect.side as usize;
    let mut tile = vec![0u8; side * side * 4];
    for pixel in tile.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&PANEL_BG);
    }
    for index in 0..side {
        put_tile_pixel(&mut tile, side, index, 0, PANEL_BORDER);
        put_tile_pixel(&mut tile, side, index, side - 1, PANEL_BORDER);
        put_tile_pixel(&mut tile, side, 0, index, PANEL_BORDER);
        put_tile_pixel(&mut tile, side, side - 1, index, PANEL_BORDER);
    }
    let side_f = side as f32;
    let stroke = (side_f / STROKE_DIVISOR).clamp(1.4, 3.0);
    let clip = Clip {
        x0: 0,
        y0: 0,
        x1: side as i32,
        y1: side as i32,
    };
    let frames = track.samples().frames();
    {
        let mut canvas = Canvas::new(&mut tile, side as u32, side as u32, clip);
        if frames.len() >= 2 {
            for index in 0..frames.len() {
                let a = frames[index];
                let b = frames[(index + 1) % frames.len()];
                let (ax, ay) = transform.world_to_local(a.x as f32, a.z as f32);
                let (bx, by) = transform.world_to_local(b.x as f32, b.z as f32);
                draw_line(&mut canvas, ax, ay, bx, by, stroke * 0.5, TRACK_INK);
            }
        } else if let Some(frame) = frames.first() {
            let (px, py) = transform.world_to_local(frame.x as f32, frame.z as f32);
            draw_disc(&mut canvas, px, py, stroke * 0.5, TRACK_INK);
        }
        let tick_half = (side_f * 0.045).clamp(3.0, 7.0);
        let tick_width = (stroke + 0.5).max(1.8);
        draw_tick(
            &mut canvas,
            track,
            transform,
            0.0,
            ink_rgba(INK_START),
            tick_half * 1.2,
            tick_width,
        );
        let sectors = &track.pack().sectors;
        for sector in sectors.iter().take(sectors.len().saturating_sub(1)) {
            draw_tick(
                &mut canvas,
                track,
                transform,
                sector.end_s_m,
                ink_rgba(INK_SECTOR),
                tick_half,
                tick_width,
            );
        }
    }
    tile
}

fn put_tile_pixel(tile: &mut [u8], width: usize, x: usize, y: usize, colour: [u8; 4]) {
    let index = (y * width + x) * 4;
    if let Some(pixel) = tile.get_mut(index..index + 4) {
        pixel.copy_from_slice(&colour);
    }
}

fn draw_tick(
    canvas: &mut Canvas<'_>,
    track: &TrackGeometry,
    transform: &MapTransform,
    s_m: f64,
    colour: [u8; 4],
    half_len: f32,
    thickness: f32,
) {
    let frame = track.frame(s_m);
    let (px, py) = transform.world_to_local(frame.x as f32, frame.z as f32);
    let heading = transform.screen_yaw(frame.tangent_z.atan2(frame.tangent_x) as f32);
    let tangent_x = heading.cos();
    let tangent_y = -heading.sin();
    let normal_x = -tangent_y;
    let normal_y = tangent_x;
    draw_line(
        canvas,
        px - normal_x * half_len,
        py - normal_y * half_len,
        px + normal_x * half_len,
        py + normal_y * half_len,
        thickness * 0.5,
        colour,
    );
}

fn draw_marker(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    clip: Clip,
    cache: &CachedTile,
    marker: &Marker,
) {
    let (px, py) = cache.transform.world_to_frame(marker.x, marker.z);
    let colour = marker_colour(marker.role);
    let mut canvas = Canvas::new(pixels, width, height, clip);
    match marker.role {
        MarkerRole::Player => {
            let heading = cache.transform.screen_yaw(marker.yaw);
            let sin = heading.sin();
            let cos = heading.cos();
            // Pixel space has y pointing down, so a CCW screen heading is
            // (cos, -sin).
            let forward_x = cos;
            let forward_y = -sin;
            let right_x = -forward_y;
            let right_y = forward_x;
            let length = cache.arrow_size;
            let back = -length * 0.65;
            let half_width = length * 0.62;
            let tip = [px + forward_x * length, py + forward_y * length];
            let left = [
                px + forward_x * back + right_x * half_width,
                py + forward_y * back + right_y * half_width,
            ];
            let right = [
                px + forward_x * back - right_x * half_width,
                py + forward_y * back - right_y * half_width,
            ];
            draw_triangle(&mut canvas, tip, left, right, colour);
        }
        MarkerRole::Ghost | MarkerRole::Opponent(_) => {
            draw_disc(&mut canvas, px, py, cache.dot_radius, colour);
        }
    }
}

/// Inclusive-exclusive pixel clip rectangle in frame coordinates.
#[derive(Debug, Clone, Copy)]
struct Clip {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: i32,
    height: i32,
    clip: Clip,
}

impl<'a> Canvas<'a> {
    fn new(pixels: &'a mut [u8], width: u32, height: u32, clip: Clip) -> Self {
        Self {
            pixels,
            width: width as i32,
            height: height as i32,
            clip,
        }
    }

    fn blend(&mut self, x: i32, y: i32, colour: [u8; 4], coverage: f32) {
        if coverage <= 0.0
            || x < self.clip.x0
            || x >= self.clip.x1
            || y < self.clip.y0
            || y >= self.clip.y1
            || x < 0
            || y < 0
            || x >= self.width
            || y >= self.height
        {
            return;
        }
        let index = (y as usize * self.width as usize + x as usize) * 4;
        let Some(pixel) = self.pixels.get_mut(index..index + 4) else {
            return;
        };
        blend_rgba(pixel, colour, coverage);
    }
}

/// Source-over blend of a straight-alpha RGBA colour over one pixel.
fn blend_rgba(dst: &mut [u8], src: [u8; 4], coverage: f32) {
    let coverage = coverage.clamp(0.0, 1.0);
    if coverage <= 0.0 {
        return;
    }
    let src_alpha = (f32::from(src[3]) / 255.0) * coverage;
    if src_alpha <= 0.0 {
        return;
    }
    if src_alpha >= 1.0 {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = 255;
        return;
    }
    let dst_alpha = f32::from(dst[3]) / 255.0;
    let out_alpha = src_alpha + dst_alpha * (1.0 - src_alpha);
    if out_alpha <= 0.0 {
        dst[0] = 0;
        dst[1] = 0;
        dst[2] = 0;
        dst[3] = 0;
        return;
    }
    for channel in 0..3 {
        let value = (f32::from(src[channel]) * src_alpha
            + f32::from(dst[channel]) * dst_alpha * (1.0 - src_alpha))
            / out_alpha;
        dst[channel] = value.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn draw_line(
    canvas: &mut Canvas<'_>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    colour: [u8; 4],
) {
    let Some(min_x) = clamp_i32(
        (x0.min(x1) - radius - 1.0).floor(),
        canvas.clip.x0,
        canvas.clip.x1,
    ) else {
        return;
    };
    let Some(max_x) = clamp_i32(
        (x0.max(x1) + radius + 1.0).ceil(),
        canvas.clip.x0,
        canvas.clip.x1,
    ) else {
        return;
    };
    let Some(min_y) = clamp_i32(
        (y0.min(y1) - radius - 1.0).floor(),
        canvas.clip.y0,
        canvas.clip.y1,
    ) else {
        return;
    };
    let Some(max_y) = clamp_i32(
        (y0.max(y1) + radius + 1.0).ceil(),
        canvas.clip.y0,
        canvas.clip.y1,
    ) else {
        return;
    };
    let dx = x1 - x0;
    let dy = y1 - y0;
    let length_sq = dx * dx + dy * dy;
    for y in min_y..max_y {
        let py = y as f32 + 0.5;
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            let t = if length_sq > 1e-12 {
                (((px - x0) * dx + (py - y0) * dy) / length_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + dx * t;
            let cy = y0 + dy * t;
            let distance = ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt();
            let coverage = (radius + 0.5 - distance).clamp(0.0, 1.0);
            if coverage > 0.0 {
                canvas.blend(x, y, colour, coverage);
            }
        }
    }
}

fn draw_disc(canvas: &mut Canvas<'_>, cx: f32, cy: f32, radius: f32, colour: [u8; 4]) {
    let Some(min_x) = clamp_i32((cx - radius - 1.0).floor(), canvas.clip.x0, canvas.clip.x1) else {
        return;
    };
    let Some(max_x) = clamp_i32((cx + radius + 1.0).ceil(), canvas.clip.x0, canvas.clip.x1) else {
        return;
    };
    let Some(min_y) = clamp_i32((cy - radius - 1.0).floor(), canvas.clip.y0, canvas.clip.y1) else {
        return;
    };
    let Some(max_y) = clamp_i32((cy + radius + 1.0).ceil(), canvas.clip.y0, canvas.clip.y1) else {
        return;
    };
    for y in min_y..max_y {
        let py = y as f32 + 0.5;
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            let distance = ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt();
            let coverage = (radius + 0.5 - distance).clamp(0.0, 1.0);
            if coverage > 0.0 {
                canvas.blend(x, y, colour, coverage);
            }
        }
    }
}

fn draw_triangle(canvas: &mut Canvas<'_>, a: [f32; 2], b: [f32; 2], c: [f32; 2], colour: [u8; 4]) {
    let min_x_pt = a[0].min(b[0]).min(c[0]);
    let max_x_pt = a[0].max(b[0]).max(c[0]);
    let min_y_pt = a[1].min(b[1]).min(c[1]);
    let max_y_pt = a[1].max(b[1]).max(c[1]);
    let Some(min_x) = clamp_i32((min_x_pt - 1.0).floor(), canvas.clip.x0, canvas.clip.x1) else {
        return;
    };
    let Some(max_x) = clamp_i32((max_x_pt + 1.0).ceil(), canvas.clip.x0, canvas.clip.x1) else {
        return;
    };
    let Some(min_y) = clamp_i32((min_y_pt - 1.0).floor(), canvas.clip.y0, canvas.clip.y1) else {
        return;
    };
    let Some(max_y) = clamp_i32((max_y_pt + 1.0).ceil(), canvas.clip.y0, canvas.clip.y1) else {
        return;
    };
    let samples = ARROW_SUPERSAMPLE * ARROW_SUPERSAMPLE;
    let step = 1.0 / ARROW_SUPERSAMPLE as f32;
    for y in min_y..max_y {
        for x in min_x..max_x {
            let mut hits = 0usize;
            for sy in 0..ARROW_SUPERSAMPLE {
                let py = y as f32 + (sy as f32 + 0.5) * step;
                for sx in 0..ARROW_SUPERSAMPLE {
                    let px = x as f32 + (sx as f32 + 0.5) * step;
                    if point_in_triangle([px, py], a, b, c) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                canvas.blend(x, y, colour, hits as f32 / samples as f32);
            }
        }
    }
}

fn point_in_triangle(p: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
    let edge = |start: [f32; 2], end: [f32; 2]| {
        (end[0] - start[0]) * (p[1] - start[1]) - (end[1] - start[1]) * (p[0] - start[0])
    };
    let d1 = edge(a, b);
    let d2 = edge(b, c);
    let d3 = edge(c, a);
    let has_negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_negative && has_positive)
}

/// Clamps a pixel coordinate into `[low, high)` and returns `None` when the
/// clipped span is empty.
fn clamp_i32(value: f32, low: i32, high: i32) -> Option<i32> {
    let rounded = value as i32;
    if low >= high {
        return None;
    }
    Some(rounded.clamp(low, high))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::f32::consts::FRAC_PI_2;

    use super::{
        MAX_MARKERS, MapTransform, Marker, MarkerRole, MarkerSet, Minimap, Orientation, PanelRect,
        marker_colour,
    };
    use crate::session_ui::load_track;
    use engine::TrackId;
    use engine::track::TrackGeometry;

    fn shipped(id: TrackId) -> TrackGeometry {
        load_track(id).expect("shipped track pack loads")
    }

    fn panel_for(width: u32, height: u32) -> PanelRect {
        PanelRect::for_frame(width, height).expect("a non-empty frame has a minimap panel")
    }

    fn filled_frame(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
        colour.repeat((width * height) as usize)
    }

    fn pixel_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let index = (y as usize * width as usize + x as usize) * 4;
        [
            pixels[index],
            pixels[index + 1],
            pixels[index + 2],
            pixels[index + 3],
        ]
    }

    fn panel_contains(rect: PanelRect, x: u32, y: u32) -> bool {
        x >= rect.x && y >= rect.y && x < rect.x + rect.side && y < rect.y + rect.side
    }

    fn world_center(transform: &MapTransform) -> (f32, f32) {
        match transform.orientation {
            Orientation::NorthUp => (transform.center_u, transform.center_v),
            Orientation::Rotated => (transform.center_v, transform.center_u),
        }
    }

    fn has_colour_near(
        pixels: &[u8],
        width: u32,
        cx: u32,
        cy: u32,
        radius: i32,
        predicate: impl Fn([u8; 4]) -> bool,
    ) -> bool {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let x = cx as i32 + dx;
                let y = cy as i32 + dy;
                if x < 0 || y < 0 {
                    continue;
                }
                if predicate(pixel_at(pixels, width, x as u32, y as u32)) {
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn panel_sits_top_right_at_every_resolution_tier_and_small_sizes_are_clipped() {
        assert_eq!(
            panel_for(640, 360),
            PanelRect {
                x: 541,
                y: 9,
                side: 90
            }
        );
        assert_eq!(
            panel_for(960, 540),
            PanelRect {
                x: 812,
                y: 13,
                side: 135
            }
        );
        assert_eq!(
            panel_for(1280, 720),
            PanelRect {
                x: 1082,
                y: 18,
                side: 180
            }
        );
        assert!(PanelRect::for_frame(0, 540).is_none());
        assert!(PanelRect::for_frame(960, 0).is_none());
        for (width, height) in [(1, 1), (8, 6), (12, 4), (60, 16)] {
            let rect = panel_for(width, height);
            assert!(rect.side >= 1);
            assert!(rect.x + rect.side <= width);
            assert!(rect.y + rect.side <= height);
        }
        let track = shipped(TrackId::Monza);
        let mut minimap = Minimap::new(&track);
        let mut pixels = filled_frame(8, 6, [50, 60, 70, 255]);
        minimap.compose(&mut pixels, 8, 6, &MarkerSet::EMPTY);
        assert_eq!(pixels.len(), 8 * 6 * 4);
    }

    #[test]
    fn world_to_pixel_mapping_fits_every_circuit_and_rotates_tall_ones() {
        let panel = panel_for(960, 540);
        let side = panel.side as f32;
        let pad = (side * super::PANEL_PADDING_FRACTION)
            .max(super::MIN_PANEL_PADDING_PX)
            .min(side * super::MAX_PANEL_PADDING_FRACTION);
        for (id, expected) in [
            (TrackId::Monza, Orientation::Rotated),
            (TrackId::Buddh, Orientation::Rotated),
            (TrackId::Monaco, Orientation::Rotated),
            (TrackId::Cota, Orientation::NorthUp),
            (TrackId::Suzuka, Orientation::NorthUp),
        ] {
            let track = shipped(id);
            let transform = MapTransform::for_track(&track, panel);
            assert_eq!(
                transform.orientation, expected,
                "{id:?} orientation should follow the fit rule"
            );
            let frames = track.samples().frames();
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_z = f32::INFINITY;
            let mut max_z = f32::NEG_INFINITY;
            for frame in frames {
                let (x, z) = (frame.x as f32, frame.z as f32);
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_z = min_z.min(z);
                max_z = max_z.max(z);
            }
            let center_x = 0.5 * (min_x + max_x);
            let center_z = 0.5 * (min_z + max_z);
            let (cx, cy) = transform.world_to_local(center_x, center_z);
            assert!(
                (cx - side * 0.5).abs() < 0.01 && (cy - side * 0.5).abs() < 0.01,
                "{id:?} bounds centre maps to the panel centre: ({cx}, {cy})"
            );
            for frame in frames {
                let (lx, ly) = transform.world_to_local(frame.x as f32, frame.z as f32);
                assert!(
                    lx >= pad - 0.05 && lx <= side - pad + 0.05,
                    "{id:?} x={lx} outside padded panel [{pad}, {}]",
                    side - pad
                );
                assert!(
                    ly >= pad - 0.05 && ly <= side - pad + 0.05,
                    "{id:?} y={ly} outside padded panel [{pad}, {}]",
                    side - pad
                );
            }
            let (east_lx, east_ly) = transform.world_to_local(max_x, center_z);
            let (west_lx, west_ly) = transform.world_to_local(min_x, center_z);
            let (north_lx, north_ly) = transform.world_to_local(center_x, max_z);
            let (south_lx, south_ly) = transform.world_to_local(center_x, min_z);
            match expected {
                Orientation::NorthUp => {
                    assert!(east_lx > west_lx, "{id:?} east is screen right");
                    assert!(north_ly < south_ly, "{id:?} north is screen up");
                }
                Orientation::Rotated => {
                    assert!(east_ly < west_ly, "{id:?} east is screen up");
                    assert!(north_lx > south_lx, "{id:?} north is screen right");
                }
            }
        }
        let monza = shipped(TrackId::Monza);
        let transform = MapTransform::for_track(&monza, panel);
        let (lx, ly) = transform.world_to_local(123.0, 456.0);
        let (fx, fy) = transform.world_to_frame(123.0, 456.0);
        assert!((fx - (panel.x as f32 + lx)).abs() < 1e-4);
        assert!((fy - (panel.y as f32 + ly)).abs() < 1e-4);
    }

    #[test]
    fn yaw_maps_to_screen_heading_direction_in_north_up_and_rotated_maps() {
        let panel = panel_for(640, 360);
        let north = MapTransform::for_track(&shipped(TrackId::Cota), panel);
        assert_eq!(north.orientation, Orientation::NorthUp);
        let rotated = MapTransform::for_track(&shipped(TrackId::Monza), panel);
        assert_eq!(rotated.orientation, Orientation::Rotated);
        let pixel_heading = |transform: &MapTransform, yaw: f32| {
            let angle = transform.screen_yaw(yaw);
            (angle.cos(), -angle.sin())
        };
        let (dx, dy) = pixel_heading(&north, 0.0);
        assert!((dx - 1.0).abs() < 1e-5 && dy.abs() < 1e-5, "east is right");
        let (dx, dy) = pixel_heading(&north, FRAC_PI_2);
        assert!(dx.abs() < 1e-5 && (dy + 1.0).abs() < 1e-5, "north is up");
        let (dx, dy) = pixel_heading(&rotated, 0.0);
        assert!(dx.abs() < 1e-5 && (dy + 1.0).abs() < 1e-5, "east is up");
        let (dx, dy) = pixel_heading(&rotated, FRAC_PI_2);
        assert!((dx - 1.0).abs() < 1e-5 && dy.abs() < 1e-5, "north is right");
        assert!((rotated.screen_yaw(0.7) - (FRAC_PI_2 - 0.7)).abs() < 1e-6);
    }

    #[test]
    fn panel_overlay_changes_only_panel_pixels_and_rebuilds_for_new_dimensions() {
        let track = shipped(TrackId::Monza);
        let (width, height) = (960, 540);
        let original: Vec<u8> = (0..(width * height) as usize)
            .flat_map(|index| {
                let x = index as u32 % width;
                let y = index as u32 / width;
                [
                    (x.wrapping_mul(3)) as u8,
                    (y.wrapping_mul(5)) as u8,
                    ((x + y).wrapping_mul(7)) as u8,
                    255,
                ]
            })
            .collect();
        let mut pixels = original.clone();
        let mut minimap = Minimap::new(&track);
        minimap.compose(&mut pixels, width, height, &MarkerSet::EMPTY);
        let rect = panel_for(width, height);
        let mut changed_inside = 0usize;
        let mut bright_inside = 0usize;
        for y in 0..height {
            for x in 0..width {
                let current = pixel_at(&pixels, width, x, y);
                if panel_contains(rect, x, y) {
                    if current != pixel_at(&original, width, x, y) {
                        changed_inside += 1;
                    }
                    let luminance =
                        u32::from(current[0]) + u32::from(current[1]) + u32::from(current[2]);
                    if luminance > 300 {
                        bright_inside += 1;
                    }
                } else {
                    assert_eq!(
                        current,
                        pixel_at(&original, width, x, y),
                        "outside pixel ({x}, {y}) must not change"
                    );
                }
            }
        }
        let panel_pixels = (rect.side * rect.side) as usize;
        assert!(
            changed_inside > panel_pixels / 2,
            "panel background should cover the panel: {changed_inside}/{panel_pixels}"
        );
        assert!(
            bright_inside > 20,
            "track outline and ticks should be visible: {bright_inside}"
        );

        let (width2, height2) = (1280, 720);
        let original2 = filled_frame(width2, height2, [34, 52, 70, 255]);
        let mut pixels2 = original2.clone();
        minimap.compose(&mut pixels2, width2, height2, &MarkerSet::EMPTY);
        let rect2 = panel_for(width2, height2);
        assert!(
            minimap.cache.as_ref().is_some_and(|cache| {
                cache.width == width2 && cache.height == height2 && cache.rect == rect2
            }),
            "tile cache must be rebuilt for the new frame size"
        );
        for y in 0..height2 {
            for x in 0..width2 {
                if !panel_contains(rect2, x, y) {
                    assert_eq!(
                        pixel_at(&pixels2, width2, x, y),
                        [34, 52, 70, 255],
                        "outside pixel ({x}, {y}) must not change at 1280x720"
                    );
                }
            }
        }
    }

    #[test]
    fn marker_colours_overdraw_heading_and_clipping_work_on_the_panel() {
        let player_colour = marker_colour(MarkerRole::Player);
        let ghost_colour = marker_colour(MarkerRole::Ghost);
        assert_eq!(player_colour, [255, 230, 60, 255]);
        assert_ne!(ghost_colour, player_colour);
        let mut colours = BTreeSet::new();
        for team in 0..engine::roster::TEAM_COUNT as u8 {
            let colour = marker_colour(MarkerRole::Opponent(team));
            assert_ne!(colour, player_colour, "team {team} differs from player");
            assert_ne!(colour, ghost_colour, "team {team} differs from Ghost");
            assert!(
                colours.insert(colour),
                "team {team} colour must be distinct"
            );
        }

        let track = shipped(TrackId::Monza);
        let (width, height) = (960, 540);
        let rect = panel_for(width, height);
        let transform = MapTransform::for_track(&track, rect);
        let (world_x, world_z) = world_center(&transform);
        let (marker_x, marker_y) = transform.world_to_frame(world_x, world_z);
        let pixel_x = marker_x.floor() as u32;
        let pixel_y = marker_y.floor() as u32;
        let background = [20, 30, 40, 255];
        let compose = |markers: &MarkerSet, minimap: &mut Minimap<'_>| {
            let mut pixels = filled_frame(width, height, background);
            minimap.compose(&mut pixels, width, height, markers);
            pixels
        };
        let mut minimap = Minimap::new(&track);

        let mut opponent = MarkerSet::EMPTY;
        opponent.push(Marker {
            x: world_x,
            z: world_z,
            yaw: 0.0,
            role: MarkerRole::Opponent(0),
        });
        let with_opponent = compose(&opponent, &mut minimap);
        let centre = pixel_at(&with_opponent, width, pixel_x, pixel_y);
        assert!(
            centre[0] > 180 && centre[0] > centre[1] + 80 && centre[0] > centre[2] + 80,
            "team 0 dot should be red: {centre:?}"
        );

        let mut ghost = MarkerSet::EMPTY;
        ghost.push(Marker {
            x: world_x,
            z: world_z,
            yaw: 0.0,
            role: MarkerRole::Ghost,
        });
        let with_ghost = compose(&ghost, &mut minimap);
        let centre = pixel_at(&with_ghost, width, pixel_x, pixel_y);
        assert!(
            centre[2] > 180 && centre[1] > 180 && centre[0] < centre[2],
            "Ghost dot should be icy blue: {centre:?}"
        );

        // Opponent first, player arrow at the same spot: yellow arrow wins.
        let mut both = MarkerSet::EMPTY;
        both.push(Marker {
            x: world_x,
            z: world_z,
            yaw: 0.0,
            role: MarkerRole::Opponent(0),
        });
        both.push(Marker {
            x: world_x,
            z: world_z,
            yaw: 0.0,
            role: MarkerRole::Player,
        });
        let with_player = compose(&both, &mut minimap);
        let centre = pixel_at(&with_player, width, pixel_x, pixel_y);
        assert!(
            centre[0] > 200 && centre[1] > 180 && centre[2] < 120,
            "player arrow should draw over the opponent dot: {centre:?}"
        );
        let yellow = |pixel: [u8; 4]| {
            pixel[0] > 170 && pixel[1] > 140 && pixel[2] < 130 && pixel[0] > pixel[2] + 60
        };
        // Monza is Rotated: yaw 0 (east) points up on screen.
        let probe_y = pixel_y.saturating_sub(4);
        assert!(
            has_colour_near(&with_player, width, pixel_x, probe_y, 3, yellow),
            "rotated player arrow at yaw 0 should point up"
        );

        let cota = shipped(TrackId::Cota);
        let cota_rect = panel_for(width, height);
        let cota_transform = MapTransform::for_track(&cota, cota_rect);
        let (cota_x, cota_z) = world_center(&cota_transform);
        let mut north_arrow = MarkerSet::EMPTY;
        north_arrow.push(Marker {
            x: cota_x,
            z: cota_z,
            yaw: 0.0,
            role: MarkerRole::Player,
        });
        let mut north_minimap = Minimap::new(&cota);
        let with_north = compose(&north_arrow, &mut north_minimap);
        let (north_x, north_y) = cota_transform.world_to_frame(cota_x, cota_z);
        let (north_px, north_py) = (north_x.floor() as u32, north_y.floor() as u32);
        assert!(
            has_colour_near(
                &with_north,
                width,
                north_px.saturating_add(4),
                north_py,
                3,
                yellow
            ),
            "north-up player arrow at yaw 0 should point right"
        );

        // Off-screen markers change nothing compared with no markers.
        let empty = compose(&MarkerSet::EMPTY, &mut minimap);
        let mut far = MarkerSet::EMPTY;
        far.push(Marker {
            x: 1.0e6,
            z: -1.0e6,
            yaw: 1.0,
            role: MarkerRole::Opponent(3),
        });
        far.push(Marker {
            x: -1.0e6,
            z: 1.0e6,
            yaw: 2.0,
            role: MarkerRole::Player,
        });
        let with_far = compose(&far, &mut minimap);
        assert_eq!(
            with_far, empty,
            "markers outside the panel must not draw anything"
        );

        // A dot on the panel border is clipped to the panel rectangle.
        let (border_x, border_z) = match transform.orientation {
            Orientation::Rotated => (
                transform.center_v,
                transform.center_u + transform.center_px / transform.scale,
            ),
            Orientation::NorthUp => (
                transform.center_u + transform.center_px / transform.scale,
                transform.center_v,
            ),
        };
        let mut border = MarkerSet::EMPTY;
        border.push(Marker {
            x: border_x,
            z: border_z,
            yaw: 0.0,
            role: MarkerRole::Opponent(2),
        });
        let with_border = compose(&border, &mut minimap);
        for y in 0..height {
            for x in 0..width {
                if !panel_contains(rect, x, y) {
                    assert_eq!(
                        pixel_at(&with_border, width, x, y),
                        background,
                        "border marker must stay inside the panel at ({x}, {y})"
                    );
                }
            }
        }

        let mut many = MarkerSet::EMPTY;
        for index in 0..MAX_MARKERS + 5 {
            many.push(Marker {
                x: world_x,
                z: world_z,
                yaw: 0.0,
                role: MarkerRole::Opponent((index % 10) as u8),
            });
        }
        assert_eq!(many.as_slice().len(), MAX_MARKERS);
    }
}
