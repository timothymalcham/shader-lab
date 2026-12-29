// Lays a second picture over the asset, stretched to fit. Any picture or video in assets/ can
// be the second: change the name on the texture line.
// @texture test-pattern.png
// @offset 0 -10 10
// @speed 1 0 4
// @param amount 0.5 0 1
// @toggle multiply off
// @toggle screen off

fn shade(uv: vec2f) -> vec4f {
    let below = src(uv);
    let above = tex(uv);
    var mixed = above.rgb;
    if params.multiply > 0.5 {
        mixed = below.rgb * above.rgb;
    } else if params.screen > 0.5 {
        mixed = 1.0 - (1.0 - below.rgb) * (1.0 - above.rgb);
    }
    return vec4f(mix(below.rgb, mixed, params.amount * above.a), below.a);
}
