// Goes from the asset to a second picture by brightness: the second comes in through the
// brightest parts of the asset first and the darkest last. `dark_first` turns that around,
// and `by_second` goes by the brightness of the second picture instead. `smoothing` keeps
// fine detail of the asset from breaking up the edge. `moment` is when, from the start of the
// video at 0 to its end at 1.
// @texture test-pattern.png
// @fit fill
// @offset 0 -10 10
// @speed 1 0 4
// @param moment 0.5 0 1
// @param seconds 1.5 0.1 5
// @change moment seconds
// @param softness 0.2 0 1
// @param smoothing 8 1 100
// @toggle dark_first off
// @toggle by_second off

fn shade(uv: vec2f) -> vec4f {
    let before = src(uv);
    let after = tex(uv);

    // When the change reaches this place: 0 for the first ones, 1 for the last.
    let bright = luma(select(
        src_blur(uv, params.smoothing).rgb,
        after.rgb,
        params.by_second > 0.5,
    ));
    let order = select(1.0 - bright, bright, params.dark_first > 0.5);
    let soft = max(params.softness, 0.002);
    let second = saturate((u.change * (1.0 + soft) - order) / soft);

    let mixed = mix(to_linear(before.rgb), to_linear(after.rgb), second * after.a);
    return vec4f(to_srgb(mixed), before.a);
}
