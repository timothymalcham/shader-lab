// Color grade from a lookup table: a picture that holds, for every color, the color it
// becomes. The table is a Hald CLUT of level 8, 512 pixels square, which image editors and
// ffmpeg can make and apply looks to:
//
//     ffmpeg -f lavfi -i haldclutsrc=8 -vf "curves=preset=vintage" -frames:v 1 vintage.png
//
// @texture textures/teal-orange.png
// @param amount 1 0 1

// What the table holds for a color whose channels are each 0 to 63.
fn graded(color: vec3i) -> vec3f {
    let index = color.r + color.g * 64 + color.b * 4096;
    return tex_px(vec2i(index % 512, index / 512)).rgb;
}

fn shade(uv: vec2f) -> vec4f {
    let color = src(uv);
    // The table has 64 steps a channel. Colors between the steps are mixed from the eight
    // around them.
    let place = clamp(color.rgb, vec3f(0.0), vec3f(1.0)) * 63.0;
    let low = vec3i(floor(place));
    let high = min(low + vec3i(1), vec3i(63));
    let part = fract(place);
    let near = mix(
        mix(graded(low), graded(vec3i(high.r, low.g, low.b)), part.r),
        mix(graded(vec3i(low.r, high.g, low.b)), graded(vec3i(high.r, high.g, low.b)), part.r),
        part.g,
    );
    let far = mix(
        mix(graded(vec3i(low.r, low.g, high.b)), graded(vec3i(high.r, low.g, high.b)), part.r),
        mix(graded(vec3i(low.r, high.g, high.b)), graded(high), part.r),
        part.g,
    );
    return vec4f(mix(color.rgb, mix(near, far, part.b), params.amount), color.a);
}
