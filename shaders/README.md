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

## Parameters

A comment of this form declares a number that the app shows as a slider:

```wgsl
// @param strength 0.012 0 0.1
//        name     default min max

fn shade(uv: vec2f) -> vec4f {
    return src(uv + vec2f(params.strength, 0.0));
}
```

The shader reads it as `params.strength`, an `f32`. Dragging the slider changes the picture
without recompiling, and letting go writes the new value into the comment as the default, so
the file always holds what is on screen. For a whole number, wrap it:
`i32(round(params.radius))`.

Any such number can move over the video. The **→** beside its slider gives it a second slider,
for where it has got to by the end, and the comment then holds both values:

```wgsl
// @param strength 0->0.05 0 0.1
```

It goes evenly from the one to the other over the part between In and Out, or over the length
of the video an export makes of an image. The shader needs nothing for it: `params.strength`
is the value at the frame being drawn. Presets and looks hold both values too.

Between the two there can be points, each with a value and how far along it is:

```wgsl
// @param strength 0->0.05@42.5%->0.05@60%->0 0 0.1
```

The **+** beside the slider adds one at the playhead. There are no spaces in it, the points are
in order, and two at the same place make a jump. The places are of the part between In and Out,
so moving either of those moves the points: set them first.

A color is declared with `@color` and a hex value, and shows as a color picker:

```wgsl
// @color ink #14121a

fn shade(uv: vec2f) -> vec4f {
    return vec4f(mix(params.ink, vec3f(1.0), luma(src(uv).rgb)), 1.0);
}
```

The shader reads it as `params.ink`, a `vec3f` from 0 to 1, gamma-encoded like the asset.
Picking a color writes the new hex value into the comment.

A switch is declared with `@toggle` and `on` or `off`:

```wgsl
// @toggle invert off

fn shade(uv: vec2f) -> vec4f {
    let color = src(uv).rgb;
    return vec4f(mix(color, vec3f(1.0) - color, params.invert), 1.0);
}
```

The shader reads it as `params.invert`, an `f32` that is 1 when on and 0 when off, so it works
in `mix` or as a factor. To branch on it, write `if params.invert > 0.5`. Flipping the switch
writes `on` or `off` into the comment.

A shader can declare up to 16 parameters of any kind. Prefer one over a `const` for
anything worth tuning by eye.

## Presets

A file beside the shader with the same name and the extension `.presets` holds named sets of
parameter values, which the app shows as buttons above the sliders:

```text
[soft glow]
curvature = 0.12
tint = #ffcc88
roll = on

[flat]
curvature = 0
```

Each value is written as it would be in the shader's own comment. A preset may leave
parameters out, and those keep their values when it is applied. The app writes this file when
a preset is saved or deleted, and picks up edits made to it by hand.

## Chains

The app can stack shaders into a chain, where each one reads the picture the one before it
drew. A shader needs nothing special for this: `src` returns the asset when the shader is
first in the chain and the previous shader's output otherwise. Keep a shader to one effect, so
that it combines with others.

## Looks

A look is a chain with each pass's values, in `looks/<name>.look`. Each `[section]` is a pass,
named after its shader's path in `shaders/` without the extension, with the values written
as the shader's own `// @param`, `// @color` and `// @toggle` lines would write them:

```text
[kuwahara]
radius = 7

[halftone]
cell = 10.1
paper = #fde047

[crt]
off
curvature = 0.12
```

A parameter the look leaves out has the shader's default, and a name the shader does not
declare is ignored, so a look keeps working when its shaders gain or lose parameters. A line
that says `off` keeps the pass in the chain without drawing it, and one that says `defaults`
makes the pass follow the shader's own values instead of holding its own. The app lists a
look as soon as its file is written.

The second picture a pass reads (see below) is in a look too, as
`@texture = textures/noise.png`, so the same shader can read another in each look, and in each
pass.

## Feedback

`prev(uv)` returns what this shader itself drew at `uv` in the frame before, so an effect can
build on its own output: trails, echoes, smears, anything that accumulates.

```wgsl
fn shade(uv: vec2f) -> vec4f {
    // Moving things leave a fading trail.
    return vec4f(max(src(uv).rgb, prev(uv).rgb * 0.95), 1.0);
}
```

- Before the shader has drawn a frame, `prev` returns all zeros, alpha included. That is the
  case after the shader is selected and after Restart.
  Multiply the feedback by `prev(uv).a` to start from the asset instead of from black.
- A shader that calls `prev` is drawn once for each frame of a video, and 30 times a second
  over an image, in the preview as in an export.
- The history is kept at 16 bits per channel, finer than the picture on screen or in a
  file, so a fade by a factor close to 1 goes all the way to black. What `shade` returns
  is held between 0 and 1.
- In a chain, each shader has its own history: `prev` is that shader's output, not the
  chain's.

