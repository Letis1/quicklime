@group(0) @binding(0)
var src_tex: texture_2d<f32>;

@vertex
fn vs_mipmap(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(vertex_index & 1u) * 4 - 1);
    let y = f32(i32((vertex_index >> 1u) & 1u) * 4 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs_mipmap(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let src_dims = vec2<i32>(textureDimensions(src_tex, 0));
    let dst_dims = max(src_dims / 2, vec2<i32>(1));
    let dst_pos = clamp(vec2<i32>(floor(pos.xy)), vec2<i32>(0), dst_dims - vec2<i32>(1));

    let x0 = (dst_pos.x * src_dims.x) / dst_dims.x;
    let x1 = min(max(((dst_pos.x + 1) * src_dims.x) / dst_dims.x, x0 + 1), src_dims.x);
    let y0 = (dst_pos.y * src_dims.y) / dst_dims.y;
    let y1 = min(max(((dst_pos.y + 1) * src_dims.y) / dst_dims.y, y0 + 1), src_dims.y);

    var sum_rgb = vec3<f32>(0.0);
    var sum_a = 0.0;
    var count = 0.0;

    for (var sy: i32 = y0; sy < y1; sy = sy + 1) {
        for (var sx: i32 = x0; sx < x1; sx = sx + 1) {
            let texel = textureLoad(src_tex, vec2<i32>(sx, sy), 0);
            sum_rgb = sum_rgb + texel.rgb * texel.a;
            sum_a = sum_a + texel.a;
            count = count + 1.0;
        }
    }

    if sum_a <= 1e-6 || count <= 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(clamp(sum_rgb / sum_a, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(sum_a / count, 0.0, 1.0));
}
