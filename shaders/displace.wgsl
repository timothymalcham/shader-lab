// The asset seen through a second picture as if that were pressed into glass: it bends where
// the second goes from dark to bright, and is left alone where that is even. Any picture or
// video in assets/ can be the second: change the name on the texture line.
// @texture mandelbrot.mp4
// @fit fill
// @offset 0 -10 10
// @speed 1 0 4
// @param strength 0.25 -1 1
// @param detail 0.03 0.002 0.1
// @param split 0.15 0 1

// Which way the second picture gets brighter at `uv`, and by how much, over a circle that is
// `detail` of the picture's height in radius.
fn slope(uv: vec2f) -> vec2f {
    let across = vec2f(u.resolution.y / u.resolution.x, 1.0) * params.detail;
    var sum = vec2f(0.0);
    for (var i = 0; i < 12; i++) {
        let angle = f32(i) * 6.2831853 / 12.0;
        let direction = vec2f(cos(angle), sin(angle));
        // Two rings, so that fine detail does not come through as noise.
        let near = luma(tex(uv + direction * across * 0.5).rgb);
        let far = luma(tex(uv + direction * across).rgb);
        sum += direction * (near + far);
    }
    return sum / 12.0;
}

fn shade(uv: vec2f) -> vec4f {
    let aspect = vec2f(u.resolution.y / u.resolution.x, 1.0);
    let bend = slope(uv) * params.strength * aspect;
    // Glass bends blue more than red.
    let red = src(uv + bend * (1.0 - params.split)).r;
    let green = src(uv + bend);
    let blue = src(uv + bend * (1.0 + params.split)).b;
    return vec4f(red, green.g, blue, green.a);
}
