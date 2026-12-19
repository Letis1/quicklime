struct FilterUniforms {
    // 1 = blur_h (sRGB -> premul sRGB f16), 2 = blur_v, 3 = usm_v, 4 = edge_detect, 5 = emboss
    mode: u32,
    kernel_radius: u32,
    // bit 0 = color_edges (for edge_detect)
    flags: u32,
    _pad: u32,
    // blur_v: unused
    // usm_v: x = gain (amount/100), y = threshold (0..1)
    // edge_detect: x = strength, y = blend (0..1)
    // emboss: x = strength, y = cos(angle), z = sin(angle), w = blend (0..1)
    params: vec4<f32>,
    weights: array<vec4<f32>, 8>,
}

@group(0) @binding(0)
var<uniform> uniforms: FilterUniforms;

@group(0) @binding(1)
var src_tex: texture_2d<f32>;

@group(0) @binding(2)
var aux_tex: texture_2d<f32>;

@vertex
fn vs_filter(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(vertex_index & 1u) * 4 - 1);
    let y = f32(i32((vertex_index >> 1u) & 1u) * 4 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn linear_to_srgb_ch(v: f32) -> f32 {
    let clamped = clamp(v, 0.0, 1.0);
    if clamped <= 0.0031308 {
        return clamped * 12.92;
    }
    return 1.055 * pow(clamped, 1.0 / 2.4) - 0.055;
}

fn linear_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        linear_to_srgb_ch(rgb.r),
        linear_to_srgb_ch(rgb.g),
        linear_to_srgb_ch(rgb.b),
    );
}

fn srgb_to_linear_ch(s: f32) -> f32 {
    let clamped = clamp(s, 0.0, 1.0);
    if clamped <= 0.04045 {
        return clamped / 12.92;
    }
    return pow((clamped + 0.055) / 1.055, 2.4);
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        srgb_to_linear_ch(rgb.r),
        srgb_to_linear_ch(rgb.g),
        srgb_to_linear_ch(rgb.b),
    );
}

fn kernel_weight(idx: u32) -> f32 {
    let vec_idx = idx >> 2u;
    let lane = idx & 3u;
    return uniforms.weights[vec_idx][lane];
}

fn load_premul_srgb(coord: vec2<i32>, max_coord: vec2<i32>) -> vec4<f32> {
    let c = clamp(coord, vec2<i32>(0), max_coord);
    let texel = textureLoad(src_tex, c, 0);
    let srgb = linear_to_srgb(texel.rgb);
    return vec4<f32>(srgb * texel.a, texel.a);
}

