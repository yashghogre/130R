//! CPU minimap overlay drawn inside the 3D view image after GPU readback.
//!
//! Blend style is transparent: no panel box or opaque background, just a
//! light track line over a dark semi-transparent under-stroke and markers
//! with dark outlines. The default mode is a heading-up local zoom following
//! the player, with the player arrow fixed pointing up below centre; the full
//! whole-circuit map (north-up, rotated 90 degrees for tall circuits) is the
//! second mode, toggled with `M` in `view3d.rs`.
//!
//! The whole overlay is rasterised at 4x panel resolution into a reused
//! transparent scratch buffer, then box-downsampled with premultiplied alpha
//! and composited over the game view. The static full-map tile is built the
//! same way, downsampled once and cached per frame size; it is rebuilt only
//! when the resolution tier changes. The local path is redrawn from the cached
//! centreline frames every frame with no heap allocation. Markers are fixed
//! `Copy` arrays carried with the pending frame so the minimap aligns with the
//! frame it is drawn on. Render-only: no simulation, input or multiplayer
//! state reads this module.

use std::f32::consts::FRAC_PI_2;

use engine::track::{Frame, TrackGeometry};

use crate::textmode::{INK_CAR, INK_GHOST, INK_SECTOR, INK_START, Ink, team_ink};

/// Supersampling factor per axis: the panel overlay is drawn at 4x resolution
/// in a reusable scratch buffer and box-downsampled to the final panel pixels.
const SUPERSAMPLE: u32 = 4;
/// Largest marker count in one frame: a 20-car race grid.
pub const MAX_MARKERS: usize = 20;
/// Panel side as a fraction of frame height (`frame_height / 6`).
const PANEL_HEIGHT_DIVISOR: u32 = 6;
/// Panel margin from the top and right image edges (`frame_height / 48`).
const PANEL_MARGIN_DIVISOR: u32 = 48;
/// Inner map padding as a fraction of the panel side.
const PANEL_PADDING_FRACTION: f32 = 0.08;
/// Smallest map padding inside the panel, pixels.
const MIN_PANEL_PADDING_PX: f32 = 2.0;
/// Largest share of the panel side used for padding on one side.
const MAX_PANEL_PADDING_FRACTION: f32 = 0.25;
/// Light track stroke thickness relative to panel side.
const STROKE_DIVISOR: f32 = 70.0;
/// Smallest light track stroke, pixels.
const MIN_STROKE_PX: f32 = 1.25;
/// Largest light track stroke, pixels.
const MAX_STROKE_PX: f32 = 2.0;
/// Extra thickness of the dark translucent under-stroke, pixels.
const UNDER_STROKE_EXTRA_PX: f32 = 1.5;
/// Dot radius relative to panel side.
const DOT_RADIUS_DIVISOR: f32 = 45.0;
/// Smallest dot radius, pixels.
const MIN_DOT_RADIUS_PX: f32 = 2.0;
/// Largest dot radius, pixels.
const MAX_DOT_RADIUS_PX: f32 = 2.8;
/// Dark outline width around every marker, pixels.
const MARKER_OUTLINE_PX: f32 = 1.2;
/// Player arrow length relative to panel side.
const ARROW_SIZE_FRACTION: f32 = 0.075;
/// Smallest player arrow length, pixels.
const MIN_ARROW_SIZE_PX: f32 = 5.5;
/// Largest player arrow length, pixels.
const MAX_ARROW_SIZE_PX: f32 = 9.0;
/// Player anchor from the panel top in local mode: 70% down the panel.
const LOCAL_PLAYER_SCREEN_Y: f32 = 0.70;
/// Local zoomed map: metres visible above (ahead of) the player.
const LOCAL_AHEAD_M: f32 = 320.0;
/// Local zoomed map: metres visible below (behind) the player.
const LOCAL_BEHIND_M: f32 = 110.0;
/// Local zoomed map: metres visible from centreline to each side.
const LOCAL_HALF_WIDTH_M: f32 = 220.0;

/// Dark translucent under-stroke behind the light track line.
const TRACK_UNDER: [u8; 4] = [4, 7, 12, 200];
/// Light track line blended straight over the game view.
const TRACK_LINE: [u8; 4] = [232, 238, 246, 245];
/// Dark outline/shadow behind every marker.
const MARKER_UNDER: [u8; 4] = [4, 6, 10, 215];

/// Which minimap view the 3D view is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapMode {
    /// Heading-up local zoom following the player (default).
    #[default]
    LocalZoomed,
    /// Whole-circuit north-up map, rotated 90 degrees for tall circuits.
    Full,
}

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

/// How world axes map onto the full map: North-up keeps +z (north) at the
/// top; Rotated turns the map a quarter turn so a tall circuit runs across
/// the panel, exactly like the wide-terminal Textmode map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    NorthUp,
    Rotated,
}

fn map_padding(side: f32) -> f32 {
    (side * PANEL_PADDING_FRACTION)
        .max(MIN_PANEL_PADDING_PX)
        .min(side * MAX_PANEL_PADDING_FRACTION)
}

/// World-metres to panel-pixel mapping for the full circuit map.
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
        let pad = map_padding(side);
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

    /// World position to frame pixel coordinates (tests only; the overlay is
    /// drawn in a panel-local scratch buffer).
    #[cfg(test)]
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

/// Heading-up local map transform around the player: the player sits at 70%
/// down the panel with the heading pointing up, showing about 325 m ahead,
/// 115 m behind and 220 m to each side so the next corner stays in view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalTransform {
    pub rect: PanelRect,
    pub scale: f32,
    anchor_x: f32,
    anchor_y: f32,
    player_x: f32,
    player_z: f32,
    sin_yaw: f32,
    cos_yaw: f32,
}

