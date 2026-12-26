// Spotlight: the picture is lit where the pointer is and falls dark around it. Holding the
// mouse button down magnifies what is under the light.
// @param radius 0.25 0.02 1
// @param softness 0.6 0 1
// @param darkness 0.85 0 1
// @param zoom 2 1 6

fn shade(uv: vec2f) -> vec4f {
    // Distances are measured in the picture's height, so the light is round.
    let shape = vec2f(u.asset_size.x / u.asset_size.y, 1.0);
    let distance = length((uv - u.mouse) * shape);
    let light = 1.0 - smoothstep(params.radius * (1.0 - params.softness), params.radius, distance);

    // What is under the light, seen from closer while the button is down.
    let zoom = mix(1.0, params.zoom, u.mouse_down);
    let near = u.mouse + (uv - u.mouse) / zoom;
    let color = src(mix(uv, near, light));
    return vec4f(color.rgb * mix(1.0 - params.darkness, 1.0, light), color.a);
}
