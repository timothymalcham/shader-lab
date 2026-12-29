// Goes from the asset to a second picture once: a wipe across the frame, or a dissolve in
// patches. `moment` is when, from the start of the video at 0 to its end at 1, and it moves
// with a trim. Any picture or video in assets/ can be the second.
// @texture test-pattern.png
// @param moment 0.5 0 1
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
    // At 0 the change starts with the video, and at 1 it is over when the video is.
    let start = params.moment * max(u.length - params.seconds, 0.0);
    let progress = saturate((u.position - start) / params.seconds);

    // The edge starts and ends wholly outside the picture, however soft it is.
    let soft = max(params.softness, 0.002);
    let second = saturate((progress * (1.0 + soft) - order(uv)) / soft);
    let before = src(uv);
    let after = tex(uv);
    let mixed = mix(to_linear(before.rgb), to_linear(after.rgb), second * after.a);
    return vec4f(to_srgb(mixed), before.a);
}
