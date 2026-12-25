//! Offscreen wgpu renderer for the 3D view.
//!
//! One static world mesh (circuit scenery built from the track pack) plus
//! instanced car parts are drawn
//! into an offscreen sRGB target with a shadow map, sky pass and distance fog,
//! then copied into double-buffered staging buffers for readback. There is no
//! surface and no vsync: the presenter paces frames on a 60 Hz deadline.

pub mod camera;
pub mod car;
pub mod math;
pub mod mesh;
pub mod minimap;
pub mod png;
pub mod scenery;
pub mod showroom;

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use engine::car::WeatherPreset;
use wgpu::util::DeviceExt;

use crate::render::camera::CameraPose;
use crate::render::car::CarMesh;
use crate::render::math::{Mat4, Vec3};
use crate::render::mesh::{Mesh, Vertex};

/// Maximum instances in one frame: one dummy for the static world, then up to
/// 20 cars with 7 parts each.
pub const MAX_INSTANCES: usize = 1 + 20 * car::INSTANCES_PER_CAR;
/// Shadow map edge, pixels.
pub const SHADOW_MAP_SIZE: u32 = 1024;
/// Shadow orthographic half extent around the focused car, metres.
const SHADOW_HALF_EXTENT_M: f32 = 52.0;
/// Distance of the shadow light eye from the focus point, metres.
const SHADOW_LIGHT_DISTANCE_M: f32 = 140.0;
/// Nearest shadow-map depth from the light eye, metres (tight around the
/// 140 m eye so the depth range is about 120 m instead of 307 m).
const SHADOW_NEAR_M: f32 = 80.0;
/// Farthest shadow-map depth from the light eye, metres.
const SHADOW_FAR_M: f32 = 200.0;
/// World-space depth bias applied when sampling the shadow map, metres: a
/// few centimetres, so low casters (tyres, floor, sidepods) still cast.
const SHADOW_DEPTH_BIAS_M: f32 = 0.035;
/// Receiver normal offset before the light-space projection, metres: keeps
/// grazing surfaces free of shadow acne without a large depth bias.
const SHADOW_NORMAL_OFFSET_M: f32 = 0.06;
/// Shadow depth bias in normalised light depth units.
const SHADOW_DEPTH_BIAS_NDC: f32 = SHADOW_DEPTH_BIAS_M / (SHADOW_FAR_M - SHADOW_NEAR_M);
/// Vertical field of view shared by every camera, used only for the clear colour.
const CLEAR_COLOUR: wgpu::Color = wgpu::Color {
    r: 0.42,
    g: 0.58,
    b: 0.80,
    a: 1.0,
};

/// Per-instance data: model matrix plus the car palette (128 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Instance {
    pub model: [[f32; 4]; 4],
    pub primary: [f32; 4],
    pub secondary: [f32; 4],
    pub accent: [f32; 4],
    pub marker: [f32; 4],
}

impl Default for Instance {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY.m,
            primary: [0.7, 0.7, 0.7, 1.0],
            secondary: [0.9, 0.9, 0.9, 1.0],
            accent: [0.9, 0.8, 0.2, 1.0],
            marker: [1.0, 0.9, 0.1, 1.0],
        }
    }
}

/// Atmosphere and lighting for one Weather preset in the 3D view. `wetness`
/// (0 dry, 1 heavy rain) darkens surfaces and draws rain streaks in the shader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneLook {
    pub fog_colour: [f32; 3],
    pub fog_density: f32,
    pub wetness: f32,
    pub ambient: f32,
    pub sun_intensity: f32,
}

/// Look for a Weather preset: Dry keeps blue skies and full sun, Light rain
/// adds lighter rain streaks and a grey-blue haze, Heavy rain is the darkest
/// and wettest scene (the gallery's wet numbers).
pub fn weather_look(weather: WeatherPreset) -> SceneLook {
    match weather {
        WeatherPreset::Dry => SceneLook {
            fog_colour: [0.58, 0.72, 0.90],
            fog_density: 0.00085,
            wetness: 0.0,
            ambient: 0.92,
            sun_intensity: 1.22,
        },
        WeatherPreset::LightRain => SceneLook {
            fog_colour: [0.51, 0.61, 0.73],
            fog_density: 0.00145,
            wetness: 0.55,
            ambient: 0.99,
            sun_intensity: 0.86,
        },
        WeatherPreset::HeavyRain => SceneLook {
            fog_colour: [0.46, 0.52, 0.58],
            fog_density: 0.0022,
            wetness: 1.0,
            ambient: 1.05,
            sun_intensity: 0.55,
        },
    }
}

