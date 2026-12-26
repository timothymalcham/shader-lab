// Video feedback: each frame is laid over the one before it, which is drawn slightly larger
// and turned, so the picture leaves a tunnel of fading copies of itself.
// @param amount 0.7 0 0.98
// @param zoom 1.03 0.9 1.1
// @param spin 0.01 -0.1 0.1
// @toggle lighten off

fn shade(uv: vec2f) -> vec4f {
    let aspect = vec2f(u.resolution.x / u.resolution.y, 1.0);
    let rotation = mat2x2f(
        cos(params.spin), -sin(params.spin),
        sin(params.spin), cos(params.spin),
    );
    // Reading the frame before from nearer its middle draws it larger.
    let centered = (uv - vec2f(0.5)) * aspect;
    let origin = (rotation * centered) / params.zoom / aspect + vec2f(0.5);

    let now = src(uv).rgb;
    // The frame before has no alpha until there is one, which keeps the start from being dark.
    let before = prev(origin);
    let amount = params.amount * before.a;
    // Lightening keeps the picture as it is and adds the copies only where they are brighter.
    let blended = mix(now, before.rgb, amount);
    let lightened = max(now, before.rgb * amount);
    return vec4f(mix(blended, lightened, params.lighten), 1.0);
}
