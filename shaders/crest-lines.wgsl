// Crest lines: black, with a thin white stroke along the top edge of each wave.
//
// 1. Smooth the brightness, wider across than down, so ripples merge into long strands.
// 2. Find edges: places where the brightness changes fastest.
// 3. Thin each edge to its exact middle, and draw that as a line of fixed width.
// 4. Keep the strong ones where light water sits above dark, which is a crest seen from the
//    front.
// 5. Follow each one along its length, so that it is drawn whole or not at all. Everything
//    else is black.

// How much detail is smoothed away, in pixels, at the top of the picture.
// @param detail 2.6 1 8
// How many times more is smoothed at the bottom, where the waves are nearer and larger.
// @param near 1.4 1 6
// How much wider than tall the smoothing is. More makes longer, calmer strokes.
// @param stretch 2.8 1 5
// How strong an edge has to be. More leaves fewer lines.
// @param threshold 0.31 0 1
// How much lines gather on the big dark swells and leave the light water between them black.
// @param swell 1.5 0 2
// How far each way an edge is followed, in pixels, to find out whether it is a strong one.
// @param reach 90 10 200
// How much weaker than the threshold a stretch may be when the line is strong further along.
// More closes gaps.
// @param join 0.7 0 0.95
// How long a line has to be, in pixels. More leaves out the short dashes.
// @param shortest 60 0 160
// Line width in pixels.
// @param width 2.6 1 8
// Only edges with light above dark. Off draws both sides of every wave.
// @toggle crests on

// How many steps an edge is followed in, each way.
const STEPS: i32 = 18;
fn gray(uv: vec2f, pixels: f32) -> f32 {
    return luma(src_blur(uv, pixels).rgb);
}

struct Edge {
    // Which way the picture gets brighter, in pixels.
    normal: vec2f,
    // How much brighter it gets over the size of the smoothing.
    strength: f32,
    // How many pixels along `normal` the middle of the edge is, or far off if there is none.
    offset: f32,
}

fn smoothing(uv: vec2f) -> vec2f {
    let sigma = params.detail * mix(1.0, params.near, uv.y);
    return vec2f(sigma * params.stretch, sigma);
}

// Looks at `taps` samples on each side of the middle, `spacing` standard deviations apart.
fn edge_at(uv: vec2f, taps: i32, spacing: f32) -> Edge {
    let size = smoothing(uv);

    // One pass over the neighborhood gives the smoothed brightness's first, second and third
    // derivatives, by weighting the samples with the derivatives of a Gaussian.
    var d1 = vec2f(0.0);
    var d2 = vec3f(0.0); // xx, xy, yy
    var d3 = vec4f(0.0); // xxx, xxy, xyy, yyy
    var total = 0.0;
    for (var j = -taps; j <= taps; j++) {
        for (var i = -taps; i <= taps; i++) {
            let t = vec2f(f32(i), f32(j)) * spacing;
            let weight = exp(-0.5 * dot(t, t));
            let value = gray(uv + t * size / u.resolution, size.y * spacing) * weight;
            let h2 = t * t - 1.0;
            let h3 = t * (t * t - 3.0);
            d1 += value * t;
            d2 += value * vec3f(h2.x, t.x * t.y, h2.y);
            d3 += value * vec4f(h3.x, h2.x * t.y, t.x * h2.y, h3.y);
            total += weight;
        }
    }
    d1 /= total;
    // From units of the kernel to pixels.
    let s = 1.0 / size;
    d2 = d2 / total * vec3f(s.x * s.x, s.x * s.y, s.y * s.y);
    d3 = d3 / total * vec4f(s.x * s.x * s.x, s.x * s.x * s.y, s.x * s.y * s.y, s.y * s.y * s.y);

    // Along the slope `n`, an edge's middle is where the second derivative crosses zero. How
    // far away that is follows from the third, which is negative at a peak in steepness.
    let n = d1 * s / max(length(d1 * s), 1e-6);
    let second = dot(d2, vec3f(n.x * n.x, 2.0 * n.x * n.y, n.y * n.y));
    let third = dot(d3, vec4f(
        n.x * n.x * n.x, 3.0 * n.x * n.x * n.y, 3.0 * n.x * n.y * n.y, n.y * n.y * n.y));
    return Edge(n, dot(d1, n), second / max(-third, 1e-9));
}

