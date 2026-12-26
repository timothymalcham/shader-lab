// Kuwahara filter: flattens texture into brush-like patches while keeping edges, which
// reads as an oil painting. Each pixel takes the mean of its least varied quadrant.
// @param radius 5.52 1 10

fn shade(uv: vec2f) -> vec4f {
    let radius = i32(round(params.radius));
    let texel = 1.0 / u.asset_size;
    var best_mean = vec3f(0.0);
    var best_variance = 1e9;

    for (var quadrant = 0; quadrant < 4; quadrant++) {
        let direction = vec2f(f32(quadrant % 2) * 2.0 - 1.0, f32(quadrant / 2) * 2.0 - 1.0);
        var sum = vec3f(0.0);
        var sum_of_squares = vec3f(0.0);
        for (var y = 0; y <= radius; y++) {
            for (var x = 0; x <= radius; x++) {
                let color = src(uv + vec2f(f32(x), f32(y)) * direction * texel).rgb;
                sum += color;
                sum_of_squares += color * color;
            }
        }
        let count = f32((radius + 1) * (radius + 1));
        let mean = sum / count;
        let spread = sum_of_squares / count - mean * mean;
        let variance = spread.r + spread.g + spread.b;
        if (variance < best_variance) {
            best_variance = variance;
            best_mean = mean;
        }
    }
    return vec4f(best_mean, 1.0);
}