## A second picture

A shader can read one more picture beside the asset it is drawn over: a lookup table, noise,
a mask, or another asset to blend in. A comment line names it, by its path in `assets/`:

```wgsl
// @texture textures/noise.png

fn shade(uv: vec2f) -> vec4f {
    return vec4f(src(uv).rgb + (tex(uv).rgb - 0.5) * 0.2, 1.0);
}
```

- `tex(uv)` stretches the picture over the whole of `uv`, unless a `// @fit` line says
  otherwise, see below. To repeat it at its own size instead, read it with `tex_px` and wrap
  the coordinates with `%` (see `grain`).
- `assets/textures/` holds pictures made for this: `noise.png`, 256 pixels square with
  different noise in each channel, and `teal-orange.png`, a color lookup table (see `lut`
  for how a table is read and how to make another).
- Any image or video in `assets/` can be named. The app shows a menu of them above the
  sliders, and picking one writes its name into the line, or into the look when the pass is
  of one. `blend`
  lays it over the asset, `displace` bends the asset by it, and `mask` shows the asset where
  it is bright. `transition`, `push`, `zoom-through`, `glitch-cut` and `luma-wipe` go from
  one to the other.
- A video plays in step with the asset. Three seconds into the asset's video it is three
  seconds into the second one, however the preview got there and whatever part is kept or
  exported. A second video that is shorter starts over at its end, and both start over
  when the asset does. Over an image it follows `u.time`. Its sound is not used. It can also
  start later and play at another speed, see below.
- The file is read when the shader is compiled. After changing it, edit the shader, or
  select another and come back.
- A line that names no picture is an error on that line. A shader has at most one.

### A second picture of another shape

One more line says how the picture is laid over a frame of another shape, and gives the app
buttons for it:

```wgsl
// @texture clip.mp4
// @fit fill
```

- `fill` covers the frame and cuts off what sticks out, `fit` shows all of the picture
  between bars, and `stretch` pulls it into the frame's shape, which is also what happens
  without the line.
- `tex` does this by itself, and returns black on the bars. `tex_inside(uv)` tells whether
  `uv` is on the picture (see `blend`, which leaves the asset alone beside it).
- `tex_px` and `u.tex_size` are always of the picture as it is.
- Leave the line out for a picture that is data, such as a lookup table.

### When a second video plays

Two more lines give the app a slider each for how a second video is timed:

```wgsl
// @texture clip.mp4
// @offset 0 -10 10
// @speed 1 0 4
//        default min max
```

- `@offset` is how many seconds after the asset the second video starts. Until then its first
  frame is on. Below 0, it is already that far in when the asset starts.
- `@speed` is how fast it plays: 0.5 is half as fast, and at 0 it stands still.
- The app shows the sliders only while the second picture is a video, and a look holds the
  values for each pass. The shader is not told them: `tex` reads the frame that is on.
- Without the lines, the two play together from the start.

## Changing over

For a shader that goes from one thing to another once, such as a transition, name the
parameters that say when and for how long:

```wgsl
// @texture clip.mp4
// @param moment 0.5 0 1
// @param seconds 1 0.1 5
// @change moment seconds

fn shade(uv: vec2f) -> vec4f {
    return mix(src(uv), tex(uv), u.change);
}
```

- `u.change` goes from 0 to 1 over that many seconds. With `moment` at 0 the change starts
  with the asset, and at 1 it is over when the asset is. Like `u.position`, below, it is of
  the part between In and Out.
- A second video starts when the change does, so that it is cut to from its beginning.
  `@offset` then counts from there: at -2, the first 2 seconds of it are skipped.
- Return the asset at 0 and the second picture at 1, so that nothing jumps at either end.
  `cargo test` checks this for every shader with the line.
- The two parameters say when things happen, so they cannot move over the video themselves.

## The place in the video

`u.time` is a clock that runs on while a video starts over, is paused on a frame or is
scrubbed through. For something that happens at a point of the video, use `u.position`, how
many seconds into it the frame is, and `u.length`, how many seconds long it is:

```wgsl
fn shade(uv: vec2f) -> vec4f {
    // Fades to black over the last second.
    let left = u.length - u.position;
    return vec4f(src(uv).rgb * saturate(left), 1.0);
}
```

- Both are of the part between In and Out when there is one, so that they are the position
  and the length in the file an export writes. Outside that part, `u.position` stays at its
  nearer end.
- Over an image they are of the video an export makes of it: `u.length` is the length set
  beside the export buttons, and the preview goes through it over and over.
- The last frame starts a frame's time before the end, so `u.position` never quite reaches
  `u.length`.
- Over a video, a shader that mentions these and not `u.time` is drawn once per frame.

## What a shader can use

Everything below comes from [`src/prelude.wgsl`](../src/prelude.wgsl), which is appended to
every shader. Don't declare bindings, uniforms, or `@vertex` / `@fragment` entry points.

