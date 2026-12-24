// The picture seen through moving water.
// @param strength 0.004 0 0.03
// @param scale 1 0.2 4
// @param speed 1 0 4

fn shade(uv: vec2f) -> vec4f {
    let aspect = u.resolution.x / u.resolution.y;
    let p = vec2f(uv.x * aspect, uv.y) * params.scale;
    let t = u.time * params.speed;
    let wave = vec2f(
        sin(p.y * 18.0 + t * 1.7) + sin((p.x + p.y) * 11.0 - t * 1.1),
        cos(p.x * 16.0 - t * 1.4) + cos((p.x - p.y) * 9.0 + t * 0.9),
    );
    let color = src(uv + wave * params.strength).rgb;
    // Light gathers where the surface bends.
    let glint = pow(max(0.0, wave.x * wave.y * 0.25), 3.0) * 0.35;
    return vec4f(color + vec3f(glint), 1.0);
}
