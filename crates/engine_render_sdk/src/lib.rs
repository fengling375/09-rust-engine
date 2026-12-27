use std::ffi::c_void;

use bytemuck::{Pod, Zeroable};
use engine_ipc::ExternalSlotDescriptor;
use engine_sdk::bevy_ecs;
use engine_sdk::bevy_ecs::prelude::Resource;
use engine_sdk::{PLUGIN_ABI_CANARY, PLUGIN_ABI_VERSION, StrSlice};
use glam::Vec3;
use slotmap::{SlotMap, new_key_type};
use wgpu::util::DeviceExt;

pub use bytemuck;
pub use glam;
pub use slotmap;
pub use wgpu;

/// Persistent 256 MB GPU resource pool size mandated by PoC-B Gate 3.
pub const VRAM_STREAMING_POOL_BYTES: u64 = 256 * 1024 * 1024;
pub const RENDER_COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
pub const RENDER_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

new_key_type! {
    pub struct GpuBufferKey;
}

/// Platform-neutral cross-process zero-copy GPU shared surface ring.
/// - Windows v1: DX12 `CreateSharedHandle` + `ID3D12Fence` -> DX11 `OpenSharedResourceByName` + `OpenSharedFence`
/// - Future macOS: `IOSurface`
/// - Future Linux: `DMA-BUF` + `sync_file`
pub trait SharedSurfaceRing: Send {
    fn size(&self) -> (u32, u32);
    fn generation(&self) -> u64;
    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> Result<(), String>;
    fn acquire_next_slot(
        &mut self,
    ) -> (&wgpu::Texture, &wgpu::TextureView, &wgpu::TextureView, u32);
    fn signal_after_submit(
        &mut self,
        device: &wgpu::Device,
        render_version: &str,
    ) -> Result<ExternalSlotDescriptor, String>;
    fn latest_descriptor(&self) -> Option<ExternalSlotDescriptor>;
    fn validation_error_count(&self, device: &wgpu::Device) -> u64;
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct CubeVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 3],
    pub uv: [f32; 2],
    pub joint_indices: [u32; 4],
    pub joint_weights: [f32; 4],
}

impl CubeVertex {
    pub const ATTRIBS: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x3,
        3 => Float32x2,
        4 => Uint32x4,
        5 => Float32x4,
    ];

    #[inline]
    pub const fn new_static(
        pos: [f32; 3],
        normal: [f32; 3],
        color: [f32; 3],
        uv: [f32; 2],
    ) -> Self {
        Self {
            pos,
            normal,
            color,
            uv,
            joint_indices: [0, 0, 0, 0],
            joint_weights: [1.0, 0.0, 0.0, 0.0],
        }
    }

    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<CubeVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBS,
        }
    }
}

pub const SHADOW_MAP_SIZE: u32 = 2048;
pub const CSM_CASCADES: usize = 3;
pub const MAX_SKIN_JOINTS: usize = 64;
const STUDIO_TEX_SIZE: u32 = 256;

/// Metadata for an uploaded static or skinned mesh stored inside Host's persistent `GpuResourcePool`.
#[derive(Debug, Clone, Copy)]
pub struct GpuMeshRecord {
    pub vb: GpuBufferKey,
    pub ib: GpuBufferKey,
    pub index_count: u32,
    pub index_format: wgpu::IndexFormat,
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub is_skinned: bool,
}

/// Persistent GPU VRAM pool owned by `L0 engine_host`.
/// Survives `plugin_render.dll` hot-reloads untouched (`creation_count` stays strictly `1`).
pub struct GpuResourcePool {
    buffers: SlotMap<GpuBufferKey, wgpu::Buffer>,
    meshes: Vec<GpuMeshRecord>,
    cube_vb: GpuBufferKey,
    cube_ib: GpuBufferKey,
    cube_index_count: u32,
    grid_vb: GpuBufferKey,
    grid_vertex_count: u32,
    gizmo_vb: GpuBufferKey,
    gizmo_vertex_count: u32,
    ground_vb: GpuBufferKey,
    ground_ib: GpuBufferKey,
    ground_index_count: u32,
    streaming_pool: GpuBufferKey,
    _shadow_map: wgpu::Texture,
    shadow_map_array_view: wgpu::TextureView,
    shadow_cascade_views: [wgpu::TextureView; CSM_CASCADES],
    shadow_sampler: wgpu::Sampler,
    _albedo_tex: wgpu::Texture,
    albedo_view: wgpu::TextureView,
    _mr_tex: wgpu::Texture,
    mr_view: wgpu::TextureView,
    material_sampler: wgpu::Sampler,
    _env_hdr_tex: wgpu::Texture,
    env_hdr_view: wgpu::TextureView,
    env_hdr_sampler: wgpu::Sampler,
    hdr_env_loaded: bool,
    texture_generation: u64,
    ktx2_texture_count: usize,
    total_vram_bytes: u64,
    creation_count: u64,
}

