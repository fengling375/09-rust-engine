//! Four-stage `Extract -> Prepare -> Queue -> Render` 2-pass PBR + 2048x2048 PCF shadow pipeline.
//! Uses Host-owned `GpuResourcePool` buffers & textures (zero `bevy_render`/`bevy_pbr`, zero CPU readback).

use bytemuck::{Pod, Zeroable};
use engine_render_sdk::glam::{EulerRot, Mat4, Quat, Vec3, Vec4};
use engine_render_sdk::wgpu;
use engine_render_sdk::{
    CSM_CASCADES, CameraState, CubeVertex, GpuBufferKey, GpuResourcePool, MAX_POINT_LIGHTS,
    MAX_SKIN_JOINTS, PointLightData, RENDER_DEPTH_FORMAT, RenderFrameContext, SceneRenderParams,
    SHADOW_MAP_SIZE,
};

pub const HDR_COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const FRAME_UNIFORM_BYTES: u64 = std::mem::size_of::<FrameUniforms>() as u64;
const SHADOW_FRAME_UNIFORM_BYTES: u64 = std::mem::size_of::<ShadowFrameUniforms>() as u64;
const SKIN_UNIFORM_BYTES: u64 = std::mem::size_of::<SkinUniforms>() as u64;
const DRAW_UNIFORM_BYTES: u64 = std::mem::size_of::<DrawUniforms>() as u64;
const GRID_UNIFORM_BYTES: u64 = std::mem::size_of::<GridUniforms>() as u64;
const SKYBOX_UNIFORM_BYTES: u64 = std::mem::size_of::<SkyboxUniforms>() as u64;
const POST_UNIFORM_BYTES: u64 = std::mem::size_of::<PostUniforms>() as u64;
const MAX_DEBUG_LINE_VERTS: usize = 512;
const DEBUG_LINE_VB_BYTES: u64 = (MAX_DEBUG_LINE_VERTS * std::mem::size_of::<CubeVertex>()) as u64;

const GRID_WGSL: &str = r#"
struct GridUniforms {
    mvp: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> u: GridUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.mvp * vec4<f32>(in.pos, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#;

const SKYBOX_WGSL: &str = r#"
struct SkyboxUniforms {
    inv_view_proj: mat4x4<f32>,
    sun_dir_intensity: vec4<f32>,
    sky_color: vec4<f32>,
    horizon_color: vec4<f32>,
    ground_color: vec4<f32>,
    env_params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> sky: SkyboxUniforms;
@group(0) @binding(1) var env_hdr_tex: texture_2d<f32>;
@group(0) @binding(2) var env_hdr_sampler: sampler;

struct SkyVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) idx: u32) -> SkyVsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[idx];
    var out: SkyVsOut;
    out.clip_pos = vec4<f32>(p, 1.0, 1.0);
    out.ndc = p;
    return out;
}

fn dir_to_equirect_uv(d: vec3<f32>) -> vec2<f32> {
    let phi = atan2(d.z, d.x);
    let theta = acos(clamp(d.y, -1.0, 1.0));
    return vec2<f32>(phi / 6.2831853 + 0.5, theta / 3.14159265);
}