/// Render-only pit box highlight: a ground ring and vertical beam at the
/// player's box, coloured by the pit visit state. It never feeds the sim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitHighlight {
    pub centre: Vec3,
    pub radius: f32,
    pub colour: [f32; 4],
}

/// Everything the renderer needs to draw one frame.
pub struct FrameParams<'a> {
    pub camera: &'a CameraPose,
    /// Instance list; index 0 is the static world dummy, car `k` starts at 1 + k*7.
    pub instances: &'a [Instance],
    pub car_count: usize,
    /// World point the shadow map is centred on (the player's car).
    pub shadow_focus: Vec3,
    /// Direction from the scene toward the sun (unit).
    pub sun_dir: Vec3,
    pub fog_colour: [f32; 3],
    pub fog_density: f32,
    /// 0 = dry, 1 = heavy rain (darker surfaces, denser fog in the scene).
    pub wetness: f32,
    pub ambient: f32,
    pub sun_intensity: f32,
    /// Elapsed scene time in seconds (render-only, for effects).
    pub time: f32,
    /// Pit box ring and beam while the car is in the pit lane.
    pub pit_highlight: Option<PitHighlight>,
    /// Five-bit start-gantry lamp mask: bit `i` lights lamp slot 11 + i.
    pub start_lamps_lit: u8,
}

const SHADER_TEMPLATE: &str = r#"
struct Globals {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    cam_pos: vec4<f32>,
    cam_fwd: vec4<f32>,
    cam_right: vec4<f32>,
    cam_up: vec4<f32>,
    sun_dir: vec4<f32>,
    fog_colour: vec4<f32>,
    params: vec4<f32>,
    highlight: vec4<f32>,
    highlight_colour: vec4<f32>,
};

struct Instance {
    model: mat4x4<f32>,
    primary: vec4<f32>,
    secondary: vec4<f32>,
    accent: vec4<f32>,
    marker: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(1) @binding(0) var shadow_tex: texture_depth_2d;
@group(1) @binding(1) var shadow_samp: sampler_comparison;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) colour: vec3<f32>,
    @location(3) slot: f32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) colour: vec3<f32>,
    @location(3) slot: f32,
};

fn resolve_colour(inst: Instance, base: vec3<f32>, slot: f32) -> vec3<f32> {
    let s = i32(round(slot));
    if (s == 1) { return inst.primary.rgb; }
    if (s == 2) { return inst.secondary.rgb; }
    if (s == 3) { return inst.accent.rgb; }
    if (s == 4) { return inst.marker.rgb; }
    if (s == 5) { return vec3<f32>(0.035, 0.037, 0.042); }
    if (s == 6) { return vec3<f32>(0.012, 0.014, 0.02); }
    if (s == 7) { return vec3<f32>(0.85, 0.85, 0.83); }
    if (s == 8) { return vec3<f32>(0.025, 0.025, 0.03); }
    if (s == 9) { return vec3<f32>(0.42, 0.44, 0.48); }
    if (s == 10) { return vec3<f32>(1.0, 0.08, 0.04); }
    return base;
}

@vertex
fn vs_main(in: VsIn, @builtin(instance_index) ii: u32) -> VsOut {
    let inst = instances[ii];
    let world = inst.model * vec4<f32>(in.pos, 1.0);
    let normal = normalize((inst.model * vec4<f32>(in.normal, 0.0)).xyz);
    var out: VsOut;
    out.clip = globals.view_proj * world;
    out.world = world.xyz;
    out.normal = normal;
    out.colour = resolve_colour(inst, in.colour, in.slot);
    out.slot = in.slot;
    return out;
}

