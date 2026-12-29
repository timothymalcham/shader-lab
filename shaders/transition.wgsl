// Goes from the asset to a second picture and back, over and over: a wipe across the frame,
// or a dissolve in patches. Any picture or video in assets/ can be the second: change the name
// on the texture line.
// @texture test-pattern.png
// @param hold 1.5 0 10
// @param seconds 1 0.1 5
// @param angle 0 0 360
// @param softness 0.15 0 1
// @toggle dissolve off

fn hash(cell: vec2f) -> f32 {
    let p = fract(cell.xyx * 0.1031);
    let q = p + dot(p, p.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn noise(p: vec2f) -> f32 {
    let cell = floor(p);
    let f = smoothstep(vec2f(0.0), vec2f(1.0), p - cell);
    return mix(
        mix(hash(cell), hash(cell + vec2f(1.0, 0.0)), f.x),
        mix(hash(cell + vec2f(0.0, 1.0)), hash(cell + vec2f(1.0, 1.0)), f.x),
        f.y,
    );
}

// When the change reaches `uv`: 0 for the first places, 1 for the last.
fn order(uv: vec2f) -> f32 {
    if params.dissolve > 0.5 {
        let p = uv * vec2f(u.resolution.x / u.resolution.y, 1.0);
        let patches = noise(p * 6.0) * 0.6 + noise(p * 17.0) * 0.27 + noise(p * 48.0) * 0.13;
        return smoothstep(0.1, 0.9, patches);
    }
    // At 0 degrees it goes from left to right, at 90 from top to bottom.
    let direction = vec2f(cos(radians(params.angle)), sin(radians(params.angle)));
    let reach = abs(direction.x) + abs(direction.y);
    return dot(uv - 0.5, direction) / reach + 0.5;
}

fn shade(uv: vec2f) -> vec4f {
    // Hold the asset, change, hold the second, change back.
    let leg = params.hold + params.seconds;
    let t = u.time % (2.0 * leg);
    let progress = saturate((t % leg - params.hold) / params.seconds);

    // The edge starts and ends wholly outside the picture, however soft it is.
    let soft = max(params.softness, 0.002);
    var second = saturate((progress * (1.0 + soft) - order(uv)) / soft);
    if t >= leg {
        second = 1.0 - second;
    }
    let from_asset = src(uv);
    let to = tex(uv);
    let mixed = mix(to_linear(from_asset.rgb), to_linear(to.rgb), second * to.a);
    return vec4f(to_srgb(mixed), from_asset.a);
}
