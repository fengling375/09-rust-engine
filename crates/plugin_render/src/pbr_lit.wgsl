// Phase 6A: 3-Cascade CSM + Equirectangular HDR IBL + GPU Linear-Blend Skinning PBR Shader.
struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) joint_indices: vec4<u32>,
    @location(5) joint_weights: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
};

struct DrawUniforms {
    model: mat4x4<f32>,
    normal_model: mat4x4<f32>,
    base_color_metallic: vec4<f32>,
    roughness_ao_tex: vec4<f32>,
    skin_params: vec4<f32>,
};

struct SkinUniforms {
    joint_matrices: array<mat4x4<f32>, 64>,
};

struct FrameUniforms {
    view_proj: mat4x4<f32>,
    light_view_proj: array<mat4x4<f32>, 3>,
    csm_splits: vec4<f32>,
    camera_pos_time: vec4<f32>,
    sun_direction_intensity: vec4<f32>,
    sun_color_exposure: vec4<f32>,
    sky_ambient: vec4<f32>,
    ground_ambient: vec4<f32>,
    shadow_params: vec4<f32>,
    point_light_meta: vec4<f32>,
    fog_color_density: vec4<f32>,
    ibl_params: vec4<f32>,
    point_lights_pos_range: array<vec4<f32>, 8>,
    point_lights_color_intensity: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var shadow_map: texture_depth_2d_array;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(0) @binding(3) var albedo_tex: texture_2d<f32>;
@group(0) @binding(4) var mr_tex: texture_2d<f32>;
@group(0) @binding(5) var mat_sampler: sampler;
@group(0) @binding(6) var env_hdr_tex: texture_2d<f32>;
@group(0) @binding(7) var env_hdr_sampler: sampler;
@group(0) @binding(8) var<uniform> skin: SkinUniforms;
@group(1) @binding(0) var<uniform> draw: DrawUniforms;

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    var local_pos = vec4<f32>(in.pos, 1.0);
    var local_norm = vec4<f32>(in.normal, 0.0);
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
        local_norm = skin_mat * local_norm;
    }
    let world_pos = draw.model * local_pos;
    out.clip_pos = frame.view_proj * world_pos;
    out.world_pos = world_pos.xyz;
    out.world_normal = (draw.normal_model * local_norm).xyz;
    out.color = in.color;
    out.uv = in.uv;
    return out;
}

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(v, v);
    if (len_sq > 1e-12) {
        return v * inverseSqrt(len_sq);
    }
    return fallback;
}

fn dir_to_equirect_uv(d: vec3<f32>) -> vec2<f32> {
    let phi = atan2(d.z, d.x);
    let theta = acos(clamp(d.y, -1.0, 1.0));
    return vec2<f32>(phi / 6.2831853 + 0.5, theta / 3.14159265);
}

fn sample_shadow_csm_pcf(world_pos: vec3<f32>, n: vec3<f32>, l: vec3<f32>, view_dist: f32) -> f32 {
    var cascade: i32 = 2;
    var normal_offset: f32 = 0.055;
    var bias_scale: f32 = 1.75;
    if (view_dist < frame.csm_splits.x) {
        cascade = 0;
        normal_offset = 0.022;
        bias_scale = 1.0;
    } else if (view_dist < frame.csm_splits.y) {
        cascade = 1;
        normal_offset = 0.036;
        bias_scale = 1.35;
    }

    let biased_pos = world_pos + n * normal_offset;
    let clip = frame.light_view_proj[cascade] * vec4<f32>(biased_pos, 1.0);
    let ndc = clip.xyz / max(abs(clip.w), 1e-5);
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, -ndc.y * 0.5 + 0.5);
    let n_dot_l_raw = max(dot(n, l), 0.0);
    let bias = max(frame.shadow_params.y * bias_scale * (1.0 - n_dot_l_raw), 0.0007 * bias_scale);
    let compare_depth = clamp(ndc.z - bias, 0.0, 1.0);
    let in_bounds = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0
        && ndc.z >= 0.0 && ndc.z <= 1.0 && frame.shadow_params.w > 0.5;

    let texel_size = frame.shadow_params.x;
    var sum = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let offset = vec2<f32>(f32(x), f32(y)) * texel_size;
            let sample_uv = clamp(uv + offset, vec2<f32>(0.0), vec2<f32>(1.0));
            sum = sum + textureSampleCompareLevel(
                shadow_map,
                shadow_sampler,
                sample_uv,
                cascade,
                compare_depth,
            );
        }
    }
    return select(1.0, sum / 9.0, in_bounds);
}

