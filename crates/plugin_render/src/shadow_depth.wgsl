// Drafted via `agent-cast` (`Kimi-K3.2-Flash`), audited & integrated by Orchestrator.
struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
};

struct DrawUniforms {
    model: mat4x4<f32>,
    normal_model: mat4x4<f32>,
    base_color_metallic: vec4<f32>,
    roughness_ao_tex: vec4<f32>,
};

struct ShadowFrameUniforms {
    light_view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> shadow_frame: ShadowFrameUniforms;
@group(1) @binding(0) var<uniform> draw: DrawUniforms;

@vertex
fn vs_shadow(in: VsIn) -> @builtin(position) vec4<f32> {
    return shadow_frame.light_view_proj * draw.model * vec4<f32>(in.pos, 1.0);
}