impl LocalTransform {
    pub fn for_player(rect: PanelRect, x: f32, z: f32, yaw: f32) -> Self {
        let side = rect.side as f32;
        let pad = map_padding(side);
        let anchor_x = side * 0.5;
        let anchor_y = side * LOCAL_PLAYER_SCREEN_Y;
        let ahead_avail = (anchor_y - pad).max(1.0);
        let behind_avail = (side - pad - anchor_y).max(1.0);
        let lateral_avail = (side * 0.5 - pad).max(1.0);
        let scale = (ahead_avail / LOCAL_AHEAD_M)
            .min(behind_avail / LOCAL_BEHIND_M)
            .min(lateral_avail / LOCAL_HALF_WIDTH_M)
            .max(1e-6);
        let (sin_yaw, cos_yaw) = yaw.sin_cos();
        Self {
            rect,
            scale,
            anchor_x,
            anchor_y,
            player_x: x,
            player_z: z,
            sin_yaw,
            cos_yaw,
        }
    }

    /// Panel-local anchor of the fixed upward player arrow.
    pub fn anchor_local(&self) -> (f32, f32) {
        (self.anchor_x, self.anchor_y)
    }

    /// Frame pixel anchor of the fixed upward player arrow (tests only).
    #[cfg(test)]
    pub fn anchor_frame(&self) -> (f32, f32) {
        let (local_x, local_y) = self.anchor_local();
        (self.rect.x as f32 + local_x, self.rect.y as f32 + local_y)
    }

    /// World position to panel-local pixel coordinates. Right of the player's
    /// heading is screen right; ahead is screen up.
    pub fn world_to_local(&self, x: f32, z: f32) -> (f32, f32) {
        let dx = x - self.player_x;
        let dz = z - self.player_z;
        let forward = dx * self.cos_yaw + dz * self.sin_yaw;
        let right = dx * self.sin_yaw - dz * self.cos_yaw;
        (
            self.anchor_x + right * self.scale,
            self.anchor_y - forward * self.scale,
        )
    }

    /// World position to frame pixel coordinates (tests only).
    #[cfg(test)]
    pub fn world_to_frame(&self, x: f32, z: f32) -> (f32, f32) {
        let (local_x, local_y) = self.world_to_local(x, z);
        (self.rect.x as f32 + local_x, self.rect.y as f32 + local_y)
    }

    /// Unit pixel direction (screen right, screen down) of a world direction.
    pub fn direction_to_local(&self, dx: f32, dz: f32) -> (f32, f32) {
        let forward = dx * self.cos_yaw + dz * self.sin_yaw;
        let right = dx * self.sin_yaw - dz * self.cos_yaw;
        let length = (forward * forward + right * right).sqrt();
        if length > 1e-6 {
            (right / length, -forward / length)
        } else {
            (0.0, -1.0)
        }
    }
}

struct CachedTile {
    width: u32,
    height: u32,
    rect: PanelRect,
    transform: MapTransform,
    tile: Vec<u8>,
    stroke_px: f32,
    dot_radius: f32,
    arrow_size: f32,
}

/// Cached minimap for one circuit; call [`Minimap::compose`] once per
/// presented frame.
pub struct Minimap<'a> {
    track: &'a TrackGeometry,
    cache: Option<CachedTile>,
    mode: MapMode,
    /// Transparent 4x panel scratch, reused every frame and resized only when
    /// the panel dimensions change.
    scratch: Vec<u8>,
}

impl<'a> Minimap<'a> {
    /// Starts in the default heading-up local zoomed map mode.
    pub fn new(track: &'a TrackGeometry) -> Self {
        Self {
            track,
            cache: None,
            mode: MapMode::LocalZoomed,
            scratch: Vec::new(),
        }
    }

    /// Switches between the local zoomed map and the full circuit map.
    pub fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            MapMode::LocalZoomed => MapMode::Full,
            MapMode::Full => MapMode::LocalZoomed,
        };
    }

    /// Draws the minimap and its markers over a `width`×`height` RGBA frame.
    /// No background is filled: pixels outside the panel rectangle are never
    /// modified, and inside it only track lines and markers are blended over
    /// the game view. Allocates only when the frame size changes.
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
            let ss_side = rect.side.saturating_mul(SUPERSAMPLE);
            let need = ss_side as usize * ss_side as usize * 4;
            if self.scratch.len() != need {
                self.scratch.resize(need, 0);
            }
            let transform = MapTransform::for_track(self.track, rect);
            let side = rect.side as f32;
            let stroke_px = (side / STROKE_DIVISOR).clamp(MIN_STROKE_PX, MAX_STROKE_PX);
            let tile = build_tile(
                self.track,
                &transform,
                rect.side,
                stroke_px,
                &mut self.scratch,
            );
            self.cache = Some(CachedTile {
                width,
                height,
                rect,
                transform,
                tile,
                stroke_px,
                dot_radius: (side / DOT_RADIUS_DIVISOR).clamp(MIN_DOT_RADIUS_PX, MAX_DOT_RADIUS_PX),
                arrow_size: (side * ARROW_SIZE_FRACTION)
                    .clamp(MIN_ARROW_SIZE_PX, MAX_ARROW_SIZE_PX),
            });
        }
        let mode = self.mode;
        let track = self.track;
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        match mode {
            MapMode::LocalZoomed => {
                let Some(player) = markers
                    .as_slice()
                    .iter()
                    .find(|marker| matches!(marker.role, MarkerRole::Player))
                else {
                    return;
                };
                let local = LocalTransform::for_player(cache.rect, player.x, player.z, player.yaw);
                self.scratch.fill(0);
                draw_local_overlay(
                    &mut self.scratch,
                    cache.rect.side,
                    track,
                    cache,
                    &local,
                    markers,
                );
                composite_scratch_over_frame(pixels, width, cache.rect, &self.scratch);
            }
            MapMode::Full => {
                blit_tile(pixels, width, cache);
                if !markers.as_slice().is_empty() {
                    self.scratch.fill(0);
                    draw_full_markers_overlay(&mut self.scratch, cache.rect.side, cache, markers);
                    composite_scratch_over_frame(pixels, width, cache.rect, &self.scratch);
                }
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

fn scratch_geometry(panel_side: u32) -> (u32, Clip) {
    let ss_side = panel_side.saturating_mul(SUPERSAMPLE);
    (
        ss_side,
        Clip {
            x0: 0,
            y0: 0,
            x1: ss_side as i32,
            y1: ss_side as i32,
        },
    )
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
            composite_premult_over_frame(
                dst,
                [
                    cache.tile[src_index],
                    cache.tile[src_index + 1],
                    cache.tile[src_index + 2],
                    cache.tile[src_index + 3],
                ],
            );
        }
    }
}

