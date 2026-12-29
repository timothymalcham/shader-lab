// Appended after every shader in shaders/. See shaders/README.md for the contract.

struct Uniforms {
    // Size in pixels of the area the shader is drawn into.
    resolution: vec2f,
    // Size in pixels of the asset (image or current video frame).
    asset_size: vec2f,
    // Seconds since the shader was selected or restarted. Stops while paused.
    time: f32,
    // Seconds since the previous frame.
    delta: f32,
    // Frames drawn since the shader was selected or restarted.
    frame: u32,
    // 1 while the mouse button is held down over the preview, otherwise 0.
    mouse_down: f32,
    // Where the pointer is over the picture, in the same coordinates as `uv`. It stays where
    // the pointer left the preview, and starts in the middle.
    mouse: vec2f,
    // Size in pixels of the picture named by the shader's `// @texture` line, or 1 by 1.
    tex_size: vec2f,
    // How loud the video's sound is at the frame being drawn: 0 for silence, 1 for the
    // loudest the video gets. 0 for an asset without sound.
    level: f32,
    // Seconds from the start of the part of the video that is kept to the frame being drawn.
    // Over a picture, the same in the video that an export makes of it.
    position: f32,
    // How many seconds that part is long.
    length: f32,
    // How far the change named by the shader's `// @change` line is: 0 before it, 1 after it.
    change: f32,
    // How much of the second picture `tex` spreads over the frame, across and down, by the
    // shader's `// @fit` line: 1 is all of it, less crops it, and more leaves bars.
    tex_fit: vec2f,
}

// Binding 3 is `params`, generated from the shader's `// @param`, `// @color` and `// @toggle` lines.
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_smp: sampler;
@group(0) @binding(4) var prev_tex: texture_2d<f32>;
@group(0) @binding(5) var tex_tex: texture_2d<f32>;

// The asset at `uv` (0,0 = top left, 1,1 = bottom right), bilinear, clamped at the edges.
fn src(uv: vec2f) -> vec4f {
    return textureSampleLevel(src_tex, src_smp, uv, 0.0);
}

// The asset at `uv`, blurred to about `pixels` of its own pixels across. Free of cost however
// wide: it reads smaller copies of the picture that are made only for shaders that call it.
fn src_blur(uv: vec2f, pixels: f32) -> vec4f {
    return textureSampleLevel(src_tex, src_smp, uv, log2(max(pixels, 1.0)));
}

// The asset's texel at integer pixel coordinates, unfiltered.
fn src_px(px: vec2i) -> vec4f {
    let size = vec2i(textureDimensions(src_tex));
    return textureLoad(src_tex, clamp(px, vec2i(0), size - vec2i(1)), 0);
}

// Where in the second picture the frame's `uv` is. Outside 0 to 1 it is on a bar.
fn sl_tex_at(uv: vec2f) -> vec2f {
    return (saturate(uv) - 0.5) * u.tex_fit + 0.5;
}

// The picture named by the shader's `// @texture` line at `uv`, bilinear, clamped at the
// edges. Black where it is fitted with bars. All zeros, alpha included, in a shader without
// that line.
fn tex(uv: vec2f) -> vec4f {
    let color = textureSampleLevel(tex_tex, src_smp, sl_tex_at(uv), 0.0);
    return select(vec4f(0.0, 0.0, 0.0, 1.0), color, tex_inside(uv));
}

// Whether that picture reaches `uv`, which it does everywhere unless it is fitted with bars.
fn tex_inside(uv: vec2f) -> bool {
    let at = sl_tex_at(uv);
    return all(at >= vec2f(0.0)) && all(at <= vec2f(1.0));
}

// That picture's texel at integer pixel coordinates, unfiltered.
fn tex_px(px: vec2i) -> vec4f {
    let size = vec2i(textureDimensions(tex_tex));
    return textureLoad(tex_tex, clamp(px, vec2i(0), size - vec2i(1)), 0);
}

// What this shader drew at `uv` in the frame before. All zeros, alpha included, until it has
// drawn a frame.
fn prev(uv: vec2f) -> vec4f {
    return textureSampleLevel(prev_tex, src_smp, uv, 0.0);
}

// Colors arrive gamma-encoded (sRGB), exactly as stored in the file. Convert when the math
// needs linear light (blurs, blends, lighting), then convert back.
fn to_linear(c: vec3f) -> vec3f {
    return pow(c, vec3f(2.2));
}

fn to_srgb(c: vec3f) -> vec3f {
    return pow(max(c, vec3f(0.0)), vec3f(1.0 / 2.2));
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

struct SlVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn sl_vertex(@builtin(vertex_index) index: u32) -> SlVertex {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    var out: SlVertex;
    out.position = vec4f(corner * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
    out.uv = corner;
    return out;
}

@fragment
fn sl_fragment(in: SlVertex) -> @location(0) vec4f {
    // A picture's channels go from 0 to 1, wherever it is kept.
    return saturate(shade(in.uv));
}
