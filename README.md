# Shader Lab

A desktop app for trying shaders on images and videos. The asset is on the left, the
shader's code on the right, and either can be swapped at any time.

![The app showing a CRT shader on an image](docs/screenshot.jpg)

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
  how to write one.
- `assets/` holds images (PNG, JPEG, WebP, GIF, BMP, TIFF) and videos (MP4, MOV, M4V).
- `looks/` holds chains of shaders with their values, and `sequences/` clips put one after
  another. [sequences/README.md](sequences/README.md) says how to write one.

The folders are watched. A file that is added, removed or rewritten, by an editor or an
agent, shows up in the app at once.

## Using it

- Click an asset or a shader to switch to it. Files dropped on the window or opened with
  **Open…** join the asset list until the app quits; put a file in `assets/` to keep it.
- The code is editable. Every keystroke recompiles, and the file is saved when typing
  pauses. Errors are underlined and explained below the code.
- A shader's `// @param` lines become sliders under the code, its `// @color` lines color
  pickers, and its `// @toggle` lines switches. Changing one shows in the picture at once and
  is written back into the file.
- **Moving sliders.** The **→** beside a slider gives it a second one: the first is the value
  at the start of the video, and the second the value it has got to by the end. It works for
  every shader, and goes by the part of the video that is kept.
- **Points on the way.** The **+** beside a slider adds a point at the playhead, so that an
  effect can come and go at a moment: each point has a row under the slider with its time and
  a slider of its own, and the value goes evenly from one to the next. Click the time to go to
  the point, **⇥** to move it to the playhead, and **×** to remove it. It works for a video,
  for a clip or a transition in a sequence, and for the look over a whole sequence. A picture
  has no playhead, but goes through the points it finds when it is exported as a video.
- **Chains** stack shaders, each reading the picture the one before it drew. The **+** beside
  a shader adds it after the one being edited, and a Chain list appears above the shaders:
  click a pass to edit it, **↑** moves it earlier, **×** removes it, and **●** switches it
  off without removing it (**○** switches it back on). Clicking a shader in the list below
  swaps it into the pass being edited. Exports use the passes that are on.
- **Looks** keep a chain together with each pass's values, as a text file in `looks/`. Type a
  name under Look and press Save (without a name, the open look is replaced, or the look is
  named after its shaders). Click a look to open it, **×** deletes it. The passes of a look
  have values of their own: their sliders change the look, not the shader's file, so the
  same shader can be in a chain twice with different settings. Save again to keep a change:
  until then the open look has a **•** after its name, and clicking it puts it back as it
  was saved. Picking a shader from the Shader list puts the shader itself back in the pass.
- **The app opens where it was left**: the asset, the chain with its values and switches,
  the open look and the pass being edited. They are kept in `.session`, which git ignores.
- **The preview shows what an export holds.** The shaders draw at the asset's own size and
  the finished picture is scaled to fit the window, so pixel-sized effects such as dither
  cells look the same in both. A picture shown smaller than it is is scaled down smoothly.
- **Zoom and pan.** Scroll or pinch over the preview to zoom in around the pointer, up to 32
  screen pixels for each pixel of the picture, and drag to move the picture. **1:1** (⌘1)
  shows each pixel of the picture as one pixel of the screen, and **Fit** (⌘0) shows it
  whole. From 1:1 up the picture's pixels are drawn as squares, unsmoothed. The status line
  gives the size as a percentage.
- **Feedback** shaders call `prev(uv)` to read their own output from the frame before, for
  trails and echoes (see `echo`). What they have built up starts again on Restart. They
  take a step for each frame of the video, or 30 times a second over an image, as an export
  does. Export PNG saves the picture they have built; Export MP4 builds it afresh.
- **A second picture** can be read by a shader that names one in `assets/` on a
  `// @texture` line: a lookup table (`lut`), noise (`grain`), or another asset (`blend`,
  `displace`, `mask`). A menu above the shader's sliders picks which, and **fill**, **fit**
  and **stretch** say how one of another shape is laid over the asset. It can be a video,
  which plays in step with the asset's own through pausing, stepping, scrubbing, trims and
  exports, or starts later and plays at a speed of its own.