impl GpuResourcePool {
    #[inline(never)]
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let (verts, indices) = build_lit_cube_mesh();
        let grid_verts = build_floor_grid_lines();
        let gizmo_verts = build_gizmo_axis_mesh();
        let (ground_verts, ground_indices) = build_ground_plane_mesh();
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("host_persistent_cube_vb"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("host_persistent_cube_ib"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let grid_vb_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("host_persistent_floor_grid_vb"),
            contents: bytemuck::cast_slice(&grid_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let gizmo_vb_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("host_persistent_gizmo_vb"),
            contents: bytemuck::cast_slice(&gizmo_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ground_vb_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("host_persistent_ground_vb"),
            contents: bytemuck::cast_slice(&ground_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ground_ib_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("host_persistent_ground_ib"),
            contents: bytemuck::cast_slice(&ground_indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        // Gate 3: Host owns ~256 MB persistent VRAM pool in SlotMap.
        let streaming = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("host_persistent_256mb_vram_pool"),
            size: VRAM_STREAMING_POOL_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let shadow_map = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("host_csm_shadow_map_array"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: CSM_CASCADES as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: RENDER_DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let shadow_map_array_view = shadow_map.create_view(&wgpu::TextureViewDescriptor {
            label: Some("host_csm_shadow_array_view"),
            format: Some(RENDER_DEPTH_FORMAT),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            aspect: wgpu::TextureAspect::All,
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: 0,
            array_layer_count: Some(CSM_CASCADES as u32),
            ..Default::default()
        });
        let shadow_cascade_views = std::array::from_fn(|layer| {
            shadow_map.create_view(&wgpu::TextureViewDescriptor {
                label: Some("host_csm_shadow_cascade_view"),
                format: Some(RENDER_DEPTH_FORMAT),
                dimension: Some(wgpu::TextureViewDimension::D2),
                aspect: wgpu::TextureAspect::All,
                base_mip_level: 0,
                mip_level_count: Some(1),
                base_array_layer: layer as u32,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("host_shadow_compare_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let albedo_bytes = build_studio_albedo_rgba8(STUDIO_TEX_SIZE);
        let albedo_tex = upload_rgba8_texture(
            device,
            queue,
            "host_studio_albedo_tex",
            STUDIO_TEX_SIZE,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &albedo_bytes,
        );
        let albedo_view = albedo_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mr_bytes = build_studio_mr_rgba8(STUDIO_TEX_SIZE);
        let mr_tex = upload_rgba8_texture(
            device,
            queue,
            "host_studio_mr_tex",
            STUDIO_TEX_SIZE,
            wgpu::TextureFormat::Rgba8Unorm,
            &mr_bytes,
        );
        let mr_view = mr_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let material_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("host_material_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        // Default 4x2 neutral Rgba16Float fallback environment texture (replaced in-place by `.hdr`).
        let mut default_hdr_bytes = Vec::with_capacity(4 * 2 * 8);
        for _ in 0..(4 * 2) {
            // (0.12, 0.16, 0.22, 1.0) in f16
            default_hdr_bytes.extend_from_slice(&0x3000_u16.to_le_bytes());
            default_hdr_bytes.extend_from_slice(&0x3133_u16.to_le_bytes());
            default_hdr_bytes.extend_from_slice(&0x330A_u16.to_le_bytes());
            default_hdr_bytes.extend_from_slice(&0x3C00_u16.to_le_bytes());
        }
        let env_hdr_tex = upload_rgba16f_texture_2d(
            device,
            queue,
            "host_default_env_hdr_tex",
            4,
            2,
            &default_hdr_bytes,
        );
        let env_hdr_view = env_hdr_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let env_hdr_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("host_env_hdr_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let mesh_bytes = (std::mem::size_of_val(verts.as_slice())
            + std::mem::size_of_val(indices.as_slice())) as u64;
        let grid_bytes = std::mem::size_of_val(grid_verts.as_slice()) as u64;
        let gizmo_bytes = std::mem::size_of_val(gizmo_verts.as_slice()) as u64;
        let ground_bytes = (std::mem::size_of_val(ground_verts.as_slice())
            + std::mem::size_of_val(ground_indices.as_slice())) as u64;

        let mut buffers = SlotMap::with_key();
        let cube_vb = buffers.insert(vb);
        let cube_ib = buffers.insert(ib);
        let grid_vb = buffers.insert(grid_vb_buf);
        let gizmo_vb = buffers.insert(gizmo_vb_buf);
        let ground_vb = buffers.insert(ground_vb_buf);
        let ground_ib = buffers.insert(ground_ib_buf);
        let streaming_pool = buffers.insert(streaming);

        Self {
            buffers,
            meshes: Vec::new(),
            cube_vb,
            cube_ib,
            cube_index_count: indices.len() as u32,
            grid_vb,
            grid_vertex_count: grid_verts.len() as u32,
            gizmo_vb,
            gizmo_vertex_count: gizmo_verts.len() as u32,
            ground_vb,
            ground_ib,
            ground_index_count: ground_indices.len() as u32,
            streaming_pool,
            _shadow_map: shadow_map,
            shadow_map_array_view,
            shadow_cascade_views,
            shadow_sampler,
            _albedo_tex: albedo_tex,
            albedo_view,
            _mr_tex: mr_tex,
            mr_view,
            material_sampler,
            _env_hdr_tex: env_hdr_tex,
            env_hdr_view,
            env_hdr_sampler,
            hdr_env_loaded: false,
            texture_generation: 0,
            ktx2_texture_count: 0,
            total_vram_bytes: VRAM_STREAMING_POOL_BYTES + mesh_bytes + grid_bytes + gizmo_bytes + ground_bytes,
            creation_count: 1,
        }
    }

    /// Replaces the active PBR Albedo + MetallicRoughness textures in-place WITHOUT incrementing `creation_count`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn replace_material_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        albedo_w: u32,
        albedo_h: u32,
        albedo_rgba: &[u8],
        albedo_srgb: bool,
        mr_w: u32,
        mr_h: u32,
        mr_rgba: &[u8],
    ) {
        let albedo_fmt = if albedo_srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let albedo_tex = upload_rgba8_texture_2d(
            device,
            queue,
            "host_ktx2_albedo_tex",
            albedo_w,
            albedo_h,
            albedo_fmt,
            albedo_rgba,
        );
        let albedo_view = albedo_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mr_tex = upload_rgba8_texture_2d(
            device,
            queue,
            "host_ktx2_mr_tex",
            mr_w,
            mr_h,
            wgpu::TextureFormat::Rgba8Unorm,
            mr_rgba,
        );
        let mr_view = mr_tex.create_view(&wgpu::TextureViewDescriptor::default());

        self._albedo_tex = albedo_tex;
        self.albedo_view = albedo_view;
        self._mr_tex = mr_tex;
        self.mr_view = mr_view;
        self.texture_generation = self.texture_generation.wrapping_add(1);
        self.ktx2_texture_count = 2;
    }

    /// Replaces the active equirectangular HDR environment texture (`Rgba16Float`) in-place
    /// WITHOUT incrementing `creation_count`.
    #[inline(never)]
    pub fn replace_env_hdr_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba16f_bytes: &[u8],
    ) {
        let env_hdr_tex = upload_rgba16f_texture_2d(
            device,
            queue,
            "host_env_hdr_tex",
            width,
            height,
            rgba16f_bytes,
        );
        let env_hdr_view = env_hdr_tex.create_view(&wgpu::TextureViewDescriptor::default());
        self._env_hdr_tex = env_hdr_tex;
        self.env_hdr_view = env_hdr_view;
        self.hdr_env_loaded = true;
        self.texture_generation = self.texture_generation.wrapping_add(1);
    }

    /// Uploads a static mesh into the existing Host `SlotMap` pool WITHOUT incrementing `creation_count`.
    /// Returns a 1-based mesh handle (`0` means no mesh).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn insert_mesh_buffers(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        vertices: &[CubeVertex],
        indices: &[u32],
        base_color: [f32; 3],
        metallic: f32,
        roughness: f32,
    ) -> u32 {
        self.insert_mesh_buffers_inner(
            device,
            label,
            vertices,
            indices,
            base_color,
            metallic,
            roughness,
            false,
        )
    }

    /// Uploads a skinned mesh into the existing Host `SlotMap` pool WITHOUT incrementing `creation_count`.
    /// Returns a 1-based mesh handle (`0` means no mesh).
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn insert_skinned_mesh_buffers(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        vertices: &[CubeVertex],
        indices: &[u32],
        base_color: [f32; 3],
        metallic: f32,
        roughness: f32,
    ) -> u32 {
        self.insert_mesh_buffers_inner(
            device,
            label,
            vertices,
            indices,
            base_color,
            metallic,
            roughness,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_mesh_buffers_inner(
        &mut self,
        device: &wgpu::Device,
        label: &str,
        vertices: &[CubeVertex],
        indices: &[u32],
        base_color: [f32; 3],
        metallic: f32,
        roughness: f32,
        is_skinned: bool,
    ) -> u32 {
        let vb_label = format!("{label}_vb");
        let ib_label = format!("{label}_ib");
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&vb_label),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&ib_label),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let added_bytes = (std::mem::size_of_val(vertices) + std::mem::size_of_val(indices)) as u64;
        self.total_vram_bytes += added_bytes;
        let vb_key = self.buffers.insert(vb);
        let ib_key = self.buffers.insert(ib);
        self.meshes.push(GpuMeshRecord {
            vb: vb_key,
            ib: ib_key,
            index_count: indices.len() as u32,
            index_format: wgpu::IndexFormat::Uint32,
            base_color,
            metallic,
            roughness,
            is_skinned,
        });
        self.meshes.len() as u32
    }

    #[inline(never)]
    pub fn get_mesh(&self, mesh_id: u32) -> Option<GpuMeshRecord> {
        let idx = mesh_id.checked_sub(1)? as usize;
        self.meshes.get(idx).copied()
    }

    #[inline(never)]
    pub fn uploaded_mesh_count(&self) -> usize {
        self.meshes.len()
    }

    #[inline(never)]
    pub fn get_buffer(&self, key: GpuBufferKey) -> Option<&wgpu::Buffer> {
        self.buffers.get(key)
    }

    #[inline(never)]
    pub fn cube_vertex_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.cube_vb]
    }

    #[inline(never)]
    pub fn cube_index_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.cube_ib]
    }

    #[inline(never)]
    pub fn grid_vertex_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.grid_vb]
    }

    #[inline(never)]
    pub fn grid_vertex_count(&self) -> u32 {
        self.grid_vertex_count
    }

    #[inline(never)]
    pub fn gizmo_vertex_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.gizmo_vb]
    }

    #[inline(never)]
    pub fn gizmo_vertex_count(&self) -> u32 {
        self.gizmo_vertex_count
    }

    #[inline(never)]
    pub fn ground_vertex_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.ground_vb]
    }

    #[inline(never)]
    pub fn ground_index_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.ground_ib]
    }

    #[inline(never)]
    pub fn ground_index_count(&self) -> u32 {
        self.ground_index_count
    }

    #[inline(never)]
    pub fn shadow_map_view(&self) -> &wgpu::TextureView {
        &self.shadow_map_array_view
    }

    #[inline(never)]
    pub fn shadow_map_array_view(&self) -> &wgpu::TextureView {
        &self.shadow_map_array_view
    }

    #[inline(never)]
    pub fn shadow_cascade_view(&self, cascade_index: usize) -> &wgpu::TextureView {
        &self.shadow_cascade_views[cascade_index.min(CSM_CASCADES - 1)]
    }

    #[inline(never)]
    pub fn shadow_sampler(&self) -> &wgpu::Sampler {
        &self.shadow_sampler
    }

    #[inline(never)]
    pub fn shadow_map_size(&self) -> u32 {
        SHADOW_MAP_SIZE
    }

    #[inline(never)]
    pub fn albedo_view(&self) -> &wgpu::TextureView {
        &self.albedo_view
    }

    #[inline(never)]
    pub fn mr_view(&self) -> &wgpu::TextureView {
        &self.mr_view
    }

    #[inline(never)]
    pub fn material_sampler(&self) -> &wgpu::Sampler {
        &self.material_sampler
    }

    #[inline(never)]
    pub fn env_hdr_view(&self) -> &wgpu::TextureView {
        &self.env_hdr_view
    }

    #[inline(never)]
    pub fn env_hdr_sampler(&self) -> &wgpu::Sampler {
        &self.env_hdr_sampler
    }

    #[inline(never)]
    pub fn hdr_env_loaded(&self) -> bool {
        self.hdr_env_loaded
    }

    #[inline(never)]
    pub fn texture_count(&self) -> usize {
        if self.hdr_env_loaded { 3 } else { 2 }
    }

    #[inline(never)]
    pub fn texture_generation(&self) -> u64 {
        self.texture_generation
    }

    #[inline(never)]
    pub fn ktx2_texture_count(&self) -> usize {
        self.ktx2_texture_count
    }

    #[inline(never)]
    pub fn streaming_pool_buffer(&self) -> &wgpu::Buffer {
        &self.buffers[self.streaming_pool]
    }

    #[inline(never)]
    pub fn cube_index_count(&self) -> u32 {
        self.cube_index_count
    }

    #[inline(never)]
    pub fn total_vram_bytes(&self) -> u64 {
        self.total_vram_bytes
    }

    #[inline(never)]
    pub fn creation_count(&self) -> u64 {
        self.creation_count
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SceneRenderParams {
    pub hero_translation: [f32; 3],
    pub hero_rotation_rad: [f32; 3],
    pub hero_scale: [f32; 3],
    pub hero_visible: bool,
    pub hero_base_color: [f32; 3],
    pub hero_metallic: f32,
    pub hero_roughness: f32,
    pub grid_translation: [f32; 3],
    pub grid_scale: [f32; 3],
    pub grid_visible: bool,
    pub turntable_offset_rad: f32,
    pub sun_direction_forward: [f32; 3],
    pub sun_visible: bool,
    pub extra_mesh_id: u32,
    pub extra_translation: [f32; 3],
    pub extra_rotation_rad: [f32; 3],
    pub extra_scale: [f32; 3],
    pub extra_visible: bool,
    pub extra_base_color: [f32; 3],
    pub extra_metallic: f32,
    pub extra_roughness: f32,
    pub extra_material_override: bool,
    pub gizmo_visible: bool,
    pub gizmo_origin: [f32; 3],
    pub gizmo_active_axis: u32,
    pub debug_overlay_enabled: bool,
    pub selected_box_visible: bool,
    pub selected_box_center: [f32; 3],
    pub selected_box_rotation_rad: [f32; 3],
    pub selected_box_scale: [f32; 3],
    pub exposure: f32,
    pub bloom_intensity: f32,
    pub vignette_strength: f32,
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub fxaa_enabled: bool,
    pub ibl_intensity: f32,
    pub env_hdr_active: bool,
}

impl Default for SceneRenderParams {
    fn default() -> Self {
        Self {
            hero_translation: [0.0, 0.0, 0.0],
            hero_rotation_rad: [0.0, 0.0, 0.0],
            hero_scale: [1.0, 1.0, 1.0],
            hero_visible: false,
            hero_base_color: [0.78, 0.80, 0.84],
            hero_metallic: 0.18,
            hero_roughness: 0.38,
            grid_translation: [0.0, 0.0, 0.0],
            grid_scale: [1.0, 1.0, 1.0],
            grid_visible: true,
            turntable_offset_rad: 0.0,
            sun_direction_forward: [-0.45, -0.82, -0.52],
            sun_visible: true,
            extra_mesh_id: 0,
            extra_translation: [2.15, 0.95, -0.35],
            extra_rotation_rad: [0.0, 0.0, 0.0],
            extra_scale: [0.72, 0.72, 0.72],
            extra_visible: false,
            extra_base_color: [0.88, 0.56, 0.24],
            extra_metallic: 0.55,
            extra_roughness: 0.26,
            extra_material_override: false,
            gizmo_visible: false,
            gizmo_origin: [0.0, 0.0, 0.0],
            gizmo_active_axis: 0,
            debug_overlay_enabled: true,
            selected_box_visible: false,
            selected_box_center: [0.0, 0.0, 0.0],
            selected_box_rotation_rad: [0.0, 0.0, 0.0],
            selected_box_scale: [1.0, 1.0, 1.0],
            exposure: 1.05,
            bloom_intensity: 0.14,
            vignette_strength: 0.10,
            fog_density: 0.005,
            fog_color: [0.54, 0.66, 0.78],
            fxaa_enabled: true,
            ibl_intensity: 1.15,
            env_hdr_active: false,
        }
    }
}

/// Interactive camera & viewport input state controlled via IPC from `editor_gpui`.
#[derive(Resource, Debug, Clone)]
pub struct CameraState {
    pub position: Vec3,
    pub orbit_target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub rotation_angle: f32,
    pub active_keys_mask: u32,
    pub left_clicks_received: u64,
    pub last_click_uv: [f32; 2],
}

impl Default for CameraState {
    fn default() -> Self {
        // Standard UE5 / Unity / Godot 3/4 lit perspective framing looking at origin
        Self {
            position: Vec3::new(4.8, 3.4, 6.4),
            orbit_target: Vec3::new(0.0, 0.5, 0.0),
            yaw: -0.6435,
            pitch: -0.35,
            rotation_angle: 0.0,
            active_keys_mask: 0,
            left_clicks_received: 0,
            last_click_uv: [0.5, 0.5],
        }
    }
}

impl CameraState {
    #[inline(never)]
    pub fn step(&mut self, dt: f32) {
        self.rotation_angle = (self.rotation_angle + dt * 0.9) % std::f32::consts::TAU;
        let speed = 3.2 * dt;
        let forward = Vec3::new(self.yaw.sin(), 0.0, -self.yaw.cos());
        let right = Vec3::new(self.yaw.cos(), 0.0, self.yaw.sin());
        let mut delta = Vec3::ZERO;
        if self.active_keys_mask & engine_ipc::KEY_W != 0 {
            delta += forward * speed;
        }
        if self.active_keys_mask & engine_ipc::KEY_S != 0 {
            delta -= forward * speed;
        }
        if self.active_keys_mask & engine_ipc::KEY_D != 0 {
            delta += right * speed;
        }
        if self.active_keys_mask & engine_ipc::KEY_A != 0 {
            delta -= right * speed;
        }
        if delta.length_squared() > 0.0 {
            self.position += delta;
            self.orbit_target += delta;
        }
    }

    #[inline(never)]
    pub fn focus_on(&mut self, target: Vec3, distance: f32) {
        self.orbit_target = target;
        let fwd = Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            -self.yaw.cos() * self.pitch.cos(),
        )
        .normalize_or_zero();
        let dist = distance.clamp(2.2, 30.0);
        self.position = target - fwd * dist;
    }

    #[inline(never)]
    pub fn apply_preset(&mut self, preset: &str) {
        let target = self.orbit_target;
        let dist = (self.position - target).length().clamp(4.0, 20.0);
        match preset {
            "top" => {
                self.yaw = 0.0;
                self.pitch = -1.48;
                let fwd = Vec3::new(0.0, self.pitch.sin(), -self.pitch.cos()).normalize_or_zero();
                self.position = target - fwd * dist;
            }
            "front" => {
                self.yaw = 0.0;
                self.pitch = -0.05;
                let fwd = Vec3::new(0.0, self.pitch.sin(), -self.pitch.cos()).normalize_or_zero();
                self.position = target - fwd * dist;
            }
            "right" => {
                self.yaw = -std::f32::consts::FRAC_PI_2;
                self.pitch = -0.05;
                let fwd = Vec3::new(
                    self.yaw.sin() * self.pitch.cos(),
                    self.pitch.sin(),
                    -self.yaw.cos() * self.pitch.cos(),
                )
                .normalize_or_zero();
                self.position = target - fwd * dist;
            }
            _ => {
                *self = Self::default();
            }
        }
    }

    #[inline(never)]
    pub fn apply_orbit_pan_zoom(
        &mut self,
        orbit_yaw: f32,
        orbit_pitch: f32,
        pan_right: f32,
        pan_up: f32,
        zoom_delta: f32,
    ) {
        if ![orbit_yaw, orbit_pitch, pan_right, pan_up, zoom_delta]
            .iter()
            .all(|v| v.is_finite())
        {
            return;
        }
        let forward = Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            -self.yaw.cos() * self.pitch.cos(),
        )
        .normalize_or_zero();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();

        if orbit_yaw.abs() > 1e-6 || orbit_pitch.abs() > 1e-6 {
            let focus = self.orbit_target;
            let dist = (self.position - focus).length().clamp(1.2, 60.0);
            self.yaw += orbit_yaw;
            self.pitch = (self.pitch + orbit_pitch).clamp(-1.48, 1.48);
            let new_fwd = Vec3::new(
                self.yaw.sin() * self.pitch.cos(),
                self.pitch.sin(),
                -self.yaw.cos() * self.pitch.cos(),
            )
            .normalize_or_zero();
            self.position = focus - new_fwd * dist;
        }

        if pan_right.abs() > 1e-6 || pan_up.abs() > 1e-6 {
            let shift = right * pan_right + up * pan_up;
            self.position += shift;
            self.orbit_target += shift;
        }

        if zoom_delta.abs() > 1e-6 {
            let to_target = self.orbit_target - self.position;
            let cur_dist = to_target.length();
            if cur_dist - zoom_delta >= 0.8 {
                self.position += forward * zoom_delta;
            }
        }
    }
}

