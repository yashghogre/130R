//! THROWAWAY SPIKE (ticket 02, Spike 1).
//!
//! Minimal wgpu/Metal offscreen 3D scene + readback. This is a synthetic,
//! fragment-bound stand-in for the planned procedural 130R art (sky gradient,
//! grass ground, road ring with kerbs, 20 box cars, trackside blocks), not the
//! real renderer. It exists only to price the GPU -> readback -> Kitty path.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use wgpu::util::DeviceExt;

pub const OVERLAY_WIDTH: usize = 512;
pub const OVERLAY_HEIGHT: usize = 48;

// Synthetic benchmark scene geometry. These are scene-tuning values for the
// throwaway frame benchmark only; they are not 130R physics or content data.
const CAR_COUNT: usize = 20;
const CAR_PART_COUNT: usize = 5;
const TREE_COUNT: usize = 96;
const MAST_COUNT: usize = 24;
const INSTANCE_COUNT: usize = CAR_COUNT * CAR_PART_COUNT + TREE_COUNT + MAST_COUNT;
/// Road ring radius, in metres, of the synthetic benchmark scene.
const TRACK_RADIUS_M: f32 = 120.0;
/// Half width of the road ring, in metres.
const TRACK_HALF_WIDTH_M: f32 = 8.0;
const TRACK_SEGMENTS: usize = 512;
const CAMERA_RADIUS_OFFSET_M: f32 = 3.5;
const CAMERA_HEIGHT_M: f32 = 3.1;
const CAMERA_LOOKAHEAD_RAD: f32 = 0.14;
const CAMERA_LOOKAT_HEIGHT_M: f32 = 1.0;
/// Chase-camera angular speed around the ring, in radians per second.
const CAMERA_ANGULAR_SPEED_RAD_PER_S: f32 = 0.10;
/// Tangent of half the horizontal field of view (90 degrees total).
const TAN_HALF_FOV_X: f32 = 1.0;
const TREE_RING_OFFSET_M: f32 = 24.0;
const MAST_RING_OFFSET_M: f32 = 38.0;
/// Stride for the sparse FNV sample used only to prove frames differ.
const SIGNATURE_SAMPLE_STRIDE: usize = 97;

