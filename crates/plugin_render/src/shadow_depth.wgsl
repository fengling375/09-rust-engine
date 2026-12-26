// Phase 6A: CSM Shadow Depth Pass with GPU Linear-Blend Skinning (LBS).
struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) joint_indices: vec4<u32>,
    @location(5) joint_weights: vec4<f32>,
};

struct DrawUniforms {
    model: mat4x4<f32>,
    normal_model: mat4x4<f32>,
    base_color_metallic: vec4<f32>,
    roughness_ao_tex: vec4<f32>,
    skin_params: vec4<f32>,
};

struct ShadowFrameUniforms {
    light_view_proj: mat4x4<f32>,
};

struct SkinUniforms {
    joint_matrices: array<mat4x4<f32>, 64>,
};

@group(0) @binding(0) var<uniform> shadow_frame: ShadowFrameUniforms;
@group(0) @binding(1) var<uniform> skin: SkinUniforms;
@group(1) @binding(0) var<uniform> draw: DrawUniforms;

@vertex
fn vs_shadow(in: VsIn) -> @builtin(position) vec4<f32> {
    var local_pos = vec4<f32>(in.pos, 1.0);
    if (draw.skin_params.x > 0.5) {
        let j0 = min(in.joint_indices.x, 63u);
        let j1 = min(in.joint_indices.y, 63u);
        let j2 = min(in.joint_indices.z, 63u);
        let j3 = min(in.joint_indices.w, 63u);
        let skin_mat =
            skin.joint_matrices[j0] * in.joint_weights.x +
            skin.joint_matrices[j1] * in.joint_weights.y +
            skin.joint_matrices[j2] * in.joint_weights.z +
            skin.joint_matrices[j3] * in.joint_weights.w;
        local_pos = skin_mat * local_pos;
    }
    return shadow_frame.light_view_proj * draw.model * local_pos;
}
