// Ordered (Bayer 4x4) dithering down to a two-tone palette, in chunky pixels.
// @param pixel 3.5 1 16
// @param bias -0.24 -0.5 0.5
// @toggle invert off
// @color dark #121729
// @color light #ede3c7

fn bayer(cell: vec2u) -> f32 {
    const M = array<f32, 16>(
        0.0, 8.0, 2.0, 10.0,
        12.0, 4.0, 14.0, 6.0,
        3.0, 11.0, 1.0, 9.0,
        15.0, 7.0, 13.0, 5.0,
    );
    return (M[(cell.y % 4u) * 4u + (cell.x % 4u)] + 0.5) / 16.0;
}

fn shade(uv: vec2f) -> vec4f {
    let cell = floor(uv * u.resolution / max(params.pixel, 1.0));
    let center = (cell + vec2f(0.5)) * max(params.pixel, 1.0) / u.resolution;
    let level = luma(src(center).rgb) + params.bias;
    let on = abs(params.invert - step(bayer(vec2u(cell)), level));
    return vec4f(mix(params.dark, params.light, on), 1.0);
}
