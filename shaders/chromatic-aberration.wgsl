// Splits the color channels apart, more strongly toward the edges, like a cheap lens.
const STRENGTH: f32 = 0.012;

fn shade(uv: vec2f) -> vec4f {
    let from_center = uv - vec2f(0.5);
    let offset = from_center * dot(from_center, from_center) * STRENGTH * 4.0;
    let r = src(uv + offset * 2.0).r;
    let g = src(uv).g;
    let b = src(uv - offset * 2.0).b;
    return vec4f(r, g, b, 1.0);
}
