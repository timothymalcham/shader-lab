// Splits the color channels apart, more strongly toward the edges, like a cheap lens.
// @param strength 0.015 0 0.1

fn shade(uv: vec2f) -> vec4f {
    let from_center = uv - vec2f(0.5);
    let offset = from_center * dot(from_center, from_center) * params.strength * 4.0;
    let r = src(uv + offset * 2.0).r;
    let g = src(uv).g;
    let b = src(uv - offset * 2.0).b;
    return vec4f(r, g, b, 1.0);
}
