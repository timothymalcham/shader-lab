// Crest lines: black, with a thin white stroke along the top edge of each wave.
//
// 1. Smooth the brightness, wider across than down, so ripples merge into long strands.
// 2. Find edges: places where the brightness changes fastest.
// 3. Thin each edge to its exact middle, and draw that as a line of fixed width.
// 4. Keep the strong ones where light water sits above dark, which is a crest seen from the
//    front. Everything else is black.

// How much detail is smoothed away, in pixels, at the top of the picture.
// @param detail 2 1 8
// How many times more is smoothed at the bottom, where the waves are nearer and larger.
// @param near 1.4 1 6
// How much wider than tall the smoothing is. More makes longer, calmer strokes.
// @param stretch 2.2 1 5
// How strong an edge has to be. More leaves fewer lines.
// @param threshold 0.3 0 1
// How much lines gather on the big dark swells and leave the light water between them black.
// @param swell 1.5 0 2
// How far along an edge its strength is averaged, in pixels. More drops specks.
// @param reach 26 0 60
// Line width in pixels.
// @param width 2.6 1 8
// Only edges with light above dark. Off draws both sides of every wave.
// @toggle crests on

// Samples on each side of the middle, and how far apart they are in standard deviations.
const TAPS: i32 = 4;
const SPACING: f32 = 0.7;

fn gray(uv: vec2f, pixels: f32) -> f32 {
    return luma(src_blur(uv, pixels).rgb);
}

// The change in brightness over `size`, across and down.
fn slope(uv: vec2f, size: vec2f) -> vec2f {
    let step = size / u.resolution;
    let x = vec2f(step.x, 0.0);
    let y = vec2f(0.0, step.y);
    return 0.5 * vec2f(
        gray(uv + x, size.y) - gray(uv - x, size.y),
        gray(uv + y, size.y) - gray(uv - y, size.y),
    );
}

fn shade(uv: vec2f) -> vec4f {
    let sigma = params.detail * mix(1.0, params.near, uv.y);
    let size = vec2f(sigma * params.stretch, sigma);

    // One pass over the neighborhood gives the smoothed brightness's first, second and third
    // derivatives, by weighting the samples with the derivatives of a Gaussian.
    var d1 = vec2f(0.0);
    var d2 = vec3f(0.0); // xx, xy, yy
    var d3 = vec4f(0.0); // xxx, xxy, xyy, yyy
    var total = 0.0;
    for (var j = -TAPS; j <= TAPS; j++) {
        for (var i = -TAPS; i <= TAPS; i++) {
            let t = vec2f(f32(i), f32(j)) * SPACING;
            let weight = exp(-0.5 * dot(t, t));
            let value = gray(uv + t * size / u.resolution, sigma * SPACING) * weight;
            let h2 = t * t - 1.0;
            let h3 = t * (t * t - 3.0);
            d1 += value * t;
            d2 += value * vec3f(h2.x, t.x * t.y, h2.y);
            d3 += value * vec4f(h3.x, h2.x * t.y, t.x * h2.y, h3.y);
            total += weight;
        }
    }
    // From units of the kernel to pixels.
    let s = 1.0 / size;
    d1 = d1 / total * s;
    d2 = d2 / total * vec3f(s.x * s.x, s.x * s.y, s.y * s.y);
    d3 = d3 / total * vec4f(s.x * s.x * s.x, s.x * s.x * s.y, s.x * s.y * s.y, s.y * s.y * s.y);

    // Along the slope `n`, an edge's middle is where the second derivative crosses zero. How
    // far away that is follows from the third, which is negative at a peak in steepness.
    let n = d1 / max(length(d1), 1e-6);
    let second = dot(d2, vec3f(n.x * n.x, 2.0 * n.x * n.y, n.y * n.y));
    let third = dot(d3, vec4f(
        n.x * n.x * n.x, 3.0 * n.x * n.x * n.y, 3.0 * n.x * n.y * n.y, n.y * n.y * n.y));
    let distance = abs(second) / max(-third, 1e-9);
    let line = 1.0 - smoothstep(-0.5, 0.5, distance - params.width * 0.5);

    // An edge that stays strong along its own direction is a crest, and one that does not is
    // a glint.
    let along = vec2f(-n.y, n.x) * params.reach / u.resolution;
    var strength = 0.0;
    for (var k = -2; k <= 2; k++) {
        strength += dot(slope(uv + along * f32(k) * 0.5, size), n) / 5.0;
    }
    // The bar is lower where the water around is darker than the water around that.
    let around = gray(uv, 24.0 * sigma) - gray(uv, 120.0 * sigma);
    let bar = params.threshold * 0.5;
    let cut = max(bar + params.swell * around, bar * 0.6);
    var keep = smoothstep(cut, cut + 0.015, strength);
    if params.crests > 0.5 {
        // Down is positive, so light above dark slopes the other way.
        keep *= step(n.y, -0.3);
    }
    return vec4f(vec3f(line * keep), 1.0);
}
