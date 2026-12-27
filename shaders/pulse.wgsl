// Pulse: the picture swells, brightens and splits its colors with the video's sound.
// It does nothing over an asset without sound.
// @param swell 0.08 0 0.3
// @param glow 0.5 0 2
// @param split 0.01 0 0.05

fn shade(uv: vec2f) -> vec4f {
    let level = u.level;
    let from_center = uv - 0.5;
    // Louder draws the picture larger, about its middle.
    let at = 0.5 + from_center / (1.0 + params.swell * level);
    // And pulls red and blue apart, more toward the edges.
    let apart = from_center * params.split * level;
    let color = vec3f(src(at + apart).r, src(at).g, src(at - apart).b);
    return vec4f(color * (1.0 + params.glow * level), 1.0);
}