/// Composites one premultiplied RGBA pixel over an opaque frame pixel.
fn composite_premult_over_frame(dst: &mut [u8], src: [u8; 4]) {
    let alpha = u32::from(src[3]);
    if alpha == 0 {
        return;
    }
    let inv = 255 - alpha;
    for channel in 0..3 {
        let out = u32::from(src[channel]) + (u32::from(dst[channel]) * inv + 127) / 255;
        dst[channel] = out.min(255) as u8;
    }
    dst[3] = 255;
}

/// Box-averages one final panel pixel from its supersampled block with
/// premultiplied alpha, returning premultiplied RGBA. Averaging premultiplied
/// colour keeps straight-alpha edge colours from gaining dark halos.
fn downsample_block(scratch: &[u8], ss_side: usize, x: usize, y: usize) -> [u8; 4] {
    let ss = SUPERSAMPLE as usize;
    let samples = (ss * ss) as u32;
    let mut sum_a = 0u32;
    let mut sum_r = 0u32;
    let mut sum_g = 0u32;
    let mut sum_b = 0u32;
    let base_x = x * ss;
    let base_y = y * ss;
    for sy in 0..ss {
        let row = (base_y + sy) * ss_side;
        for sx in 0..ss {
            let index = (row + base_x + sx) * 4;
            let alpha = u32::from(scratch[index + 3]);
            sum_a += alpha;
            sum_r += u32::from(scratch[index]) * alpha;
            sum_g += u32::from(scratch[index + 1]) * alpha;
            sum_b += u32::from(scratch[index + 2]) * alpha;
        }
    }
    let premult_denom = 255 * samples;
    [
        ((sum_r + premult_denom / 2) / premult_denom).min(255) as u8,
        ((sum_g + premult_denom / 2) / premult_denom).min(255) as u8,
        ((sum_b + premult_denom / 2) / premult_denom).min(255) as u8,
        ((sum_a + samples / 2) / samples).min(255) as u8,
    ]
}

fn downsample_into(scratch: &[u8], panel_side: u32, tile: &mut [u8]) {
    let side = panel_side as usize;
    let ss_side = side * SUPERSAMPLE as usize;
    for y in 0..side {
        for x in 0..side {
            let pixel = downsample_block(scratch, ss_side, x, y);
            let index = (y * side + x) * 4;
            tile[index..index + 4].copy_from_slice(&pixel);
        }
    }
}

fn composite_scratch_over_frame(pixels: &mut [u8], width: u32, rect: PanelRect, scratch: &[u8]) {
    let side = rect.side as usize;
    let ss_side = side * SUPERSAMPLE as usize;
    let frame_stride = width as usize;
    for local_y in 0..side {
        for local_x in 0..side {
            let pixel = downsample_block(scratch, ss_side, local_x, local_y);
            if pixel[3] == 0 {
                continue;
            }
            let x = rect.x as usize + local_x;
            let y = rect.y as usize + local_y;
            let index = (y * frame_stride + x) * 4;
            let Some(dst) = pixels.get_mut(index..index + 4) else {
                continue;
            };
            composite_premult_over_frame(dst, pixel);
        }
    }
}

/// Builds the cached transparent full-map tile at 4x panel resolution in
/// `scratch`, then downsamples it to a 1x premultiplied-alpha tile: dark
/// under-strokes then light track line, start/finish tick and sector ticks.
/// No background fill.
fn build_tile(
    track: &TrackGeometry,
    transform: &MapTransform,
    panel_side: u32,
    stroke_px: f32,
    scratch: &mut [u8],
) -> Vec<u8> {
    scratch.fill(0);
    let (ss_side, clip) = scratch_geometry(panel_side);
    let ss = SUPERSAMPLE as f32;
    let frames = track.samples().frames();
    let under_thickness = (stroke_px + UNDER_STROKE_EXTRA_PX) * ss;
    let light_thickness = stroke_px * ss;
    let tick_half = (panel_side as f32 * 0.045).clamp(2.5, 5.0);
    {
        let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
        draw_path(&mut canvas, frames, under_thickness, TRACK_UNDER, |x, z| {
            let (px, py) = transform.world_to_local(x, z);
            (px * ss, py * ss)
        });
        draw_full_ticks_under(&mut canvas, track, transform, tick_half, under_thickness);
    }
    {
        let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
        draw_path(&mut canvas, frames, light_thickness, TRACK_LINE, |x, z| {
            let (px, py) = transform.world_to_local(x, z);
            (px * ss, py * ss)
        });
    }
    {
        let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
        draw_full_ticks_colour(
            &mut canvas,
            track,
            transform,
            tick_half,
            (stroke_px + 0.3) * ss,
        );
    }
    let side = panel_side as usize;
    let mut tile = vec![0u8; side * side * 4];
    downsample_into(scratch, panel_side, &mut tile);
    tile
}

