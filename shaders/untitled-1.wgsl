// The asset at this pixel, unchanged. See shaders/README.md for what's available.
fn shade(uv: vec2f) -> vec4f {
    return src(uv);
}
