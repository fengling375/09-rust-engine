struct PostUniforms {
    // x = exposure, y = bloom_intensity, z = vignette_strength, w = bloom_threshold
    params: vec4<f32>,
    // xy = blur direction * texel_size, zw = viewport_size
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

/// Pass 3: 4-tap box downsample + soft-knee bright-pass extraction into half-res HDR bloom target.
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

/// Pass 4 & 5: 9-tap separable Gaussian blur along `post.texel_dir.xy`.
@fragment
fn fs_bloom_blur(in: PostVsOut) -> @location(0) vec4<f32> {
    let step_uv = post.texel_dir.xy;
    var acc = textureSample(src_tex, post_sampler, in.uv).rgb * 0.22702703;
    acc = acc + textureSample(src_tex, post_sampler, in.uv + step_uv * 1.0).rgb * 0.19459459;
    acc = acc + textureSample(src_tex, post_sampler, in.uv - step_uv * 1.0).rgb * 0.19459459;
    acc = acc + textureSample(src_tex, post_sampler, in.uv + step_uv * 2.0).rgb * 0.12162162;
    acc = acc + textureSample(src_tex, post_sampler, in.uv - step_uv * 2.0).rgb * 0.12162162;
    acc = acc + textureSample(src_tex, post_sampler, in.uv + step_uv * 3.0).rgb * 0.05405405;
    acc = acc + textureSample(src_tex, post_sampler, in.uv - step_uv * 3.0).rgb * 0.05405405;
    acc = acc + textureSample(src_tex, post_sampler, in.uv + step_uv * 4.0).rgb * 0.01621622;
    acc = acc + textureSample(src_tex, post_sampler, in.uv - step_uv * 4.0).rgb * 0.01621622;
    return vec4<f32>(max(acc, vec3<f32>(0.0)), 1.0);
}

/// Pass 6: Composite HDR + Bloom -> Exposure -> ACES Filmic -> Radial Vignette -> Gamma 2.2 SDR.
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
    return vec4<f32>(encoded, 1.0);
}