fn draw_path(
    canvas: &mut Canvas<'_>,
    frames: &[Frame],
    thickness: f32,
    colour: [u8; 4],
    to_pixel: impl Fn(f32, f32) -> (f32, f32),
) {
    if frames.len() >= 2 {
        for index in 0..frames.len() {
            let a = frames[index];
            let b = frames[(index + 1) % frames.len()];
            let (ax, ay) = to_pixel(a.x as f32, a.z as f32);
            let (bx, by) = to_pixel(b.x as f32, b.z as f32);
            draw_line(canvas, ax, ay, bx, by, thickness * 0.5, colour);
        }
    } else if let Some(frame) = frames.first() {
        let (px, py) = to_pixel(frame.x as f32, frame.z as f32);
        draw_disc(canvas, px, py, thickness * 0.5, colour);
    }
}

/// One start/finish or sector tick in panel-local pixel space.
#[derive(Debug, Clone, Copy)]
struct TickGeom {
    px: f32,
    py: f32,
    dir_x: f32,
    dir_y: f32,
}

fn full_tick_geometry(
    track: &TrackGeometry,
    transform: &MapTransform,
    s_m: f64,
    scale: f32,
) -> TickGeom {
    let frame = track.frame(s_m);
    let (px, py) = transform.world_to_local(frame.x as f32, frame.z as f32);
    let heading = transform.screen_yaw(frame.tangent_z.atan2(frame.tangent_x) as f32);
    TickGeom {
        px: px * scale,
        py: py * scale,
        dir_x: heading.cos(),
        dir_y: -heading.sin(),
    }
}

fn draw_full_ticks_under(
    canvas: &mut Canvas<'_>,
    track: &TrackGeometry,
    transform: &MapTransform,
    tick_half: f32,
    thickness: f32,
) {
    let ss = SUPERSAMPLE as f32;
    let start = full_tick_geometry(track, transform, 0.0, ss);
    draw_tick_line(canvas, start, tick_half * 1.15 * ss, thickness, TRACK_UNDER);
    let sectors = &track.pack().sectors;
    for sector in sectors.iter().take(sectors.len().saturating_sub(1)) {
        let tick = full_tick_geometry(track, transform, sector.end_s_m, ss);
        draw_tick_line(canvas, tick, tick_half * ss, thickness, TRACK_UNDER);
    }
}

fn draw_full_ticks_colour(
    canvas: &mut Canvas<'_>,
    track: &TrackGeometry,
    transform: &MapTransform,
    tick_half: f32,
    thickness: f32,
) {
    let ss = SUPERSAMPLE as f32;
    let start = full_tick_geometry(track, transform, 0.0, ss);
    draw_tick_line(
        canvas,
        start,
        tick_half * 1.15 * ss,
        thickness,
        ink_rgba(INK_START),
    );
    let sectors = &track.pack().sectors;
    for sector in sectors.iter().take(sectors.len().saturating_sub(1)) {
        let tick = full_tick_geometry(track, transform, sector.end_s_m, ss);
        draw_tick_line(
            canvas,
            tick,
            tick_half * ss,
            thickness,
            ink_rgba(INK_SECTOR),
        );
    }
}

fn local_tick_geometry(
    track: &TrackGeometry,
    local: &LocalTransform,
    s_m: f64,
    scale: f32,
) -> TickGeom {
    let frame = track.frame(s_m);
    let (px, py) = local.world_to_local(frame.x as f32, frame.z as f32);
    let (dir_x, dir_y) = local.direction_to_local(frame.tangent_x as f32, frame.tangent_z as f32);
    TickGeom {
        px: px * scale,
        py: py * scale,
        dir_x,
        dir_y,
    }
}

fn draw_local_ticks_under(
    canvas: &mut Canvas<'_>,
    track: &TrackGeometry,
    local: &LocalTransform,
    tick_half: f32,
    thickness: f32,
) {
    let ss = SUPERSAMPLE as f32;
    let start = local_tick_geometry(track, local, 0.0, ss);
    draw_tick_line(canvas, start, tick_half * 1.15 * ss, thickness, TRACK_UNDER);
    let sectors = &track.pack().sectors;
    for sector in sectors.iter().take(sectors.len().saturating_sub(1)) {
        let tick = local_tick_geometry(track, local, sector.end_s_m, ss);
        draw_tick_line(canvas, tick, tick_half * ss, thickness, TRACK_UNDER);
    }
}

fn draw_local_ticks_colour(
    canvas: &mut Canvas<'_>,
    track: &TrackGeometry,
    local: &LocalTransform,
    tick_half: f32,
    thickness: f32,
) {
    let ss = SUPERSAMPLE as f32;
    let start = local_tick_geometry(track, local, 0.0, ss);
    draw_tick_line(
        canvas,
        start,
        tick_half * 1.15 * ss,
        thickness,
        ink_rgba(INK_START),
    );
    let sectors = &track.pack().sectors;
    for sector in sectors.iter().take(sectors.len().saturating_sub(1)) {
        let tick = local_tick_geometry(track, local, sector.end_s_m, ss);
        draw_tick_line(
            canvas,
            tick,
            tick_half * ss,
            thickness,
            ink_rgba(INK_SECTOR),
        );
    }
}

fn draw_tick_line(
    canvas: &mut Canvas<'_>,
    tick: TickGeom,
    half_len: f32,
    thickness: f32,
    colour: [u8; 4],
) {
    let normal_x = -tick.dir_y;
    let normal_y = tick.dir_x;
    draw_line(
        canvas,
        tick.px - normal_x * half_len,
        tick.py - normal_y * half_len,
        tick.px + normal_x * half_len,
        tick.py + normal_y * half_len,
        thickness * 0.5,
        colour,
    );
}