@vertex
fn vs_shadow(in: VsIn, @builtin(instance_index) ii: u32) -> @builtin(position) vec4<f32> {
    let world = instances[ii].model * vec4<f32>(in.pos, 1.0);
    return globals.light_view_proj * world;
}

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ray: vec3<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) idx: u32) -> SkyOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    let xy = pts[idx];
    let dir = normalize(
        globals.cam_fwd.xyz
        + xy.x * globals.cam_fwd.w * globals.cam_right.xyz
        + xy.y * globals.cam_right.w * globals.cam_up.xyz
    );
    var out: SkyOut;
    out.clip = vec4<f32>(xy, 1.0, 1.0);
    out.ray = dir;
    return out;
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    let dir = normalize(in.ray);
    let zenith = vec3<f32>(0.06, 0.20, 0.62);
    let horizon = vec3<f32>(0.50, 0.68, 0.92);
    let fogc = globals.fog_colour.rgb;
    var col: vec3<f32>;
    if (dir.y >= 0.0) {
        let t = clamp(dir.y, 0.0, 1.0);
        col = mix(horizon, zenith, pow(t, 0.48));
        let sun = normalize(globals.sun_dir.xyz);
        let sd = max(dot(dir, sun), 0.0);
        col = col + vec3<f32>(1.4, 1.05, 0.65) * pow(sd, 900.0);
        col = col + vec3<f32>(0.55, 0.38, 0.20) * pow(sd, 10.0) * 0.45;
        let ang = atan2(dir.x, dir.z);
        let cloud = sin(ang * 3.0 + dir.y * 9.0) * sin(ang * 5.0 - dir.y * 4.0);
        let band = smoothstep(0.30, 0.80, cloud) * smoothstep(0.02, 0.18, dir.y) * (1.0 - smoothstep(0.45, 0.85, dir.y)) * 0.30;
        col = mix(col, vec3<f32>(0.92, 0.94, 0.98), band);
    } else {
        col = mix(fogc, fogc * 0.5, clamp(-dir.y * 3.0, 0.0, 1.0));
    }
    return vec4<f32>(col, 1.0);
}

fn sample_shadow(world_pos: vec3<f32>, normal: vec3<f32>, ndl: f32) -> f32 {
    let offset_world = world_pos + normal * __SHADOW_NORMAL_OFFSET__;
    let light_clip = globals.light_view_proj * vec4<f32>(offset_world, 1.0);
    let ndc = light_clip.xyz / light_clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z < 0.0 || ndc.z > 1.0) {
        return 1.0;
    }
    // World depth bias is a few centimetres; a small slope term helps near
    // grazing sun angles without detaching contact shadows.
    let bias = __SHADOW_DEPTH_BIAS_NDC__ * (1.0 + 0.5 * (1.0 - clamp(ndl, 0.0, 1.0)));
    let texel = 1.0 / 1024.0;
    var sum = 0.0;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let offset = vec2<f32>(f32(dx), f32(dy)) * texel;
            sum = sum + textureSampleCompareLevel(shadow_tex, shadow_samp, uv + offset, ndc.z - bias);
        }
    }
    return sum / 9.0;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let l = normalize(globals.sun_dir.xyz);
    let ndl = max(dot(n, l), 0.0);
    let shadow = mix(1.0, sample_shadow(in.world, n, ndl), globals.params.x);
    let sky_ambient = vec3<f32>(0.34, 0.44, 0.62);
    let ground_ambient = vec3<f32>(0.20, 0.17, 0.13);
    let ambient = mix(ground_ambient, sky_ambient, clamp(n.y * 0.5 + 0.5, 0.0, 1.0)) * globals.params.y;
    let sun_colour = vec3<f32>(1.10, 1.00, 0.84) * globals.params.z;
    var col = in.colour * (ambient + sun_colour * ndl * shadow);
    let s = i32(round(in.slot));
    if (s >= 1 && s <= 4) {
        let v = normalize(globals.cam_pos.xyz - in.world);
        let h = normalize(l + v);
        let spec = pow(max(dot(n, h), 0.0), 48.0) * 0.30 * shadow;
        col = col + vec3<f32>(1.0, 0.97, 0.90) * spec;
        let fresnel = pow(1.0 - max(dot(n, v), 0.0), 3.0) * 0.16;
        col = col + sky_ambient * fresnel;
    }
    if (s == 10) {
        col = col * 1.3 + vec3<f32>(0.18, 0.01, 0.0);
    }
    // Start gantry lamps: slots 11..=15, bit (s - 11) of globals.params.w.
    // Lit lamps keep the shaded red vertex colour; unlit ones show a dark lens.
    if (s >= 11 && s <= 15) {
        let lamps = u32(round(globals.params.w));
        if (((lamps >> u32(s - 11)) & 1u) == 0u) {
            col = vec3<f32>(0.055, 0.025, 0.025);
        }
    }
    col = col * (1.0 - 0.20 * globals.cam_up.w);
    let dist = length(in.world - globals.cam_pos.xyz);
    let fog = 1.0 - exp(-dist * globals.fog_colour.w);
    col = mix(col, globals.fog_colour.rgb, clamp(fog, 0.0, 0.92));
    let highlight_radius = globals.highlight.w;
    if (highlight_radius > 0.0) {
        let rel = in.world - globals.highlight.xyz;
        let flat = length(rel.xz);
        let ring = (1.0 - smoothstep(highlight_radius - 0.18, highlight_radius, flat))
            * smoothstep(highlight_radius - 0.55, highlight_radius - 0.28, flat)
            * (1.0 - smoothstep(0.05, 0.45, abs(rel.y)));
        let beam = (1.0 - smoothstep(0.0, 0.34, flat))
            * smoothstep(0.0, 0.4, rel.y)
            * (1.0 - smoothstep(2.6, 4.4, rel.y));
        let glow = clamp(ring + beam * 0.85, 0.0, 1.0) * globals.highlight_colour.a;
        col = mix(col, globals.highlight_colour.rgb, glow);
    }
    return vec4<f32>(col, 1.0);
}