#[derive(Debug, Clone)]
pub struct StageTimes {
    /// CPU: scene update, overlay bitmap, queue writes, command encoding and submit.
    pub render_submit_ms: f64,
    /// From submit return until the staging buffer is mapped (GPU render, copy, map).
    pub gpu_readback_ms: f64,
    /// Mapped staging rows copied into a tight RGBA Vec (and unmapped).
    pub copy_out_ms: f64,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: wgpu::AdapterInfo,
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
    color_texture: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    bg_pipeline: wgpu::RenderPipeline,
    track_pipeline: wgpu::RenderPipeline,
    car_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    scene_bind_group: wgpu::BindGroup,
    overlay_bind_group: wgpu::BindGroup,
    globals_buffer: wgpu::Buffer,
    instances_buffer: wgpu::Buffer,
    overlay_texture: wgpu::Texture,
    overlay_pixels: Vec<u8>,
    overlay_vertices: wgpu::Buffer,
    track_vertices: wgpu::Buffer,
    track_vertex_count: u32,
    cube_vertices: wgpu::Buffer,
    staging_buffer: wgpu::Buffer,
    cube_vertex_count: u32,
    instances: Vec<Instance>,
    globals_bytes: Vec<u8>,
    instance_bytes: Vec<u8>,
    scene_static: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Globals {
    cam_pos: [f32; 4],
    cam_fwd: [f32; 4],
    cam_right: [f32; 4],
    cam_up: [f32; 4],
    screen: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Instance {
    center: [f32; 4],
    scale: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CubeVertex {
    pos: [f32; 3],
    normal: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TrackVertex {
    pos: [f32; 3],
    uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OverlayVertex {
    pos: [f32; 2],
    uv: [f32; 2],
}

const SHADER: &str = r#"
struct Globals {
    cam_pos: vec4<f32>,
    cam_fwd: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    screen: vec4<f32>,
};

struct Instance {
    center: vec4<f32>,
    scale: vec4<f32>,
    color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;

fn clip_from_world(world: vec3<f32>) -> vec4<f32> {
    let rel = world - globals.cam_pos.xyz;
    let x = dot(rel, globals.cam_right.xyz);
    let y = dot(rel, globals.cam_up.xyz);
    let z = dot(rel, globals.cam_fwd.xyz);
    let near = 0.2;
    let far = 2500.0;
    let tanx = globals.cam_fwd.w;
    let tany = globals.cam_right.w;
    let c = far / (far - near);
    return vec4<f32>(x / tanx, y / tany, z * c - near * c, z);
}

fn fog_mix(world: vec3<f32>, col: vec3<f32>) -> vec3<f32> {
    let d = length(world - globals.cam_pos.xyz);
    let fog = clamp(1.0 - exp(-d * 0.0018), 0.0, 1.0);
    return mix(col, vec3<f32>(0.82, 0.72, 0.58), fog);
}

struct BgOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_bg(@builtin(vertex_index) idx: u32) -> BgOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    let xy = pts[idx];
    var out: BgOut;
    out.clip = vec4<f32>(xy, 0.0, 1.0);
    out.ndc = xy;
    return out;
}

@fragment
fn fs_bg(in: BgOut) -> @location(0) vec4<f32> {
    let dir = normalize(
        globals.cam_fwd.xyz
        + in.ndc.x * globals.cam_fwd.w * globals.cam_right.xyz
        + in.ndc.y * globals.cam_right.w * globals.cam_up.xyz
    );
    let horizon = vec3<f32>(0.82, 0.72, 0.58);
    var col: vec3<f32>;
    if (dir.y >= 0.0) {
        let t = clamp(dir.y, 0.0, 1.0);
        let zenith = vec3<f32>(0.12, 0.30, 0.62);
        col = mix(horizon, zenith, pow(t, 0.55));
        let sun_dir = normalize(vec3<f32>(0.45, 0.35, -0.82));
        let sd = max(dot(dir, sun_dir), 0.0);
        col = col
            + vec3<f32>(1.0, 0.85, 0.6) * pow(sd, 250.0)
            + vec3<f32>(0.35, 0.25, 0.15) * pow(sd, 8.0);
        let ang = atan2(dir.x, dir.z);
        let cloud = 0.5 + 0.5 * sin(ang * 3.0 + globals.cam_pos.w * 0.05);
        let band = smoothstep(0.62, 0.9, cloud) * smoothstep(0.02, 0.25, dir.y) * 0.35;
        col = mix(col, vec3<f32>(0.88, 0.9, 0.93), band);
    } else {
        let hit = globals.cam_pos.xyz + dir * (-globals.cam_pos.y / dir.y);
        let d = length(hit - globals.cam_pos.xyz);
        let band = sin(hit.x * 0.11) * sin(hit.z * 0.13);
        let fine = sin(hit.x * 1.7 + hit.z * 0.9) * sin(hit.z * 2.1 - hit.x * 0.7);
        var g = mix(vec3<f32>(0.10, 0.26, 0.08), vec3<f32>(0.16, 0.34, 0.10), 0.5 + 0.5 * band);
        g = mix(g, g * 1.18, 0.5 + 0.5 * min(fine, 0.0));
        let fog = clamp(1.0 - exp(-d * 0.0018), 0.0, 1.0);
        col = mix(g, horizon, fog);
    }
    return vec4<f32>(col, 1.0);
}

struct WorldOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

@vertex
fn vs_track(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>) -> WorldOut {
    var out: WorldOut;
    out.clip = clip_from_world(pos);
    out.world = pos;
    out.normal = vec3<f32>(0.0, 1.0, 0.0);
    out.uv = uv;
    out.color = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    return out;
}

fn hash21(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453);
}

@fragment
fn fs_track(in: WorldOut) -> @location(0) vec4<f32> {
    let u = in.uv.x;
    let v = in.uv.y;
    let n = hash21(floor(in.world.xz * 2.0));
    var col = vec3<f32>(0.095, 0.095, 0.105) + (n - 0.5) * vec3<f32>(0.035, 0.035, 0.04);
    col = col + vec3<f32>(0.02, 0.025, 0.035) * (0.5 + 0.5 * sin(v * 0.35 + u * 6.0));
    let edge = step(u, 0.07) + step(0.93, u);
    if (edge > 0.5) {
        col = vec3<f32>(0.88, 0.88, 0.86) * (0.92 + 0.08 * n);
    }
    let kerb = step(u, 0.03) + step(0.97, u);
    if (kerb > 0.5) {
        let stripe = step(0.5, fract(v * 0.5));
        col = mix(vec3<f32>(0.85, 0.10, 0.08), vec3<f32>(0.93, 0.93, 0.91), stripe);
    }
    if (abs(u - 0.5) < 0.006 && fract(v * 0.125) < 0.5) {
        col = vec3<f32>(0.85, 0.85, 0.82);
    }
    return vec4<f32>(fog_mix(in.world, col), 1.0);
}

struct CarIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

@vertex
fn vs_car(in: CarIn, @builtin(instance_index) ii: u32) -> WorldOut {
    let inst = instances[ii];
    let c = cos(inst.center.w);
    let s = sin(inst.center.w);
    let sp = in.pos * inst.scale.xyz;
    let world = vec3<f32>(c * sp.x + s * sp.z, sp.y, -s * sp.x + c * sp.z) + inst.center.xyz;
    let n = vec3<f32>(c * in.normal.x + s * in.normal.z, in.normal.y, -s * in.normal.x + c * in.normal.z);
    var out: WorldOut;
    out.clip = clip_from_world(world);
    out.world = world;
    out.normal = n;
    out.uv = vec2<f32>(0.0, 0.0);
    out.color = inst.color;
    return out;
}

@fragment
fn fs_car(in: WorldOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let l = normalize(vec3<f32>(0.35, 0.8, -0.45));
    let ndl = max(dot(n, l), 0.0);
    let col = in.color.rgb * (0.30 + 0.85 * ndl);
    return vec4<f32>(fog_mix(in.world, col), 1.0);
}

struct OverlayOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var<uniform> og: Globals;
@group(0) @binding(1) var overlay_tex: texture_2d<f32>;
@group(0) @binding(2) var overlay_samp: sampler;

@vertex
fn vs_overlay(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>) -> OverlayOut {
    var out: OverlayOut;
    let ndc_x = pos.x * og.screen.z * 2.0 - 1.0;
    let ndc_y = 1.0 - pos.y * og.screen.w * 2.0;
    out.clip = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs_overlay(in: OverlayOut) -> @location(0) vec4<f32> {
    let c = textureSample(overlay_tex, overlay_samp, in.uv);
    return vec4<f32>(c.rgb, 1.0);
}
"#;

const DIGITS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
    ],
    [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
    ],
];

fn paint_rect(
    buf: &mut [u8],
    width: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    color: [u8; 4],
) {
    for yy in y..(y + h).min(OVERLAY_HEIGHT) {
        for xx in x..(x + w).min(width) {
            let i = (yy * width + xx) * 4;
            buf[i..i + 4].copy_from_slice(&color);
        }
    }
}

/// Paints the visible frame marker: six decimal digits (human readable) and
/// sixteen binary blocks of the low 16 bits, LSB at the left (machine readable).
pub fn paint_overlay(buf: &mut [u8], frame_id: u32) {
    buf.fill(0);
    let width = OVERLAY_WIDTH;
    for px in buf.as_chunks_mut::<4>().0 {
        *px = [7, 9, 13, 255];
    }
    // A thin white line under the strip makes the marker easy to find in a capture.
    paint_rect(
        buf,
        width,
        0,
        OVERLAY_HEIGHT - 2,
        width,
        2,
        [230, 230, 230, 255],
    );

    let number = frame_id % 1_000_000;
    for (d, digit) in format!("{number:06}").bytes().enumerate() {
        let glyph = DIGITS[(digit - b'0') as usize];
        let origin_x = 8 + d * 30;
        let origin_y = 5;
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    paint_rect(
                        buf,
                        width,
                        origin_x + col * 5,
                        origin_y + row * 5,
                        5,
                        5,
                        [245, 245, 245, 255],
                    );
                }
            }
        }
    }
    for bit in 0..16u32 {
        let on = (frame_id >> bit) & 1 == 1;
        let color = if on {
            [245, 245, 245, 255]
        } else {
            [38, 42, 50, 255]
        };
        paint_rect(buf, width, 200 + bit as usize * 12, 14, 10, 20, color);
    }
}

