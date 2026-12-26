struct PostUniforms {
    // x = exposure, y = bloom_intensity, z = vignette_strength, w = threshold (prefilter) / fxaa_flag (fxaa)
    params: vec4<f32>,
    // xy = texel_size or filter radius in UV space, zw = target_size
    texel_dir: vec4<f32>,
};

@group(0) @binding(0) var<uniform> post: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var aux_tex: texture_2d<f32>;
@group(0) @binding(3) var post_sampler: sampler;

struct PostVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_post(@builtin(vertex_index) idx: u32) -> PostVsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[idx];
    var out: PostVsOut;
    out.clip_pos = vec4<f32>(p, 0.0, 1.0);
    // Clip space Y is up (+1 top), texture V is down (0 top).
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

/// Pass 3: 4-tap box downsample + soft-knee bright-pass extraction into Mip 0 (W/2 x H/2).
@fragment
fn fs_bloom_prefilter(in: PostVsOut) -> @location(0) vec4<f32> {
    let off = post.texel_dir.xy;
    let c0 = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-off.x, -off.y)).rgb;
    let c1 = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(off.x, -off.y)).rgb;
    let c2 = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-off.x, off.y)).rgb;
    let c3 = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(off.x, off.y)).rgb;
    let avg = max((c0 + c1 + c2 + c3) * 0.25, vec3<f32>(0.0));
    let luma = luminance(avg);
    let threshold = max(post.params.w, 0.25);
    let knee = threshold * 0.5;
    let soft = clamp(luma - threshold + knee, 0.0, 2.0 * knee);
    let soft_contrib = (soft * soft) / max(4.0 * knee, 1e-4);
    let contrib = max(soft_contrib, luma - threshold) / max(luma, 1e-4);
    return vec4<f32>(avg * max(contrib, 0.0), 1.0);
}

/// Pass 4 & 5: Multi-mip bloom pyramid downsample (5-tap Karis-style box/center filter).
@fragment
fn fs_bloom_downsample(in: PostVsOut) -> @location(0) vec4<f32> {
    let off = post.texel_dir.xy;
    let c = textureSample(src_tex, post_sampler, in.uv).rgb * 0.5;
    let nw = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-off.x, -off.y)).rgb * 0.125;
    let ne = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(off.x, -off.y)).rgb * 0.125;
    let sw = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-off.x, off.y)).rgb * 0.125;
    let se = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(off.x, off.y)).rgb * 0.125;
    return vec4<f32>(max(c + nw + ne + sw + se, vec3<f32>(0.0)), 1.0);
}

/// Pass 6 & 7: 9-tap 3x3 tent upsample of lower mip (`src_tex`) + additive merge with higher mip (`aux_tex`).
@fragment
fn fs_bloom_upsample(in: PostVsOut) -> @location(0) vec4<f32> {
    let d = post.texel_dir.xy;
    let tl = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-d.x, -d.y)).rgb;
    let tc = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(0.0, -d.y)).rgb;
    let tr = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(d.x, -d.y)).rgb;
    let ml = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-d.x, 0.0)).rgb;
    let mc = textureSample(src_tex, post_sampler, in.uv).rgb;
    let mr = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(d.x, 0.0)).rgb;
    let bl = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-d.x, d.y)).rgb;
    let bc = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(0.0, d.y)).rgb;
    let br = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(d.x, d.y)).rgb;

    let tent = (tl + tr + bl + br) * (1.0 / 16.0)
        + (tc + ml + mr + bc) * (2.0 / 16.0)
        + mc * (4.0 / 16.0);
    let base = textureSample(aux_tex, post_sampler, in.uv).rgb;
    return vec4<f32>(max(base + tent * 0.65, vec3<f32>(0.0)), 1.0);
}

/// Pass 8: Composite HDR + Multi-Mip Bloom -> Exposure -> ACES Filmic -> Vignette -> Gamma 2.2 LDR.
/// Stores perceptual luma in alpha for the downstream FXAA pass.
@fragment
fn fs_tonemap_composite(in: PostVsOut) -> @location(0) vec4<f32> {
    let hdr = textureSample(src_tex, post_sampler, in.uv).rgb;
    let bloom = textureSample(aux_tex, post_sampler, in.uv).rgb;
    let exposure = max(post.params.x, 0.05);
    let bloom_k = max(post.params.y, 0.0);
    let vig_k = clamp(post.params.z, 0.0, 0.95);

    let combined = max(hdr + bloom * bloom_k, vec3<f32>(0.0)) * exposure;
    let mapped = aces_filmic(combined);

    let centered = in.uv - vec2<f32>(0.5, 0.5);
    let vig_dist = length(centered);
    let vig = 1.0 - vig_k * clamp(vig_dist * vig_dist * 1.8, 0.0, 0.85);
    let encoded = pow(max(mapped * vig, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    let luma = luminance(encoded);
    return vec4<f32>(encoded, luma);
}

/// Pass 9: Screen-Space FXAA 3.11 (or 1-tap passthrough when `post.params.w < 0.5`).
@fragment
fn fs_fxaa(in: PostVsOut) -> @location(0) vec4<f32> {
    let center_sample = textureSample(src_tex, post_sampler, in.uv);
    if (post.params.w < 0.5) {
        return vec4<f32>(center_sample.rgb, 1.0);
    }

    let rcp = post.texel_dir.xy;
    let luma_m = center_sample.a;
    let luma_n = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(0.0, -rcp.y)).a;
    let luma_s = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(0.0, rcp.y)).a;
    let luma_w = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-rcp.x, 0.0)).a;
    let luma_e = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(rcp.x, 0.0)).a;

    let range_min = min(luma_m, min(min(luma_n, luma_s), min(luma_w, luma_e)));
    let range_max = max(luma_m, max(max(luma_n, luma_s), max(luma_w, luma_e)));
    let range = range_max - range_min;
    if (range < max(0.0312, range_max * 0.125)) {
        return vec4<f32>(center_sample.rgb, 1.0);
    }

    let luma_nw = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-rcp.x, -rcp.y)).a;
    let luma_ne = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(rcp.x, -rcp.y)).a;
    let luma_sw = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(-rcp.x, rcp.y)).a;
    let luma_se = textureSample(src_tex, post_sampler, in.uv + vec2<f32>(rcp.x, rcp.y)).a;

    let dir_x = -((luma_nw + luma_ne) - (luma_sw + luma_se));
    let dir_y = (luma_nw + luma_sw) - (luma_ne + luma_se);
    let dir_reduce = max((luma_nw + luma_ne + luma_sw + luma_se) * (0.25 * 0.125), 1.0 / 128.0);
    let rcp_dir_min = 1.0 / (min(abs(dir_x), abs(dir_y)) + dir_reduce);
    let dir = clamp(vec2<f32>(dir_x, dir_y) * rcp_dir_min, vec2<f32>(-8.0), vec2<f32>(8.0)) * rcp;

    let rgb_a = 0.5 * (
        textureSample(src_tex, post_sampler, in.uv + dir * (1.0 / 3.0 - 0.5)).rgb
        + textureSample(src_tex, post_sampler, in.uv + dir * (2.0 / 3.0 - 0.5)).rgb
    );
    let rgb_b = rgb_a * 0.5 + 0.25 * (
        textureSample(src_tex, post_sampler, in.uv + dir * -0.5).rgb
        + textureSample(src_tex, post_sampler, in.uv + dir * 0.5).rgb
    );
    let luma_b = luminance(rgb_b);
    let out_rgb = select(rgb_b, rgb_a, luma_b < range_min || luma_b > range_max);
    return vec4<f32>(out_rgb, 1.0);
}