struct RainOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_rain(@builtin(vertex_index) idx: u32) -> RainOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    let xy = pts[idx];
    var out: RainOut;
    out.clip = vec4<f32>(xy, 0.0, 1.0);
    out.ndc = xy;
    return out;
}

@fragment
fn fs_rain(in: RainOut) -> @location(0) vec4<f32> {
    let wet = globals.cam_up.w;
    if (wet <= 0.01) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let aspect = globals.cam_fwd.w / max(globals.cam_right.w, 0.0001);
    let px = in.ndc.x * 0.5 * aspect + in.ndc.y * 0.06;
    let py = in.ndc.y * 0.5 + 0.5;
    let t = globals.cam_pos.w;
    // Two layers of slanted streaks falling at different speeds.
    var alpha = 0.0;
    for (var layer = 0; layer < 2; layer = layer + 1) {
        let columns = 90.0 + f32(layer) * 55.0;
        let cx = floor(px * columns);
        let fx = fract(px * columns);
        let speed = 1.3 + f32(layer) * 0.7 + fract(sin(cx * 12.9898) * 43758.5453) * 0.9;
        let y = fract(py * (1.1 + f32(layer) * 0.5) + t * speed + fract(sin(cx * 78.233 + f32(layer)) * 12345.6));
        let line = smoothstep(0.42, 0.5, fx) * (1.0 - smoothstep(0.5, 0.58, fx));
        let streak = smoothstep(0.0, 0.12, y) * (1.0 - smoothstep(0.12, 0.48, y));
        alpha = alpha + line * streak * (0.34 - f32(layer) * 0.08);
    }
    return vec4<f32>(0.80, 0.86, 0.94, clamp(alpha * wet, 0.0, 0.45));
}
"#;
/// Shader source with the shadow bias constants substituted from the Rust
/// constants above, so the unit test pins the world-space bias the GPU runs.
fn shader_source() -> String {
    SHADER_TEMPLATE
        .replace(
            "__SHADOW_DEPTH_BIAS_NDC__",
            &format!("{SHADOW_DEPTH_BIAS_NDC:.8}"),
        )
        .replace(
            "__SHADOW_NORMAL_OFFSET__",
            &format!("{SHADOW_NORMAL_OFFSET_M:.4}"),
        )
}

const PART_BODY: usize = 0;
const PART_WHEEL: usize = 1;
const PART_FRONT_FLAPS: usize = 2;
const PART_REAR_FLAP: usize = 3;

/// Index ranges of the four car part meshes inside the combined car buffers.
type PartRanges = [Range<u32>; 4];

type MapState = Arc<(Mutex<Option<Result<(), String>>>, AtomicBool)>;

struct Staging {
    buffer: wgpu::Buffer,
    padded_row: u32,
    state: MapState,
    pending: bool,
    submission: Option<wgpu::SubmissionIndex>,
}

impl Staging {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let padded_row = padded_row_bytes(width);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d view staging readback"),
            size: u64::from(padded_row) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            padded_row,
            state: Arc::new((Mutex::new(None), AtomicBool::new(false))),
            pending: false,
            submission: None,
        }
    }
}

struct Targets {
    color_texture: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    staging: [Staging; 2],
}

fn create_targets(device: &wgpu::Device, width: u32, height: u32) -> Targets {
    let color_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("3d view colour"),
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
        label: Some("3d view depth"),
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
    Targets {
        color_texture,
        color_view,
        depth_view,
        staging: [
            Staging::new(device, width, height),
            Staging::new(device, width, height),
        ],
    }
}