fn cube_vertices() -> Vec<CubeVertex> {
    // Six faces, each two counter-clockwise triangles, in local [-0.5, 0.5]^3.
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [
                [-0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
            ],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [0.5, -0.5, -0.5],
                [-0.5, -0.5, -0.5],
                [-0.5, 0.5, -0.5],
                [0.5, 0.5, -0.5],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [0.5, -0.5, 0.5],
                [0.5, -0.5, -0.5],
                [0.5, 0.5, -0.5],
                [0.5, 0.5, 0.5],
            ],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-0.5, -0.5, -0.5],
                [-0.5, -0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, 0.5, -0.5],
            ],
        ),
        (
            [0.0, 1.0, 0.0],
            [
                [-0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, -0.5],
                [-0.5, 0.5, -0.5],
            ],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-0.5, -0.5, -0.5],
                [0.5, -0.5, -0.5],
                [0.5, -0.5, 0.5],
                [-0.5, -0.5, 0.5],
            ],
        ),
    ];
    let mut out = Vec::with_capacity(36);
    for (normal, corners) in faces {
        for idx in [0usize, 1, 2, 0, 2, 3] {
            out.push(CubeVertex {
                pos: corners[idx],
                normal,
            });
        }
    }
    out
}

fn track_vertices() -> Vec<TrackVertex> {
    let mut out = Vec::with_capacity(TRACK_SEGMENTS * 6);
    for i in 0..TRACK_SEGMENTS {
        let a0 = i as f32 / TRACK_SEGMENTS as f32 * std::f32::consts::TAU;
        let a1 = (i + 1) as f32 / TRACK_SEGMENTS as f32 * std::f32::consts::TAU;
        let inner = TRACK_RADIUS_M - TRACK_HALF_WIDTH_M;
        let outer = TRACK_RADIUS_M + TRACK_HALF_WIDTH_M;
        let y = 0.02;
        let p = |a: f32, r: f32| [r * a.cos(), y, r * a.sin()];
        let v0 = [i as f32, i as f32];
        let v1 = [(i + 1) as f32, (i + 1) as f32];
        let corners = [
            (p(a0, inner), [0.0, v0[0]]),
            (p(a0, outer), [1.0, v0[1]]),
            (p(a1, outer), [1.0, v1[1]]),
            (p(a1, inner), [0.0, v1[0]]),
        ];
        for idx in [0usize, 1, 2, 0, 2, 3] {
            out.push(TrackVertex {
                pos: corners[idx].0,
                uv: corners[idx].1,
            });
        }
    }
    out
}

