struct ViewportUniforms {
    viewport_size: vec2<f32>,
    image_size: vec2<f32>,
    pan_offset: vec2<f32>,
    zoom: f32,
    flags: u32,
    tile_origin: vec2<f32>,
    tile_size: vec2<f32>,
    tile_apron: vec2<f32>,
    tile_lod: f32,
    _pad: f32,
    color_tone: vec4<f32>,
    color_balance: vec4<f32>,
    levels_in: vec4<f32>,
    levels_out: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> uniforms: ViewportUniforms;

@group(0) @binding(1)
var image_texture: texture_2d<f32>;

@group(0) @binding(2)
var linear_sampler: sampler;

@group(0) @binding(3)
var nearest_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    // Full-viewport triangle covering clip space [-1, 1] x [-1, 1].
    let x = f32(i32(vertex_index & 1u) * 4 - 1);
    let y = f32(i32((vertex_index >> 1u) & 1u) * 4 - 1);

    var out: VertexOutput;
    out.position = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}

fn checkerboard(pixel_pos: vec2<f32>) -> vec3<f32> {
    let cell = vec2<i32>(floor(pixel_pos / 10.0));
    let even = ((cell.x + cell.y) & 1) == 0;
    // Linear RGB values for #1e2025 and #26282e on an sRGB render target.
    return select(vec3<f32>(0.013, 0.014, 0.018), vec3<f32>(0.020, 0.021, 0.027), even);
}

fn cubic_weight(x: f32) -> vec4<f32> {
    let x2 = x * x;
    let x3 = x2 * x;
    let w0 = -0.5 * x3 + x2 - 0.5 * x;
    let w1 = 1.5 * x3 - 2.5 * x2 + 1.0;
    let w2 = -1.5 * x3 + 2.0 * x2 + 0.5 * x;
    let w3 = 0.5 * x3 - 0.5 * x2;
    return vec4<f32>(w0, w1, w2, w3);
}

fn load_premul(coord: vec2<i32>, max_coord: vec2<i32>, mip: i32) -> vec4<f32> {
    let clamped = clamp(coord, vec2<i32>(0), max_coord);
    let texel = textureLoad(image_texture, clamped, mip);
    return vec4<f32>(texel.rgb * texel.a, texel.a);
}

fn sample_nearest_texel_premul(texel_pos: vec2<f32>) -> vec4<f32> {
    let tex_dims = vec2<i32>(textureDimensions(image_texture, 0));
    let max_coord = tex_dims - vec2<i32>(1, 1);
    let coord = vec2<i32>(floor(texel_pos));
    return load_premul(coord, max_coord, 0);
}

fn sample_bilinear_texel_premul(texel_pos: vec2<f32>) -> vec4<f32> {
    let tex_dims = vec2<i32>(textureDimensions(image_texture, 0));
    let coord = texel_pos - 0.5;
    let base = floor(coord);
    let f = coord - base;
    let max_coord = tex_dims - vec2<i32>(1, 1);
    let bx = i32(base.x);
    let by = i32(base.y);

    let c00 = load_premul(vec2<i32>(bx, by), max_coord, 0);
    let c10 = load_premul(vec2<i32>(bx + 1, by), max_coord, 0);
    let c01 = load_premul(vec2<i32>(bx, by + 1), max_coord, 0);
    let c11 = load_premul(vec2<i32>(bx + 1, by + 1), max_coord, 0);
    return mix(mix(c00, c10, f.x), mix(c01, c11, f.x), f.y);
}