- **Transitions** go from the asset to a second picture once: `transition` (a wipe or a
  dissolve), `push`, `zoom-through`, `glitch-cut` and `luma-wipe`. `moment` is when, and
  `seconds` how long it takes. A second video starts when the change does.
- **Sequences** play several clips and stills one after another as one video, each with its
  own trim and look, and with a cut or a transition between them. A sequence is a text file:
  press **New** beside Sequence, or click one, and its text is in the editor. The preview
  follows every edit from where it is, and a line that cannot be read is underlined while
  the preview stays as it was. The timeline, stepping, In and Out, and every export work on
  the whole of it. A look, a shader or a clip that changes on disk changes in the sequence
  too. Click a shader or a look while a sequence is in the preview to draw it over all of
  the sequence; click the sequence again to be back at its text. A sequence is silent.
- **The strip** under the preview of a sequence has its clips, as long as they are on the
  timeline above, and its transitions in blue. Drag a file onto it, from the Asset list or
  from the Finder, to add a clip. Drag a clip to move it, or one of its edges to trim it, with
  the frame at the edge in the preview. Click a clip or a transition to go to it, in the
  preview and in the text, and press its **×** or Delete to take it out. Every one of these
  changes the text, and nothing in it but the lines it has to. Command-Z takes it back.
- **Transitions go on the strip** from the Shader list: drag one between two clips, or onto a
  transition to have it take its place. Only shaders that can be one can be dragged. Drag an
  end of the blue block to have it take longer or shorter. While it is selected and the
  sequence's text is in the editor, its sliders are under the text, and set it for this place
  alone.
- **Looks go on the strip** too: drag a look, or a shader that is no transition, onto a clip
  to draw the clip through it. With the sequence's text in the editor, click the clip for its
  sliders. What they set is that clip's alone: it is saved in the sequence, and the look and
  the shader stay as they are everywhere else. A look of several shaders has a button for
  each, with a **•** on those the clip sets. **Reset** goes back to the look's own values,
  and **Take off** shows the clip as it is.
- **A look over the whole sequence** goes on the bar under the strip: drop a look or a shader
  there. It draws the finished frame, transitions included, so that grain or a grade is one
  over all of it. Click the bar for its sliders, which are saved in the sequence like those of
  a clip.
- **Cut** makes two clips of the one in the preview, before the frame that is on screen: press
  **C** or the button. Both have the look, whose clock starts over with the second, while the
  sliders that the clip has moving go on from where they are. Trimming a clip leaves its
  points on the frames they were on.
- **A video's sound plays with it** in the preview, and stays in step through pausing,
  going to another frame, loops and trims. It is silent while the video is paused or
  stepped through. **Sound** (⇧⌘M) switches it off, which the app remembers.
- **A video's sound** reaches shaders as `u.level`, how loud it is at the frame being drawn,
  so a picture can move with its soundtrack (see `pulse`). The sound is decoded for that
  only when a shader in the chain asks for it.
- **The pointer** reaches shaders as `u.mouse`, and the mouse button as `u.mouse_down`, so an
  effect can be steered by hand in the preview. `spotlight` is one. The preview is drawn
  again only when the pointer moves.
- **Presets** keep named sets of a shader's parameter values. Type a name above the sliders
  and press Save, click a preset to apply it, and Delete removes the one that is applied.
  They live in a `.presets` file beside the shader.
- **Original** shows the asset without the shader.
- **Split** (⇧⌘B) shows the asset as it is on the left of a line down the picture, and the
  shaded picture on its right. Drag the line to move it; it stays with the picture when
  you zoom or pan. Exports are not split.
- **The pixel under the pointer** is told below the preview while the pointer is over the
  picture: where it is, counted in the asset's pixels from the top left, then its color as
  the shaders leave it and its color in the asset. That holds on either side of a split
  line, and follows a playing video a few times a second.
