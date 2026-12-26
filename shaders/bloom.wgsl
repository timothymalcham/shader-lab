// Glow: the bright parts of the picture spill light over what is around them.
// @param threshold 0.18 0 1
// @param strength 0.9 0 3
// @param size 24 2 200

fn bright(uv: vec2f, pixels: f32) -> vec3f {
    let color = to_linear(src_blur(uv, pixels).rgb);
    // Only what is brighter than the threshold glows.
    return color * smoothstep(params.threshold, params.threshold + 0.2, luma(color));
}

fn shade(uv: vec2f) -> vec4f {
    // Blurs of several widths, laid over each other, fall off the way light does: a tight
    // core with a wide, faint skirt.
    let glow = bright(uv, params.size * 0.25) * 0.4
        + bright(uv, params.size * 0.5) * 0.3
        + bright(uv, params.size) * 0.2
        + bright(uv, params.size * 2.0) * 0.1;
    let color = to_linear(src(uv).rgb) + glow * params.strength;
    return vec4f(to_srgb(color), 1.0);
}