fn draw_local_overlay(
    scratch: &mut [u8],
    panel_side: u32,
    track: &TrackGeometry,
    cache: &CachedTile,
    local: &LocalTransform,
    markers: &MarkerSet,
) {
    let (ss_side, clip) = scratch_geometry(panel_side);
    let ss = SUPERSAMPLE as f32;
    let frames = track.samples().frames();
    let under_thickness = (cache.stroke_px + UNDER_STROKE_EXTRA_PX) * ss;
    let light_thickness = cache.stroke_px * ss;
    let tick_half = (panel_side as f32 * 0.045).clamp(2.5, 5.0);
    {
        let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
        draw_path(&mut canvas, frames, under_thickness, TRACK_UNDER, |x, z| {
            let (px, py) = local.world_to_local(x, z);
            (px * ss, py * ss)
        });
        draw_local_ticks_under(&mut canvas, track, local, tick_half, under_thickness);
    }
    {
        let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
        draw_path(&mut canvas, frames, light_thickness, TRACK_LINE, |x, z| {
            let (px, py) = local.world_to_local(x, z);
            (px * ss, py * ss)
        });
    }
    {
        let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
        draw_local_ticks_colour(
            &mut canvas,
            track,
            local,
            tick_half,
            (cache.stroke_px + 0.3) * ss,
        );
    }
    draw_local_markers_overlay(scratch, ss_side, clip, cache, local, markers);
}

fn draw_full_markers_overlay(
    scratch: &mut [u8],
    panel_side: u32,
    cache: &CachedTile,
    markers: &MarkerSet,
) {
    let (ss_side, clip) = scratch_geometry(panel_side);
    let ss = SUPERSAMPLE as f32;
    let dot_radius = cache.dot_radius * ss;
    let outline = MARKER_OUTLINE_PX * ss;
    let arrow_length = cache.arrow_size * ss;
    // Non-player markers first, then the player arrow on top.
    for player_pass in [false, true] {
        for marker in markers.as_slice() {
            let is_player = matches!(marker.role, MarkerRole::Player);
            if is_player != player_pass {
                continue;
            }
            let (local_x, local_y) = cache.transform.world_to_local(marker.x, marker.z);
            let colour = marker_colour(marker.role);
            let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
            if is_player {
                let heading = cache.transform.screen_yaw(marker.yaw);
                draw_player_marker(
                    &mut canvas,
                    local_x * ss,
                    local_y * ss,
                    heading,
                    arrow_length,
                    outline,
                    colour,
                );
            } else {
                draw_dot_marker(
                    &mut canvas,
                    local_x * ss,
                    local_y * ss,
                    dot_radius,
                    outline,
                    colour,
                );
            }
        }
    }
}

fn draw_local_markers_overlay(
    scratch: &mut [u8],
    ss_side: u32,
    clip: Clip,
    cache: &CachedTile,
    local: &LocalTransform,
    markers: &MarkerSet,
) {
    let ss = SUPERSAMPLE as f32;
    let (anchor_x, anchor_y) = local.anchor_local();
    let (anchor_x, anchor_y) = (anchor_x * ss, anchor_y * ss);
    let dot_radius = cache.dot_radius * ss;
    let outline = MARKER_OUTLINE_PX * ss;
    let arrow_length = cache.arrow_size * ss;
    for player_pass in [false, true] {
        for marker in markers.as_slice() {
            let is_player = matches!(marker.role, MarkerRole::Player);
            if is_player != player_pass {
                continue;
            }
            let colour = marker_colour(marker.role);
            let mut canvas = Canvas::new(scratch, ss_side, ss_side, clip);
            if is_player {
                // Local map is heading-up: the player arrow always points up.
                draw_player_marker(
                    &mut canvas,
                    anchor_x,
                    anchor_y,
                    FRAC_PI_2,
                    arrow_length,
                    outline,
                    colour,
                );
            } else {
                let (local_x, local_y) = local.world_to_local(marker.x, marker.z);
                draw_dot_marker(
                    &mut canvas,
                    local_x * ss,
                    local_y * ss,
                    dot_radius,
                    outline,
                    colour,
                );
            }
        }
    }
}

fn arrow_points(px: f32, py: f32, heading: f32, length: f32) -> [[f32; 2]; 3] {
    let sin = heading.sin();
    let cos = heading.cos();
    // Pixel space has y pointing down, so a CCW screen heading is (cos, -sin).
    let forward_x = cos;
    let forward_y = -sin;
    let right_x = -forward_y;
    let right_y = forward_x;
    let back = -length * 0.65;
    let half_width = length * 0.62;
    [
        [px + forward_x * length, py + forward_y * length],
        [
            px + forward_x * back + right_x * half_width,
            py + forward_y * back + right_y * half_width,
        ],
        [
            px + forward_x * back - right_x * half_width,
            py + forward_y * back - right_y * half_width,
        ],
    ]
}

fn draw_player_marker(
    canvas: &mut Canvas<'_>,
    px: f32,
    py: f32,
    heading: f32,
    length: f32,
    outline: f32,
    colour: [u8; 4],
) {
    let under = arrow_points(px, py, heading, length + 2.0 * outline);
    draw_triangle(canvas, under[0], under[1], under[2], MARKER_UNDER);
    let arrow = arrow_points(px, py, heading, length);
    draw_triangle(canvas, arrow[0], arrow[1], arrow[2], colour);
}