fn d_ggx(n_dot_h: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(3.14159265 * d * d, 1e-6);
}

fn g_smith(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    let r = roughness + 1.0;
    let k = (r * r) * 0.125;
    let gv = n_dot_v / max(n_dot_v * (1.0 - k) + k, 1e-5);
    let gl = n_dot_l / max(n_dot_l * (1.0 - k) + k, 1e-5);
    return gv * gl;
}

fn f_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = safe_normalize(in.world_normal, vec3<f32>(0.0, 1.0, 0.0));
    let to_camera = frame.camera_pos_time.xyz - in.world_pos;
    let cam_dist = length(to_camera);
    let v = safe_normalize(to_camera, n);
    let l = safe_normalize(frame.sun_direction_intensity.xyz, vec3<f32>(0.0, 1.0, 0.0));
    let h = safe_normalize(v + l, n);

    let uv = in.uv * max(draw.roughness_ao_tex.w, 1.0);
    let tex_albedo = textureSample(albedo_tex, mat_sampler, uv);
    let tex_mr = textureSample(mr_tex, mat_sampler, uv);
    let tex_blend = clamp(draw.roughness_ao_tex.z, 0.0, 1.0);
    let tex_tint = mix(vec3<f32>(1.0), tex_albedo.rgb, tex_blend);
    let albedo = max(draw.base_color_metallic.rgb * in.color * tex_tint, vec3<f32>(0.0));
    let tex_rough = mix(1.0, clamp(tex_mr.g * 1.15, 0.25, 1.25), tex_blend);
    let roughness = clamp(draw.roughness_ao_tex.x * tex_rough, 0.045, 1.0);
    let metallic = clamp(draw.base_color_metallic.w, 0.0, 1.0);
    let ao = clamp(draw.roughness_ao_tex.y, 0.0, 1.0);

    let n_dot_v = max(dot(n, v), 0.001);
    let n_dot_l = max(dot(n, l), 0.0);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);

    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f = f_schlick(v_dot_h, f0);
    let d = d_ggx(n_dot_h, roughness);
    let g = g_smith(n_dot_v, n_dot_l, roughness);
    let specular = (d * g * f) / max(4.0 * n_dot_v * max(n_dot_l, 0.001), 1e-4);
    let kd = (vec3<f32>(1.0) - f) * (1.0 - metallic);
    let brdf = kd * albedo / 3.14159265 + specular;

    let shadow_vis = sample_shadow_csm_pcf(in.world_pos, n, l, cam_dist);
    let shadow_factor = mix(1.0, shadow_vis, clamp(frame.shadow_params.z, 0.0, 1.0));
    let sun_radiance = frame.sun_color_exposure.rgb * frame.sun_direction_intensity.w;
    var direct = brdf * sun_radiance * n_dot_l * shadow_factor;

    let light_count = min(u32(frame.point_light_meta.x + 0.5), 8u);
    for (var i: u32 = 0u; i < light_count; i = i + 1u) {
        let pl_pr = frame.point_lights_pos_range[i];
        let pl_ci = frame.point_lights_color_intensity[i];
        let to_pl = pl_pr.xyz - in.world_pos;
        let dist = length(to_pl);
        let range = max(pl_pr.w, 0.01);
        if (dist < range) {
            let pl_l = safe_normalize(to_pl, n);
            let pl_h = safe_normalize(v + pl_l, n);
            let pl_ndl = max(dot(n, pl_l), 0.0);
            let pl_ndh = max(dot(n, pl_h), 0.0);
            let pl_vdh = max(dot(v, pl_h), 0.0);
            let pl_f = f_schlick(pl_vdh, f0);
            let pl_d = d_ggx(pl_ndh, roughness);
            let pl_g = g_smith(n_dot_v, pl_ndl, roughness);
            let pl_spec = (pl_d * pl_g * pl_f) / max(4.0 * n_dot_v * max(pl_ndl, 0.001), 1e-4);
            let pl_kd = (vec3<f32>(1.0) - pl_f) * (1.0 - metallic);
            let pl_brdf = pl_kd * albedo / 3.14159265 + pl_spec;
            let ratio = clamp(dist / range, 0.0, 1.0);
            let r2 = ratio * ratio;
            let win = max(1.0 - r2 * r2, 0.0);
            let atten = (win * win) / (dist * dist + 0.15);
            direct = direct + pl_brdf * (pl_ci.rgb * pl_ci.w * atten) * pl_ndl;
        }
    }

    let r_vec = reflect(-v, n);
    let ibl_scale = max(frame.ibl_params.x, 0.0);
    let hdr_active = frame.ibl_params.y > 0.5;

    var irradiance: vec3<f32>;
    var env_radiance: vec3<f32>;
    if (hdr_active) {
        let env_n = textureSampleLevel(env_hdr_tex, env_hdr_sampler, dir_to_equirect_uv(n), 0.0).rgb;
        let env_up = textureSampleLevel(env_hdr_tex, env_hdr_sampler, dir_to_equirect_uv(vec3<f32>(0.0, 1.0, 0.0)), 0.0).rgb;
        let env_r = textureSampleLevel(env_hdr_tex, env_hdr_sampler, dir_to_equirect_uv(r_vec), 0.0).rgb;
        // Soft diffuse hemisphere approximation + roughness-attenuated specular reflection.
        irradiance = (env_n * 0.65 + env_up * 0.35) * 0.55;
        env_radiance = mix(env_r, irradiance, roughness * roughness * 0.75);
    } else {
        let hemi_t = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
        irradiance = mix(frame.ground_ambient.rgb, frame.sky_ambient.rgb, hemi_t);
        let r_hemi = clamp(r_vec.y * 0.5 + 0.5, 0.0, 1.0);
        let env_horizon = mix(frame.ground_ambient.rgb, frame.sky_ambient.rgb, 0.65) * 1.35;
        let env_zenith = frame.sky_ambient.rgb * 1.9;
        let env_base = mix(
            mix(frame.ground_ambient.rgb * 0.85, env_horizon, smoothstep(0.0, 0.52, r_hemi)),
            env_zenith,
            smoothstep(0.48, 1.0, r_hemi),
        );
        let sun_glint = pow(max(dot(r_vec, l), 0.0), mix(48.0, 4.0, roughness)) * (1.0 - roughness) * 0.55;
        env_radiance = env_base + frame.sun_color_exposure.rgb * sun_glint * select(0.0, 1.0, frame.sun_direction_intensity.w > 0.01);
    }

    let f_env = f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * pow(clamp(1.0 - n_dot_v, 0.0, 1.0), 5.0);
    let kd_env = (vec3<f32>(1.0) - f_env) * (1.0 - metallic);
    let ibl_diffuse = kd_env * irradiance * albedo;
    let ibl_spec = f_env * env_radiance * (1.0 - roughness * 0.55);
    let ambient = (ibl_diffuse + ibl_spec) * ao * ibl_scale;

    var hdr = ambient + direct;
    let fog_d = max(frame.fog_color_density.w, 0.0);
    if (fog_d > 1e-5) {
        let fog_f = 1.0 - exp(-(cam_dist * fog_d) * (cam_dist * fog_d));
        hdr = mix(hdr, frame.fog_color_density.rgb, clamp(fog_f, 0.0, 0.85));
    }
    return vec4<f32>(max(hdr, vec3<f32>(0.0)), 1.0);
}