/// Offscreen renderer with two staging readback buffers.
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_name: String,
    width: u32,
    height: u32,
    color_texture: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    shadow_view: wgpu::TextureView,
    sky_pipeline: wgpu::RenderPipeline,
    main_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    rain_pipeline: wgpu::RenderPipeline,
    scene_bind_group: wgpu::BindGroup,
    shadow_bind_group: wgpu::BindGroup,
    globals_buffer: wgpu::Buffer,
    instances_buffer: wgpu::Buffer,
    static_vertices: wgpu::Buffer,
    static_indices: wgpu::Buffer,
    static_index_count: u32,
    car_vertices: wgpu::Buffer,
    car_indices: wgpu::Buffer,
    car_ranges: PartRanges,
    staging: [Staging; 2],
    globals_scratch: Vec<u8>,
    instance_scratch: Vec<u8>,
}

impl Renderer {
    /// Creates the GPU device and pipelines, and uploads the static world and
    /// the procedural Spec car meshes.
    pub fn new(width: u32, height: u32, world: &Mesh, car: &CarMesh) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|err| format!("3D view needs a GPU adapter: {err}"))?;
        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|err| format!("3D view could not create a GPU device: {err}"))?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("130r 3d view shader"),
            source: wgpu::ShaderSource::Wgsl(shader_source().into()),
        });

        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("3d view shadow map"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("3d view shadow sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d view scene layout"),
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
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("3d view shadow layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d view globals"),
            size: 272,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instances_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d view instances"),
            size: (MAX_INSTANCES * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("3d view scene bind group"),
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
        let shadow_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("3d view shadow bind group"),
            layout: &shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
            ],
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("3d view shadow pipeline layout"),
                bind_group_layouts: &[Some(&scene_layout)],
                immediate_size: 0,
            });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("3d view pipeline layout"),
            bind_group_layouts: &[Some(&scene_layout), Some(&shadow_layout)],
            immediate_size: 0,
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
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
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 24,
                    shader_location: 2,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32,
                    offset: 36,
                    shader_location: 3,
                },
            ],
        };

        let color_format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let depth_format = wgpu::TextureFormat::Depth32Float;
        let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d view sky pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sky"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_sky"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let main_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d view main pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone())],
            },
            // No back-face culling: the procedural meshes are thin ribbons and
            // boxes, and drawing both faces keeps every shape watertight.
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d view shadow pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });

        let rain_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("3d view rain pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_rain"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_rain"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let static_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("3d view world vertices"),
            contents: &vertex_bytes(&world.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let static_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("3d view world indices"),
            contents: &index_bytes(&world.indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        let parts: [&Mesh; 4] = [&car.body, &car.wheel, &car.front_flaps, &car.rear_flap];
        let (car_vertex_list, car_index_list, car_ranges) = combine_parts(&parts);
        let car_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("3d view car vertices"),
            contents: &vertex_bytes(&car_vertex_list),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let car_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("3d view car indices"),
            contents: &index_bytes(&car_index_list),
            usage: wgpu::BufferUsages::INDEX,
        });

        let targets = create_targets(&device, width, height);
        Ok(Self {
            device,
            queue,
            adapter_name,
            width,
            height,
            color_texture: targets.color_texture,
            color_view: targets.color_view,
            depth_view: targets.depth_view,
            shadow_view,
            sky_pipeline,
            main_pipeline,
            shadow_pipeline,
            rain_pipeline,
            scene_bind_group,
            shadow_bind_group,
            globals_buffer,
            instances_buffer,
            static_vertices,
            static_indices,
            static_index_count: world.indices.len() as u32,
            car_vertices,
            car_indices,
            car_ranges,
            staging: targets.staging,
            globals_scratch: Vec::with_capacity(272),
            instance_scratch: Vec::with_capacity(MAX_INSTANCES * 128),
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Changes the render target size (resolution tier change or gallery size).
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == self.width && height == self.height {
            return;
        }
        let targets = create_targets(&self.device, width, height);
        self.width = width;
        self.height = height;
        self.color_texture = targets.color_texture;
        self.color_view = targets.color_view;
        self.depth_view = targets.depth_view;
        self.staging = targets.staging;
    }

    /// Renders one frame into staging buffer `slot` and starts its readback.
    /// The caller must have drained any earlier frame in that slot first.
    pub fn submit(&mut self, slot: usize, params: &FrameParams<'_>) -> Result<(), String> {
        let count = 1 + params.car_count * car::INSTANCES_PER_CAR;
        if count > MAX_INSTANCES || params.instances.len() < count {
            return Err(format!(
                "instance count {} exceeds the buffer capacity {MAX_INSTANCES}",
                params.instances.len()
            ));
        }
        if self.staging[slot].pending {
            return Err("staging buffer is still mapped".to_string());
        }

        let sun = params.sun_dir.normalized();
        let light_eye = params.shadow_focus + sun * SHADOW_LIGHT_DISTANCE_M;
        let light_up = if sun.y.abs() > 0.95 {
            Vec3::new(0.0, 0.0, 1.0)
        } else {
            Vec3::UP
        };
        let light_view = Mat4::look_at(light_eye, params.shadow_focus, light_up);
        let light_proj = Mat4::orthographic(
            SHADOW_HALF_EXTENT_M,
            SHADOW_HALF_EXTENT_M,
            SHADOW_NEAR_M,
            SHADOW_FAR_M,
        );
        let light_view_proj = light_proj.mul(&light_view);
        let cam = params.camera;

        self.globals_scratch.clear();
        for matrix in [cam.view_proj.m, light_view_proj.m] {
            for column in matrix {
                push_f32s(&mut self.globals_scratch, &column);
            }
        }
        push_f32s(
            &mut self.globals_scratch,
            &[cam.eye.x, cam.eye.y, cam.eye.z, params.time],
        );
        push_f32s(
            &mut self.globals_scratch,
            &[cam.forward.x, cam.forward.y, cam.forward.z, cam.tan_half_x],
        );
        push_f32s(
            &mut self.globals_scratch,
            &[cam.right.x, cam.right.y, cam.right.z, cam.tan_half_y],
        );
        push_f32s(
            &mut self.globals_scratch,
            &[cam.up.x, cam.up.y, cam.up.z, params.wetness],
        );
        push_f32s(&mut self.globals_scratch, &[sun.x, sun.y, sun.z, 0.0]);
        push_f32s(
            &mut self.globals_scratch,
            &[
                params.fog_colour[0],
                params.fog_colour[1],
                params.fog_colour[2],
                params.fog_density,
            ],
        );
        push_f32s(
            &mut self.globals_scratch,
            &[
                1.0,
                params.ambient,
                params.sun_intensity,
                f32::from(params.start_lamps_lit),
            ],
        );
        let highlight = params.pit_highlight;
        let (highlight_centre, highlight_radius) = match highlight {
            Some(item) => (item.centre, item.radius),
            None => (Vec3::ZERO, 0.0),
        };
        push_f32s(
            &mut self.globals_scratch,
            &[
                highlight_centre.x,
                highlight_centre.y,
                highlight_centre.z,
                highlight_radius,
            ],
        );
        let highlight_colour = highlight.map_or([0.0, 0.0, 0.0, 0.0], |item| item.colour);
        push_f32s(&mut self.globals_scratch, &highlight_colour);
        self.queue
            .write_buffer(&self.globals_buffer, 0, &self.globals_scratch);

        self.instance_scratch.clear();
        for item in &params.instances[..count] {
            for column in item.model {
                push_f32s(&mut self.instance_scratch, &column);
            }
            push_f32s(&mut self.instance_scratch, &item.primary);
            push_f32s(&mut self.instance_scratch, &item.secondary);
            push_f32s(&mut self.instance_scratch, &item.accent);
            push_f32s(&mut self.instance_scratch, &item.marker);
        }
        self.queue
            .write_buffer(&self.instances_buffer, 0, &self.instance_scratch);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("3d view frame encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d view shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_vertex_buffer(0, self.static_vertices.slice(..));
            pass.set_index_buffer(self.static_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.static_index_count, 0, 0..1);
            self.draw_cars(&mut pass, params.car_count);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d view main pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(CLEAR_COLOUR),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.sky_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_bind_group(1, &self.shadow_bind_group, &[]);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&self.main_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_bind_group(1, &self.shadow_bind_group, &[]);
            pass.set_vertex_buffer(0, self.static_vertices.slice(..));
            pass.set_index_buffer(self.static_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.static_index_count, 0, 0..1);
            self.draw_cars(&mut pass, params.car_count);
            pass.set_pipeline(&self.rain_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_bind_group(1, &self.shadow_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging[slot].buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.staging[slot].padded_row),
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

        let staging = &mut self.staging[slot];
        staging.pending = true;
        staging.submission = submission;
        {
            let (lock, done) = &*staging.state;
            *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            done.store(false, Ordering::SeqCst);
        }
        let state = Arc::clone(&staging.state);
        staging
            .buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let (lock, done) = &*state;
                *lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(result.map_err(|err| err.to_string()));
                done.store(true, Ordering::SeqCst);
            });
        Ok(())
    }

    fn draw_cars(&self, pass: &mut wgpu::RenderPass<'_>, car_count: usize) {
        if car_count == 0 {
            return;
        }
        pass.set_vertex_buffer(0, self.car_vertices.slice(..));
        pass.set_index_buffer(self.car_indices.slice(..), wgpu::IndexFormat::Uint32);
        for car_index in 0..car_count {
            let base = 1 + car_index * car::INSTANCES_PER_CAR;
            // Body, four wheels, front flaps, rear flap.
            let parts = [
                (PART_BODY, base),
                (PART_WHEEL, base + 1),
                (PART_WHEEL, base + 2),
                (PART_WHEEL, base + 3),
                (PART_WHEEL, base + 4),
                (PART_FRONT_FLAPS, base + 5),
                (PART_REAR_FLAP, base + 6),
            ];
            for (part, instance) in parts {
                let instance = instance as u32;
                pass.draw_indexed(self.car_ranges[part].clone(), 0, instance..instance + 1);
            }
        }
    }

    /// Waits for the frame in `slot` and copies its tight RGBA rows into `out`.
    pub fn readback(&mut self, slot: usize, out: &mut Vec<u8>) -> Result<(), String> {
        let staging = &mut self.staging[slot];
        if !staging.pending {
            return Err("no frame is pending in this staging buffer".to_string());
        }
        let state = Arc::clone(&staging.state);
        let mut submission = staging.submission.take();
        loop {
            let poll = self.device.poll(wgpu::PollType::Wait {
                submission_index: submission.clone(),
                timeout: None,
            });
            if state.1.load(Ordering::SeqCst) {
                break;
            }
            if let Err(err) = poll {
                let _ = state;
                return Err(format!("GPU wait failed: {err}"));
            }
            submission = None;
            std::thread::yield_now();
        }
        let result = state
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .unwrap_or(Ok(()));
        let row_bytes = self.width as usize * 4;
        out.resize(row_bytes * self.height as usize, 0);
        if let Err(err) = result {
            staging.pending = false;
            return Err(format!("staging map failed: {err}"));
        }
        {
            let slice = staging.buffer.slice(..);
            let mapped = slice
                .get_mapped_range()
                .map_err(|err| format!("staging buffer is not mapped: {err}"))?;
            let padded = staging.padded_row as usize;
            if padded == row_bytes {
                out.copy_from_slice(&mapped[..row_bytes * self.height as usize]);
            } else {
                for y in 0..self.height as usize {
                    out[y * row_bytes..(y + 1) * row_bytes]
                        .copy_from_slice(&mapped[y * padded..y * padded + row_bytes]);
                }
            }
        }
        staging.buffer.unmap();
        staging.pending = false;
        Ok(())
    }

    /// Renders one frame and reads it back synchronously (gallery path).
    pub fn render_sync(
        &mut self,
        params: &FrameParams<'_>,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        self.submit(0, params)?;
        self.readback(0, out)
    }
}

fn combine_parts(parts: &[&Mesh; 4]) -> (Vec<Vertex>, Vec<u32>, PartRanges) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut ranges: PartRanges = [0..0, 0..0, 0..0, 0..0];
    for (slot, part) in parts.iter().enumerate() {
        let vertex_base = vertices.len() as u32;
        let index_base = indices.len() as u32;
        vertices.extend_from_slice(&part.vertices);
        indices.extend(part.indices.iter().map(|index| index + vertex_base));
        ranges[slot] = index_base..indices.len() as u32;
    }
    (vertices, indices, ranges)
}