fn draw_dot_marker(
    canvas: &mut Canvas<'_>,
    px: f32,
    py: f32,
    radius: f32,
    outline: f32,
    colour: [u8; 4],
) {
    draw_disc(canvas, px, py, radius + outline, MARKER_UNDER);
    draw_disc(canvas, px, py, radius, colour);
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
    for y in min_y..max_y {
        let py = y as f32 + 0.5;
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            if point_in_triangle([px, py], a, b, c) {
                canvas.blend(x, y, colour, 1.0);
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
    use std::f32::consts::{FRAC_PI_2, PI};

    use super::{
        LOCAL_AHEAD_M, LOCAL_BEHIND_M, MAX_MARKERS, MapMode, MapTransform, Marker, MarkerRole,
        MarkerSet, Minimap, Orientation, PanelRect, marker_colour,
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

    fn count_changed_in_panel(
        before: &[u8],
        after: &[u8],
        width: u32,
        rect: PanelRect,
    ) -> (usize, usize) {
        let mut changed = 0usize;
        let mut area = 0usize;
        for y in rect.y..rect.y + rect.side {
            for x in rect.x..rect.x + rect.side {
                area += 1;
                if pixel_at(before, width, x, y) != pixel_at(after, width, x, y) {
                    changed += 1;
                }
            }
        }
        (changed, area)
    }

    #[test]
    fn panel_sits_top_right_at_every_resolution_tier_and_small_sizes_are_clipped() {
        assert_eq!(
            panel_for(640, 360),
            PanelRect {
                x: 573,
                y: 7,
                side: 60
            }
        );
        assert_eq!(
            panel_for(960, 540),
            PanelRect {
                x: 859,
                y: 11,
                side: 90
            }
        );
        assert_eq!(
            panel_for(1280, 720),
            PanelRect {
                x: 1145,
                y: 15,
                side: 120
            }
        );
        for (width, height) in [(640, 360), (960, 540), (1280, 720)] {
            let rect = panel_for(width, height);
            assert_eq!(rect.side, height / 6);
            assert!(rect.side <= height / 4, "panel is smaller than before");
            assert_eq!(rect.x + rect.side, width - height / 48);
            assert_eq!(rect.y, height / 48);
        }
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
        let pad = super::map_padding(side);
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
    fn local_map_is_heading_up_anchored_below_centre_and_projects_ahead_behind_and_sides() {
        let rect = panel_for(960, 540);
        let side = rect.side as f32;
        let pad = super::map_padding(side);
        let local = super::LocalTransform::for_player(rect, 100.0, 200.0, 0.0);
        let (ax, ay) = local.anchor_local();
        assert!((ax - side * 0.5).abs() < 1e-5);
        assert!((ay - side * 0.70).abs() < 1e-4, "player sits 70% down");
        let (fx, fy) = local.anchor_frame();
        assert!((fx - (rect.x as f32 + ax)).abs() < 1e-4);
        assert!((fy - (rect.y as f32 + ay)).abs() < 1e-4);

        // Heading east: ahead (+x) is straight up, behind is down, right
        // (south, -z) is screen right.
        let (ahead_x, ahead_y) = local.world_to_local(100.0 + 100.0, 200.0);
        assert!((ahead_x - ax).abs() < 1e-4 && ahead_y < ay);
        let (behind_x, behind_y) = local.world_to_local(100.0 - 100.0, 200.0);
        assert!((behind_x - ax).abs() < 1e-4 && behind_y > ay);
        let (right_x, right_y) = local.world_to_local(100.0, 200.0 - 100.0);
        assert!(right_x > ax && (right_y - ay).abs() < 1e-4);
        let (left_x, left_y) = local.world_to_local(100.0, 200.0 + 100.0);
        assert!(left_x < ax && (left_y - ay).abs() < 1e-4);

        // Heading north: ahead (+z) is up, east (+x) is right.
        let north = super::LocalTransform::for_player(rect, 100.0, 200.0, FRAC_PI_2);
        let (_, north_y) = north.world_to_local(100.0, 300.0);
        assert!(north_y < ay);
        let (east_x, east_y) = north.world_to_local(200.0, 200.0);
        assert!(east_x > ax && (east_y - ay).abs() < 1e-4);
        let (dir_x, dir_y) = north.direction_to_local(1.0, 0.0);
        assert!((dir_x - 1.0).abs() < 1e-5 && dir_y.abs() < 1e-5);

        // Visible range: ~325 m ahead and ~115 m behind fit inside the padded
        // panel; a point far behind is outside the panel and gets clipped.
        let ahead = LOCAL_AHEAD_M;
        let behind = LOCAL_BEHIND_M;
        let (_, ahead_y) = local.world_to_local(100.0 + ahead, 200.0);
        let (_, behind_y) = local.world_to_local(100.0 - behind, 200.0);
        assert!(
            ahead_y >= pad - 0.5 && ahead_y <= ay,
            "ahead={ahead_y}, pad={pad}"
        );
        assert!(
            behind_y <= side - pad + 0.5 && behind_y >= ay,
            "behind={behind_y}, pad={pad}"
        );
        let (_, far_behind_y) = local.world_to_local(100.0 - 400.0, 200.0);
        assert!(far_behind_y > side, "far point falls outside the panel");
        assert!(local.scale > 0.0);
        // Direction rotation matches world yaw.
        let (dx, dy) = local.direction_to_local(PI.cos(), PI.sin());
        assert!((dx - 0.0).abs() < 1e-5 && dy > 0.0, "west points down");
    }

    #[test]
    fn full_map_has_no_background_fill_and_only_changes_panel_line_pixels() {
        let track = shipped(TrackId::Monza);
        let (width, height) = (960, 540);
        let rect = panel_for(width, height);
        let background = [120, 176, 222, 255];
        let original = filled_frame(width, height, background);
        let mut pixels = original.clone();
        let mut minimap = Minimap::new(&track);
        assert_eq!(minimap.mode, MapMode::LocalZoomed);
        minimap.toggle_mode();
        minimap.compose(&mut pixels, width, height, &MarkerSet::EMPTY);
        for y in 0..height {
            for x in 0..width {
                if !panel_contains(rect, x, y) {
                    assert_eq!(
                        pixel_at(&pixels, width, x, y),
                        background,
                        "outside pixel ({x}, {y}) must not change"
                    );
                }
            }
        }
        let (changed, area) = count_changed_in_panel(&original, &pixels, width, rect);
        assert!(changed > 30, "track lines and ticks should draw: {changed}");
        assert!(
            changed < area / 2,
            "transparent overlay must not fill the panel: {changed}/{area}"
        );
        // Corners away from the circuit stay the untouched game view.
        let corner = pixel_at(&pixels, width, rect.x + 1, rect.y + 1);
        assert_eq!(corner, background, "no panel background at the corner");

        // Rebuild the cached tile for a new frame size.
        let (width2, height2) = (1280, 720);
        let rect2 = panel_for(width2, height2);
        let original2 = filled_frame(width2, height2, [34, 52, 70, 255]);
        let mut pixels2 = original2.clone();
        minimap.compose(&mut pixels2, width2, height2, &MarkerSet::EMPTY);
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
        let (changed2, area2) = count_changed_in_panel(&original2, &pixels2, width2, rect2);
        assert!(changed2 > 30 && changed2 < area2 / 2);
    }

    #[test]
    fn local_map_blends_transparently_draws_markers_in_frame_and_clips_far_ones() {
        let track = shipped(TrackId::Monza);
        let (width, height) = (960, 540);
        let rect = panel_for(width, height);
        let background = [120, 176, 222, 255];
        let original = filled_frame(width, height, background);
        let frame = track.frame(500.0);
        let yaw = frame.tangent_z.atan2(frame.tangent_x);
        let player_x = frame.x as f32;
        let player_z = frame.z as f32;
        let forward_x = yaw.cos() as f32;
        let forward_z = yaw.sin() as f32;
        let local = super::LocalTransform::for_player(rect, player_x, player_z, yaw as f32);
        let ghost_x = player_x - forward_x * 40.0;
        let ghost_z = player_z - forward_z * 40.0;
        let opponent_x = player_x + forward_x * 45.0;
        let opponent_z = player_z + forward_z * 45.0;

        let mut markers = MarkerSet::EMPTY;
        markers.push(Marker {
            x: opponent_x,
            z: opponent_z,
            yaw: 0.0,
            role: MarkerRole::Opponent(0),
        });
        markers.push(Marker {
            x: ghost_x,
            z: ghost_z,
            yaw: 0.0,
            role: MarkerRole::Ghost,
        });
        markers.push(Marker {
            x: player_x,
            z: player_z,
            yaw: yaw as f32,
            role: MarkerRole::Player,
        });
        let mut minimap = Minimap::new(&track);
        assert_eq!(minimap.mode, MapMode::LocalZoomed);
        let mut pixels = original.clone();
        minimap.compose(&mut pixels, width, height, &markers);
        for y in 0..height {
            for x in 0..width {
                if !panel_contains(rect, x, y) {
                    assert_eq!(
                        pixel_at(&pixels, width, x, y),
                        background,
                        "outside pixel ({x}, {y}) must not change"
                    );
                }
            }
        }
        let (changed, area) = count_changed_in_panel(&original, &pixels, width, rect);
        assert!(
            changed > 30,
            "local path and markers should draw: {changed}"
        );
        assert!(
            changed < area * 3 / 4,
            "local map must stay transparent: {changed}/{area}"
        );
        let (ax, ay) = local.anchor_frame();
        let (anchor_px, anchor_py) = (ax.floor() as u32, ay.floor() as u32);
        let yellow = |pixel: [u8; 4]| {
            pixel[0] > 170 && pixel[1] > 140 && pixel[2] < 130 && pixel[0] > pixel[2] + 60
        };
        assert!(
            has_colour_near(&pixels, width, anchor_px, anchor_py, 3, yellow),
            "player arrow is fixed at the bottom-centre anchor"
        );
        let (op_x, op_y) = local.world_to_frame(opponent_x, opponent_z);
        let (op_px, op_py) = (op_x.floor() as u32, op_y.floor() as u32);
        assert!(
            has_colour_near(&pixels, width, op_px, op_py, 2, |p| p[0] > 170
                && p[0] > p[1] + 60
                && p[0] > p[2] + 60),
            "opponent ahead is drawn above the player in team red"
        );
        let (gh_x, gh_y) = local.world_to_frame(ghost_x, ghost_z);
        let (gh_px, gh_py) = (gh_x.floor() as u32, gh_y.floor() as u32);
        assert!(
            has_colour_near(&pixels, width, gh_px, gh_py, 2, |p| p[2] > 180
                && p[1] > 180
                && p[0] < p[2]),
            "Ghost behind is drawn below the player in icy blue"
        );

        // A far-away opponent is outside the heading-up panel and clipped.
        let mut with_far = markers;
        with_far.push(Marker {
            x: player_x + forward_x * 1000.0,
            z: player_z + forward_z * 1000.0,
            yaw: 0.0,
            role: MarkerRole::Opponent(3),
        });
        let mut pixels_far = original.clone();
        minimap.compose(&mut pixels_far, width, height, &with_far);
        assert_eq!(
            pixels_far, pixels,
            "markers outside the local panel must be clipped"
        );
    }

    #[test]
    fn marker_colours_overdraw_heading_and_clipping_work_on_the_full_map() {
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
        minimap.toggle_mode();
        assert_eq!(minimap.mode, MapMode::Full);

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
        let probe_y = pixel_y.saturating_sub(3);
        assert!(
            has_colour_near(&with_player, width, pixel_x, probe_y, 3, yellow),
            "rotated player arrow at yaw 0 should point up"
        );

        let cota = shipped(TrackId::Cota);
        let cota_transform = MapTransform::for_track(&cota, rect);
        let (cota_x, cota_z) = world_center(&cota_transform);
        let mut north_arrow = MarkerSet::EMPTY;
        north_arrow.push(Marker {
            x: cota_x,
            z: cota_z,
            yaw: 0.0,
            role: MarkerRole::Player,
        });
        let mut north_minimap = Minimap::new(&cota);
        north_minimap.toggle_mode();
        let with_north = compose(&north_arrow, &mut north_minimap);
        let (north_x, north_y) = cota_transform.world_to_frame(cota_x, cota_z);
        let (north_px, north_py) = (north_x.floor() as u32, north_y.floor() as u32);
        assert!(
            has_colour_near(
                &with_north,
                width,
                north_px.saturating_add(3),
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

    #[test]
    fn map_mode_defaults_to_local_and_toggles_to_full_and_back() {
        let track = shipped(TrackId::Monza);
        let mut minimap = Minimap::new(&track);
        assert_eq!(minimap.mode, MapMode::LocalZoomed);
        assert_eq!(MapMode::default(), MapMode::LocalZoomed);
        minimap.toggle_mode();
        assert_eq!(minimap.mode, MapMode::Full);
        minimap.toggle_mode();
        assert_eq!(minimap.mode, MapMode::LocalZoomed);

        let frame = track.frame(400.0);
        let yaw = frame.tangent_z.atan2(frame.tangent_x) as f32;
        let mut markers = MarkerSet::EMPTY;
        markers.push(Marker {
            x: frame.x as f32,
            z: frame.z as f32,
            yaw,
            role: MarkerRole::Player,
        });
        let (width, height) = (960, 540);
        let background = [120, 176, 222, 255];
        let mut local_pixels = filled_frame(width, height, background);
        minimap.compose(&mut local_pixels, width, height, &markers);
        minimap.toggle_mode();
        assert_eq!(minimap.mode, MapMode::Full);
        let mut full_pixels = filled_frame(width, height, background);
        minimap.compose(&mut full_pixels, width, height, &markers);
        assert_ne!(
            local_pixels, full_pixels,
            "local zoomed and full maps draw different views"
        );
        // Full map still draws the whole circuit outline across the panel.
        let rect = panel_for(width, height);
        let (changed_local, _) = count_changed_in_panel(
            &filled_frame(width, height, background),
            &local_pixels,
            width,
            rect,
        );
        let (changed_full, _) = count_changed_in_panel(
            &filled_frame(width, height, background),
            &full_pixels,
            width,
            rect,
        );
        assert!(changed_local > 20, "local view draws path and player");
        assert!(changed_full > 20, "full view draws the whole circuit");
    }

    #[test]
    fn downsample_premultiplies_alpha_without_dark_halos_and_gives_partial_coverage() {
        let ss = super::SUPERSAMPLE as usize;
        let ss_side = ss;
        let mut scratch = vec![0u8; ss_side * ss_side * 4];
        let colour = [255u8, 64, 32, 255];
        for y in 0..ss {
            for x in 0..ss / 2 {
                let index = (y * ss_side + x) * 4;
                scratch[index..index + 4].copy_from_slice(&colour);
            }
        }
        let premult = super::downsample_block(&scratch, ss_side, 0, 0);
        assert_eq!(premult[3], 128, "half coverage gives half alpha");
        assert!((i32::from(premult[0]) - 128).abs() <= 1);
        assert!((i32::from(premult[1]) - 32).abs() <= 1);
        assert!((i32::from(premult[2]) - 16).abs() <= 1);

        let mut frame = [255u8, 255, 255, 255];
        let rect = PanelRect {
            x: 0,
            y: 0,
            side: 1,
        };
        super::composite_scratch_over_frame(&mut frame, 1, rect, &scratch);
        assert_eq!(frame[3], 255);
        assert!(frame[0] >= 254, "red stays bright over white: {frame:?}");
        assert!(
            (i32::from(frame[1]) - 159).abs() <= 1,
            "no dark halo in green: {frame:?}"
        );
        assert!(
            (i32::from(frame[2]) - 143).abs() <= 1,
            "no dark halo in blue: {frame:?}"
        );

        // One opaque supersample of 16 gives a partial 1/16 coverage pixel.
        let mut corner = vec![0u8; ss_side * ss_side * 4];
        corner[..4].copy_from_slice(&colour);
        let quarter = super::downsample_block(&corner, ss_side, 0, 0);
        assert_eq!(quarter[3], 16);
    }

    #[test]
    fn cached_full_map_tile_is_downsampled_and_scratch_reuse_is_deterministic() {
        let track = shipped(TrackId::Monza);
        let (width, height) = (960, 540);
        let rect = panel_for(width, height);
        let frame = track.frame(500.0);
        let yaw = frame.tangent_z.atan2(frame.tangent_x) as f32;
        let mut markers = MarkerSet::EMPTY;
        markers.push(Marker {
            x: frame.x as f32,
            z: frame.z as f32,
            yaw,
            role: MarkerRole::Player,
        });
        let background = [120, 176, 222, 255];
        let mut minimap = Minimap::new(&track);
        let mut first = filled_frame(width, height, background);
        minimap.compose(&mut first, width, height, &markers);
        let scratch_ptr = minimap.scratch.as_ptr();
        let side = rect.side as usize;
        let ss_side = side * super::SUPERSAMPLE as usize;
        assert_eq!(minimap.scratch.len(), ss_side * ss_side * 4);
        let cache = minimap.cache.as_ref().expect("minimap cache is built");
        assert_eq!(
            cache.tile.len(),
            side * side * 4,
            "cached full-map tile is stored downsampled at 1x"
        );
        let mut partial = 0usize;
        for pixel in cache.tile.as_chunks::<4>().0 {
            assert!(
                pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3],
                "cached tile must stay premultiplied: {pixel:?}"
            );
            if pixel[3] > 0 && pixel[3] < 255 {
                partial += 1;
            }
        }
        assert!(
            partial > 10,
            "downsampled tile should have partial coverage pixels: {partial}"
        );

        let mut second = filled_frame(width, height, background);
        minimap.compose(&mut second, width, height, &markers);
        assert_eq!(first, second, "same frame and markers draw identically");
        assert_eq!(
            minimap.scratch.as_ptr(),
            scratch_ptr,
            "scratch buffer is reused across frames without reallocating"
        );
        assert_eq!(minimap.scratch.len(), ss_side * ss_side * 4);
    }
}