fn push_f32s(out: &mut Vec<u8>, values: &[f32]) {
    for value in values {
        out.extend_from_slice(&value.to_ne_bytes());
    }
}

fn cube_vertex_bytes() -> (Vec<u8>, u32) {
    let data = cube_vertices();
    let mut bytes = Vec::with_capacity(data.len() * 6 * 4);
    for vertex in &data {
        push_f32s(&mut bytes, &vertex.pos);
        push_f32s(&mut bytes, &vertex.normal);
    }
    (bytes, data.len() as u32)
}

fn track_vertex_bytes() -> (Vec<u8>, u32) {
    let data = track_vertices();
    let mut bytes = Vec::with_capacity(data.len() * 5 * 4);
    for vertex in &data {
        push_f32s(&mut bytes, &vertex.pos);
        push_f32s(&mut bytes, &vertex.uv);
    }
    (bytes, data.len() as u32)
}

fn overlay_vertex_bytes(width: f32, height: f32) -> Vec<u8> {
    let data = build_overlay_vertices(width, height);
    let mut bytes = Vec::with_capacity(data.len() * 4 * 4);
    for vertex in &data {
        push_f32s(&mut bytes, &vertex.pos);
        push_f32s(&mut bytes, &vertex.uv);
    }
    bytes
}

fn encode_globals(globals: &Globals, out: &mut Vec<u8>) {
    out.clear();
    push_f32s(out, &globals.cam_pos);
    push_f32s(out, &globals.cam_fwd);
    push_f32s(out, &globals.cam_right);
    push_f32s(out, &globals.cam_up);
    push_f32s(out, &globals.screen);
}

fn encode_instances(instances: &[Instance], out: &mut Vec<u8>) {
    out.clear();
    for instance in instances {
        push_f32s(out, &instance.center);
        push_f32s(out, &instance.scale);
        push_f32s(out, &instance.color);
    }
}

fn rotate_y(v: [f32; 3], yaw: f32) -> [f32; 3] {
    let (s, c) = yaw.sin_cos();
    [c * v[0] + s * v[2], v[1], -s * v[0] + c * v[2]]
}

fn vec3_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec3_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vec3_normalize(a: [f32; 3]) -> [f32; 3] {
    let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    [a[0] / len, a[1] / len, a[2] / len]
}