fn sample_catmull_rom_texel(texel_pos: vec2<f32>, effective_zoom: f32) -> vec4<f32> {
    let max_mip = max(i32(textureNumLevels(image_texture)) - 1, 0);
    let mip = select(
        0,
        clamp(i32(floor(log2(1.0 / effective_zoom))) - 1, 0, max_mip),
        effective_zoom < 0.5,
    );
    let tex_dims = vec2<i32>(textureDimensions(image_texture, mip));
    let mip_scale = f32(1u << u32(mip));
    let coord = texel_pos / mip_scale - 0.5;
    let base = floor(coord);
    let f = coord - base;
    let wx = cubic_weight(f.x);
    let wy = cubic_weight(f.y);
    let max_coord = tex_dims - vec2<i32>(1, 1);

    var accum = vec4<f32>(0.0);
    for (var j: i32 = -1; j <= 2; j = j + 1) {
        let wy_j = wy[j + 1];
        let sy = i32(base.y) + j;
        for (var i: i32 = -1; i <= 2; i = i + 1) {
            let sx = i32(base.x) + i;
            let texel = load_premul(vec2<i32>(sx, sy), max_coord, mip);
            accum = accum + texel * (wx[i + 1] * wy_j);
        }
    }
    let a = clamp(accum.a, 0.0, 1.0);
    let rgb = clamp(accum.rgb, vec3<f32>(0.0), vec3<f32>(a));
    return vec4<f32>(rgb, a);
}