- **The timeline** along the bottom of a video shows where the preview is in it. Click or
  drag along it to go to a frame, playing or paused. The two shorter marks are the ends of
  the part that is kept; drag one and the preview shows the frame it is on. The preview
  draws the timeline itself, with each frame of the video, so that following a video costs
  the rest of the window nothing; the time in numbers is in the export row, and only while
  the video is paused or being dragged through.
- **Going through a video by frame.** Click the preview or its timeline, and the keys are
  its own until you click elsewhere: ← and → stop the video and go one frame back or on,
  and Space pauses or plays. They stay within the part that is kept.
- **Export**, the row under the preview. **PNG** (⌘E) saves the picture as it is now.
  **MP4** (⇧⌘E) renders the video through the shader, and **GIF** (⇧⌘G) does the same into
  a GIF that loops, at 20 frames a second or fewer. An image becomes a video too, 30 frames
  a second with the shaders' clock starting at zero, for the length on the button in the row
  (click it to change: 2, 5, 10, 30 or 60 seconds). Files go to `exports/`, which git
  ignores.
  - **A GIF's colors.** A GIF holds 256 colors. They are picked once from the whole of
    it, and every frame is drawn in patterns of them, so that a slow fade stays smooth
    and what stands still does not shimmer. The frames wait in a temporary file until
    the last is drawn: three bytes a pixel for each, gone when the GIF is written.
    A frame holds only what is not as the frame before left it, so a picture that is
    mostly still makes a small file. One that moves all over does not.
  - **Size.** The button beside them sets the size: the asset's own, or its shorter side
    brought down to 1080, 720, 480 or 360 pixels. Nothing is made larger than it is. The
    shaders still draw at the asset's size and the picture is made smaller afterwards, so
    a look is the same at every size.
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
| ⌘O | Open an asset |

## How it stays cheap

- The preview is drawn by its own thread straight into a Metal layer inside the window, so
  frames are never copied through the UI.
- Nothing is drawn unless something changed. A still image under a shader that doesn't use
  time is drawn once and then left alone. A video is drawn at the video's
  frame rate, and only a shader that uses time is drawn at the display's.
- A sequence holds the clips that are on screen, and the next one from half a second before
  it is. The others take no decoder and no picture, however many there are.
- Video is decoded by the system's hardware decoder. The GPU reads each frame from the
  memory the decoder left it in, so no frame is copied through the app.

## Layout of the code

| File | What it does |
| --- | --- |
| `src/main.rs` | Starts the app, binds keys, opens the window. |
| `src/lab.rs` | The window: lists, editor, preview, and what ties them together. |
| `src/render.rs` | The preview thread: wgpu, asset loading, the draw loop, export. |
| `src/render/reel.rs` | Plays a sequence: which clips are in a frame, and drawing them and the transitions. |
| `src/render/tests.rs` | Draws the cases in `tests/renders/` without a window and compares them with their saved pictures. |
| `src/shader.rs` | Compiles a shader file with naga and reports errors by line. |
| `src/prelude.wgsl` | The WGSL appended to every shader. |
| `src/presets.rs` | The `.presets` file format. |
| `src/looks.rs` | The `.look` file format. |
| `src/sequence.rs` | The `.sequence` file format, and what is wrong with a file by line. |
| `src/sequence/edit.rs` | What a change in the strip does to a sequence's text. |
| `src/strip.rs` | Where the clips are along the strip, and what dragging them comes to. |
| `src/session.rs` | The `.session` file, which holds what was open. |
| `src/video.rs` | Video decoding and encoding, and copying a video's sound into an export. |
| `src/sound.rs` | Plays a video's sound on the main thread, in step with the renderer's clock. |
| `src/gif.rs` | Writing animated GIFs: picking their colors and patterning the frames. |
| `src/library.rs` | Scans and watches the folders. |

## Building

GPUI normally compiles its own Metal shaders at build time, which needs Xcode's Metal
Toolchain. This project turns on GPUI's `runtime_shaders` feature so that isn't required.
