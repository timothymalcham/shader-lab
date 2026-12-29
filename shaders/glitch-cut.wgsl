// Goes from the asset to a second picture through a digital breakup: bands of the frame flip
// from one to the other, slip sideways and lose their colors, most of all in the middle.
// `moment` is when, from the start of the video at 0 to its end at 1.
// @texture test-pattern.png
// @fit fill
// @offset 0 -10 10
// @speed 1 0 4
// @param moment 0.5 0 1
// @param seconds 0.6 0.1 5
// @change moment seconds
// @param rate 15 2 30
// @param bands 14 2 60
// @param slip 0.3 0 1
// @param split 0.02 0 0.1

fn hash(cell: vec2f) -> f32 {
    let p = fract(cell.xyx * 0.1031);
    let q = p + dot(p, p.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn picture(place: vec2f, second: bool) -> vec3f {
    if second {
        let color = tex(place);
        return color.rgb * color.a;
    }
    return src(place).rgb;
}

fn shade(uv: vec2f) -> vec4f {
    // It holds still between jumps, which come `rate` times a second.
    let tick = floor(u.position * params.rate);
    let broken = 4.0 * u.change * (1.0 - u.change);

    // Bands of two sizes, somewhere else after every jump.
    let coarse = floor(uv.y * params.bands * 0.4 + hash(vec2f(tick, 1.0)));
    let fine = floor(uv.y * params.bands + hash(vec2f(tick, 2.0)));
    let band = select(fine, coarse + 100.0, hash(vec2f(coarse, tick + 3.0)) < 0.5);

    let second = hash(vec2f(band, tick + 11.0)) < u.change;
    let chance = hash(vec2f(band, tick + 23.0));
    let slip = select(0.0, (chance - 0.7) / 0.3 - 0.5, chance > 0.7) * params.slip * broken;
    let split = params.split * broken * (0.3 + hash(vec2f(band, tick + 37.0)));

    // What slips out at one side comes back in at the other.
    let place = vec2f(select(uv.x, fract(uv.x + slip), slip != 0.0), uv.y);
    let color = vec3f(
        picture(place + vec2f(split, 0.0), second).r,
        picture(place, second).g,
        picture(place - vec2f(split, 0.0), second).b,
    );
    return vec4f(color, src(uv).a);
}
