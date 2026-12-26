// Digital breakup: bands of the picture slip sideways and the channels drift apart.
// @param rate 12 1 30
// @param slip 0.415 0 0.6
// @param split 0.012 0 0.05
// @param noise 0.08 0 0.4

fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

fn shade(uv: vec2f) -> vec4f {
    let tick = floor(u.time * params.rate);
    let band = floor(uv.y * mix(6.0, 28.0, hash(vec2f(tick, 3.0))));

    // Most bands stay put; a few jump.
    let chance = hash(vec2f(band, tick));
    let slip = select(0.0, (hash(vec2f(tick, band)) - 0.5) * params.slip, chance > 0.82);

    let split = params.split * 0.33 + params.split * hash(vec2f(tick, 7.0)) * step(0.6, chance);
    let p = vec2f(fract(uv.x + slip), uv.y);
    var color = vec3f(
        src(p + vec2f(split, 0.0)).r,
        src(p).g,
        src(p - vec2f(split, 0.0)).b,
    );

    let noise = hash(uv * u.resolution + vec2f(tick));
    color += (noise - 0.5) * params.noise;
    return vec4f(color, 1.0);
}