impl Renderer {
    pub fn new(width: u32, height: u32, scene_static: bool) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|err| format!("no Metal adapter: {err}"))?;
        let adapter_info = adapter.get_info();
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|err| format!("no wgpu device: {err}"))?;

        let color_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen colour"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spike scene shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        // Scene bind group layout: uniform globals + read-only storage instances.
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instances_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (INSTANCE_COUNT * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene bind group"),
            layout: &scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: instances_buffer.as_entire_binding(),
                },
            ],
        });
        let scene_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scene pipeline layout"),
                bind_group_layouts: &[Some(&scene_layout)],
                immediate_size: 0,
            });

        let overlay_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("overlay layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let overlay_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("overlay pipeline layout"),
                bind_group_layouts: &[Some(&overlay_layout)],
                immediate_size: 0,
            });
        let overlay_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("overlay"),
            size: wgpu::Extent3d {
                width: OVERLAY_WIDTH as u32,
                height: OVERLAY_HEIGHT as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let overlay_view = overlay_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let overlay_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("overlay sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let overlay_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlay bind group"),
            layout: &overlay_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&overlay_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&overlay_sampler),
                },
            ],
        });

        let color_target = wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        };
        let no_buffers: &[Option<wgpu::VertexBufferLayout>] = &[];
        let bg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("background pipeline"),
            layout: Some(&scene_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_bg"),
                compilation_options: Default::default(),
                buffers: no_buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_bg"),
                compilation_options: Default::default(),
                targets: &[Some(color_target.clone())],
            }),
            multiview_mask: None,
            cache: None,
        });

        let depth_state = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        };
        let track_buffer_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TrackVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 12,
                    shader_location: 1,
                },
            ],
        };
        let track_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("track pipeline"),
            layout: Some(&scene_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_track"),
                compilation_options: Default::default(),
                buffers: &[Some(track_buffer_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(depth_state.clone()),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_track"),
                compilation_options: Default::default(),
                targets: &[Some(color_target.clone())],
            }),
            multiview_mask: None,
            cache: None,
        });

        let cube_buffer_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<CubeVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 1,
                },
            ],
        };
        let car_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("car pipeline"),
            layout: Some(&scene_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_car"),
                compilation_options: Default::default(),
                buffers: &[Some(cube_buffer_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(depth_state),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_car"),
                compilation_options: Default::default(),
                targets: &[Some(color_target.clone())],
            }),
            multiview_mask: None,
            cache: None,
        });

        let overlay_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<OverlayVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 8,
                    shader_location: 1,
                },
            ],
        };
        let overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay pipeline"),
            layout: Some(&overlay_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_overlay"),
                compilation_options: Default::default(),
                buffers: &[Some(overlay_vertex_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_overlay"),
                compilation_options: Default::default(),
                targets: &[Some(color_target)],
            }),
            multiview_mask: None,
            cache: None,
        });

        let padded_bytes_per_row = padded_row_bytes(width);
        let staging_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("staging readback"),
            size: padded_bytes_per_row as u64 * height as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let (cube_bytes, cube_vertex_count) = cube_vertex_bytes();
        let cube_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cube vertices"),
            contents: &cube_bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let (track_bytes, track_vertex_count) = track_vertex_bytes();
        let track_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("track vertices"),
            contents: &track_bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let overlay_bytes = overlay_vertex_bytes(width as f32, height as f32);
        let overlay_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("overlay vertices"),
            contents: &overlay_bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });

        Ok(Self {
            device,
            queue,
            adapter_info,
            width,
            height,
            padded_bytes_per_row,
            color_texture,
            color_view,
            depth_view,
            bg_pipeline,
            track_pipeline,
            car_pipeline,
            overlay_pipeline,
            scene_bind_group,
            overlay_bind_group,
            globals_buffer,
            instances_buffer,
            overlay_texture,
            overlay_pixels: vec![0u8; OVERLAY_WIDTH * OVERLAY_HEIGHT * 4],
            overlay_vertices,
            track_vertices,
            track_vertex_count,
            cube_vertices,
            staging_buffer,
            cube_vertex_count,
            instances: Vec::with_capacity(INSTANCE_COUNT),
            globals_bytes: Vec::with_capacity(std::mem::size_of::<Globals>()),
            instance_bytes: Vec::with_capacity(INSTANCE_COUNT * std::mem::size_of::<Instance>()),
            scene_static,
        })
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    pub fn render_frame(&mut self, frame_id: u32) -> (Vec<u8>, StageTimes) {
        let t0 = Instant::now();
        // Scene time is a frame counter; this is a benchmark, not gameplay.
        let time = if self.scene_static {
            0.0
        } else {
            frame_id as f32 / 60.0
        };

        // Camera follows the road ring; the whole image moves every frame.
        let cam_angle = time * CAMERA_ANGULAR_SPEED_RAD_PER_S;
        let cam_pos = [
            (TRACK_RADIUS_M - CAMERA_RADIUS_OFFSET_M) * cam_angle.cos(),
            CAMERA_HEIGHT_M,
            (TRACK_RADIUS_M - CAMERA_RADIUS_OFFSET_M) * cam_angle.sin(),
        ];
        let look_angle = cam_angle + CAMERA_LOOKAHEAD_RAD;
        let target = [
            TRACK_RADIUS_M * look_angle.cos(),
            CAMERA_LOOKAT_HEIGHT_M,
            TRACK_RADIUS_M * look_angle.sin(),
        ];
        let fwd = vec3_normalize(vec3_sub(target, cam_pos));
        let right = vec3_normalize(vec3_cross([0.0, 1.0, 0.0], fwd));
        let up = vec3_cross(fwd, right);
        let tan_half_x = TAN_HALF_FOV_X;
        let tan_half_y = tan_half_x * self.height as f32 / self.width as f32;
        let globals = Globals {
            cam_pos: [cam_pos[0], cam_pos[1], cam_pos[2], time],
            cam_fwd: [fwd[0], fwd[1], fwd[2], tan_half_x],
            cam_right: [right[0], right[1], right[2], tan_half_y],
            cam_up: [up[0], up[1], up[2], 0.0],
            screen: [
                self.width as f32,
                self.height as f32,
                1.0 / self.width as f32,
                1.0 / self.height as f32,
            ],
        };
        encode_globals(&globals, &mut self.globals_bytes);
        self.queue
            .write_buffer(&self.globals_buffer, 0, &self.globals_bytes);

        paint_overlay(&mut self.overlay_pixels, frame_id);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.overlay_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.overlay_pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((OVERLAY_WIDTH * 4) as u32),
                rows_per_image: Some(OVERLAY_HEIGHT as u32),
            },
            wgpu::Extent3d {
                width: OVERLAY_WIDTH as u32,
                height: OVERLAY_HEIGHT as u32,
                depth_or_array_layers: 1,
            },
        );

        self.build_instances(time);
        encode_instances(&self.instances, &mut self.instance_bytes);
        self.queue
            .write_buffer(&self.instances_buffer, 0, &self.instance_bytes);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.82,
                            g: 0.72,
                            b: 0.58,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.bg_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.draw(0..3, 0..1);

            pass.set_pipeline(&self.track_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_vertex_buffer(0, self.track_vertices.slice(..));
            pass.draw(0..self.track_vertex_count, 0..1);

            pass.set_pipeline(&self.car_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_vertex_buffer(0, self.cube_vertices.slice(..));
            pass.draw(0..self.cube_vertex_count, 0..INSTANCE_COUNT as u32);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.overlay_pipeline);
            pass.set_bind_group(0, &self.overlay_bind_group, &[]);
            pass.set_vertex_buffer(0, self.overlay_vertices.slice(..));
            pass.draw(0..12, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bytes_per_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue.submit(Some(encoder.finish()));
        let t1 = Instant::now();

        // Blocking single-buffer map: conservative, sequential pipeline (no
        // render/encode overlap). Two staging buffers would hide readback behind
        // the previous frame's encode.
        let slice = self.staging_buffer.slice(..);
        let state = Arc::new((
            Mutex::new(None::<Result<(), String>>),
            AtomicBool::new(false),
        ));
        let state_cb = Arc::clone(&state);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let (lock, done) = &*state_cb;
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                Some(result.map_err(|err| err.to_string()));
            done.store(true, Ordering::SeqCst);
        });
        loop {
            let poll = self.device.poll(wgpu::PollType::Wait {
                submission_index: submission.clone(),
                timeout: None,
            });
            if state.1.load(Ordering::SeqCst) {
                break;
            }
            if let Err(err) = poll {
                panic!("wgpu poll failed: {err}");
            }
            std::thread::yield_now();
        }
        if let Some(Err(err)) = state
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            panic!("staging map failed: {err}");
        }
        let t2 = Instant::now();

        let row_bytes = (self.width * 4) as usize;
        let mut tight = vec![0u8; row_bytes * self.height as usize];
        {
            let mapped = slice.get_mapped_range().expect("staging buffer is mapped");
            let padded = self.padded_bytes_per_row as usize;
            if padded == row_bytes {
                tight.copy_from_slice(&mapped[..row_bytes * self.height as usize]);
            } else {
                for y in 0..self.height as usize {
                    tight[y * row_bytes..(y + 1) * row_bytes]
                        .copy_from_slice(&mapped[y * padded..y * padded + row_bytes]);
                }
            }
        }
        self.staging_buffer.unmap();
        let t3 = Instant::now();

        (
            tight,
            StageTimes {
                render_submit_ms: (t1 - t0).as_secs_f64() * 1000.0,
                gpu_readback_ms: (t2 - t1).as_secs_f64() * 1000.0,
                copy_out_ms: (t3 - t2).as_secs_f64() * 1000.0,
            },
        )
    }

    fn build_instances(&mut self, time: f32) {
        self.instances.clear();
        let team_colors: [[f32; 3]; 10] = [
            [0.78, 0.10, 0.10],
            [0.10, 0.25, 0.80],
            [0.95, 0.55, 0.05],
            [0.05, 0.55, 0.35],
            [0.85, 0.80, 0.10],
            [0.55, 0.15, 0.75],
            [0.10, 0.65, 0.80],
            [0.90, 0.35, 0.55],
            [0.75, 0.75, 0.78],
            [0.25, 0.25, 0.28],
        ];
        let carbon = [0.07, 0.07, 0.08];
        let cockpit = [0.04, 0.04, 0.05];
        let cam_angle = time * CAMERA_ANGULAR_SPEED_RAD_PER_S;

        for car in 0..CAR_COUNT {
            let team = car / 2;
            let gap = 0.075 + 0.004 * (car % 3) as f32;
            let wobble = 0.005 * (time * 1.3 + car as f32 * 1.7).sin();
            let angle = cam_angle + 0.11 + car as f32 * gap + wobble;
            let lane = if car % 2 == 0 { -0.8 } else { 0.8 };
            let radius = TRACK_RADIUS_M + lane + 0.4 * (time * 0.8 + car as f32).sin();
            let pos = [radius * angle.cos(), 0.02, radius * angle.sin()];
            let yaw = -angle + 0.02 * (time * 2.0 + car as f32).sin();
            let body = team_colors[team];
            let nose = [
                (body[0] * 1.1 + 0.05).min(1.0),
                (body[1] * 1.1 + 0.05).min(1.0),
                (body[2] * 1.1 + 0.05).min(1.0),
            ];

            // (local offset, scale, colour, part yaw offset)
            let parts: [([f32; 3], [f32; 3], [f32; 3]); 5] = [
                ([0.0, 0.42, 0.0], [1.9, 0.55, 4.4], body),
                ([0.0, 0.32, 2.3], [1.0, 0.28, 1.2], nose),
                ([0.0, 0.16, 2.75], [2.1, 0.10, 0.55], carbon),
                ([0.0, 0.86, -2.15], [1.7, 0.13, 0.45], carbon),
                ([0.0, 0.82, 0.15], [0.65, 0.35, 1.0], cockpit),
            ];
            for (offset, scale, color) in parts {
                let rotated = rotate_y(offset, yaw);
                self.instances.push(Instance {
                    center: [
                        pos[0] + rotated[0],
                        pos[1] + rotated[1],
                        pos[2] + rotated[2],
                        yaw,
                    ],
                    scale: [scale[0], scale[1], scale[2], 0.0],
                    color: [color[0], color[1], color[2], 1.0],
                });
            }
        }

        // 96 trackside trees/blocks on the outside of the ring.
        for j in 0..TREE_COUNT {
            let angle = j as f32 / TREE_COUNT as f32 * std::f32::consts::TAU + 0.02;
            let radius = TRACK_RADIUS_M + TREE_RING_OFFSET_M + 3.5 * (j % 3) as f32;
            let height = 4.5 + 2.5 * ((j * 7) % 5) as f32 / 4.0;
            let color = if j % 2 == 0 {
                [0.055, 0.16, 0.07]
            } else {
                [0.08, 0.21, 0.09]
            };
            self.instances.push(Instance {
                center: [
                    radius * angle.cos(),
                    height * 0.5,
                    radius * angle.sin(),
                    angle,
                ],
                scale: [2.2, height, 2.2, 0.0],
                color: [color[0], color[1], color[2], 1.0],
            });
        }

        // 24 floodlight masts further out.
        for j in 0..MAST_COUNT {
            let angle = j as f32 / MAST_COUNT as f32 * std::f32::consts::TAU + 0.07;
            let radius = TRACK_RADIUS_M + MAST_RING_OFFSET_M;
            self.instances.push(Instance {
                center: [radius * angle.cos(), 9.0, radius * angle.sin(), angle],
                scale: [0.45, 18.0, 0.45, 0.0],
                color: [0.72, 0.74, 0.78, 1.0],
            });
        }
        debug_assert_eq!(self.instances.len(), INSTANCE_COUNT);
    }
}