@fragment
fn fs_sky(in: SkyVsOut) -> @location(0) vec4<f32> {
    let near_p = sky.inv_view_proj * vec4<f32>(in.ndc, 0.0, 1.0);
    let far_p = sky.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let ray = normalize(far_p.xyz / max(abs(far_p.w), 1e-5) - near_p.xyz / max(abs(near_p.w), 1e-5));
    var col: vec3<f32>;
    if (sky.env_params.y > 0.5) {
        let uv = dir_to_equirect_uv(ray);
        col = textureSampleLevel(env_hdr_tex, env_hdr_sampler, uv, 0.0).rgb * max(sky.env_params.x, 0.0);
    } else {
        let h = clamp(ray.y, -1.0, 1.0);
        col = select(
            mix(sky.horizon_color.rgb, sky.ground_color.rgb, smoothstep(0.0, 0.45, -h)),
            mix(sky.horizon_color.rgb, sky.sky_color.rgb, smoothstep(0.0, 0.72, h)),
            h >= 0.0,
        );
        if (sky.sun_dir_intensity.w > 0.01) {
            let sun_dot = max(dot(ray, normalize(sky.sun_dir_intensity.xyz)), 0.0);
            let halo = pow(sun_dot, 32.0) * 0.25;
            let disk = smoothstep(0.9985, 0.9996, sun_dot) * 1.4;
            col = col + vec3<f32>(1.0, 0.94, 0.84) * (halo + disk);
        }
    }
    return vec4<f32>(max(col, vec3<f32>(0.0)), 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShadowFrameUniforms {
    light_view_proj: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniforms {
    view_proj: [[f32; 4]; 4],
    light_view_proj: [[[f32; 4]; 4]; CSM_CASCADES],
    csm_splits: [f32; 4],
    camera_pos_time: [f32; 4],
    sun_direction_intensity: [f32; 4],
    sun_color_exposure: [f32; 4],
    sky_ambient: [f32; 4],
    ground_ambient: [f32; 4],
    shadow_params: [f32; 4],
    point_light_meta: [f32; 4],
    fog_color_density: [f32; 4],
    ibl_params: [f32; 4],
    point_lights_pos_range: [[f32; 4]; MAX_POINT_LIGHTS],
    point_lights_color_intensity: [[f32; 4]; MAX_POINT_LIGHTS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SkinUniforms {
    joint_matrices: [[[f32; 4]; 4]; MAX_SKIN_JOINTS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawUniforms {
    model: [[f32; 4]; 4],
    normal_model: [[f32; 4]; 4],
    base_color_metallic: [f32; 4],
    roughness_ao_tex: [f32; 4],
    skin_params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GridUniforms {
    mvp: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SkyboxUniforms {
    inv_view_proj: [[f32; 4]; 4],
    sun_dir_intensity: [f32; 4],
    sky_color: [f32; 4],
    horizon_color: [f32; 4],
    ground_color: [f32; 4],
    env_params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostUniforms {
    params: [f32; 4],
    texel_dir: [f32; 4],
}

pub fn compute_bloom_dimensions(width: u32, height: u32) -> (u32, u32) {
    ((width.max(1) / 2).max(1), (height.max(1) / 2).max(1))
}

pub fn compute_bloom_pyramid_dimensions(width: u32, height: u32) -> [(u32, u32); 3] {
    let m0 = compute_bloom_dimensions(width, height);
    let m1 = compute_bloom_dimensions(m0.0, m0.1);
    let m2 = compute_bloom_dimensions(m1.0, m1.1);
    [m0, m1, m2]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshBinding {
    BuiltinCube,
    BuiltinGround,
    PoolBuffers {
        vertex: GpuBufferKey,
        index: Option<GpuBufferKey>,
        vertex_count: u32,
        index_count: u32,
        index_format: wgpu::IndexFormat,
    },
}

pub struct SceneExtractInput<'a> {
    pub scene_params: &'a SceneRenderParams,
    pub camera: &'a CameraState,
    pub aspect: f32,
    pub directional_sun_forward: Vec3,
    pub sun_visible: bool,
    pub is_shader_v2: bool,
    pub gltf_items: &'a [ExtractedDrawItem],
    pub point_lights: &'a [PointLightData],
}

#[derive(Debug, Clone, Copy)]
pub struct ExtractedDrawItem {
    pub mesh: MeshBinding,
    pub model: Mat4,
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub ao: f32,
    pub tex_blend: f32,
    pub uv_scale: f32,
    pub cast_shadows: bool,
    pub is_skinned: bool,
}

#[derive(Debug, Clone)]
pub struct ExtractedScene {
    pub items: Vec<ExtractedDrawItem>,
    pub point_lights: Vec<PointLightData>,
    pub view_proj: Mat4,
    pub light_view_proj: [Mat4; CSM_CASCADES],
    pub csm_splits: [f32; CSM_CASCADES],
    pub grid_mvp: Mat4,
    pub grid_visible: bool,
    pub gizmo_mvp: Mat4,
    pub gizmo_visible: bool,
    pub debug_overlay_enabled: bool,
    pub selected_box_visible: bool,
    pub selected_box_center: Vec3,
    pub selected_box_rotation_rad: [f32; 3],
    pub selected_box_scale: Vec3,
    pub exposure: f32,
    pub bloom_intensity: f32,
    pub vignette_strength: f32,
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub fxaa_enabled: bool,
    pub ibl_intensity: f32,
    pub env_hdr_active: bool,
    pub camera_position: Vec3,
    pub sun_direction_to_light: Vec3,
    pub sun_visible: bool,
    pub elapsed_secs: f32,
    pub is_shader_v2: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PreparedDrawItem {
    pub item: ExtractedDrawItem,
    pub model_translation: Vec3,
}

#[derive(Debug, Clone)]
pub struct PreparedFrame {
    pub draws: Vec<PreparedDrawItem>,
    pub grid_visible: bool,
    pub gizmo_visible: bool,
    pub debug_line_vertex_count: u32,
    pub clear_color: wgpu::Color,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderQueueItem {
    pub draw_index: usize,
    pub sort_depth_sq: f32,
}

struct DrawUniformSlot {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct PostProcessTargets {
    width: u32,
    height: u32,
    _hdr_tex: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    _bloom_m0_tex: wgpu::Texture,
    bloom_m0_view: wgpu::TextureView,
    _bloom_m1_tex: wgpu::Texture,
    bloom_m1_view: wgpu::TextureView,
    _bloom_m2_tex: wgpu::Texture,
    bloom_m2_view: wgpu::TextureView,
    _bloom_up1_tex: wgpu::Texture,
    bloom_up1_view: wgpu::TextureView,
    _bloom_up0_tex: wgpu::Texture,
    bloom_up0_view: wgpu::TextureView,
    _ldr_tex: wgpu::Texture,
    ldr_view: wgpu::TextureView,
    prefilter_bg: wgpu::BindGroup,
    down1_bg: wgpu::BindGroup,
    down2_bg: wgpu::BindGroup,
    up1_bg: wgpu::BindGroup,
    up0_bg: wgpu::BindGroup,
    composite_bg: wgpu::BindGroup,
    fxaa_bg: wgpu::BindGroup,
}

pub struct RenderResources {
    color_format: wgpu::TextureFormat,
    pub shadow_pipeline: wgpu::RenderPipeline,
    pub pbr_pipeline: wgpu::RenderPipeline,
    pub skybox_pipeline: wgpu::RenderPipeline,
    pub grid_pipeline: wgpu::RenderPipeline,
    pub gizmo_pipeline: wgpu::RenderPipeline,
    pub debug_line_pipeline: wgpu::RenderPipeline,
    pub bloom_prefilter_pipeline: wgpu::RenderPipeline,
    pub bloom_downsample_pipeline: wgpu::RenderPipeline,
    pub bloom_upsample_pipeline: wgpu::RenderPipeline,
    pub tonemap_composite_pipeline: wgpu::RenderPipeline,
    pub fxaa_pipeline: wgpu::RenderPipeline,
    shadow_frame_uniform_buffers: [wgpu::Buffer; CSM_CASCADES],
    shadow_frame_bind_groups: [wgpu::BindGroup; CSM_CASCADES],
    skin_uniform_buffer: wgpu::Buffer,
    frame_bgl: wgpu::BindGroupLayout,
    frame_uniform_buffer: wgpu::Buffer,
    frame_bind_group: Option<wgpu::BindGroup>,
    frame_bind_group_gen: u64,
    skybox_bgl: wgpu::BindGroupLayout,
    skybox_uniform_buffer: wgpu::Buffer,
    skybox_bind_group: Option<wgpu::BindGroup>,
    grid_uniform_buffer: wgpu::Buffer,
    grid_bind_group: wgpu::BindGroup,
    gizmo_uniform_buffer: wgpu::Buffer,
    gizmo_bind_group: wgpu::BindGroup,
    debug_line_uniform_buffer: wgpu::Buffer,
    debug_line_bind_group: wgpu::BindGroup,
    debug_line_vb: wgpu::Buffer,
    post_bgl: wgpu::BindGroupLayout,
    post_sampler: wgpu::Sampler,
    post_prefilter_ub: wgpu::Buffer,
    post_down1_ub: wgpu::Buffer,
    post_down2_ub: wgpu::Buffer,
    post_up1_ub: wgpu::Buffer,
    post_up0_ub: wgpu::Buffer,
    post_composite_ub: wgpu::Buffer,
    post_fxaa_ub: wgpu::Buffer,
    post_targets: Option<PostProcessTargets>,
    draw_bind_group_layout: wgpu::BindGroupLayout,
    draw_slots: Vec<DrawUniformSlot>,
}

impl RenderResources {
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let uniform_entry = |binding: u32, vis: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: vis,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let shadow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow_frame_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX),
                uniform_entry(1, wgpu::ShaderStages::VERTEX),
            ],
        });
        let grid_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr_grid_bgl"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX)],
        });
        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr_frame_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(8, wgpu::ShaderStages::VERTEX),
            ],
        });
        let draw_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr_draw_bgl"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });

        let skin_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_skin_palette_uniforms"),
            size: SKIN_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_frame_uniform_buffers: [wgpu::Buffer; CSM_CASCADES] = std::array::from_fn(|_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow_csm_cascade_uniforms"),
                size: SHADOW_FRAME_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let shadow_frame_bind_groups: [wgpu::BindGroup; CSM_CASCADES] = std::array::from_fn(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shadow_csm_cascade_bg"),
                layout: &shadow_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: shadow_frame_uniform_buffers[i].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: skin_uniform_buffer.as_entire_binding(),
                    },
                ],
            })
        });

        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow_pipeline_layout"),
                bind_group_layouts: &[Some(&shadow_bgl), Some(&draw_bgl)],
                immediate_size: 0,
            });
        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow_depth_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shadow_depth.wgsl").into()),
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_depth_pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(CubeVertex::layout())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: RENDER_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 1.5,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let frame_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_frame_uniforms"),
            size: FRAME_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let pbr_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pbr_pipeline_layout"),
                bind_group_layouts: &[Some(&frame_bgl), Some(&draw_bgl)],
                immediate_size: 0,
            });
        let pbr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr_lit_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("pbr_lit.wgsl").into()),
        });
        let pbr_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr_lit_pipeline"),
            layout: Some(&pbr_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &pbr_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(CubeVertex::layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &pbr_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_COLOR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: RENDER_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let grid_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_grid_uniforms"),
            size: GRID_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let grid_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr_grid_bg"),
            layout: &grid_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: grid_uniform_buffer.as_entire_binding(),
            }],
        });
        let grid_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pbr_grid_pipeline_layout"),
                bind_group_layouts: &[Some(&grid_bgl)],
                immediate_size: 0,
            });
        let grid_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr_grid_wgsl"),
            source: wgpu::ShaderSource::Wgsl(GRID_WGSL.into()),
        });
        let grid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr_grid_pipeline"),
            layout: Some(&grid_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &grid_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(CubeVertex::layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &grid_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_COLOR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: RENDER_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gizmo_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_gizmo_uniforms"),
            size: GRID_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gizmo_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr_gizmo_bg"),
            layout: &grid_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gizmo_uniform_buffer.as_entire_binding(),
            }],
        });
        let debug_line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr_debug_line_pipeline"),
            layout: Some(&grid_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &grid_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(CubeVertex::layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &grid_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: RENDER_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Solid 3D Transform Gizmo pipeline (TriangleList + self-depth sorting on a cleared depth buffer
        // so the gizmo renders cleanly on top of the scene while properly occluding its own cones/shafts).
        let gizmo_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr_gizmo_solid_pipeline"),
            layout: Some(&grid_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &grid_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(CubeVertex::layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &grid_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: RENDER_DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let skybox_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pbr_skybox_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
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
        let skybox_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_skybox_uniforms"),
            size: SKYBOX_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let skybox_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pbr_skybox_pipeline_layout"),
            bind_group_layouts: &[Some(&skybox_bgl)],
            immediate_size: 0,
        });
        let skybox_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pbr_skybox_wgsl"),
            source: wgpu::ShaderSource::Wgsl(SKYBOX_WGSL.into()),
        });
        let skybox_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr_skybox_pipeline"),
            layout: Some(&skybox_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &skybox_shader,
                entry_point: Some("vs_sky"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &skybox_shader,
                entry_point: Some("fs_sky"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_COLOR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: RENDER_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let debug_line_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_debug_line_uniforms"),
            size: GRID_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let debug_line_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr_debug_line_bg"),
            layout: &grid_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: debug_line_uniform_buffer.as_entire_binding(),
            }],
        });
        let debug_line_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pbr_debug_line_vb"),
            size: DEBUG_LINE_VB_BYTES,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post_process_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post_linear_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let mk_post_ub = |label: &'static str| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: POST_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let post_prefilter_ub = mk_post_ub("post_prefilter_ub");
        let post_down1_ub = mk_post_ub("post_down1_ub");
        let post_down2_ub = mk_post_ub("post_down2_ub");
        let post_up1_ub = mk_post_ub("post_up1_ub");
        let post_up0_ub = mk_post_ub("post_up0_ub");
        let post_composite_ub = mk_post_ub("post_composite_ub");
        let post_fxaa_ub = mk_post_ub("post_fxaa_ub");

        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post_process_pipeline_layout"),
            bind_group_layouts: &[Some(&post_bgl)],
            immediate_size: 0,
        });
        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post_process_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("post_process.wgsl").into()),
        });
        let mk_post_pipeline = |label: &'static str, entry: &'static str, fmt: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&post_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &post_shader,
                    entry_point: Some("vs_post"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &post_shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: fmt,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let bloom_prefilter_pipeline =
            mk_post_pipeline("bloom_prefilter_pipeline", "fs_bloom_prefilter", HDR_COLOR_FORMAT);
        let bloom_downsample_pipeline =
            mk_post_pipeline("bloom_downsample_pipeline", "fs_bloom_downsample", HDR_COLOR_FORMAT);
        let bloom_upsample_pipeline =
            mk_post_pipeline("bloom_upsample_pipeline", "fs_bloom_upsample", HDR_COLOR_FORMAT);
        let tonemap_composite_pipeline =
            mk_post_pipeline("tonemap_composite_pipeline", "fs_tonemap_composite", color_format);
        let fxaa_pipeline = mk_post_pipeline("fxaa_pipeline", "fs_fxaa", color_format);

        Self {
            color_format,
            shadow_pipeline,
            pbr_pipeline,
            skybox_pipeline,
            grid_pipeline,
            gizmo_pipeline,
            debug_line_pipeline,
            bloom_prefilter_pipeline,
            bloom_downsample_pipeline,
            bloom_upsample_pipeline,
            tonemap_composite_pipeline,
            fxaa_pipeline,
            shadow_frame_uniform_buffers,
            shadow_frame_bind_groups,
            skin_uniform_buffer,
            frame_bgl,
            frame_uniform_buffer,
            frame_bind_group: None,
            frame_bind_group_gen: u64::MAX,
            skybox_bgl,
            skybox_uniform_buffer,
            skybox_bind_group: None,
            grid_uniform_buffer,
            grid_bind_group,
            gizmo_uniform_buffer,
            gizmo_bind_group,
            debug_line_uniform_buffer,
            debug_line_bind_group,
            debug_line_vb,
            post_bgl,
            post_sampler,
            post_prefilter_ub,
            post_down1_ub,
            post_down2_ub,
            post_up1_ub,
            post_up0_ub,
            post_composite_ub,
            post_fxaa_ub,
            post_targets: None,
            draw_bind_group_layout: draw_bgl,
            draw_slots: Vec::new(),
        }
    }

    pub fn ensure_post_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if let Some(ref pt) = self.post_targets
            && pt.width == w
            && pt.height == h
        {
            return;
        }
        let [m0, m1, m2] = compute_bloom_pyramid_dimensions(w, h);
        let mk_tex = |label: &'static str, tw: u32, th: u32, fmt: wgpu::TextureFormat| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: tw,
                    height: th,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (hdr_tex, hdr_view) = mk_tex("hdr_scene_color_tex", w, h, HDR_COLOR_FORMAT);
        let (bloom_m0_tex, bloom_m0_view) = mk_tex("hdr_bloom_m0_tex", m0.0, m0.1, HDR_COLOR_FORMAT);
        let (bloom_m1_tex, bloom_m1_view) = mk_tex("hdr_bloom_m1_tex", m1.0, m1.1, HDR_COLOR_FORMAT);
        let (bloom_m2_tex, bloom_m2_view) = mk_tex("hdr_bloom_m2_tex", m2.0, m2.1, HDR_COLOR_FORMAT);
        let (bloom_up1_tex, bloom_up1_view) = mk_tex("hdr_bloom_up1_tex", m1.0, m1.1, HDR_COLOR_FORMAT);
        let (bloom_up0_tex, bloom_up0_view) = mk_tex("hdr_bloom_up0_tex", m0.0, m0.1, HDR_COLOR_FORMAT);
        let (ldr_tex, ldr_view) = mk_tex("ldr_pre_fxaa_tex", w, h, self.color_format);

        let mk_bg = |label: &'static str,
                     ub: &wgpu::Buffer,
                     src: &wgpu::TextureView,
                     aux: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.post_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: ub.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(src),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(aux),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.post_sampler),
                    },
                ],
            })
        };

        let prefilter_bg = mk_bg("post_prefilter_bg", &self.post_prefilter_ub, &hdr_view, &bloom_m2_view);
        let down1_bg = mk_bg("post_down1_bg", &self.post_down1_ub, &bloom_m0_view, &bloom_m2_view);
        let down2_bg = mk_bg("post_down2_bg", &self.post_down2_ub, &bloom_m1_view, &bloom_m0_view);
        let up1_bg = mk_bg("post_up1_bg", &self.post_up1_ub, &bloom_m2_view, &bloom_m1_view);
        let up0_bg = mk_bg("post_up0_bg", &self.post_up0_ub, &bloom_up1_view, &bloom_m0_view);
        let composite_bg = mk_bg("post_composite_bg", &self.post_composite_ub, &hdr_view, &bloom_up0_view);
        let fxaa_bg = mk_bg("post_fxaa_bg", &self.post_fxaa_ub, &ldr_view, &bloom_up0_view);

        self.post_targets = Some(PostProcessTargets {
            width: w,
            height: h,
            _hdr_tex: hdr_tex,
            hdr_view,
            _bloom_m0_tex: bloom_m0_tex,
            bloom_m0_view,
            _bloom_m1_tex: bloom_m1_tex,
            bloom_m1_view,
            _bloom_m2_tex: bloom_m2_tex,
            bloom_m2_view,
            _bloom_up1_tex: bloom_up1_tex,
            bloom_up1_view,
            _bloom_up0_tex: bloom_up0_tex,
            bloom_up0_view,
            _ldr_tex: ldr_tex,
            ldr_view,
            prefilter_bg,
            down1_bg,
            down2_bg,
            up1_bg,
            up0_bg,
            composite_bg,
            fxaa_bg,
        });
    }

    pub fn ensure_frame_bind_group(&mut self, device: &wgpu::Device, pool: &GpuResourcePool) {
        let pool_gen = pool.texture_generation();
        if self.frame_bind_group.is_some()
            && self.skybox_bind_group.is_some()
            && self.frame_bind_group_gen == pool_gen
        {
            return;
        }
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr_frame_bg"),
            layout: &self.frame_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(pool.shadow_map_array_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(pool.shadow_sampler()),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(pool.albedo_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(pool.mr_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(pool.material_sampler()),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(pool.env_hdr_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(pool.env_hdr_sampler()),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: self.skin_uniform_buffer.as_entire_binding(),
                },
            ],
        });
        let sky_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pbr_skybox_bg"),
            layout: &self.skybox_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.skybox_uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(pool.env_hdr_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(pool.env_hdr_sampler()),
                },
            ],
        });
        self.frame_bind_group = Some(bg);
        self.skybox_bind_group = Some(sky_bg);
        self.frame_bind_group_gen = pool_gen;
    }

    fn ensure_draw_slots(&mut self, device: &wgpu::Device, needed: usize) {
        while self.draw_slots.len() < needed {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pbr_draw_uniforms_slot"),
                size: DRAW_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pbr_draw_uniforms_bg"),
                layout: &self.draw_bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.draw_slots.push(DrawUniformSlot { buffer, bind_group });
        }
    }
}

