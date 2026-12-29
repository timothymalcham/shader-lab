// Goes from the asset to a second picture by flying into it: the asset rushes closer, and the
// second comes up from behind at the same speed and stops when it fills the frame. `x` and
// `y` are the place flown to. `moment` is when, from the start of the video at 0 to its end
// at 1.
// @texture test-pattern.png
// @fit fill
// @offset 0 -10 10
// @speed 1 0 4
// @param moment 0.5 0 1
// @param seconds 0.8 0.1 5
// @change moment seconds
// @param zoom 4 1.5 10
// @param smear 0.5 0 1
// @param x 0.5 0 1
// @param y 0.5 0 1

const SAMPLES: i32 = 32;

// A different start for the samples of neighboring pixels, which hides the steps between them.
fn scatter(uv: vec2f) -> f32 {
    let p = floor(uv * u.resolution);
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
}

// Past its edges, a picture goes on as in a mirror, so that a small one has no border.
fn mirrored(uv: vec2f) -> vec2f {
    return 1.0 - abs(fract(uv * 0.5) * 2.0 - 1.0);
}

fn shade(uv: vec2f) -> vec4f {
    let middle = vec2f(params.x, params.y);
    let moved = smoothstep(0.0, 1.0, u.change);
    let fast = 4.0 * u.change * (1.0 - u.change);
    // The one gives way to the other while both move fastest.
    let second = smoothstep(0.35, 0.65, u.change);

    let start = scatter(uv);
    var sum = vec3f(0.0);
    var total = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let off = (f32(i) + start) / f32(SAMPLES) - 0.5;
        // Less at the ends, so that a bright edge fades out instead of being cut off.
        let weight = 1.001 - abs(off) * 2.0;
        total += weight;
        // Growing by the same factor at every step is what looks like flying evenly.
        let closer = moved + off * params.smear * fast * 0.4;
        if second < 1.0 {
            let place = (uv - middle) / pow(params.zoom, closer) + middle;
            sum += to_linear(src(mirrored(place)).rgb) * (1.0 - second) * weight;
        }
        if second > 0.0 {
            let place = (uv - middle) / pow(params.zoom, closer - 1.0) + middle;
            let color = tex(mirrored(place));
            sum += to_linear(color.rgb * color.a) * second * weight;
        }
    }
    return vec4f(to_srgb(sum / total), src(uv).a);
}
