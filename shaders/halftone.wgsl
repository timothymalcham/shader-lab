// Newsprint halftone: a rotated grid of ink dots whose size follows the darkness.
// @param cell 9 3 40
// @param angle 0.6 0 1.57
// @param dot_size 0.72 0.3 1
const PAPER: vec3f = vec3f(0.96, 0.94, 0.88);
const INK: vec3f = vec3f(0.08, 0.07, 0.10);

fn shade(uv: vec2f) -> vec4f {
    let rotation = mat2x2f(
        cos(params.angle), -sin(params.angle),
        sin(params.angle), cos(params.angle),
    );
    let p = rotation * (uv * u.resolution);
    let size = params.cell;
    let cell = floor(p / size);
    let in_cell = p / size - cell - vec2f(0.5);

    // Every dot takes its size from the asset at the dot's own center.
    let center = (transpose(rotation) * ((cell + vec2f(0.5)) * size)) / u.resolution;
    let darkness = 1.0 - luma(src(center).rgb);
    let radius = sqrt(darkness) * params.dot_size;

    let edge = 1.0 / size;
    let ink = 1.0 - smoothstep(radius - edge, radius + edge, length(in_cell));
    return vec4f(mix(PAPER, INK, ink), 1.0);
}