fn padded_row_bytes(width: u32) -> u32 {
    let unpadded = width * 4;
    unpadded.div_ceil(256) * 256
}

fn build_overlay_vertices(width: f32, height: f32) -> [OverlayVertex; 12] {
    let quads = [
        (0.0, 0.0, OVERLAY_WIDTH as f32, OVERLAY_HEIGHT as f32),
        (
            width - OVERLAY_WIDTH as f32 / 2.0,
            height - OVERLAY_HEIGHT as f32 / 2.0,
            OVERLAY_WIDTH as f32 / 2.0,
            OVERLAY_HEIGHT as f32 / 2.0,
        ),
    ];
    let mut out = [OverlayVertex {
        pos: [0.0, 0.0],
        uv: [0.0, 0.0],
    }; 12];
    for (q, (x, y, w, h)) in quads.into_iter().enumerate() {
        let corners = [
            ([x, y], [0.0, 0.0]),
            ([x + w, y], [1.0, 0.0]),
            ([x + w, y + h], [1.0, 1.0]),
            ([x, y], [0.0, 0.0]),
            ([x + w, y + h], [1.0, 1.0]),
            ([x, y + h], [0.0, 1.0]),
        ];
        for (k, (pos, uv)) in corners.into_iter().enumerate() {
            out[q * 6 + k] = OverlayVertex { pos, uv };
        }
    }
    out
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let waker = Waker::noop();
    let mut context = Context::from_waker(waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// FNV-1a over a frame, used outside timed regions only to prove frames differ.
pub fn frame_signature(pixels: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in pixels.iter().step_by(SIGNATURE_SAMPLE_STRIDE) {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Compares the current frame with the previous one and returns dirty 32x32
/// tiles merged into horizontal rectangles. `prev` is replaced with `cur`.
pub fn dirty_rects(
    cur: &[u8],
    prev: &mut [u8],
    width: u32,
    height: u32,
    tile: u32,
) -> (Vec<[u32; 4]>, f64) {
    let w = width as usize;
    let h = height as usize;
    let tw = tile as usize;
    let tiles_x = w.div_ceil(tw);
    let tiles_y = h.div_ceil(tw);
    let mut rects = Vec::new();
    let mut dirty_tiles = 0usize;
    for ty in 0..tiles_y {
        let y0 = ty * tw;
        let y1 = (y0 + tw).min(h);
        let mut run_start: Option<usize> = None;
        for tx in 0..=tiles_x {
            let dirty = if tx < tiles_x {
                let x0 = tx * tw;
                let x1 = (x0 + tw).min(w);
                tile_differs(cur, prev, w, x0, y0, x1, y1)
            } else {
                false
            };
            if dirty {
                dirty_tiles += 1;
            }
            match (run_start, dirty) {
                (None, true) => run_start = Some(tx),
                (Some(start), false) => {
                    let x0 = (start * tw) as u32;
                    let x1 = (tx * tw).min(w) as u32;
                    rects.push([x0, y0 as u32, x1 - x0, (y1 - y0) as u32]);
                    run_start = None;
                }
                _ => {}
            }
        }
    }
    prev.copy_from_slice(cur);
    let coverage = dirty_tiles as f64 / (tiles_x * tiles_y) as f64;
    (rects, coverage)
}

fn tile_differs(
    cur: &[u8],
    prev: &[u8],
    width: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    for y in y0..y1 {
        let start = (y * width + x0) * 4;
        let end = (y * width + x1) * 4;
        if cur[start..end] != prev[start..end] {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{OVERLAY_HEIGHT, OVERLAY_WIDTH, dirty_rects, paint_overlay};

    #[test]
    fn overlay_is_deterministic_and_marks_frame_bits() {
        let mut a = vec![0u8; OVERLAY_WIDTH * OVERLAY_HEIGHT * 4];
        let mut b = vec![0u8; OVERLAY_WIDTH * OVERLAY_HEIGHT * 4];
        paint_overlay(&mut a, 0x1234);
        paint_overlay(&mut b, 0x1234);
        assert_eq!(a, b);
        // Bit 2 (0x1234 has bit 2 set) sits in block 2 at (200+24+5, 24).
        let i = (24 * OVERLAY_WIDTH + 200 + 2 * 12 + 5) * 4;
        assert!(a[i] > 200, "set bit should be nearly white: {}", a[i]);
        // Bit 0 is clear, block 0 is dark.
        let i = (24 * OVERLAY_WIDTH + 205) * 4;
        assert!(a[i] < 80, "clear bit should be dark: {}", a[i]);
    }

    #[test]
    fn dirty_rects_merges_horizontal_runs_and_updates_prev() {
        let (w, h) = (96u32, 64u32);
        let mut prev = vec![0u8; (w * h * 4) as usize];
        let mut cur = prev.clone();
        // Paint one pixel in tile (0,0) and the full row of tiles at y=32..63.
        cur[(5 * w as usize + 5) * 4] = 9;
        for y in 32..64 {
            for x in 0..96 {
                cur[(y * w as usize + x) * 4] = 7;
            }
        }
        let (rects, coverage) = dirty_rects(&cur, &mut prev, w, h, 32);
        assert_eq!(rects, vec![[0, 0, 32, 32], [0, 32, 96, 32]]);
        assert!((coverage - 2.0 / 3.0).abs() < 1e-9, "coverage: {coverage}");
        assert_eq!(prev, cur);
        let (unchanged, coverage) = dirty_rects(&cur, &mut prev, w, h, 32);
        assert!(unchanged.is_empty());
        assert_eq!(coverage, 0.0);
    }
}
