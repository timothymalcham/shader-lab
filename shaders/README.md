# Writing a shader

A shader is one `.wgsl` file in this folder (subfolders are fine). The app lists every file
here, recompiles a file the moment it changes on disk, and keeps the last version that
compiled on screen while a new one has errors.

Shaders are [WGSL](https://www.w3.org/TR/WGSL/). Each file defines one function, which
returns the color of the pixel at `uv`:

```wgsl
fn shade(uv: vec2f) -> vec4f {
    return src(uv);
}
```

`uv` runs from `(0, 0)` at the top left of the asset to `(1, 1)` at the bottom right. Helper
functions, constants and structs can go anywhere in the file.

## What a shader can use

Everything below comes from [`src/prelude.wgsl`](../src/prelude.wgsl), which is appended to
every shader. Don't declare bindings, uniforms, or `@vertex` / `@fragment` entry points.

| Name | What it is |
| --- | --- |
| `src(uv: vec2f) -> vec4f` | The asset at `uv`, bilinear, clamped at the edges. |
| `src_px(px: vec2i) -> vec4f` | The asset's texel at integer pixel coordinates, unfiltered. |
| `u.resolution: vec2f` | Size in pixels of the area being drawn. |
| `u.asset_size: vec2f` | Size in pixels of the image or video frame. |
| `u.time: f32` | Seconds since the shader was selected. Stops while paused. |
| `u.delta: f32` | Seconds since the previous frame. |
| `u.frame: u32` | Frames drawn since the shader was selected. |
| `luma(c: vec3f) -> f32` | Brightness of a color. |
| `to_linear(c)`, `to_srgb(c)` | Gamma conversion, see below. |

Names starting with `sl_` or `Sl`, and the names in the table, are taken.

## Things to know

- **Color is gamma-encoded.** `src` returns the values stored in the file, and what `shade`
  returns goes to the screen as is. That suits thresholds, dithering and color grading. For
  blurs, blends and lighting, wrap the math in `to_linear` and `to_srgb`.
- **A shader that never mentions `u.time`, `u.delta` or `u.frame` is drawn once** per asset
  frame, not continuously. Leave them out of effects that don't move.
- **Sample with `src`, not `textureSample`.** `src` works inside loops and branches;
  `textureSample` does not compile there.
- **One pass, no state.** A shader sees the current frame only: no feedback buffer, no
  previous frame, no second texture.
- Sizes meant in screen pixels divide by `u.resolution`; sizes meant in asset pixels divide
  by `u.asset_size`.
- Start the file with a comment that says what the effect is.

Run `cargo test` to check that every shader in this folder compiles.