pub const MAX_POINT_LIGHTS: usize = 8;

/// Dynamic point light passed from `engine_host` to `plugin_render` (up to `MAX_POINT_LIGHTS`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PointLightData {
    pub position: [f32; 3],
    pub range: f32,
    pub color: [f32; 3],
    pub intensity: f32,
}

/// Dynamic renderable scene instance passed from `engine_host` to `plugin_render`.
/// `mesh_id == 0` selects the built-in lit cube; `mesh_id > 0` indexes `GpuResourcePool::get_mesh`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DynamicRenderInstance {
    pub mesh_id: u32,
    pub translation: [f32; 3],
    pub rotation_rad: [f32; 3],
    pub scale: [f32; 3],
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub cast_shadows: bool,
}

/// Per-frame render invocation context handed from `engine_host` to `plugin_render`.
pub struct RenderFrameContext<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub color_view: &'a wgpu::TextureView,
    pub depth_view: &'a wgpu::TextureView,
    pub color_format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    pub gpu_pool: &'a GpuResourcePool,
    pub camera: &'a CameraState,
    pub scene_params: SceneRenderParams,
    pub dynamic_instances: &'a [DynamicRenderInstance],
    pub point_lights: &'a [PointLightData],
    pub skin_matrices: &'a [[[f32; 4]; 4]],
    pub tick: u64,
    pub elapsed_secs: f32,
}

