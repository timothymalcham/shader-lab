// Newsprint halftone: a rotated grid of ink dots whose size follows the darkness.
const CELL: f32 = 9.0;
const ANGLE: f32 = 0.6;
const PAPER: vec3f = vec3f(0.96, 0.94, 0.88);
const INK: vec3f = vec3f(0.08, 0.07, 0.10);

fn shade(uv: vec2f) -> vec4f {
    let rotation = mat2x2f(cos(ANGLE), -sin(ANGLE), sin(ANGLE), cos(ANGLE));
    let p = rotation * (uv * u.resolution);
    let cell = floor(p / CELL);
    let in_cell = p / CELL - cell - vec2f(0.5);

    // Every dot takes its size from the asset at the dot's own center.
    let center = (transpose(rotation) * ((cell + vec2f(0.5)) * CELL)) / u.resolution;
    let darkness = 1.0 - luma(src(center).rgb);
    let radius = sqrt(darkness) * 0.72;

    let edge = 1.0 / CELL;
    let ink = 1.0 - smoothstep(radius - edge, radius + edge, length(in_cell));
    return vec4f(mix(PAPER, INK, ink), 1.0);
}
