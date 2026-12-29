# Shader Lab

A personal desktop app (Rust, GPUI, wgpu, macOS only) for trying WGSL shaders on images and
videos. See [README.md](README.md) for how the code is laid out.

## Writing shaders

The shaders are the user's own: don't add examples, and don't change or remove one without being
asked. When asked for one, read [shaders/README.md](shaders/README.md) first: it is the whole
contract. Then run `cargo test`, which compiles every shader in the folder and prints errors with
line numbers. If the app is running, it picks up the file as soon as it is written.

## Changing the app

- `cargo test` and `cargo build --release` must pass, with no shaders in the folder too. Tests
  bring the shaders they need with them. `./scripts/bundle.sh` builds the app.
- Dependencies are pinned to GPUI 0.3 and wgpu 31. Their APIs differ from older versions:
  read the crate source under `~/.cargo/registry/src` instead of guessing.
- The preview must stay idle when nothing changes. Don't add anything that redraws every frame
  on the UI thread.
- The look: Xanh Mono in two sizes on black, the small one for labels, readouts and other asides.
  Nothing is slanted on hover. Only the code has colors, which are in `src/theme.json`. Lines and
  borders are quieter than text. The shades and the sizes are in `src/ink.rs`; use those. A setting
  shows all its options in a labelled row.
