mod render_stages;

use std::ffi::c_void;

use engine_render_sdk::glam::{EulerRot, Mat4, Quat, Vec3};
use engine_render_sdk::wgpu;
use engine_render_sdk::{RenderFrameContext, RenderPluginVTable};
use engine_sdk::{PLUGIN_ABI_CANARY, PLUGIN_ABI_VERSION, SDK_ID, StrSlice, default_vtable_probe};
use render_stages::{
    ExtractedDrawItem, MeshBinding, RenderResources, SceneExtractInput, execute_render_pass,
    extract_scene, prepare_frame, queue_draws,
};

#[cfg(not(feature = "shader_v2"))]
pub const RENDER_VERSION: &str = "render_v1";
#[cfg(feature = "shader_v2")]
pub const RENDER_VERSION: &str = "render_v2";

struct RenderPluginState {
    resources: RenderResources,
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_render")
}

#[inline(never)]
extern "C-unwind" fn render_version() -> StrSlice {
    StrSlice::from_str(RENDER_VERSION)
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn create_state(
    device: &wgpu::Device,
    color_format: wgpu::TextureFormat,
) -> *mut c_void {
    let resources = RenderResources::new(device, color_format);
    println!(
        "[plugin_render {RENDER_VERSION}] PBR + grid pipelines created (0 host VRAM reallocated)"
    );
    Box::into_raw(Box::new(RenderPluginState { resources })) as *mut c_void
}

#[inline(never)]
extern "C-unwind" fn render_frame(state_ptr: *mut c_void, ctx: &mut RenderFrameContext<'_>) {
    if state_ptr.is_null() {
        return;
    }
    let state = unsafe { &mut *(state_ptr as *mut RenderPluginState) };
    let aspect = (ctx.width.max(1) as f32) / (ctx.height.max(1) as f32);
    let sp = &ctx.scene_params;
    let mut gltf_items = Vec::new();
    if sp.extra_visible
        && sp.extra_mesh_id != 0
        && let Some(rec) = ctx.gpu_pool.get_mesh(sp.extra_mesh_id)
    {
        let rot = Quat::from_euler(
            EulerRot::YXZ,
            sp.extra_rotation_rad[1],
            sp.extra_rotation_rad[0],
            sp.extra_rotation_rad[2],
        );
        let (base_color, metallic, roughness) = if sp.extra_material_override {
            (sp.extra_base_color, sp.extra_metallic, sp.extra_roughness)
        } else {
            (rec.base_color, rec.metallic, rec.roughness)
        };
        gltf_items.push(ExtractedDrawItem {
            mesh: MeshBinding::PoolBuffers {
                vertex: rec.vb,
                index: Some(rec.ib),
                vertex_count: 0,
                index_count: rec.index_count,
                index_format: rec.index_format,
            },
            model: Mat4::from_scale_rotation_translation(
                Vec3::from_array(sp.extra_scale),
                rot,
                Vec3::from_array(sp.extra_translation),
            ),
            base_color,
            metallic,
            roughness,
            ao: 1.0,
            tex_blend: 0.14,
            uv_scale: 2.0,
            cast_shadows: true,
            is_skinned: rec.is_skinned,
        });
    }

    for inst in ctx.dynamic_instances {
        let (mesh, is_skinned) = if inst.mesh_id == 0 {
            (MeshBinding::BuiltinCube, false)
        } else if let Some(rec) = ctx.gpu_pool.get_mesh(inst.mesh_id) {
            (
                MeshBinding::PoolBuffers {
                    vertex: rec.vb,
                    index: Some(rec.ib),
                    vertex_count: 0,
                    index_count: rec.index_count,
                    index_format: rec.index_format,
                },
                rec.is_skinned,
            )
        } else {
            (MeshBinding::BuiltinCube, false)
        };
        let rot = Quat::from_euler(
            EulerRot::YXZ,
            inst.rotation_rad[1],
            inst.rotation_rad[0],
            inst.rotation_rad[2],
        );
        gltf_items.push(ExtractedDrawItem {
            mesh,
            model: Mat4::from_scale_rotation_translation(
                Vec3::from_array(inst.scale),
                rot,
                Vec3::from_array(inst.translation),
            ),
            base_color: inst.base_color,
            metallic: inst.metallic,
            roughness: inst.roughness,
            ao: 1.0,
            tex_blend: 0.16,
            uv_scale: 2.0,
            cast_shadows: inst.cast_shadows,
            is_skinned,
        });
    }

    let extracted = extract_scene(
        &SceneExtractInput {
            scene_params: sp,
            camera: ctx.camera,
            aspect,
            directional_sun_forward: Vec3::from_array(sp.sun_direction_forward),
            sun_visible: sp.sun_visible,
            is_shader_v2: cfg!(feature = "shader_v2"),
            gltf_items: &gltf_items,
            point_lights: ctx.point_lights,
        },
        ctx.elapsed_secs,
    );
    state.resources.ensure_post_targets(ctx.device, ctx.width, ctx.height);
    let prepared = prepare_frame(
        ctx.device,
        ctx.queue,
        &extracted,
        ctx.gpu_pool,
        ctx.skin_matrices,
        &mut state.resources,
    );
    let sorted_queue = queue_draws(&prepared, extracted.camera_position);
    execute_render_pass(ctx, &prepared, &sorted_queue, &state.resources);
}

#[inline(never)]
extern "C-unwind" fn destroy_state(state_ptr: *mut c_void) {
    if !state_ptr.is_null() {
        let _ = unsafe { Box::from_raw(state_ptr as *mut RenderPluginState) };
        println!("[plugin_render {RENDER_VERSION}] pipeline destroyed cleanly");
    }
}

pub fn static_render_vtable() -> RenderPluginVTable {
    RenderPluginVTable {
        abi_version: PLUGIN_ABI_VERSION,
        abi_canary: PLUGIN_ABI_CANARY,
        sdk_id,
        name,
        render_version,
        vtable_probe,
        create_state,
        render_frame,
        destroy_state,
    }
}

#[cfg_attr(not(feature = "static-link"), unsafe(no_mangle))]
pub unsafe extern "C-unwind" fn engine_render_plugin_entry() -> RenderPluginVTable {
    static_render_vtable()
}