| Name | What it is |
| --- | --- |
| `src(uv: vec2f) -> vec4f` | The asset at `uv`, bilinear, clamped at the edges. |
| `src_blur(uv: vec2f, pixels: f32) -> vec4f` | The asset at `uv`, blurred to about `pixels` of its own pixels across. |
| `src_px(px: vec2i) -> vec4f` | The asset's texel at integer pixel coordinates, unfiltered. |
| `prev(uv: vec2f) -> vec4f` | What this shader drew at `uv` in the frame before, see Feedback. |
| `tex(uv: vec2f) -> vec4f` | The shader's second picture at `uv`, bilinear, clamped at the edges, see A second picture. |
| `tex_inside(uv: vec2f) -> bool` | Whether `uv` is on the second picture and not on a bar beside it. |
| `tex_px(px: vec2i) -> vec4f` | The second picture's texel at integer pixel coordinates, unfiltered. |
| `u.resolution: vec2f` | Size in pixels of the picture being drawn, which is the asset's size, in the preview as in an export. |
| `u.asset_size: vec2f` | Size in pixels of what `src` reads: the image or video frame, or in a chain the picture from the shader before. |
| `u.time: f32` | Seconds since the shader was selected. Stops while paused. |
| `u.position: f32` | Seconds from the start of the video to the frame being drawn, see The place in the video. |
| `u.length: f32` | How many seconds long the video is, see The place in the video. |
| `u.change: f32` | How far the change named by the `// @change` line is, from 0 to 1, see Changing over. |
| `u.delta: f32` | Seconds since the previous frame. |
| `u.frame: u32` | Frames drawn since the shader was selected. |
| `u.mouse: vec2f` | Where the pointer is over the picture in the preview, in the coordinates of `uv`. It stays where the pointer left, and starts at the middle. |
| `u.tex_size: vec2f` | Size in pixels of the second picture, or 1 by 1 without one. |
| `u.tex_fit: vec2f` | How much of the second picture `tex` spreads over the frame, across and down. 1 is all of it. |
| `u.mouse_down: f32` | 1 while the mouse button is held down over the preview, otherwise 0. |
| `u.level: f32` | How loud the video's sound is at the frame being drawn: 0 for silence, 1 for the loudest the video gets. 0 for an asset without sound. |
| `params.<name>` | An `f32` declared with `// @param` or `// @toggle`, or a `vec3f` declared with `// @color`, see above. |
| `luma(c: vec3f) -> f32` | Brightness of a color. |
| `to_linear(c)`, `to_srgb(c)` | Gamma conversion, see below. |

Names starting with `sl_` or `Sl`, the names in the table, and `params` are taken.

## Things to know

- **Color is gamma-encoded.** `src` returns the values stored in the file, and what `shade`
  returns goes to the screen as is. That suits thresholds, dithering and color grading. For
  blurs, blends and lighting, wrap the math in `to_linear` and `to_srgb`.
- **A shader that never mentions `u.time`, `u.delta`, `u.frame` or `prev` is drawn once** per
  asset frame, not continuously. Leave them out of effects that don't move.
- **A shader that mentions `u.mouse` is drawn again when the pointer moves** over the preview,
  and not otherwise (see `spotlight`). An export uses where the pointer was when it started.
- **`u.level` follows the sound of a video** (see `pulse`), the same in an export as in the
  preview. It is measured over a thirtieth of a second, so it jumps with every beat: for
  something that swells and fades, hold on to it with `prev`, as in
  `max(u.level, prev(uv).a - 0.05)`. The sound is decoded only for a chain that mentions
  `u.level`, once per video, and reads as 0 for the moment that takes.
- **Sample with `src`, not `textureSample`.** `src` works inside loops and branches;
  `textureSample` does not compile there.
- **Blur with `src_blur`, not a loop of samples.** It costs one sample however wide the blur,
  because it reads smaller copies of the picture, which are made only for shaders that call
  it. The blur is a quick one, slightly blocky when very wide: add two or three widths
  together for a soft glow (see `bloom`), and loop over `src` only when the shape of the blur
  matters. In a chain it blurs the picture from the shader before.
- **The only state is `prev`.** A shader sees the current frame and its own last output: no
  second texture, no older frames.
- Sizes in pixels of the picture divide by `u.resolution`; sizes in pixels of what `src`
  reads divide by `u.asset_size`. The two are the same size, so either works.
- Start the file with a comment that says what the effect is.

Run `cargo test` to check that every shader in this folder compiles. It also draws each one
over a small picture and compares the result with the picture saved in `tests/renders/`, so a
new shader, or one that now draws something else, fails until you run
`UPDATE_RENDERS=1 cargo test renders` and have looked at what it wrote. Each case there is a
look with values of its own: changing a parameter's default does not change its picture.