fn load_luma_premul_srgb(coord: vec2<i32>, max_coord: vec2<i32>) -> f32 {
    let p = load_premul_srgb(coord, max_coord);
    return dot(p.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

@fragment
fn fs_filter(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(src_tex, 0));
    let max_coord = max(dims - vec2<i32>(1), vec2<i32>(0));
    let coord = clamp(vec2<i32>(floor(pos.xy)), vec2<i32>(0), max_coord);

    if uniforms.mode == 1u {
        // Horizontal Gaussian pass: sRGB input -> premultiplied sRGB f16 temp target.
        let r = i32(uniforms.kernel_radius);
        var acc = load_premul_srgb(coord, max_coord) * kernel_weight(0u);
        for (var k: i32 = 1; k <= r; k = k + 1) {
            let wk = kernel_weight(u32(k));
            let pl = load_premul_srgb(coord + vec2<i32>(-k, 0), max_coord);
            let pr = load_premul_srgb(coord + vec2<i32>(k, 0), max_coord);
            acc = acc + (pl + pr) * wk;
        }
        return acc;
    }

    if uniforms.mode == 2u || uniforms.mode == 3u {
        // Vertical Gaussian pass from premultiplied sRGB f16 temp target.
        let r = i32(uniforms.kernel_radius);
        var acc = textureLoad(src_tex, coord, 0) * kernel_weight(0u);
        for (var k: i32 = 1; k <= r; k = k + 1) {
            let wk = kernel_weight(u32(k));
            let ct = clamp(coord + vec2<i32>(0, -k), vec2<i32>(0), max_coord);
            let cb = clamp(coord + vec2<i32>(0, k), vec2<i32>(0), max_coord);
            acc = acc + (textureLoad(src_tex, ct, 0) + textureLoad(src_tex, cb, 0)) * wk;
        }
        let blur_a = clamp(acc.a, 0.0, 1.0);

        if uniforms.mode == 2u {
            if blur_a <= 1e-6 {
                return vec4<f32>(0.0, 0.0, 0.0, 0.0);
            }
            let blur_srgb = clamp(acc.rgb / blur_a, vec3<f32>(0.0), vec3<f32>(1.0));
            return vec4<f32>(srgb_to_linear(blur_srgb), blur_a);
        }

        // Unsharp Mask (mode == 3u)
        let orig_texel = textureLoad(aux_tex, coord, 0);
        if orig_texel.a <= 1e-6 {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        let orig_srgb = linear_to_srgb(orig_texel.rgb);
        let blur_srgb = select(
            orig_srgb,
            clamp(acc.rgb / max(blur_a, 1e-6), vec3<f32>(0.0), vec3<f32>(1.0)),
            blur_a > 1e-6,
        );
        let diff = orig_srgb - blur_srgb;
        let gain = uniforms.params.x;
        let thresh = uniforms.params.y;
        let excess = max(abs(diff) - vec3<f32>(thresh), vec3<f32>(0.0));
        let out_srgb = clamp(orig_srgb + sign(diff) * excess * gain, vec3<f32>(0.0), vec3<f32>(1.0));
        return vec4<f32>(srgb_to_linear(out_srgb), orig_texel.a);
    }

    if uniforms.mode == 4u {
        // Edge Detect (3x3 Sobel)
        let orig_texel = textureLoad(src_tex, coord, 0);
        if orig_texel.a <= 1e-6 {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        let orig_srgb = linear_to_srgb(orig_texel.rgb);
        let strength = uniforms.params.x;
        let blend = clamp(uniforms.params.y, 0.0, 1.0);
        let color_edges = (uniforms.flags & 1u) != 0u;

        var edge: vec3<f32>;
        if color_edges {
            let p00 = load_premul_srgb(coord + vec2<i32>(-1, -1), max_coord).rgb;
            let p10 = load_premul_srgb(coord + vec2<i32>(0, -1), max_coord).rgb;
            let p20 = load_premul_srgb(coord + vec2<i32>(1, -1), max_coord).rgb;
            let p01 = load_premul_srgb(coord + vec2<i32>(-1, 0), max_coord).rgb;
            let p21 = load_premul_srgb(coord + vec2<i32>(1, 0), max_coord).rgb;
            let p02 = load_premul_srgb(coord + vec2<i32>(-1, 1), max_coord).rgb;
            let p12 = load_premul_srgb(coord + vec2<i32>(0, 1), max_coord).rgb;
            let p22 = load_premul_srgb(coord + vec2<i32>(1, 1), max_coord).rgb;
            let gx = (-p00 + p20) + 2.0 * (-p01 + p21) + (-p02 + p22);
            let gy = (-p00 - 2.0 * p10 - p20) + (p02 + 2.0 * p12 + p22);
            edge = clamp(sqrt(gx * gx + gy * gy) * strength, vec3<f32>(0.0), vec3<f32>(1.0));
        } else {
            let p00 = load_luma_premul_srgb(coord + vec2<i32>(-1, -1), max_coord);
            let p10 = load_luma_premul_srgb(coord + vec2<i32>(0, -1), max_coord);
            let p20 = load_luma_premul_srgb(coord + vec2<i32>(1, -1), max_coord);
            let p01 = load_luma_premul_srgb(coord + vec2<i32>(-1, 0), max_coord);
            let p21 = load_luma_premul_srgb(coord + vec2<i32>(1, 0), max_coord);
            let p02 = load_luma_premul_srgb(coord + vec2<i32>(-1, 1), max_coord);
            let p12 = load_luma_premul_srgb(coord + vec2<i32>(0, 1), max_coord);
            let p22 = load_luma_premul_srgb(coord + vec2<i32>(1, 1), max_coord);
            let gx = (-p00 + p20) + 2.0 * (-p01 + p21) + (-p02 + p22);
            let gy = (-p00 - 2.0 * p10 - p20) + (p02 + 2.0 * p12 + p22);
            let mag = clamp(sqrt(gx * gx + gy * gy) * strength, 0.0, 1.0);
            edge = vec3<f32>(mag);
        }
        let out_srgb = mix(orig_srgb, edge, blend);
        return vec4<f32>(srgb_to_linear(out_srgb), orig_texel.a);
    }

    // Emboss (mode == 5u)
    let orig_texel = textureLoad(src_tex, coord, 0);
    if orig_texel.a <= 1e-6 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let orig_srgb = linear_to_srgb(orig_texel.rgb);
    let strength = uniforms.params.x;
    let cos_a = uniforms.params.y;
    let sin_a = uniforms.params.z;
    let blend = clamp(uniforms.params.w, 0.0, 1.0);

    let p00 = load_luma_premul_srgb(coord + vec2<i32>(-1, -1), max_coord);
    let p10 = load_luma_premul_srgb(coord + vec2<i32>(0, -1), max_coord);
    let p20 = load_luma_premul_srgb(coord + vec2<i32>(1, -1), max_coord);
    let p01 = load_luma_premul_srgb(coord + vec2<i32>(-1, 0), max_coord);
    let p21 = load_luma_premul_srgb(coord + vec2<i32>(1, 0), max_coord);
    let p02 = load_luma_premul_srgb(coord + vec2<i32>(-1, 1), max_coord);
    let p12 = load_luma_premul_srgb(coord + vec2<i32>(0, 1), max_coord);
    let p22 = load_luma_premul_srgb(coord + vec2<i32>(1, 1), max_coord);

    let gx = (-p00 + p20) + 2.0 * (-p01 + p21) + (-p02 + p22);
    let gy = (-p00 - 2.0 * p10 - p20) + (p02 + 2.0 * p12 + p22);
    let dir = -gx * cos_a + gy * sin_a;
    let relief = clamp(0.5 + dir * 0.25 * strength, 0.0, 1.0);
    let out_srgb = mix(orig_srgb, vec3<f32>(relief), blend);
    return vec4<f32>(srgb_to_linear(out_srgb), orig_texel.a);
}