fn safe_dir(v: Vec3, fallback: Vec3) -> Vec3 {
    if v.length_squared() > 1e-12 {
        v.normalize()
    } else {
        fallback
    }
}

fn ortho_rh_zero_to_one(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Mat4 {
    let rml = right - left;
    let tmb = top - bottom;
    let fmn = far - near;
    Mat4::from_cols(
        Vec4::new(2.0 / rml, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / tmb, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0 / fmn, 0.0),
        Vec4::new(
            -(right + left) / rml,
            -(top + bottom) / tmb,
            -near / fmn,
            1.0,
        ),
    )
}

/// Computes 3-cascade directional shadow map split distances and texel-snapped ortho light matrices.
pub fn compute_csm_splits_and_matrices(
    camera_pos: Vec3,
    camera_forward: Vec3,
    sun_to_light: Vec3,
) -> ([f32; CSM_CASCADES], [Mat4; CSM_CASCADES]) {
    let splits = [7.0_f32, 18.0_f32, 42.0_f32];
    let half_extents = [5.5_f32, 13.5_f32, 32.0_f32];
    let focus_offsets = [2.5_f32, 8.5_f32, 20.0_f32];
    let light_up = if sun_to_light.y.abs() > 0.98 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let base_view = engine_render_sdk::glam::camera::rh::view::look_to_mat4(
        Vec3::ZERO,
        -sun_to_light,
        light_up,
    );
    let inv_base = base_view.inverse();
    let matrices = std::array::from_fn(|i| {
        let ext = half_extents[i];
        let raw_center = camera_pos + camera_forward * focus_offsets[i];
        // Snap cascade center in light space to texel increments to prevent shadow swimming.
        let ls = base_view.transform_point3(raw_center);
        let texel_world = (ext * 2.0) / (SHADOW_MAP_SIZE as f32);
        let snapped_ls = Vec3::new(
            (ls.x / texel_world).floor() * texel_world,
            (ls.y / texel_world).floor() * texel_world,
            ls.z,
        );
        let center = inv_base.transform_point3(snapped_ls);
        let pullback = (ext * 2.5).max(16.0);
        let light_pos = center + sun_to_light * pullback;
        let light_view = engine_render_sdk::glam::camera::rh::view::look_to_mat4(
            light_pos,
            -sun_to_light,
            light_up,
        );
        let light_proj = ortho_rh_zero_to_one(-ext, ext, -ext, ext, 0.5, pullback * 2.2);
        light_proj * light_view
    });
    (splits, matrices)
}

/// 1. Extract: snapshot renderable data with real viewport aspect & 3-cascade CSM sun frustums.
pub fn extract_scene(input: &SceneExtractInput<'_>, elapsed_secs: f32) -> ExtractedScene {
    let cam = input.camera;
    let proj = engine_render_sdk::glam::camera::rh::proj::directx::perspective(
        48.0_f32.to_radians(),
        input.aspect.max(0.01),
        0.1,
        100.0,
    );
    let forward = safe_dir(
        Vec3::new(
            cam.yaw.sin() * cam.pitch.cos(),
            cam.pitch.sin(),
            -cam.yaw.cos() * cam.pitch.cos(),
        ),
        Vec3::NEG_Z,
    );
    let view =
        engine_render_sdk::glam::camera::rh::view::look_to_mat4(cam.position, forward, Vec3::Y);
    let view_proj = proj * view;

    let sun_to_light = safe_dir(-input.directional_sun_forward, Vec3::Y);
    let (csm_splits, light_view_proj) =
        compute_csm_splits_and_matrices(cam.position, forward, sun_to_light);

    let mut items = input.gltf_items.to_vec();
    let sp = input.scene_params;
    let grid_model = Mat4::from_scale_rotation_translation(
        Vec3::from_array(sp.grid_scale),
        Quat::IDENTITY,
        Vec3::from_array(sp.grid_translation),
    );

    if sp.grid_visible {
        let ground_model = Mat4::from_scale_rotation_translation(
            Vec3::from_array(sp.grid_scale) * Vec3::new(2.4, 1.0, 2.4),
            Quat::IDENTITY,
            Vec3::from_array(sp.grid_translation) + Vec3::new(0.0, -0.006, 0.0),
        );
        items.push(ExtractedDrawItem {
            mesh: MeshBinding::BuiltinGround,
            model: ground_model,
            base_color: [0.24, 0.25, 0.28],
            metallic: 0.02,
            roughness: 0.90,
            ao: 1.0,
            tex_blend: 0.16,
            uv_scale: 12.0,
            cast_shadows: false,
            is_skinned: false,
        });
    }

    if sp.hero_visible {
        // Keep visual orientation 1:1 with Transform3D.rotation_deg (no hidden turntable drift)
        let rot = Quat::from_euler(
            EulerRot::YXZ,
            sp.hero_rotation_rad[1],
            sp.hero_rotation_rad[0],
            sp.hero_rotation_rad[2],
        );
        let pulse = if input.is_shader_v2 {
            1.0 + 0.06 * (elapsed_secs * 4.0).sin()
        } else {
            1.0
        };
        let scale = Vec3::from_array(sp.hero_scale) * pulse;
        let (base_color, metallic, roughness) = if input.is_shader_v2 {
            ([0.22, 0.96, 0.64], 0.65, 0.22)
        } else {
            (sp.hero_base_color, sp.hero_metallic, sp.hero_roughness)
        };
        items.push(ExtractedDrawItem {
            mesh: MeshBinding::BuiltinCube,
            model: Mat4::from_scale_rotation_translation(
                scale,
                rot,
                Vec3::from_array(sp.hero_translation),
            ),
            base_color,
            metallic,
            roughness,
            ao: 1.0,
            tex_blend: 0.16,
            uv_scale: 2.0,
            cast_shadows: true,
            is_skinned: false,
        });
    }

    let gizmo_origin = Vec3::from_array(sp.gizmo_origin);
    let gizmo_dist = (cam.position - gizmo_origin).length().clamp(1.2, 60.0);
    let gizmo_scale = gizmo_dist * 0.22;
    let gizmo_model =
        Mat4::from_translation(gizmo_origin) * Mat4::from_scale(Vec3::splat(gizmo_scale));
    ExtractedScene {
        items,
        point_lights: input.point_lights.iter().take(MAX_POINT_LIGHTS).copied().collect(),
        view_proj,
        light_view_proj,
        csm_splits,
        grid_mvp: view_proj * grid_model,
        grid_visible: sp.grid_visible,
        gizmo_mvp: view_proj * gizmo_model,
        gizmo_visible: sp.gizmo_visible,
        debug_overlay_enabled: sp.debug_overlay_enabled,
        selected_box_visible: sp.selected_box_visible,
        selected_box_center: Vec3::from_array(sp.selected_box_center),
        selected_box_rotation_rad: sp.selected_box_rotation_rad,
        selected_box_scale: Vec3::from_array(sp.selected_box_scale),
        exposure: sp.exposure,
        bloom_intensity: sp.bloom_intensity,
        vignette_strength: sp.vignette_strength,
        fog_density: sp.fog_density,
        fog_color: sp.fog_color,
        fxaa_enabled: sp.fxaa_enabled,
        ibl_intensity: sp.ibl_intensity,
        env_hdr_active: sp.env_hdr_active,
        camera_position: cam.position,
        sun_direction_to_light: sun_to_light,
        sun_visible: input.sun_visible,
        elapsed_secs,
        is_shader_v2: input.is_shader_v2,
    }
}

/// 2. Prepare: upload shadow frame, PBR frame, grid, and per-draw uniforms into persistent slots.
pub fn prepare_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &ExtractedScene,
    pool: &GpuResourcePool,
    skin_matrices: &[[[f32; 4]; 4]],
    resources: &mut RenderResources,
) -> PreparedFrame {
    resources.ensure_frame_bind_group(device, pool);
    resources.ensure_draw_slots(device, scene.items.len());

    let mut skin_uniforms = SkinUniforms {
        joint_matrices: [Mat4::IDENTITY.to_cols_array_2d(); MAX_SKIN_JOINTS],
    };
    for (dst, src) in skin_uniforms
        .joint_matrices
        .iter_mut()
        .zip(skin_matrices.iter().take(MAX_SKIN_JOINTS))
    {
        *dst = *src;
    }
    queue.write_buffer(
        &resources.skin_uniform_buffer,
        0,
        bytemuck::bytes_of(&skin_uniforms),
    );

    for cascade in 0..CSM_CASCADES {
        let shadow_frame_uniforms = ShadowFrameUniforms {
            light_view_proj: scene.light_view_proj[cascade].to_cols_array_2d(),
        };
        queue.write_buffer(
            &resources.shadow_frame_uniform_buffers[cascade],
            0,
            bytemuck::bytes_of(&shadow_frame_uniforms),
        );
    }

    let mut point_lights_pos_range = [[0.0_f32; 4]; MAX_POINT_LIGHTS];
    let mut point_lights_color_intensity = [[0.0_f32; 4]; MAX_POINT_LIGHTS];
    let pl_count = scene.point_lights.len().min(MAX_POINT_LIGHTS);
    for (i, pl) in scene.point_lights.iter().take(pl_count).enumerate() {
        point_lights_pos_range[i] = [pl.position[0], pl.position[1], pl.position[2], pl.range];
        point_lights_color_intensity[i] = [pl.color[0], pl.color[1], pl.color[2], pl.intensity];
    }

    let hdr_active_flag = if scene.env_hdr_active && pool.hdr_env_loaded() { 1.0 } else { 0.0 };
    let frame_uniforms = FrameUniforms {
        view_proj: scene.view_proj.to_cols_array_2d(),
        light_view_proj: std::array::from_fn(|i| scene.light_view_proj[i].to_cols_array_2d()),
        csm_splits: [
            scene.csm_splits[0],
            scene.csm_splits[1],
            scene.csm_splits[2],
            CSM_CASCADES as f32,
        ],
        camera_pos_time: [
            scene.camera_position.x,
            scene.camera_position.y,
            scene.camera_position.z,
            scene.elapsed_secs,
        ],
        sun_direction_intensity: [
            scene.sun_direction_to_light.x,
            scene.sun_direction_to_light.y,
            scene.sun_direction_to_light.z,
            if !scene.sun_visible {
                0.0
            } else if scene.is_shader_v2 {
                3.4
            } else {
                2.6
            },
        ],
        sun_color_exposure: if scene.is_shader_v2 {
            [0.85, 1.0, 0.92, 1.05 * scene.exposure]
        } else {
            [1.0, 0.96, 0.90, scene.exposure]
        },
        sky_ambient: [0.18, 0.24, 0.36, 0.0],
        ground_ambient: [0.08, 0.07, 0.07, 0.0],
        shadow_params: [
            1.0 / (SHADOW_MAP_SIZE as f32),
            0.0025,
            0.82,
            if scene.sun_visible { 1.0 } else { 0.0 },
        ],
        point_light_meta: [
            pl_count as f32,
            scene.bloom_intensity,
            scene.vignette_strength,
            0.0,
        ],
        fog_color_density: [
            scene.fog_color[0],
            scene.fog_color[1],
            scene.fog_color[2],
            scene.fog_density,
        ],
        ibl_params: [scene.ibl_intensity, hdr_active_flag, 0.0, 0.0],
        point_lights_pos_range,
        point_lights_color_intensity,
    };
    queue.write_buffer(
        &resources.frame_uniform_buffer,
        0,
        bytemuck::bytes_of(&frame_uniforms),
    );

    let grid_uniforms = GridUniforms {
        mvp: scene.grid_mvp.to_cols_array_2d(),
    };
    queue.write_buffer(
        &resources.grid_uniform_buffer,
        0,
        bytemuck::bytes_of(&grid_uniforms),
    );

    let gizmo_uniforms = GridUniforms {
        mvp: scene.gizmo_mvp.to_cols_array_2d(),
    };
    queue.write_buffer(
        &resources.gizmo_uniform_buffer,
        0,
        bytemuck::bytes_of(&gizmo_uniforms),
    );

    let sky_uniforms = SkyboxUniforms {
        inv_view_proj: scene.view_proj.inverse().to_cols_array_2d(),
        sun_dir_intensity: [
            scene.sun_direction_to_light.x,
            scene.sun_direction_to_light.y,
            scene.sun_direction_to_light.z,
            if scene.sun_visible { 1.0 } else { 0.0 },
        ],
        sky_color: if scene.is_shader_v2 {
            [0.14, 0.06, 0.22, 1.0]
        } else {
            [0.16, 0.34, 0.62, 1.0]
        },
        horizon_color: if scene.is_shader_v2 {
            [0.24, 0.14, 0.30, 1.0]
        } else {
            [0.56, 0.68, 0.80, 1.0]
        },
        ground_color: [0.10, 0.11, 0.13, 1.0],
        env_params: [scene.ibl_intensity, hdr_active_flag, 0.0, 0.0],
    };
    queue.write_buffer(
        &resources.skybox_uniform_buffer,
        0,
        bytemuck::bytes_of(&sky_uniforms),
    );

    let (vp_w, vp_h) = resources
        .post_targets
        .as_ref()
        .map(|pt| (pt.width, pt.height))
        .unwrap_or((1280, 720));
    let [m0, m1, m2] = compute_bloom_pyramid_dimensions(vp_w, vp_h);
    let effective_exposure = if scene.is_shader_v2 {
        1.05 * scene.exposure
    } else {
        scene.exposure
    };
    let post_params = [
        effective_exposure,
        scene.bloom_intensity,
        scene.vignette_strength,
        1.0,
    ];
    let prefilter_u = PostUniforms {
        params: post_params,
        texel_dir: [1.0 / (vp_w as f32), 1.0 / (vp_h as f32), vp_w as f32, vp_h as f32],
    };
    let down1_u = PostUniforms {
        params: post_params,
        texel_dir: [1.0 / (m0.0 as f32), 1.0 / (m0.1 as f32), m1.0 as f32, m1.1 as f32],
    };
    let down2_u = PostUniforms {
        params: post_params,
        texel_dir: [1.0 / (m1.0 as f32), 1.0 / (m1.1 as f32), m2.0 as f32, m2.1 as f32],
    };
    let up1_u = PostUniforms {
        params: post_params,
        texel_dir: [1.25 / (m2.0 as f32), 1.25 / (m2.1 as f32), m1.0 as f32, m1.1 as f32],
    };
    let up0_u = PostUniforms {
        params: post_params,
        texel_dir: [1.25 / (m1.0 as f32), 1.25 / (m1.1 as f32), m0.0 as f32, m0.1 as f32],
    };
    let composite_u = PostUniforms {
        params: post_params,
        texel_dir: [1.0 / (vp_w as f32), 1.0 / (vp_h as f32), vp_w as f32, vp_h as f32],
    };
    let fxaa_u = PostUniforms {
        params: [
            effective_exposure,
            scene.bloom_intensity,
            scene.vignette_strength,
            if scene.fxaa_enabled { 1.0 } else { 0.0 },
        ],
        texel_dir: [1.0 / (vp_w as f32), 1.0 / (vp_h as f32), vp_w as f32, vp_h as f32],
    };
    queue.write_buffer(&resources.post_prefilter_ub, 0, bytemuck::bytes_of(&prefilter_u));
    queue.write_buffer(&resources.post_down1_ub, 0, bytemuck::bytes_of(&down1_u));
    queue.write_buffer(&resources.post_down2_ub, 0, bytemuck::bytes_of(&down2_u));
    queue.write_buffer(&resources.post_up1_ub, 0, bytemuck::bytes_of(&up1_u));
    queue.write_buffer(&resources.post_up0_ub, 0, bytemuck::bytes_of(&up0_u));
    queue.write_buffer(&resources.post_composite_ub, 0, bytemuck::bytes_of(&composite_u));
    queue.write_buffer(&resources.post_fxaa_ub, 0, bytemuck::bytes_of(&fxaa_u));

    let debug_line_uniforms = GridUniforms {
        mvp: scene.view_proj.to_cols_array_2d(),
    };
    queue.write_buffer(
        &resources.debug_line_uniform_buffer,
        0,
        bytemuck::bytes_of(&debug_line_uniforms),
    );
    let debug_verts = build_debug_overlay_lines(scene);
    let debug_line_vertex_count = debug_verts.len().min(MAX_DEBUG_LINE_VERTS) as u32;
    if debug_line_vertex_count > 0 {
        queue.write_buffer(
            &resources.debug_line_vb,
            0,
            bytemuck::cast_slice(&debug_verts[..debug_line_vertex_count as usize]),
        );
    }

    let mut draws = Vec::with_capacity(scene.items.len());
    for (slot, item) in resources.draw_slots.iter().zip(&scene.items) {
        let normal_model = item.model.inverse().transpose();
        let uniforms = DrawUniforms {
            model: item.model.to_cols_array_2d(),
            normal_model: normal_model.to_cols_array_2d(),
            base_color_metallic: [
                item.base_color[0],
                item.base_color[1],
                item.base_color[2],
                item.metallic,
            ],
            roughness_ao_tex: [item.roughness, item.ao, item.tex_blend, item.uv_scale],
            skin_params: [if item.is_skinned { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
        };
        queue.write_buffer(&slot.buffer, 0, bytemuck::bytes_of(&uniforms));
        draws.push(PreparedDrawItem {
            item: *item,
            model_translation: item.model.w_axis.truncate(),
        });
    }

    let clear_color = if scene.is_shader_v2 {
        wgpu::Color {
            r: 0.11,
            g: 0.05,
            b: 0.15,
            a: 1.0,
        }
    } else {
        wgpu::Color {
            r: 0.070,
            g: 0.075,
            b: 0.090,
            a: 1.0,
        }
    };

    PreparedFrame {
        draws,
        grid_visible: scene.grid_visible,
        gizmo_visible: scene.gizmo_visible,
        debug_line_vertex_count,
        clear_color,
    }
}

fn push_line(out: &mut Vec<CubeVertex>, a: Vec3, b: Vec3, color: [f32; 3]) {
    if out.len() + 2 > MAX_DEBUG_LINE_VERTS {
        return;
    }
    out.push(CubeVertex::new_static(a.to_array(), [0.0, 1.0, 0.0], color, [0.0, 0.0]));
    out.push(CubeVertex::new_static(b.to_array(), [0.0, 1.0, 0.0], color, [0.0, 0.0]));
}

fn build_debug_overlay_lines(scene: &ExtractedScene) -> Vec<CubeVertex> {
    if !scene.debug_overlay_enabled {
        return Vec::new();
    }
    let mut verts = Vec::with_capacity(64);
    if scene.selected_box_visible {
        let rot = Quat::from_euler(
            EulerRot::YXZ,
            scene.selected_box_rotation_rad[1],
            scene.selected_box_rotation_rad[0],
            scene.selected_box_rotation_rad[2],
        );
        // Built-in cube mesh spans [-1, +1] (half-extent = 1.0); use 1.03 so the
        // selection OBB hugs the exterior cleanly instead of intersecting the gizmo.
        let he = scene.selected_box_scale.abs().max(Vec3::splat(0.05)) * 1.03;
        let corners = [
            Vec3::new(-he.x, -he.y, -he.z),
            Vec3::new(he.x, -he.y, -he.z),
            Vec3::new(he.x, he.y, -he.z),
            Vec3::new(-he.x, he.y, -he.z),
            Vec3::new(-he.x, -he.y, he.z),
            Vec3::new(he.x, -he.y, he.z),
            Vec3::new(he.x, he.y, he.z),
            Vec3::new(-he.x, he.y, he.z),
        ]
        .map(|c| scene.selected_box_center + rot * c);
        const EDGES: [(usize, usize); 12] = [
            (0, 1), (1, 2), (2, 3), (3, 0),
            (4, 5), (5, 6), (6, 7), (7, 4),
            (0, 4), (1, 5), (2, 6), (3, 7),
        ];
        let col = [0.25, 0.92, 1.0];
        for (i, j) in EDGES {
            push_line(&mut verts, corners[i], corners[j], col);
        }
    }
    for pl in &scene.point_lights {
        let c = Vec3::from_array(pl.position);
        let r = 0.22;
        let pts = [
            c + Vec3::new(0.0, r, 0.0),
            c + Vec3::new(0.0, -r, 0.0),
            c + Vec3::new(r, 0.0, 0.0),
            c + Vec3::new(-r, 0.0, 0.0),
            c + Vec3::new(0.0, 0.0, r),
            c + Vec3::new(0.0, 0.0, -r),
        ];
        const OCT_EDGES: [(usize, usize); 12] = [
            (0, 2), (0, 3), (0, 4), (0, 5),
            (1, 2), (1, 3), (1, 4), (1, 5),
            (2, 4), (4, 3), (3, 5), (5, 2),
        ];
        let col = [
            (pl.color[0] * 0.7 + 0.3).clamp(0.0, 1.0),
            (pl.color[1] * 0.7 + 0.3).clamp(0.0, 1.0),
            (pl.color[2] * 0.7 + 0.3).clamp(0.0, 1.0),
        ];
        for (i, j) in OCT_EDGES {
            push_line(&mut verts, pts[i], pts[j], col);
        }
    }
    verts
}

/// 3. Queue: opaque front-to-back ordering to maximize early-Z rejection.
pub fn queue_draws(prepared: &PreparedFrame, camera_position: Vec3) -> Vec<RenderQueueItem> {
    let mut queue: Vec<_> = prepared
        .draws
        .iter()
        .enumerate()
        .map(|(draw_index, draw)| RenderQueueItem {
            draw_index,
            sort_depth_sq: draw.model_translation.distance_squared(camera_position),
        })
        .collect();
    queue.sort_by(|a, b| a.sort_depth_sq.total_cmp(&b.sort_depth_sq));
    queue
}

fn bind_and_draw_mesh(
    pass: &mut wgpu::RenderPass<'_>,
    pool: &GpuResourcePool,
    mesh: MeshBinding,
) {
    match mesh {
        MeshBinding::BuiltinCube => {
            pass.set_vertex_buffer(0, pool.cube_vertex_buffer().slice(..));
            pass.set_index_buffer(
                pool.cube_index_buffer().slice(..),
                wgpu::IndexFormat::Uint16,
            );
            pass.draw_indexed(0..pool.cube_index_count(), 0, 0..1);
        }
        MeshBinding::BuiltinGround => {
            pass.set_vertex_buffer(0, pool.ground_vertex_buffer().slice(..));
            pass.set_index_buffer(
                pool.ground_index_buffer().slice(..),
                wgpu::IndexFormat::Uint16,
            );
            pass.draw_indexed(0..pool.ground_index_count(), 0, 0..1);
        }
        MeshBinding::PoolBuffers {
            vertex,
            index,
            vertex_count,
            index_count,
            index_format,
        } => {
            let Some(vb) = pool.get_buffer(vertex) else {
                return;
            };
            pass.set_vertex_buffer(0, vb.slice(..));
            if let Some(index_key) = index {
                if let Some(ib) = pool.get_buffer(index_key) {
                    pass.set_index_buffer(ib.slice(..), index_format);
                    pass.draw_indexed(0..index_count, 0, 0..1);
                }
            } else {
                pass.draw(0..vertex_count, 0..1);
            }
        }
    }
}

/// 4. Render: Pass 1 (2048x2048 directional shadow depth) + Pass 2 (PBR lit + PCF + grid).
pub fn execute_render_pass(
    ctx: &mut RenderFrameContext<'_>,
    prepared: &PreparedFrame,
    sorted_queue: &[RenderQueueItem],
    resources: &RenderResources,
) {
    let pool: &GpuResourcePool = ctx.gpu_pool;

    // Pass 1a/1b/1c: 3-Cascade Directional Shadow Map (CSM) depth passes.
    for cascade in 0..CSM_CASCADES {
        let mut shadow_pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("plugin_render_csm_shadow_pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: pool.shadow_cascade_view(cascade),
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
        shadow_pass.set_pipeline(&resources.shadow_pipeline);
        shadow_pass.set_bind_group(0, &resources.shadow_frame_bind_groups[cascade], &[]);
        for queued in sorted_queue {
            let (Some(draw), Some(slot)) = (
                prepared.draws.get(queued.draw_index),
                resources.draw_slots.get(queued.draw_index),
            ) else {
                continue;
            };
            if !draw.item.cast_shadows {
                continue;
            }
            shadow_pass.set_bind_group(1, &slot.bind_group, &[]);
            bind_and_draw_mesh(&mut shadow_pass, pool, draw.item.mesh);
        }
    }

    let (Some(frame_bg), Some(skybox_bg), Some(pt)) = (
        &resources.frame_bind_group,
        &resources.skybox_bind_group,
        &resources.post_targets,
    ) else {
        return;
    };

    // Pass 2: Main HDR forward pass (PBR + procedural Skybox + floor grid) into Rgba16Float.
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("plugin_render_hdr_pbr_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &pt.hdr_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(prepared.clear_color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: ctx.depth_view,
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

        pass.set_pipeline(&resources.pbr_pipeline);
        pass.set_bind_group(0, frame_bg, &[]);

        for queued in sorted_queue {
            let (Some(draw), Some(slot)) = (
                prepared.draws.get(queued.draw_index),
                resources.draw_slots.get(queued.draw_index),
            ) else {
                continue;
            };
            pass.set_bind_group(1, &slot.bind_group, &[]);
            bind_and_draw_mesh(&mut pass, pool, draw.item.mesh);
        }

        pass.set_pipeline(&resources.skybox_pipeline);
        pass.set_bind_group(0, skybox_bg, &[]);
        pass.draw(0..3, 0..1);

        if prepared.grid_visible {
            pass.set_pipeline(&resources.grid_pipeline);
            pass.set_bind_group(0, &resources.grid_bind_group, &[]);
            pass.set_vertex_buffer(0, pool.grid_vertex_buffer().slice(..));
            pass.draw(0..pool.grid_vertex_count(), 0..1);
        }
    }

    let run_post_pass = |encoder: &mut wgpu::CommandEncoder,
                         label: &'static str,
                         target: &wgpu::TextureView,
                         pipeline: &wgpu::RenderPipeline,
                         bg: &wgpu::BindGroup| {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    };

    // Pass 3: Mip 0 bright-pass prefilter (hdr -> bloom_m0, W/2 x H/2).
    run_post_pass(
        ctx.encoder,
        "plugin_render_bloom_prefilter_pass",
        &pt.bloom_m0_view,
        &resources.bloom_prefilter_pipeline,
        &pt.prefilter_bg,
    );
    // Pass 4: Mip 1 downsample (bloom_m0 -> bloom_m1, W/4 x H/4).
    run_post_pass(
        ctx.encoder,
        "plugin_render_bloom_down1_pass",
        &pt.bloom_m1_view,
        &resources.bloom_downsample_pipeline,
        &pt.down1_bg,
    );
    // Pass 5: Mip 2 downsample (bloom_m1 -> bloom_m2, W/8 x H/8).
    run_post_pass(
        ctx.encoder,
        "plugin_render_bloom_down2_pass",
        &pt.bloom_m2_view,
        &resources.bloom_downsample_pipeline,
        &pt.down2_bg,
    );
    // Pass 6: Tent upsample Mip 2 + Mip 1 -> bloom_up1 (W/4 x H/4).
    run_post_pass(
        ctx.encoder,
        "plugin_render_bloom_up1_pass",
        &pt.bloom_up1_view,
        &resources.bloom_upsample_pipeline,
        &pt.up1_bg,
    );
    // Pass 7: Tent upsample bloom_up1 + Mip 0 -> bloom_up0 (W/2 x H/2).
    run_post_pass(
        ctx.encoder,
        "plugin_render_bloom_up0_pass",
        &pt.bloom_up0_view,
        &resources.bloom_upsample_pipeline,
        &pt.up0_bg,
    );
    // Pass 8: Composite HDR + Multi-Mip Bloom -> ACES Filmic -> Vignette -> LDR pre-FXAA.
    run_post_pass(
        ctx.encoder,
        "plugin_render_tonemap_composite_pass",
        &pt.ldr_view,
        &resources.tonemap_composite_pipeline,
        &pt.composite_bg,
    );
    // Pass 9: Screen-Space FXAA 3.11 (or 1-tap passthrough when disabled) -> SDR shared surface.
    run_post_pass(
        ctx.encoder,
        "plugin_render_fxaa_pass",
        ctx.color_view,
        &resources.fxaa_pipeline,
        &pt.fxaa_bg,
    );

    // Pass 10a: Crisp SDR Editor Debug Wireframe Overlay (depth-tested against scene).
    if prepared.debug_line_vertex_count > 0 {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("plugin_render_debug_wireframe_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: ctx.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&resources.debug_line_pipeline);
        pass.set_bind_group(0, &resources.debug_line_bind_group, &[]);
        pass.set_vertex_buffer(0, resources.debug_line_vb.slice(..));
        pass.draw(0..prepared.debug_line_vertex_count, 0..1);
    }

    // Pass 10b: Solid 3D Transform Gizmo (clears depth so gizmo always draws on top of scene
    // while depth-sorting its own cylinders, cones, and center pivot accurately).
    if prepared.gizmo_visible {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("plugin_render_gizmo_solid_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: ctx.depth_view,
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
        pass.set_pipeline(&resources.gizmo_pipeline);
        pass.set_bind_group(0, &resources.gizmo_bind_group, &[]);
        pass.set_vertex_buffer(0, pool.gizmo_vertex_buffer().slice(..));
        pass.draw(0..pool.gizmo_vertex_count(), 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_post_process_dimensions_and_uniform_layout() {
        assert_eq!(compute_bloom_dimensions(1280, 720), (640, 360));
        assert_eq!(compute_bloom_dimensions(1600, 900), (800, 450));
        assert_eq!(compute_bloom_dimensions(1, 1), (1, 1));
        assert_eq!(compute_bloom_dimensions(0, 0), (1, 1));
        assert_eq!(
            compute_bloom_pyramid_dimensions(1280, 720),
            [(640, 360), (320, 180), (160, 90)]
        );
        assert_eq!(
            compute_bloom_pyramid_dimensions(1600, 900),
            [(800, 450), (400, 225), (200, 112)]
        );
        assert_eq!(
            compute_bloom_pyramid_dimensions(2, 2),
            [(1, 1), (1, 1), (1, 1)]
        );
        assert_eq!(std::mem::size_of::<PostUniforms>(), 32);
    }

    #[test]
    fn csm_splits_and_matrices_are_finite_and_ordered() {
        let (splits, mats) = compute_csm_splits_and_matrices(
            Vec3::new(0.0, 2.0, 6.0),
            Vec3::new(0.0, -0.2, -0.98).normalize(),
            Vec3::new(0.45, 0.82, 0.52).normalize(),
        );
        assert!(splits[0] > 0.0 && splits[0] < splits[1] && splits[1] < splits[2]);
        for m in mats {
            assert!(m.is_finite());
            assert!(m.determinant().abs() > 1e-9);
        }
        assert_ne!(mats[0], mats[1]);
        assert_ne!(mats[1], mats[2]);
    }
}
