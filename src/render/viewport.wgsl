struct ViewportUniforms {
    viewport_size: vec2<f32>,
    image_size: vec2<f32>,
    pan_offset: vec2<f32>,
    zoom: f32,
    has_image: u32,
}

@group(0) @binding(0)
var<uniform> uniforms: ViewportUniforms;

@group(0) @binding(1)
var image_texture: texture_2d<f32>;

@group(0) @binding(2)
var image_sampler: sampler;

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

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Linear RGB for #16171a on an sRGB render target.
    let backdrop = vec3<f32>(0.0080, 0.0086, 0.0103);

    if uniforms.has_image == 0u {
        return vec4<f32>(backdrop, 1.0);
    }

    let pixel_pos = in.uv * uniforms.viewport_size;
    let center = uniforms.viewport_size * 0.5 + uniforms.pan_offset;
    let scaled_size = uniforms.image_size * uniforms.zoom;
    let top_left = center - scaled_size * 0.5;
    let img_uv = (pixel_pos - top_left) / scaled_size;

    if img_uv.x < 0.0 || img_uv.x > 1.0 || img_uv.y < 0.0 || img_uv.y > 1.0 {
        return vec4<f32>(backdrop, 1.0);
    }

    let sample = textureSample(image_texture, image_sampler, img_uv);
    let bg = checkerboard(pixel_pos);
    let rgb = mix(bg, sample.rgb, sample.a);
    return vec4<f32>(rgb, 1.0);
}