/// C-unwind vtable exported by `plugin_render.dll` (`L1` hot-reloadable render plugin).
#[repr(C)]
pub struct RenderPluginVTable {
    pub abi_version: u32,
    pub abi_canary: u64,
    pub sdk_id: extern "C-unwind" fn() -> StrSlice,
    pub name: extern "C-unwind" fn() -> StrSlice,
    pub render_version: extern "C-unwind" fn() -> StrSlice,
    pub vtable_probe: extern "C-unwind" fn(u64) -> u64,
    pub create_state: extern "C-unwind" fn(&wgpu::Device, wgpu::TextureFormat) -> *mut c_void,
    pub render_frame: extern "C-unwind" fn(*mut c_void, &mut RenderFrameContext<'_>),
    pub destroy_state: extern "C-unwind" fn(*mut c_void),
}

pub type RenderPluginEntryFn = unsafe extern "C-unwind" fn() -> RenderPluginVTable;

impl RenderPluginVTable {
    pub fn expected_abi() -> (u32, u64) {
        (PLUGIN_ABI_VERSION, PLUGIN_ABI_CANARY)
    }
}

fn build_lit_cube_mesh() -> (Vec<CubeVertex>, Vec<u16>) {
    let faces: [([f32; 3], [[f32; 3]; 4], [f32; 3]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [[-1.0, -1.0, 1.0], [1.0, -1.0, 1.0], [1.0, 1.0, 1.0], [-1.0, 1.0, 1.0]],
            [0.18, 0.78, 0.96],
        ),
        (
            [0.0, 0.0, -1.0],
            [[1.0, -1.0, -1.0], [-1.0, -1.0, -1.0], [-1.0, 1.0, -1.0], [1.0, 1.0, -1.0]],
            [0.98, 0.68, 0.22],
        ),
        (
            [1.0, 0.0, 0.0],
            [[1.0, -1.0, 1.0], [1.0, -1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 1.0, 1.0]],
            [0.95, 0.34, 0.42],
        ),
        (
            [-1.0, 0.0, 0.0],
            [[-1.0, -1.0, -1.0], [-1.0, -1.0, 1.0], [-1.0, 1.0, 1.0], [-1.0, 1.0, -1.0]],
            [0.24, 0.85, 0.56],
        ),
        (
            [0.0, 1.0, 0.0],
            [[-1.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, -1.0], [-1.0, 1.0, -1.0]],
            [0.92, 0.95, 0.99],
        ),
        (
            [0.0, -1.0, 0.0],
            [[-1.0, -1.0, -1.0], [1.0, -1.0, -1.0], [1.0, -1.0, 1.0], [-1.0, -1.0, 1.0]],
            [0.45, 0.40, 0.92],
        ),
    ];

    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    let face_uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    for (face_idx, (normal, corners, color)) in faces.iter().enumerate() {
        let base = (face_idx * 4) as u16;
        for (corner_idx, pos) in corners.iter().enumerate() {
            vertices.push(CubeVertex::new_static(
                *pos,
                *normal,
                *color,
                face_uvs[corner_idx],
            ));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

fn build_ground_plane_mesh() -> (Vec<CubeVertex>, Vec<u16>) {
    let extent = 5.0_f32;
    let y = -0.004_f32;
    let normal = [0.0, 1.0, 0.0];
    let color = [0.85, 0.87, 0.90];
    let vertices = vec![
        CubeVertex::new_static([-extent, y, extent], normal, color, [0.0, 1.0]),
        CubeVertex::new_static([extent, y, extent], normal, color, [1.0, 1.0]),
        CubeVertex::new_static([extent, y, -extent], normal, color, [1.0, 0.0]),
        CubeVertex::new_static([-extent, y, -extent], normal, color, [0.0, 0.0]),
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    (vertices, indices)
}

fn upload_rgba8_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u32,
    format: wgpu::TextureFormat,
    data: &[u8],
) -> wgpu::Texture {
    upload_rgba8_texture_2d(device, queue, label, size, size, format, data)
}

fn upload_rgba8_texture_2d(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    data: &[u8],
) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * width),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    tex
}

fn upload_rgba16f_texture_2d(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    data: &[u8],
) -> wgpu::Texture {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8 * width),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    tex
}

fn hash2d(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393).wrapping_add(y.wrapping_mul(668_265_263));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xFFFF) as f32 / 65535.0
}

