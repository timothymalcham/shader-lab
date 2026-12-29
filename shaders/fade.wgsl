// Fades in from a color at the start of the video and out to it at the end. At 0 seconds
// there is no fade at that end.
// @param fade_in 1 0 10
// @param fade_out 1 0 10
// @color color #000000

fn shade(uv: vec2f) -> vec4f {
    // The last frame starts a little before the end, and has to be all the way there.
    let left = max(u.length - u.position - 1.0 / 24.0, 0.0);
    // The hair more keeps a fade of 0 seconds from hiding the first or last frame.
    let shown = min(
        saturate((u.position + 0.0001) / max(params.fade_in, 0.0001)),
        saturate((left + 0.0001) / max(params.fade_out, 0.0001)),
    );
    let picture = src(uv);
    // Mixed as stored, not as light, a fade looks even from end to end.
    return vec4f(mix(params.color, picture.rgb, shown), picture.a);
}
