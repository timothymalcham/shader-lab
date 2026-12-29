# Shader Lab

A desktop app for writing shaders and trying them on images and videos. The window has two
sides: the asset in the preview on the left, and the shader's code on the right.

![The app showing a shader on a video](docs/screenshot.jpg)

It is all Rust: [GPUI](https://gpui.rs) for the window, [wgpu](https://wgpu.rs) for the
preview, and AVFoundation (through the `objc2` bindings) for hardware video decoding.
macOS only.

## Run it

```sh
cargo run --release
```

To build `target/Shader Lab.app`, which can be copied to `/Applications`:

```sh
./scripts/bundle.sh
```

The app reads `shaders/` and `assets/` from this repository wherever the app itself lives.
Pass another folder as the first argument to use that one instead.

## Where things live

There is no database. These folders are the whole store.

- `shaders/` holds one `.wgsl` file per shader. [shaders/README.md](shaders/README.md) says
  how to write one. It starts out with none.
- `assets/` holds images (PNG, JPEG, WebP, GIF, BMP, TIFF) and videos (MP4, MOV, M4V).

The folders are watched. A file that is added, removed or rewritten, by an editor or an
agent, shows up in the app at once.

## Using it

- **Assets.** The menu above the preview lists what is in `assets/`: open it and type to search.
  **Upload** (⌘O) copies images and videos into `assets/`, and so does dropping them on the
  window. A file never replaces another of the same name: the copy gets a number.
- **Shaders.** The menu above the code does the same for `shaders/`. **New** (⌘N) makes a file
  to start from, named `untitled-1`. Rename it in the folder to give it a name of its own.
- The code is editable. Every keystroke recompiles, and the file is saved when typing
  pauses. Errors are underlined and explained below the code.
- A shader's `// @param` lines become sliders under the code, its `// @color` lines a slider
  each for hue, saturation and lightness, and its `// @toggle` lines switches. Changing one shows in the picture at once and
  is written back into the file.
- **Moving sliders.** The **»** beside a slider gives it a second one: the first is the value
  at the start of the video, and the second the value it has got to by the end. It works for
  every shader, and goes by the part of the video that is kept.
- **Points on the way.** The **+** beside a slider adds a point at the playhead, so that an
  effect can come and go at a moment: each point has a row under the slider with its time and
  a slider of its own, and the value goes evenly from one to the next. Click the time to go to
  the point, **‡** to move it to the playhead, and **×** to remove it. A picture has no
  playhead, but goes through the points it finds when it is exported as a video.
- **The app opens where it was left**, with the same asset and shader. They are kept in
  `.session`, which git ignores.
- **The preview shows what an export holds.** The shaders draw at the asset's own size and
  the finished picture is scaled to fit the window, so pixel-sized effects such as dither
  cells look the same in both. A picture shown smaller than it is is scaled down smoothly.
- **Zoom and pan.** Scroll or pinch over the preview to zoom in around the pointer, up to 32
  screen pixels for each pixel of the picture, and drag to move the picture. **1:1** (⌘1)
  shows each pixel of the picture as one pixel of the screen, and **Fit** (⌘0) shows it
  whole. From 1:1 up the picture's pixels are drawn as squares, unsmoothed. The status line
  gives the size as a percentage.
- **Feedback** shaders call `prev(uv)` to read their own output from the frame before, for
  trails and echoes. What they have built up starts again on Restart. They
  take a step for each frame of the video, or 30 times a second over an image, as an export
  does. Export PNG saves the picture they have built; Export MP4 builds it afresh.
- **A second picture** can be read by a shader that names one in `assets/` on a
  `// @texture` line: a lookup table, noise, or another asset to blend in. A menu above the
  shader's sliders picks which, and **fill**, **fit** and **stretch** say how one of another
  shape is laid over the asset. It can be a video, which plays in step with the asset's own
  through pausing, stepping, scrubbing, trims and exports, or starts later and plays at a
  speed of its own.
- **A video's sound plays with it** in the preview, and stays in step through pausing,
  going to another frame, loops and trims. It is silent while the video is paused or
  stepped through. **Sound** (⇧⌘M) switches it off, which the app remembers.
- **A video's sound** reaches shaders as `u.level`, how loud it is at the frame being drawn,
  so a picture can move with its soundtrack. The sound is decoded for that only when the
  shader asks for it.
- **The pointer** reaches shaders as `u.mouse`, and the mouse button as `u.mouse_down`, so an
  effect can be steered by hand in the preview. The preview is drawn again only when the
  pointer moves.
- **Reset.** A control that you have moved has **reset** beside it, which puts back the value
  the shader was written with; **reset all**, above them, does so for every one. A value you
  type in the code, or that an agent writes, is the one that later resets go back to. The app
  remembers them in `.originals`, which git ignores.
- **Presets** keep named sets of a shader's parameter values. Type a name above the sliders
  and press Save, click a preset to apply it, and Delete removes the one that is applied.
  They live in a `.presets` file beside the shader.
- **View**, under the preview, is through the **shader**, the **original** asset without it
  (⌘B), or both: **split** (⇧⌘B) shows the asset as it is on the left of a line down the picture, and the
  shaded picture on its right. Drag the line to move it; it stays with the picture when
  you zoom or pan. Exports are not split.
- **The pixel under the pointer** is told below the preview while the pointer is over the
  picture: where it is, counted in the asset's pixels from the top left, then its color as
  the shader leaves it and its color in the asset. That holds on either side of a split
  line, and follows a playing video a few times a second.
- **The timeline** along the bottom of a video shows where the preview is in it. Click or
  drag along it to go to a frame, playing or paused. The two shorter marks are the ends of
  the part that is kept; drag one and the preview shows the frame it is on. The preview
  draws the timeline itself, with each frame of the video, so that following a video costs
  the rest of the window nothing; the time in numbers is beside **pause**, and only while
  the video is paused or being dragged through.
- **Going through a video by frame.** Click the preview or its timeline, and the keys are
  its own until you click elsewhere: ← and → stop the video and go one frame back or on,
  and Space pauses or plays. They stay within the part that is kept.
- **Export**, under the preview. **PNG** (⌘E) saves the picture as it is now.
  **MP4** (⇧⌘E) renders the video through the shader, and **GIF** (⇧⌘G) does the same into
  a GIF that loops, at 20 frames a second or fewer. An image becomes a video too, 30 frames
  a second with the shaders' clock starting at zero, for the **length** picked there: 2,
  5, 10, 30 or 60 seconds. Files go to `exports/`, which git ignores. What became of an
  export is told below, with **reveal** to show the file in Finder.
  - **A GIF's colors.** A GIF holds 256 colors. They are picked once from the whole of
    it, and every frame is drawn in patterns of them, so that a slow fade stays smooth
    and what stands still does not shimmer. The frames wait in a temporary file until
    the last is drawn: three bytes a pixel for each, gone when the GIF is written.
    A frame holds only what is not as the frame before left it, so a picture that is
    mostly still makes a small file. One that moves all over does not.
  - **Size.** The row above them sets the size: the asset's own (**full**), or its shorter
    side brought down to 1080, 720, 480 or 360 pixels. Nothing is made larger than it is. The
    shaders still draw at the asset's size and the picture is made smaller afterwards, so
    the picture is the same at every size.
  - **Trim.** Over a video, drag the ends of the timeline inwards, or press **In** to
    start it at the frame on screen and **Out** to end it with that frame. The preview
    then plays that part over, an MP4 or GIF holds only it, and **Whole** brings the rest
    back. Another asset starts whole.
  - **Sound.** An MP4 keeps the sound of the video it was made from, copied as it is: AAC,
    Apple Lossless, AC-3 or MP3. Sound of another kind is left out, and the line that names
    the saved file says so.

| Key | Action |
| --- | --- |
| ⌘J / ⌘K | Next / previous shader |
| ⇧⌘J / ⇧⌘K | Next / previous asset |
| ⌘B | Show the original |
| ⇧⌘B | Split view: the original beside the shaded picture |
| ⇧⌘M | Sound on or off |
| ⌘P | Pause or play |
| Space | Pause or play, once the preview has been clicked |
| ← / → | Stop a video and go one frame back or on, once the preview has been clicked |
| ⌘R | Restart the clock and the video |
| ⌘0 / ⌘1 | Fit the picture in the preview / show it 1:1 |
| ⌘N | New shader |
| ⌘O | Upload assets |

## How it looks

Everything is set in [Xanh Mono](https://fonts.google.com/specimen/Xanh+Mono), in two sizes, on
black: what is worked with, and what only goes with it. The font is in `fonts/` with its license, and is built into the app. `src/ink.rs` holds
the sizes and the shades there are. Only the code has colors, in `src/theme.json`: warm ones, as of film
developed in the wrong chemicals, and a cold one for what the lab gives a shader, such as
`src`, `u` and `params`. The comments it reads, such as `// @param`, are lit up too.

## How it stays cheap

- The preview is drawn by its own thread straight into a Metal layer inside the window, so
  frames are never copied through the UI.
- Nothing is drawn unless something changed. A still image under a shader that doesn't use
  time is drawn once and then left alone. A video is drawn at the video's
  frame rate, and only a shader that uses time is drawn at the display's.
- Video is decoded by the system's hardware decoder. The GPU reads each frame from the
  memory the decoder left it in, so no frame is copied through the app.

## Layout of the code

| File | What it does |
| --- | --- |
| `src/main.rs` | Starts the app, binds keys, opens the window. |
| `src/lab.rs` | The window: menus, editor, preview, and what ties them together. |
| `src/picker.rs` | The name at the top of either side, and the searchable list it opens. |
| `src/ink.rs`, `src/theme.json` | The look: typeface, shades, words that are pressed, sliders. |
| `src/highlights.scm` | What the code editor tells apart beyond WGSL itself. |
| `src/render.rs` | The preview thread: wgpu, asset loading, the draw loop, export. |
| `src/render/tests.rs` | Draws shaders and writes exports without a window, and checks what is in them. |
| `src/shader.rs` | Compiles a shader file with naga and reports errors by line. |
| `src/prelude.wgsl` | The WGSL appended to every shader. |
| `src/presets.rs` | The `.presets` file format. |
| `src/originals.rs` | The `.originals` file: what values were before the controls changed them. |
| `src/session.rs` | The `.session` file, which holds what was open. |
| `src/video.rs` | Video decoding and encoding, and copying a video's sound into an export. |
| `src/sound.rs` | Plays a video's sound on the main thread, in step with the renderer's clock. |
| `src/gif.rs` | Writing animated GIFs: picking their colors and patterning the frames. |
| `src/library.rs` | Scans and watches the folders, and copies uploads into `assets/`. |

## Building

GPUI normally compiles its own Metal shaders at build time, which needs Xcode's Metal
Toolchain. This project turns on GPUI's `runtime_shaders` feature so that isn't required.