fn build_studio_albedo_rgba8(size: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let tile = size / 4;
    for y in 0..size {
        for x in 0..size {
            let checker = ((x / tile) + (y / tile)) % 2 == 0;
            let seam = (x % tile == 0) || (y % tile == 0);
            let brush = (hash2d(x / 2, y) - 0.5) * 0.04;
            let grain = (hash2d(x, y) - 0.5) * 0.025;
            let base = if seam {
                0.76
            } else if checker {
                0.96
            } else {
                0.86
            };
            let v = (base + brush + grain).clamp(0.0, 1.0);
            let r = (v * 255.0) as u8;
            let g = ((v * 0.995).clamp(0.0, 1.0) * 255.0) as u8;
            let b = ((v * 0.985).clamp(0.0, 1.0) * 255.0) as u8;
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
    out
}

fn build_studio_mr_rgba8(size: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let tile = size / 4;
    for y in 0..size {
        for x in 0..size {
            let checker = ((x / tile) + (y / tile)) % 2 == 0;
            let seam = (x % tile == 0) || (y % tile == 0);
            let micro = (hash2d(x / 2, y / 2) - 0.5) * 0.08;
            let rough = if seam {
                0.95
            } else if checker {
                0.68
            } else {
                0.82
            };
            let g = ((rough + micro).clamp(0.2, 1.0) * 255.0) as u8;
            let ao = if seam { 215 } else { 255 };
            out.extend_from_slice(&[ao, g, 0, 255]);
        }
    }
    out
}

fn build_floor_grid_lines() -> Vec<CubeVertex> {
    let half_steps: i32 = 24;
    let step = 0.5_f32;
    let extent = (half_steps as f32) * step;
    let normal = [0.0, 1.0, 0.0];
    let mut verts = Vec::with_capacity(((half_steps * 2 + 1) as usize) * 4);

    for i in -half_steps..=half_steps {
        let coord = (i as f32) * step;
        let is_center = i == 0;
        let is_major = i % 2 == 0;

        // Line parallel to X axis at z = coord (center Z=0 line is the X axis -> crisp red)
        let x_line_color = if is_center {
            [0.86, 0.28, 0.28]
        } else if is_major {
            [0.34, 0.37, 0.42]
        } else {
            [0.23, 0.25, 0.29]
        };
        verts.push(CubeVertex::new_static([-extent, 0.0, coord], normal, x_line_color, [0.0, 0.0]));
        verts.push(CubeVertex::new_static([extent, 0.0, coord], normal, x_line_color, [0.0, 0.0]));

        // Line parallel to Z axis at x = coord (center X=0 line is the Z axis -> crisp blue)
        let z_line_color = if is_center {
            [0.28, 0.56, 0.92]
        } else if is_major {
            [0.34, 0.37, 0.42]
        } else {
            [0.23, 0.25, 0.29]
        };
        verts.push(CubeVertex::new_static([coord, 0.0, -extent], normal, z_line_color, [0.0, 0.0]));
        verts.push(CubeVertex::new_static([coord, 0.0, extent], normal, z_line_color, [0.0, 0.0]));
    }

    verts
}

/// Solid, screen-constant 3D Transform Gizmo (local tip length = 1.35 gizmo units,
/// scaled by the caller's `gizmo_scale`). 8-sided solid cylinder shafts with 12-sided
/// solid cone arrowheads (subtle top/side shading for 3D volume) for X (red), Y (green),
/// Z (blue) around a neutral pivot octahedron.
/// Triangle list: rendered by `plugin_render`'s depth-tested solid gizmo pipeline.
fn build_gizmo_axis_mesh() -> Vec<CubeVertex> {
    const TIP: f32 = 1.35;
    const HEAD_BASE: f32 = 1.08;
    const HEAD_RADIUS: f32 = 0.088;
    const SHAFT_RADIUS: f32 = 0.024;
    const PIVOT_RADIUS: f32 = 0.056;
    const SHAFT_SEGS: usize = 8;
    const CONE_SEGS: usize = 12;
    // Display-encoded (sRGB) axis colors matching UE/Blender conventions; overlay pass
    // writes straight to SDR target after tonemapping.
    let red = [0.96, 0.28, 0.28];
    let green = [0.26, 0.88, 0.42];
    let blue = [0.24, 0.60, 1.00];
    let neutral = [0.92, 0.93, 0.96];
    let normal = [0.0, 1.0, 0.0];

    fn point(dir: [f32; 3], u: [f32; 3], v: [f32; 3], d: f32, ou: f32, ov: f32) -> [f32; 3] {
        [
            dir[0] * d + u[0] * ou + v[0] * ov,
            dir[1] * d + u[1] * ou + v[1] * ov,
            dir[2] * d + u[2] * ou + v[2] * ov,
        ]
    }
    fn shade(color: [f32; 3], factor: f32) -> [f32; 3] {
        [
            (color[0] * factor).clamp(0.0, 1.0),
            (color[1] * factor).clamp(0.0, 1.0),
            (color[2] * factor).clamp(0.0, 1.0),
        ]
    }
    fn tri(
        verts: &mut Vec<CubeVertex>,
        a: [f32; 3],
        b: [f32; 3],
        c: [f32; 3],
        color: [f32; 3],
        normal: [f32; 3],
    ) {
        for pos in [a, b, c] {
            verts.push(CubeVertex::new_static(pos, normal, color, [0.0, 0.0]));
        }
    }
    fn quad(
        verts: &mut Vec<CubeVertex>,
        a: [f32; 3],
        b: [f32; 3],
        c: [f32; 3],
        d: [f32; 3],
        color: [f32; 3],
        normal: [f32; 3],
    ) {
        tri(verts, a, b, c, color, normal);
        tri(verts, a, c, d, color, normal);
    }

    let mut verts = Vec::with_capacity(420);
    let axes = [
        ([1.0_f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], red),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], green),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], blue),
    ];
    for (dir, u, v, color) in axes {
        // 8-sided solid cylinder shaft with directional pseudo-shading for crisp 3D depth.
        for i in 0..SHAFT_SEGS {
            let a0 = (i as f32 / SHAFT_SEGS as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / SHAFT_SEGS as f32) * std::f32::consts::TAU;
            let mid = 0.5 * (a0 + a1);
            let k = 0.82 + 0.18 * (mid.cos() * 0.6 + mid.sin() * 0.4);
            let c = shade(color, k);
            let p0_start = point(dir, u, v, PIVOT_RADIUS * 0.6, SHAFT_RADIUS * a0.cos(), SHAFT_RADIUS * a0.sin());
            let p1_start = point(dir, u, v, PIVOT_RADIUS * 0.6, SHAFT_RADIUS * a1.cos(), SHAFT_RADIUS * a1.sin());
            let p0_end = point(dir, u, v, HEAD_BASE, SHAFT_RADIUS * a0.cos(), SHAFT_RADIUS * a0.sin());
            let p1_end = point(dir, u, v, HEAD_BASE, SHAFT_RADIUS * a1.cos(), SHAFT_RADIUS * a1.sin());
            quad(&mut verts, p0_start, p1_start, p1_end, p0_end, c, normal);
        }

        // 12-sided solid cone arrowhead + base cap.
        let apex = point(dir, u, v, TIP, 0.0, 0.0);
        let base_center = point(dir, u, v, HEAD_BASE, 0.0, 0.0);
        let cap_color = shade(color, 0.68);
        for i in 0..CONE_SEGS {
            let a0 = (i as f32 / CONE_SEGS as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / CONE_SEGS as f32) * std::f32::consts::TAU;
            let mid = 0.5 * (a0 + a1);
            let k = 0.80 + 0.24 * (mid.cos() * 0.6 + mid.sin() * 0.4);
            let side_color = shade(color, k);
            let b0 = point(dir, u, v, HEAD_BASE, HEAD_RADIUS * a0.cos(), HEAD_RADIUS * a0.sin());
            let b1 = point(dir, u, v, HEAD_BASE, HEAD_RADIUS * a1.cos(), HEAD_RADIUS * a1.sin());
            tri(&mut verts, b0, b1, apex, side_color, normal);
            tri(&mut verts, base_center, b1, b0, cap_color, normal);
        }
    }

    // Neutral center pivot octahedron with subtle top/bottom shading.
    let p = PIVOT_RADIUS;
    let px = [p, 0.0, 0.0];
    let nx = [-p, 0.0, 0.0];
    let py = [0.0, p, 0.0];
    let ny = [0.0, -p, 0.0];
    let pz = [0.0, 0.0, p];
    let nz = [0.0, 0.0, -p];
    for (top, ring, shade_k) in [
        (py, [px, pz, nx, nz], 1.00_f32),
        (ny, [px, nz, nx, pz], 0.72_f32),
    ] {
        let col = shade(neutral, shade_k);
        for i in 0..4 {
            tri(&mut verts, top, ring[i], ring[(i + 1) % 4], col, normal);
        }
    }
    verts
}
