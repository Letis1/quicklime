struct ViewportUniforms {
    viewport_size: vec2<f32>,
    image_size: vec2<f32>,
    pan_offset: vec2<f32>,
    zoom: f32,
    flags: u32,
    tile_origin: vec2<f32>,
    tile_size: vec2<f32>,
    tile_apron: vec2<f32>,
    _pad: vec2<f32>,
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

fn sample_catmull_rom_texel(texel_pos: vec2<f32>) -> vec4<f32> {
    let max_mip = max(i32(textureNumLevels(image_texture)) - 1, 0);
    let mip = select(
        0,
        clamp(i32(floor(log2(1.0 / uniforms.zoom))) - 1, 0, max_mip),
        uniforms.zoom < 0.5,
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
    let max_mip = max(i32(textureNumLevels(image_texture)) - 1, 0);
    let mip = select(
        0,
        clamp(i32(floor(log2(1.0 / uniforms.zoom))) - 1, 0, max_mip),
        uniforms.zoom < 0.5,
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

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Linear RGB for #16171a on an sRGB render target.
    let backdrop = vec3<f32>(0.0080, 0.0086, 0.0103);
    let has_image = (uniforms.flags & 1u) != 0u;
    let smooth_enabled = (uniforms.flags & 2u) != 0u;
    let monochrome = (uniforms.flags & 4u) != 0u;
    let tiled_detail = (uniforms.flags & 8u) != 0u;
    let overlay_patch = (uniforms.flags & 16u) != 0u;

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

    if tiled_detail || overlay_patch {
        let img_px = (pixel_pos - top_left) / uniforms.zoom;
        let tile_end = uniforms.tile_origin + uniforms.tile_size;
        if img_px.x < uniforms.tile_origin.x
            || img_px.x >= tile_end.x
            || img_px.y < uniforms.tile_origin.y
            || img_px.y >= tile_end.y
        {
            discard;
        }
        let tex_dims = vec2<i32>(textureDimensions(image_texture, 0));
        let max_coord = tex_dims - vec2<i32>(1, 1);
        let full_res_patch =
            tex_dims.x == i32(uniforms.tile_size.x) && tex_dims.y == i32(uniforms.tile_size.y);
        let local_px = select(
            img_px - uniforms.tile_origin + uniforms.tile_apron,
            ((img_px - uniforms.tile_origin) / max(uniforms.tile_size, vec2<f32>(1.0)))
                * vec2<f32>(tex_dims),
            overlay_patch && !full_res_patch,
        );
        var sample: vec4<f32>;
        if is_one_to_one && (!overlay_patch || full_res_patch) {
            let texel_coord = vec2<i32>(floor(pixel_pos - top_left))
                - vec2<i32>(uniforms.tile_origin)
                + vec2<i32>(uniforms.tile_apron);
            sample = load_premul(texel_coord, max_coord, 0);
        } else if !smooth_enabled {
            sample = sample_nearest_texel_premul(local_px);
        } else if uniforms.zoom < 1.0 && (!overlay_patch || full_res_patch) {
            sample = sample_catmull_rom_texel(local_px);
        } else {
            sample = sample_bilinear_texel_premul(local_px);
        }
        if monochrome {
            let luma = dot(sample.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            sample = vec4<f32>(vec3<f32>(luma), sample.a);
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

    let bg = checkerboard(pixel_pos);
    let rgb = bg * (1.0 - sample.a) + sample.rgb;
    return vec4<f32>(rgb, 1.0);
}