// How far to go from `at` towards `ahead` to the next column of a grid, or row where the way is
// steep. Every pixel of a line then looks at the same places on it, and they all agree on
// whether to draw it. Without that, faint lines come out dotted.
fn to_grid(at: vec2f, ahead: vec2f, stride: f32) -> f32 {
    let flat = abs(ahead.x) >= abs(ahead.y);
    let place = select(at.y, at.x, flat) / stride;
    let way = select(ahead.y, ahead.x, flat);
    // A quarter on, so that a column just left is not come back to.
    let next = select(ceil(place - 1.25), floor(place + 1.25), way > 0.0);
    return abs(next - place) * stride / abs(way);
}

fn shade(uv: vec2f) -> vec4f {
    let black = vec4f(0.0, 0.0, 0.0, 1.0);
    // The bar is lower where the water around is darker than the water around that.
    let size = smoothing(uv);
    let sigma = size.y;
    let around = gray(uv, 24.0 * sigma) - gray(uv, 120.0 * sigma);
    let bar = params.threshold * 0.5;
    let cut = max(bar + params.swell * around, bar * 0.6);
    let low = cut * (1.0 - params.join);

    // A rough look first, as most pixels are nowhere near a crest.
    let step = size / u.resolution;
    let rough = 0.5 * vec2f(
        gray(uv + vec2f(step.x, 0.0), sigma) - gray(uv - vec2f(step.x, 0.0), sigma),
        gray(uv + vec2f(0.0, step.y), sigma) - gray(uv - vec2f(0.0, step.y), sigma));
    if length(rough) < 0.4 * low || (params.crests > 0.5 && rough.y > 0.4 * low) {
        return black;
    }

    let here = edge_at(uv, 3, 0.9);
    let line = 1.0 - smoothstep(-0.5, 0.5, abs(here.offset) - params.width * 0.5);

    // Down is positive, so light above dark slopes the other way. Most pixels end here.
    let crest = params.crests < 0.5 || here.normal.y < -0.3;
    if line <= 0.0 || here.strength < low || !crest {
        return black;
    }

    // Follow the edge both ways, back onto its middle at every step, until it fades out. It
    // is drawn whole if it is strong anywhere on the way, so a weak stretch leaves no gap.
    // Coarser looks do for this, as the line is placed already.
    var strongest = here.strength;
    var followed = 0.0;
    let stride = params.reach / f32(STEPS);
    for (var side = -1.0; side < 2.0; side += 2.0) {
        var at = uv + here.normal * here.offset / u.resolution;
        var normal = here.normal;
        var missed = 0;
        for (var k = 0; k < STEPS; k++) {
            // Strong and long enough already: the rest of it changes nothing.
            if strongest > cut + 0.01 && followed > params.shortest + 8.0 {
                break;
            }
            let ahead = side * vec2f(-normal.y, normal.x);
            let far = to_grid(at * u.resolution, ahead, stride);
            at += ahead * far / u.resolution;
            let next = edge_at(at, 2, 1.1);
            if next.strength < low || abs(next.offset) > 2.0 * sigma
                || dot(next.normal, normal) < 0.5 {
                // A bad spot or two is stepped over. More is the end of the edge.
                missed++;
                if missed > 2 {
                    break;
                }
                continue;
            }
            missed = 0;
            at += next.normal * next.offset / u.resolution;
            strongest = max(strongest, next.strength);
            followed += far;
            normal = next.normal;
        }
    }
    let strong = smoothstep(cut, cut + 0.01, strongest);
    let long = smoothstep(params.shortest - 8.0, params.shortest + 8.0, followed);
    return vec4f(vec3f(line * strong * long), 1.0);
}
