// Goes from the asset to a second picture by pushing it out of the frame, with the smear of a
// fast camera while it moves. It goes to the left, or with `vertical` up, and with `reverse`
// the other way. `moment` is when, from the start of the video at 0 to its end at 1.
// @texture test-pattern.png
// @fit fill
// @offset 0 -10 10
// @speed 1 0 4
// @param moment 0.5 0 1
// @param seconds 0.8 0.1 5
// @change moment seconds
// @param smear 0.4 0 1
// @toggle vertical off
// @toggle reverse off

const SAMPLES: i32 = 32;

// A different start for the samples of neighboring pixels, which hides the steps between them.
fn scatter(uv: vec2f) -> f32 {
    let p = floor(uv * u.resolution);
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
}

// The two pictures side by side: the second is one frame along `way` from the asset.
fn strip(place: vec2f, way: vec2f) -> vec3f {
    let along = dot(place, abs(way));
    let forward = way.x + way.y > 0.0;
    if (forward && along >= 1.0) || (!forward && along < 0.0) {
        let second = tex(place - way);
        return to_linear(second.rgb * second.a);
    }
    return to_linear(src(place).rgb);
}

fn shade(uv: vec2f) -> vec4f {
    let axis = select(vec2f(1.0, 0.0), vec2f(0.0, 1.0), params.vertical > 0.5);
    let way = axis * (1.0 - 2.0 * params.reverse);
    let moved = smoothstep(0.0, 1.0, u.change);
    // Fastest in the middle, and still at both ends.
    let fast = 4.0 * u.change * (1.0 - u.change);

    // The picture is spread along its way, by up to a fourth of the frame. What is past the
    // far edge of either picture is not in the frame, so it is held at the edge.
    let start = scatter(uv);
    var sum = vec3f(0.0);
    var total = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let off = (f32(i) + start) / f32(SAMPLES) - 0.5;
        // Less at the ends, so that a bright edge fades out instead of being cut off.
        let weight = 1.001 - abs(off) * 2.0;
        total += weight;
        let along = clamp(moved + off * params.smear * fast * 0.25, 0.0, 1.0);
        sum += strip(uv + way * along, way) * weight;
    }
    return vec4f(to_srgb(sum / total), src(uv).a);
}
