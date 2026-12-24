// The picture seen through moving water.
fn shade(uv: vec2f) -> vec4f {
    let aspect = u.resolution.x / u.resolution.y;
    let p = vec2f(uv.x * aspect, uv.y);
    let wave = vec2f(
        sin(p.y * 18.0 + u.time * 1.7) + sin((p.x + p.y) * 11.0 - u.time * 1.1),
        cos(p.x * 16.0 - u.time * 1.4) + cos((p.x - p.y) * 9.0 + u.time * 0.9),
    );
    let color = src(uv + wave * 0.004).rgb;
    // Light gathers where the surface bends.
    let glint = pow(max(0.0, wave.x * wave.y * 0.25), 3.0) * 0.35;
    return vec4f(color + vec3f(glint), 1.0);
}
