// Shows the asset only where a second picture is bright, and a plain color elsewhere. Any
// picture or video in assets/ can be the second: change the name on the texture line.
// @texture mandelbrot.mp4
// @fit fill
// @offset 0 -10 10
// @speed 1 0 4
// @param threshold 0.5 0 1
// @param softness 0.1 0 0.5
// @color background #0b0b0f
// @toggle invert off

fn shade(uv: vec2f) -> vec4f {
    let color = src(uv);
    let mask = tex(uv);
    let soft = max(params.softness, 0.002);
    let bright = smoothstep(
        params.threshold - soft,
        params.threshold + soft,
        luma(mask.rgb) * mask.a,
    );
    let shown = mix(bright, 1.0 - bright, params.invert);
    let mixed = mix(to_linear(params.background), to_linear(color.rgb), shown);
    return vec4f(to_srgb(mixed), color.a);
}