fn push_f32s(out: &mut Vec<u8>, values: &[f32]) {
    for value in values {
        out.extend_from_slice(&value.to_ne_bytes());
    }
}

fn vertex_bytes(vertices: &[Vertex]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vertices.len() * 40);
    for vertex in vertices {
        push_f32s(&mut out, &vertex.pos);
        push_f32s(&mut out, &vertex.normal);
        push_f32s(&mut out, &vertex.colour);
        push_f32s(&mut out, &[vertex.slot]);
    }
    out
}

fn index_bytes(indices: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(indices.len() * 4);
    for &index in indices {
        out.extend_from_slice(&index.to_ne_bytes());
    }
    out
}

fn padded_row_bytes(width: u32) -> u32 {
    (width * 4).div_ceil(256) * 256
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

#[cfg(test)]
mod tests {
    use super::{
        SHADOW_DEPTH_BIAS_M, SHADOW_DEPTH_BIAS_NDC, SHADOW_FAR_M, SHADOW_LIGHT_DISTANCE_M,
        SHADOW_NEAR_M, SHADOW_NORMAL_OFFSET_M, shader_source,
    };
    use crate::render::math::Mat4;

    #[test]
    fn shadow_bias_is_a_few_centimetres_of_world_depth_and_low_casters_still_cast() {
        let range = SHADOW_FAR_M - SHADOW_NEAR_M;
        let depth_bias_world = SHADOW_DEPTH_BIAS_NDC * range;
        assert!(
            (depth_bias_world - SHADOW_DEPTH_BIAS_M).abs() < 1e-6,
            "depth bias maps to {depth_bias_world:.3} m"
        );
        // World shift along the light ray: depth bias with its grazing slope
        // term plus the normal-offset projection (normal offset * ndl).
        let world_bias = |ndl: f32| {
            SHADOW_DEPTH_BIAS_M * (1.0 + 0.5 * (1.0 - ndl)) + SHADOW_NORMAL_OFFSET_M * ndl
        };
        let max_bias = (0..=20)
            .map(|step| world_bias(step as f32 / 20.0))
            .fold(0.0_f32, f32::max);
        assert!(
            max_bias <= 0.10,
            "world-space bias bound {max_bias:.3} m should stay under 10 cm"
        );
        // The old 307 m depth range with 0.003 NDC bias was about 0.92 m and
        // hid every caster below the upper body. A tyre top is 0.72 m tall.
        let tyre_top_m = 0.72_f32;
        assert!(
            max_bias * 1.5 < tyre_top_m,
            "tyres and floor must be taller than the bias/slope margin"
        );
        // The light eye sits 140 m from the focus, inside the 80..200 m range.
        let near = SHADOW_NEAR_M;
        let far = SHADOW_FAR_M;
        let eye = SHADOW_LIGHT_DISTANCE_M;
        assert!(
            near > 60.0 && far < 220.0 && (eye - near) > 40.0 && (far - eye) > 40.0,
            "light eye {eye} m should sit well inside the {near}..{far} m shadow range"
        );
        let sources = shader_source();
        assert!(sources.contains(&format!("{SHADOW_NORMAL_OFFSET_M:.4}")));
        assert!(sources.contains(&format!("{SHADOW_DEPTH_BIAS_NDC:.8}")));
        assert!(!sources.contains("0.0016"), "old large shader bias remains");
    }

    #[test]
    fn start_gantry_lamp_slots_read_the_phase_mask_from_params_w() {
        let source = shader_source();
        assert!(
            source.contains("let lamps = u32(round(globals.params.w));"),
            "the lamp mask must come from the free params.w float lane"
        );
        assert!(source.contains("if (s >= 11 && s <= 15)"));
        assert!(
            source.contains("((lamps >> u32(s - 11)) & 1u) == 0u"),
            "each lamp slot must read its own mask bit"
        );
        assert!(source.contains("col = vec3<f32>(0.055, 0.025, 0.025);"));
        // Slots 11..=15 fall through resolve_colour to the red base vertex
        // colour, so lit lamps keep the shaded look from before.
        let resolve_start = source
            .find("fn resolve_colour")
            .expect("resolve_colour in shader");
        let vs_main_start = source.find("fn vs_main").expect("vs_main in shader");
        let resolve = &source[resolve_start..vs_main_start];
        assert!(!resolve.contains("s == 11") && !resolve.contains("s <= 15"));
    }

    #[test]
    fn shadow_depth_range_contains_the_focus_and_near_ground_receivers() {
        let proj = Mat4::orthographic(52.0, 52.0, SHADOW_NEAR_M, SHADOW_FAR_M);
        let ndc_depth = |depth: f32| {
            let clip = proj.transform_vec4([0.0, 0.0, -depth, 1.0]);
            clip[2] / clip[3]
        };
        // A ground receiver at the focus is SHADOW_LIGHT_DISTANCE_M from the eye.
        let focus_ndc = ndc_depth(SHADOW_LIGHT_DISTANCE_M);
        assert!(focus_ndc > 0.3 && focus_ndc < 0.7);
        // Ground receivers +/-52 m across the shadow extent stay inside 0..1.
        for offset in [-52.0_f32, 0.0, 52.0] {
            let depth = SHADOW_LIGHT_DISTANCE_M + offset * 0.694;
            let z = ndc_depth(depth);
            assert!(
                z > 0.0 && z < 1.0,
                "receiver at offset {offset} m depth {z}"
            );
        }
    }
}
