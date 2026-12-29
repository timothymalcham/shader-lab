# Writing a sequence

A sequence is a text file here, named `<name>.sequence`. It lists clips and stills in the
order they play, and becomes one video.

```text
# Lines like this one are notes.
size = 1920x1080
rate = 30
look = grain
grain.amount = 0.1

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
takes out clips, cuts them in two, gives them looks, puts transitions between them and sets
those, gives all of it a look, and writes that here. A clip moves with its own lines and the notes right above it.
Transitions stay in their places, and lead between the clips that are there now.

## The whole sequence

These lines can come before the first section. All of them can be left out.

| Line | What it is | Without it |
| --- | --- | --- |
| `size` | The frame, width by height in pixels | The size of the first clip, so that it changes when another is first |
| `rate` | Frames a second, from 1 to 120 | The rate of the first video in it, or 30 |
| `look` | A look from `looks/`, or a shader by itself, over everything | The clips and transitions as they are |

The look draws the finished frame, at the frame's size: after the clips have been through
their own looks and been fitted, and after the transitions. Its clock is the sequence's, and
the place that `fade` goes by is that in the whole sequence, or in the part of it between In
and Out. Lines with a dot set it, just as they do [for a clip](#setting-the-look-for-one-clip):
`grain.amount = 0.1`.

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
its sliders in the app change.

### Setting the look for one clip

A line with a dot sets one parameter of one shader of the look, for this clip and no other:

```text
[ocean.mp4]
look = printed tv
halftone.cell = 6
crt.curvature = 0.1->0.4
```

Before the dot is the shader as `shaders/` lists it, also where the look is a shader by
itself. If a look has the same shader more than once, the second goes by `crt 2` and the third
by `crt 3`. After it is the name of a parameter, with a value as the shader's file spells it;
`0.1->0.4` goes from one to the other over the clip, and `0->0.4@50%->0` goes up until halfway
through it and back down, with as many such points as you like. `@texture` is the second
picture, and `@fit`, `@offset` and `@speed` are how it is shown. What has no line is as the
look has it, and follows the look when that changes.

If a look and a shader have the same name, `look = crt` is the look and `look = crt.wgsl` the
shader.

## Transitions

A section named after a shader is a transition from the clip before it to the clip after it.
Two clips without one between them are joined by a cut.

`seconds` is how long it takes, and any other line sets one of the shader's own parameters.
What is not set is as the shader's file has it. The shaders that can be one are those with a
`// @texture` and a `// @change` line: `transition`, `push`, `zoom-through`, `glitch-cut` and
`luma-wipe`.

Both clips are on screen during a transition, so it takes its time out of theirs: two clips
of 3 seconds with a transition of 1 second between them make 5 seconds, not 6.
