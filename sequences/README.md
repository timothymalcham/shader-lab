# Writing a sequence

A sequence is a text file here, named `<name>.sequence`. It lists clips and stills in the
order they play, and becomes one video.

```text
# Lines like this one are notes.
size = 1920x1080
rate = 30

[ocean.mp4]
from = 1.5
to = 4
look = printed tv

[push]
seconds = 0.5
smear = 0.8

[beach.jpg]
seconds = 3
look = slow-zoom
fit = fill
```

To change the order, move a section, or swap the names of two.

The strip under the preview in the app does the same by dragging: it adds, moves, trims and
takes out clips, cuts them in two, puts transitions between them and sets those, and writes
that here. A clip moves with its own lines and the notes right above it. Transitions stay in
their places, and lead between the clips that are there now.

## The whole sequence

Two lines can come before the first section. Both can be left out.

| Line | What it is | Without it |
| --- | --- | --- |
| `size` | The frame, width by height in pixels | The size of the first clip, so that it changes when another is first |
| `rate` | Frames a second, from 1 to 120 | The rate of the first video in it, or 30 |

## Clips

A section named after a file is a clip. The name is the file's path in `assets/`, extension
included, or a whole path from `/`. The same file can be in a sequence many times.

| Line | What it is | Without it |
| --- | --- | --- |
| `from` | Where in the video it starts, in seconds | Its start |
| `to` | Where in the video it ends, in seconds | Its end |
| `seconds` | How long it is on screen, for a still, or for a video instead of `to` | 5 for a still |
| `look` | A look from `looks/`, or a shader by itself | The clip as it is |
| `fit` | How a clip of another shape goes in the frame: `fit` (all of it, between black bars), `fill` (no bars, with what sticks out cut off) or `stretch` | `fit` |

A look draws at the clip's own size before the clip is fitted to the frame, just as it does
over the clip alone. Its clock, and the place that `fade` and `slow-zoom` go by, are those of
the clip and not of the sequence. A shader named by itself has the values its file has, which
its sliders in the app change. Save a look to give a clip values of its own.

## Transitions

A section named after a shader is a transition from the clip before it to the clip after it.
Two clips without one between them are joined by a cut.

`seconds` is how long it takes, and any other line sets one of the shader's own parameters.
What is not set is as the shader's file has it. The shaders that can be one are those with a
`// @texture` and a `// @change` line: `transition`, `push`, `zoom-through`, `glitch-cut` and
`luma-wipe`.

Both clips are on screen during a transition, so it takes its time out of theirs: two clips
of 3 seconds with a transition of 1 second between them make 5 seconds, not 6.
