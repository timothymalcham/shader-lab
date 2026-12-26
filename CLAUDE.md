# Shader Lab

A personal desktop app (Rust, GPUI, wgpu, macOS only) for trying WGSL shaders on images and
videos. See [README.md](README.md) for how the code is laid out.

## Writing shaders

Most work here is adding or changing a file in `shaders/`. Read
[shaders/README.md](shaders/README.md) first: it is the whole contract. Then run `cargo test`,
which compiles every shader in the folder and prints errors with line numbers. If the app is
running, it picks up the file as soon as it is written.

`cargo test` also draws every shader and holds the result against a saved picture in
`tests/renders/`. It fails for a new shader, and for one whose code now draws something else.
When that is what you meant, run `UPDATE_RENDERS=1 cargo test renders`, then open the
pictures it wrote and check that they show what the shader should do before keeping them.

## Changing the app

- `cargo test` and `cargo build --release` must pass. `./scripts/bundle.sh` builds the app.
- Dependencies are pinned to GPUI 0.3 and wgpu 31. Their APIs differ from older versions:
  read the crate source under `~/.cargo/registry/src` instead of guessing.
- The preview must stay idle when nothing changes. Don't add anything that redraws every frame
  on the UI thread.