fn sample_catmull_rom(uv: vec2<f32>) -> vec4<f32> {
    let base_dims = vec2<f32>(textureDimensions(image_texture, 0));
    let tex_zoom = uniforms.zoom * max(
        uniforms.image_size.x / max(base_dims.x, 1.0),
        uniforms.image_size.y / max(base_dims.y, 1.0),
    );
    let max_mip = max(i32(textureNumLevels(image_texture)) - 1, 0);
    let mip = select(
        0,
        clamp(i32(floor(log2(1.0 / tex_zoom))) - 1, 0, max_mip),
        tex_zoom < 0.5,
    );
    let tex_dims = vec2<i32>(textureDimensions(image_texture, mip));
    let tex_size = vec2<f32>(tex_dims);
    let coord = uv * tex_size - 0.5;
    let base = floor(coord);
    let f = coord - base;
    let wx = cubic_weight(f.x);
    let wy = cubic_weight(f.y);
    let max_coord = tex_dims - vec2<i32>(1, 1);

    var accum = vec4<f32>(0.0);
    for (var j: i32 = -1; j <= 2; j = j + 1) {
        let wy_j = wy[j + 1];
        let sy = i32(base.y) + j;
        for (var i: i32 = -1; i <= 2; i = i + 1) {
            let sx = i32(base.x) + i;
            let texel = load_premul(vec2<i32>(sx, sy), max_coord, mip);
            accum = accum + texel * (wx[i + 1] * wy_j);
        }
    }
    let a = clamp(accum.a, 0.0, 1.0);
    let rgb = clamp(accum.rgb, vec3<f32>(0.0), vec3<f32>(a));
    return vec4<f32>(rgb, a);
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

fn gamma_ch(v: f32, inv_gamma: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    if v >= 1.0 {
        return 1.0;
    }
    return pow(v, inv_gamma);
}

fn rgb_to_hsl(rgb: vec3<f32>) -> vec3<f32> {
    let max_c = max(rgb.r, max(rgb.g, rgb.b));
    let min_c = min(rgb.r, min(rgb.g, rgb.b));
    let l = 0.5 * (max_c + min_c);
    let d = max_c - min_c;
    if d <= 1e-6 {
        return vec3<f32>(0.0, 0.0, l);
    }
    var s: f32;
    if l > 0.5 {
        s = d / max(2.0 - max_c - min_c, 1e-6);
    } else {
        s = d / max(max_c + min_c, 1e-6);
    }
    var h: f32;
    if abs(max_c - rgb.r) <= 1e-7 {
        h = (rgb.g - rgb.b) / d + select(0.0, 6.0, rgb.g < rgb.b);
    } else if abs(max_c - rgb.g) <= 1e-7 {
        h = (rgb.b - rgb.r) / d + 2.0;
    } else {
        h = (rgb.r - rgb.g) / d + 4.0;
    }
    h = fract(h / 6.0);
    return vec3<f32>(h, clamp(s, 0.0, 1.0), clamp(l, 0.0, 1.0));
}

fn hue_to_rgb(p: f32, q: f32, t_in: f32) -> f32 {
    let t = fract(t_in);
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 0.5 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    return p;
}

fn hsl_to_rgb(hsl: vec3<f32>) -> vec3<f32> {
    if hsl.y <= 1e-6 {
        return vec3<f32>(hsl.z);
    }
    var q: f32;
    if hsl.z < 0.5 {
        q = hsl.z * (1.0 + hsl.y);
    } else {
        q = hsl.z + hsl.y - hsl.z * hsl.y;
    }
    let p = 2.0 * hsl.z - q;
    return clamp(
        vec3<f32>(
            hue_to_rgb(p, q, hsl.x + 1.0 / 3.0),
            hue_to_rgb(p, q, hsl.x),
            hue_to_rgb(p, q, hsl.x - 1.0 / 3.0),
        ),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
}

fn apply_color_adjustments(sample: vec4<f32>) -> vec4<f32> {
    if sample.a <= 1e-6 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let straight_lin = clamp(sample.rgb / sample.a, vec3<f32>(0.0), vec3<f32>(1.0));
    var c = linear_to_srgb(straight_lin);

    // Input/midtone/output Levels mapping.
    c = clamp(
        (c - vec3<f32>(uniforms.levels_in.x)) * uniforms.levels_in.y,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    if abs(uniforms.levels_in.z - 1.0) > 1e-5 {
        c = vec3<f32>(
            gamma_ch(c.r, uniforms.levels_in.z),
            gamma_ch(c.g, uniforms.levels_in.z),
            gamma_ch(c.b, uniforms.levels_in.z),
        );
    }
    c = clamp(
        vec3<f32>(uniforms.levels_in.w) + c * uniforms.levels_out.x,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    c = clamp(
        (c - vec3<f32>(0.5)) * uniforms.color_tone.y + vec3<f32>(0.5 + uniforms.color_tone.x),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    if abs(uniforms.color_tone.z - 1.0) > 1e-5 {
        c = vec3<f32>(
            gamma_ch(c.r, uniforms.color_tone.z),
            gamma_ch(c.g, uniforms.color_tone.z),
            gamma_ch(c.b, uniforms.color_tone.z),
        );
    }

    c = clamp(c + uniforms.color_balance.yzw, vec3<f32>(0.0), vec3<f32>(1.0));

    if abs(uniforms.color_tone.w) > 1e-6 {
        let hsl = rgb_to_hsl(c);
        c = hsl_to_rgb(vec3<f32>(fract(hsl.x + uniforms.color_tone.w), hsl.y, hsl.z));
    }

    if abs(uniforms.color_balance.x - 1.0) > 1e-5 {
        let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
        c = clamp(mix(vec3<f32>(luma), c, uniforms.color_balance.x), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    let out_lin = srgb_to_linear(c);
    return vec4<f32>(out_lin * sample.a, sample.a);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Linear RGB for #16171a on an sRGB render target.
    let backdrop = vec3<f32>(0.0080, 0.0086, 0.0103);
    let has_image = (uniforms.flags & 1u) != 0u;
    let smooth_enabled = (uniforms.flags & 2u) != 0u;
    let monochrome = (uniforms.flags & 4u) != 0u;
    let tiled_detail = (uniforms.flags & 8u) != 0u;
    let overlay_patch = (uniforms.flags & 16u) != 0u;
    let color_adjust_enabled = (uniforms.flags & 32u) != 0u;
    let vector_detail = (uniforms.flags & 64u) != 0u;

    if !has_image {
        return vec4<f32>(backdrop, 1.0);
    }

    let pixel_pos = in.uv * uniforms.viewport_size;
    let center = uniforms.viewport_size * 0.5 + uniforms.pan_offset;
    let scaled_size = uniforms.image_size * uniforms.zoom;
    let is_one_to_one = abs(uniforms.zoom - 1.0) < 0.0001;
    let raw_top_left = center - scaled_size * 0.5;
    // Snap image origin to physical pixels at 1:1 and when nearest-neighbor pixel grid is active.
    let top_left = select(raw_top_left, floor(raw_top_left + 0.5), is_one_to_one || !smooth_enabled);

    if tiled_detail || overlay_patch || vector_detail {
        let img_px = (pixel_pos - top_left) / uniforms.zoom;
        let tile_end = uniforms.tile_origin + uniforms.tile_size;
        let clip_min = max(uniforms.tile_origin, vec2<f32>(0.0));
        let clip_max = min(tile_end, uniforms.image_size);
        if img_px.x < clip_min.x
            || img_px.x >= clip_max.x
            || img_px.y < clip_min.y
            || img_px.y >= clip_max.y
        {
            discard;
        }
        let lod = select(1.0, max(uniforms.tile_lod, 1.0), tiled_detail);
        let tex_dims = vec2<i32>(textureDimensions(image_texture, 0));
        let max_coord = tex_dims - vec2<i32>(1, 1);
        let full_res_patch =
            tex_dims.x == i32(uniforms.tile_size.x) && tex_dims.y == i32(uniforms.tile_size.y);
        let mapped_patch = vector_detail || (overlay_patch && !full_res_patch);
        let local_px = select(
            (img_px - uniforms.tile_origin + uniforms.tile_apron) / lod,
            ((img_px - uniforms.tile_origin) / max(uniforms.tile_size, vec2<f32>(1e-5)))
                * vec2<f32>(tex_dims),
            mapped_patch,
        );
        var sample: vec4<f32>;
        if is_one_to_one && lod <= 1.0 && !mapped_patch {
            let texel_coord = vec2<i32>(floor(pixel_pos - top_left))
                - vec2<i32>(uniforms.tile_origin)
                + vec2<i32>(uniforms.tile_apron);
            sample = load_premul(texel_coord, max_coord, 0);
        } else if !smooth_enabled {
            sample = sample_nearest_texel_premul(local_px);
        } else if uniforms.zoom * lod < 1.0 && !mapped_patch {
            sample = sample_catmull_rom_texel(local_px, uniforms.zoom * lod);
        } else {
            sample = sample_bilinear_texel_premul(local_px);
        }
        if monochrome {
            let luma = dot(sample.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            sample = vec4<f32>(vec3<f32>(luma), sample.a);
        }
        if color_adjust_enabled {
            sample = apply_color_adjustments(sample);
        }
        let bg = checkerboard(pixel_pos);
        let rgb = bg * (1.0 - sample.a) + sample.rgb;
        return vec4<f32>(rgb, 1.0);
    }

    let img_uv = (pixel_pos - top_left) / scaled_size;

    if img_uv.x < 0.0 || img_uv.x > 1.0 || img_uv.y < 0.0 || img_uv.y > 1.0 {
        return vec4<f32>(backdrop, 1.0);
    }

    let tex_dims = vec2<i32>(textureDimensions(image_texture, 0));
    let max_coord = tex_dims - vec2<i32>(1, 1);
    var sample: vec4<f32>;
    if is_one_to_one {
        if tex_dims.x == i32(uniforms.image_size.x) && tex_dims.y == i32(uniforms.image_size.y) {
            let texel_coord = vec2<i32>(floor(pixel_pos - top_left));
            sample = load_premul(texel_coord, max_coord, 0);
        } else if smooth_enabled {
            sample = sample_bilinear_texel_premul(img_uv * vec2<f32>(tex_dims));
        } else {
            sample = sample_nearest_texel_premul(img_uv * vec2<f32>(tex_dims));
        }
    } else if !smooth_enabled {
        sample = sample_nearest_texel_premul(img_uv * vec2<f32>(tex_dims));
    } else if uniforms.zoom < 1.0 {
        sample = sample_catmull_rom(img_uv);
    } else {
        sample = sample_bilinear_texel_premul(img_uv * vec2<f32>(tex_dims));
    }

    if monochrome {
        let luma = dot(sample.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        sample = vec4<f32>(vec3<f32>(luma), sample.a);
    }
    if color_adjust_enabled {
        sample = apply_color_adjustments(sample);
    }

    let bg = checkerboard(pixel_pos);
    let rgb = bg * (1.0 - sample.a) + sample.rgb;
    return vec4<f32>(rgb, 1.0);
}
