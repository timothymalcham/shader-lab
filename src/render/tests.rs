//! Renders compared with saved pictures, without a window.
//!
//! Every `.look` in `tests/renders/` is a case: its chain is drawn over a small picture for
//! a few frames, and the last one has to match the `.png` of the same name. A look holds its
//! own values, so moving a slider in the app, which rewrites a shader's defaults, does not
//! change what a case draws. Changing what a shader computes does.
//!
//! Every shader in `shaders/` has to have a case of its own. To make the cases that are
//! missing, and to save again the pictures of the ones that are there, run
//!
//! ```text
//! UPDATE_RENDERS=1 cargo test renders
//! ```
//!
//! and look at the pictures before keeping them. A picture that does not match is written
//! to `target/render-failures/`, to be held against the saved one.

use super::*;
use crate::looks;

/// How many frames a case draws, a thirtieth of a second apart: enough for a shader that
/// builds on its own output to have built something.
const FRAMES: u32 = 6;
/// The time on the shaders' clock at the first frame, away from zero where much is still.
const START: f32 = 1.0;
/// How many seconds shaders are told that the asset is long.
const LENGTH: f64 = 5.0;
/// How far a channel may be off before a pixel counts as different. GPUs round differently.
const CHANNEL_TOLERANCE: u8 = 8;
/// The share of a picture's pixels that may be different.
const PIXEL_TOLERANCE: f64 = 0.001;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn headless() -> (State, flume::Receiver<Event>) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let (events, received) = flume::unbounded();
    let state = State::new(
        instance,
        None,
        [0.0; 3],
        events,
        Arc::new(AtomicBool::new(false)),
        root().join("assets"),
    )
    .expect("no GPU to draw with");
    (state, received)
}

/// Draws a chain over the picture in `tests/fixtures/` and returns the last frame as rows of RGB.
fn render(
    state: &mut State,
    events: &flume::Receiver<Event>,
    passes: &[looks::Pass],
) -> Result<(u32, u32, Vec<u8>), String> {
    let sources = passes
        .iter()
        .map(|pass| {
            let path = root().join("shaders").join(format!("{}.wgsl", pass.shader));
            Ok(PassSource {
                source: std::fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?,
                values: pass.values.clone().unwrap_or_default(),
                off: pass.off,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    state.handle(Command::Chain {
        passes: sources,
        id: 0,
        restart: true,
    });
    for event in events.try_iter() {
        if let Event::Chain { results, .. } = event {
            for (result, pass) in results.iter().zip(passes) {
                if let Err(error) = result {
                    return Err(format!(
                        "{} does not compile: {}",
                        pass.shader, error.message
                    ));
                }
            }
        }
    }

    let (width, height) = (state.texture.width(), state.texture.height());
    let target = state.create_export_target(width, height);
    let mut targets = state.create_targets(width, height);
    // A picture has no sound. A shader that follows sound is drawn as it is at half of it.
    state.level = 0.5;
    let mut pixels = Vec::new();
    for frame in 0..FRAMES {
        let time = START + frame as f32 / STILL_FRAME_RATE;
        state.place = [time.into(), LENGTH];
        pixels = state
            .render_to(&target, &mut targets, time, 1.0 / STILL_FRAME_RATE, frame)
            .map_err(|error| format!("{error:#}"))?;
    }
    let rgb = pixels
        .chunks_exact(4)
        .flat_map(|pixel| match state.config.format {
            wgpu::TextureFormat::Bgra8Unorm => [pixel[2], pixel[1], pixel[0]],
            _ => [pixel[0], pixel[1], pixel[2]],
        })
        .collect();
    Ok((width, height, rgb))
}

/// The share of pixels that are different, or why the pictures cannot be compared.
fn difference(saved: &Path, (width, height, rgb): &(u32, u32, Vec<u8>)) -> Result<f64, String> {
    let saved = image::open(saved)
        .map_err(|error| format!("the saved picture cannot be read: {error}"))?
        .to_rgb8();
    if saved.dimensions() != (*width, *height) {
        return Err(format!(
            "the saved picture is {} × {}, not {width} × {height}",
            saved.width(),
            saved.height()
        ));
    }
    let different = saved
        .as_raw()
        .chunks_exact(3)
        .zip(rgb.chunks_exact(3))
        .filter(|(saved, drawn)| {
            saved
                .iter()
                .zip(*drawn)
                .any(|(saved, drawn)| saved.abs_diff(*drawn) > CHANNEL_TOLERANCE)
        })
        .count();
    Ok(different as f64 / f64::from(width * height))
}

fn save(path: &Path, (width, height, rgb): &(u32, u32, Vec<u8>)) {
    std::fs::create_dir_all(path.parent().expect("the picture is in a folder")).unwrap();
    image::save_buffer(path, rgb, *width, *height, image::ColorType::Rgb8).unwrap();
}

#[test]
fn renders_match_the_saved_pictures() {
    let dir = root().join("tests/renders");
    let failures_dir = root().join("target/render-failures");
    let update = std::env::var_os("UPDATE_RENDERS").is_some();
    let (mut state, events) = headless();

    // A shader without a case gets one that holds the values it has now.
    let shaders = crate::library::Library::open(&root());
    let mut problems = Vec::new();
    for path in &shaders.shaders {
        let name = shaders.shader_name(path);
        let case = looks::path(&dir, &name.replace('/', " - "));
        if case.exists() {
            continue;
        }
        if !update {
            problems.push(format!("{name}: the shader has no case in tests/renders/"));
            continue;
        }
        let pass = looks::Pass {
            shader: name,
            off: false,
            values: None,
        };
        std::fs::write(case, looks::format(&[pass])).unwrap();
    }
    // Every case holds a value for every parameter, so that none follows a shader's default.
    if update {
        for mut case in looks::load_all(&dir) {
            for pass in &mut case.passes {
                let path = root().join("shaders").join(format!("{}.wgsl", pass.shader));
                let Ok(source) = std::fs::read_to_string(path) else {
                    continue;
                };
                let mut params = shader::parse_params(&source).unwrap_or_default();
                let values = pass.values.take().unwrap_or_default();
                shader::set_values(&mut params, &values);
                let texture = shader::chosen_texture(&source, &values);
                pass.values = Some(shader::values_of(&params, texture));
            }
            looks::save(&dir, &case).unwrap();
        }
    }

    let cases = looks::load_all(&dir);
    assert!(
        !cases.is_empty() || !problems.is_empty(),
        "there are no cases"
    );
    for case in cases {
        let saved = dir.join(format!("{}.png", case.name));
        let drawn = match render(&mut state, &events, &case.passes) {
            Ok(drawn) => drawn,
            Err(error) => {
                problems.push(format!("{}: {error}", case.name));
                continue;
            }
        };
        if update {
            save(&saved, &drawn);
            continue;
        }
        let problem = match saved.exists() {
            false => Some("it has no saved picture".to_string()),
            true => match difference(&saved, &drawn) {
                Ok(share) if share <= PIXEL_TOLERANCE => None,
                Ok(share) => Some(format!("{:.2}% of its pixels are different", share * 100.0)),
                Err(error) => Some(error),
            },
        };
        if let Some(problem) = problem {
            let failed = failures_dir.join(format!("{}.png", case.name));
            save(&failed, &drawn);
            problems.push(format!(
                "{}: {problem} (drawn: {})",
                case.name,
                failed.display()
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "\n{}\n\nIf the change is meant, run `UPDATE_RENDERS=1 cargo test renders` and look at \
         the pictures in tests/renders/.\n",
        problems.join("\n")
    );
}

/// A frame of video is handed to the GPU where the decoder left it. What is drawn from it
/// has to be what the decoder wrote.
#[test]
fn video_frames_are_drawn_as_decoded() {
    let path = root().join("tests/fixtures/tone.mp4");
    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(path.clone())));
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: std::fs::read_to_string(root().join("shaders/passthrough.wgsl")).unwrap(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    });
    assert!(
        state.incoming.borrow().is_some(),
        "the frame was copied instead of handed over"
    );

    let (width, height) = (state.texture.width(), state.texture.height());
    let target = state.create_export_target(width, height);
    let mut targets = state.create_targets(width, height);
    let drawn = state
        .render_to(&target, &mut targets, 0.0, 1.0 / 30.0, 0)
        .unwrap();

    let decoded = Video::open(&path)
        .unwrap()
        .next_frame()
        .unwrap()
        .with_bytes(|bytes, stride| {
            bytes
                .chunks(stride as usize)
                .flat_map(|row| row[..width as usize * 4].to_vec())
                .collect::<Vec<u8>>()
        })
        .unwrap();
    assert_eq!(drawn.len(), decoded.len());
    let swapped = state.config.format != wgpu::TextureFormat::Bgra8Unorm;
    let different = drawn
        .chunks_exact(4)
        .zip(decoded.chunks_exact(4))
        .filter(|(drawn, decoded)| {
            let drawn = match swapped {
                true => [drawn[2], drawn[1], drawn[0]],
                false => [drawn[0], drawn[1], drawn[2]],
            };
            (0..3).any(|channel| drawn[channel].abs_diff(decoded[channel]) > CHANNEL_TOLERANCE)
        })
        .count();
    assert_eq!(different, 0, "of {} pixels", drawn.len() / 4);
    assert!(decoded.iter().any(|&byte| byte > 32), "the frame is blank");
}

/// The pointer's place in the preview reaches a shader as a place on the picture, and only
/// a shader that reads it is drawn again when the pointer moves.
#[test]
fn the_pointer_is_placed_on_the_picture() {
    let (mut state, events) = headless();
    let spotlight = [looks::Pass {
        shader: "spotlight".into(),
        off: false,
        values: None,
    }];
    let middle = render(&mut state, &events, &spotlight).unwrap();

    // The picture is 480 by 300, so in a preview of 960 by 1000 it is 600 tall, 200 down.
    state.handle(Command::Resize(960, 1000));
    state.dirty = false;
    state.handle(Command::Mouse {
        position: (240.0, 350.0),
        down: false,
    });
    assert_eq!(state.mouse, [0.25, 0.25]);
    assert!(state.dirty);
    let corner = render(&mut state, &events, &spotlight).unwrap();
    assert_ne!(middle.2, corner.2);

    // Beside the picture is its nearest edge.
    state.handle(Command::Mouse {
        position: (2000.0, 0.0),
        down: true,
    });
    assert_eq!(state.mouse, [1.0, 0.0]);
    assert!(state.mouse_down);

    let passthrough = [looks::Pass {
        shader: "passthrough".into(),
        off: false,
        values: None,
    }];
    render(&mut state, &events, &passthrough).unwrap();
    state.dirty = false;
    state.handle(Command::Mouse {
        position: (10.0, 300.0),
        down: false,
    });
    assert!(!state.dirty);
}

/// A texture line that names no picture in `assets/` is an error on that line, and the
/// shader goes on drawing as it last compiled.
#[test]
fn a_missing_texture_is_an_error_on_its_line() {
    let (mut state, events) = headless();
    let chain = |source: &str| Command::Chain {
        passes: vec![PassSource {
            source: source.to_string(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: false,
    };
    let result = |events: &flume::Receiver<Event>| {
        events
            .try_iter()
            .find_map(|event| match event {
                Event::Chain { mut results, .. } => results.pop(),
                _ => None,
            })
            .unwrap()
    };
    let shade = "fn shade(uv: vec2f) -> vec4f { return tex(uv); }";

    state.handle(chain(&format!("// @texture textures/noise.png\n{shade}")));
    assert!(result(&events).is_ok());
    let loaded = state.passes[0].second.as_ref().unwrap();
    assert_eq!(
        (loaded.texture.width(), loaded.texture.height()),
        (256, 256)
    );

    state.handle(chain(&format!(
        "// Gone.\n// @texture textures/gone.png\n{shade}"
    )));
    let error = result(&events).err().unwrap();
    assert_eq!(error.line, Some(2));
    assert!(
        error.message.contains("assets/textures/gone.png"),
        "{}",
        error.message
    );
    assert!(state.passes[0].second.is_some());

    state.handle(chain(shade));
    assert!(result(&events).is_ok());
    assert!(state.passes[0].second.is_none());
}

/// Zooming keeps in place what is under the pointer, a drag moves the picture no further
/// than its edge, and neither draws the shaders again.
#[test]
fn the_picture_is_zoomed_and_moved_in_the_preview() {
    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    // The picture is 480 by 300, so it fits a preview of 240 by 200 at half its size.
    state.handle(Command::Resize(240, 200));
    assert_eq!(state.picture_rect(), [0.0, 25.0, 240.0, 150.0]);
    assert_eq!((state.scale(), state.zoom), (0.5, None));
    state.dirty = false;

    state.handle(Command::Scale(Some(1.0)));
    assert_eq!(state.picture_rect(), [-120.0, -50.0, 480.0, 300.0]);
    state.handle(Command::Pan(-1000.0, 20.0));
    assert_eq!(state.picture_rect(), [-240.0, -30.0, 480.0, 300.0]);

    // The corner of the preview shows the same place on the picture before and after.
    let before = state.over_picture((0.0, 0.0));
    state.handle(Command::Zoom {
        factor: 2.0,
        at: (0.0, 0.0),
    });
    assert_eq!(state.picture_rect(), [-480.0, -60.0, 960.0, 600.0]);
    assert_eq!(state.over_picture((0.0, 0.0)), before);
    assert_eq!(state.mouse, [0.5; 2]);

    state.handle(Command::Zoom {
        factor: 1000.0,
        at: (120.0, 100.0),
    });
    assert_eq!(state.scale(), MAX_ZOOM);
    assert!(!state.dirty);

    // Zoomed out as far as it goes, the picture fits again, in the middle.
    state.handle(Command::Zoom {
        factor: 0.0001,
        at: (0.0, 0.0),
    });
    assert_eq!(state.zoom, None);
    assert_eq!(state.picture_rect(), [0.0, 25.0, 240.0, 150.0]);
    state.handle(Command::Pan(50.0, 50.0));
    assert_eq!(state.picture_rect(), [0.0, 25.0, 240.0, 150.0]);
}

fn show_as_it_is(state: &mut State) {
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: std::fs::read_to_string(root().join("shaders/passthrough.wgsl")).unwrap(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    });
}

/// A file in the system's folder for such files that no other test or run uses.
fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("shader-lab-{}-{name}", std::process::id()));
    std::fs::remove_file(&path).ok();
    path
}

/// An export of another size holds the same picture, smaller.
#[test]
fn exports_are_made_smaller_on_request() {
    assert_eq!(export_size((1920, 1080), Some(720)), (1280, 720));
    assert_eq!(export_size((1080, 1920), Some(720)), (720, 1280));
    assert_eq!(export_size((640, 480), Some(720)), (640, 480));
    assert_eq!(export_size((640, 480), None), (640, 480));

    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    show_as_it_is(&mut state);
    let (whole, half) = (scratch("whole.png"), scratch("half.png"));
    state.export_frame(&whole, None).unwrap();
    state.export_frame(&half, Some(150)).unwrap();
    let whole = image::open(&whole).unwrap().to_rgb8();
    let half = image::open(&half).unwrap().to_rgb8();
    assert_eq!(whole.dimensions(), (480, 300));
    assert_eq!(half.dimensions(), (240, 150));

    // Each pixel of the half is the four it stands for, mixed.
    let mut off = 0u64;
    for (x, y, pixel) in half.enumerate_pixels() {
        for channel in 0..3 {
            let mixed = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .iter()
                .map(|(right, down)| {
                    u32::from(whole.get_pixel(x * 2 + right, y * 2 + down)[channel])
                })
                .sum::<u32>()
                / 4;
            off += u64::from(u32::from(pixel[channel]).abs_diff(mixed));
        }
    }
    let mean = off as f64 / (240.0 * 150.0 * 3.0);
    assert!(mean < 2.0, "the half is {mean} away from the whole");
    assert!(
        half.pixels().any(|pixel| pixel[0] > 32),
        "the half is blank"
    );
}

/// The part of a video that is kept is what the preview plays and what an export holds,
/// with the sound that goes with it.
#[test]
fn a_trimmed_video_is_exported_in_part() {
    let (mut state, events) = headless();
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    show_as_it_is(&mut state);
    let step = |state: &mut State| state.advance_video(1.0 / 30.0);

    // A second in, and a second after that.
    (0..30).for_each(|_| step(&mut state));
    state.handle(Command::Trim(Trim::Start));
    (0..30).for_each(|_| step(&mut state));
    state.handle(Command::Trim(Trim::End));
    let (Some(start), Some(end)) = state.trim else {
        panic!("the video has no part kept: {:?}", state.trim);
    };
    assert!((start - 1.0).abs() < 0.05 && (end - 2.0).abs() < 0.05);

    // The preview goes round within the part.
    for _ in 0..100 {
        step(&mut state);
        let shown = state.playback.as_ref().unwrap().shown;
        assert!(shown <= end + 0.001, "{shown} is past the end");
    }
    let shown = state.playback.as_ref().unwrap().shown;
    assert!(shown >= start - 0.001, "{shown} is before the start");

    let path = scratch("part.mp4");
    let exported = state.export_video(&path, 5.0, None).unwrap().unwrap();
    assert_eq!(exported.note, None);
    let mut video = Video::open(&path).unwrap();
    let frames = std::iter::from_fn(|| video.next_frame())
        .map(|frame| frame.time)
        .collect::<Vec<_>>();
    // Both ends are kept.
    let kept = ((end - start) * 30.0).round() as usize + 1;
    assert_eq!(frames.len(), kept);
    assert!(
        frames[0].abs() < 0.01,
        "the first frame is at {}",
        frames[0]
    );
    let sound = video::audio_seconds(&path).expect("the file has no sound");
    let length = kept as f64 / 30.0;
    assert!(
        (sound - length).abs() < 0.06,
        "the sound is {sound} s long, and the picture {length}"
    );
    std::fs::remove_file(&path).ok();

    // A part that starts on the very moment a frame does holds that frame once.
    state.trim = (Some(1.0), Some(2.0));
    state.export_video(&path, 5.0, None).unwrap().unwrap();
    let mut video = Video::open(&path).unwrap();
    let frames = std::iter::from_fn(|| video.next_frame())
        .map(|frame| frame.time)
        .collect::<Vec<_>>();
    assert_eq!(frames.len(), 31);
    assert!(
        frames.windows(2).all(|pair| pair[1] - pair[0] > 0.02),
        "{frames:?}"
    );
    std::fs::remove_file(&path).ok();

    // An end before the start leaves only the end, and another asset keeps all of itself.
    state.rewind_video();
    state.handle(Command::Trim(Trim::End));
    assert_eq!(state.trim, (None, Some(start)));
    state.handle(Command::Asset(None));
    assert_eq!(state.trim, (None, None));
    drop(events);
}

/// A GIF holds the frames of a video export, fewer of them and at the size asked for.
#[test]
fn a_gif_is_exported() {
    use image::AnimationDecoder as _;
    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    show_as_it_is(&mut state);
    let path = scratch("still.gif");
    state.export_video(&path, 1.0, Some(150)).unwrap().unwrap();
    let file = std::io::BufReader::new(std::fs::File::open(&path).unwrap());
    let frames = image::codecs::gif::GifDecoder::new(file)
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
    assert_eq!(frames.len(), 15);
    assert_eq!(frames[0].buffer().dimensions(), (240, 150));
    // The picture has more red than blue in its top left corner, as the file must.
    let source = image::open(root().join("tests/fixtures/picture.png"))
        .unwrap()
        .to_rgb8();
    let (source, drawn) = (
        source.get_pixel(20, 20),
        frames[0].buffer().get_pixel(10, 10),
    );
    assert_eq!(source[0] > source[2], drawn[0] > drawn[2]);
    std::fs::remove_file(&path).ok();
}

/// An MP4 cannot take every kind of sound as it is. One made without its sound says so.
#[test]
fn sound_that_cannot_be_copied_is_reported() {
    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(root().join("tests/fixtures/pcm.mov"))));
    show_as_it_is(&mut state);
    let path = scratch("silent.mp4");
    let exported = state.export_video(&path, 5.0, None).unwrap().unwrap();
    let note = exported.note.expect("nothing is said about the sound");
    assert!(note.contains("lpcm"), "{note}");
    assert_eq!(video::audio_seconds(&path), None);
    std::fs::remove_file(&path).ok();
}

/// Going to a place in a video shows the frame that is on screen at that time, however
/// many places were asked for on the way there.
#[test]
fn a_video_is_gone_through_by_hand() {
    let path = root().join("tests/fixtures/tone.mp4");
    let (mut state, events) = headless();
    state.handle(Command::Asset(Some(path.clone())));
    show_as_it_is(&mut state);
    events.try_iter().count();

    state.handle(Command::Seek(3.0));
    state.handle(Command::Seek(1.0));
    state.handle(Command::Seek(2.0));
    assert!(state.seek());
    assert!(!state.seek(), "one place is gone to, once");
    state.report_position(true);
    let reported = events
        .try_iter()
        .filter_map(|event| match event {
            Event::Position(position) => Some(position),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reported, [2.0]);

    // What is drawn is the sixty-first frame, as reading from the start comes to it.
    let (width, height) = (state.texture.width(), state.texture.height());
    let target = state.create_export_target(width, height);
    let mut targets = state.create_targets(width, height);
    let drawn = state.render_to(&target, &mut targets, 0.0, 0.0, 0).unwrap();
    let mut video = Video::open(&path).unwrap();
    let frames = std::iter::from_fn(|| video.next_frame())
        .take(61)
        .collect::<Vec<_>>();
    let pixels = |frame: &Frame| {
        frame
            .with_bytes(|bytes, stride| {
                bytes
                    .chunks(stride as usize)
                    .flat_map(|row| row[..width as usize * 4].to_vec())
                    .collect::<Vec<u8>>()
            })
            .unwrap()
    };
    let swapped = state.config.format != wgpu::TextureFormat::Bgra8Unorm;
    let different = |decoded: &[u8]| {
        drawn
            .chunks_exact(4)
            .zip(decoded.chunks_exact(4))
            .filter(|(drawn, decoded)| {
                let drawn = match swapped {
                    true => [drawn[2], drawn[1], drawn[0]],
                    false => [drawn[0], drawn[1], drawn[2]],
                };
                (0..3).any(|channel| drawn[channel].abs_diff(decoded[channel]) > CHANNEL_TOLERANCE)
            })
            .count()
    };
    assert_eq!(frames[60].time, 2.0);
    assert_eq!(different(&pixels(&frames[60])), 0);
    assert!(different(&pixels(&frames[59])) > 0, "the frames are alike");

    // The video plays on from there.
    state.advance_video(1.0 / 30.0);
    let shown = state.playback.as_ref().unwrap().shown;
    assert!((shown - (2.0 + 1.0 / 30.0)).abs() < 0.001, "{shown}");

    // With a part kept, a place past its end can be looked at, and a place within it
    // plays to its end and no further.
    state.handle(Command::Trim(Trim::Set((Some(1.0), Some(1.5)))));
    assert_eq!(state.trim, (Some(1.0), Some(1.5)));
    state.handle(Command::Seek(3.0));
    state.seek();
    assert_eq!(state.playback.as_ref().unwrap().shown, 3.0);
    state.handle(Command::Seek(1.4));
    state.seek();
    for _ in 0..20 {
        state.advance_video(1.0 / 30.0);
        let shown = state.playback.as_ref().unwrap().shown;
        assert!(
            (1.0..=1.501).contains(&shown),
            "{shown} is outside the part"
        );
    }
    // A part that would end before it starts is not taken.
    state.handle(Command::Trim(Trim::Set((Some(2.0), Some(1.0)))));
    assert_eq!(state.trim, (Some(1.0), Some(1.5)));
}

/// In the split view the asset as it is is left of a line and the picture right of it. A
/// drag that starts on the line moves it, and none of that draws the shaders again.
#[test]
fn the_asset_is_shown_beside_the_picture() {
    let (mut state, _events) = headless();
    let picture = root().join("tests/fixtures/picture.png");
    state.handle(Command::Asset(Some(picture.clone())));
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0 - src(uv).rgb, 1.0); }"
                .to_string(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    });

    let (width, height) = (480, 300);
    let target = state.create_export_target(width, height);
    let mut targets = state.create_targets(width, height);
    let mut encoder = state.device.create_command_encoder(&Default::default());
    let shown = base_view(&targets.shown);
    state.draw_chain(
        &mut encoder,
        &mut targets,
        &shown,
        None,
        wgpu::Color::BLACK,
        0.0,
        0.0,
        0,
    );
    state.show_picture(
        &mut encoder,
        &mut targets,
        &target.create_view(&Default::default()),
        wgpu::Color::BLACK,
        [0.0, 0.0, width as f32, height as f32],
        (width, height),
        false,
        Some(0.25),
    );
    let drawn = state.read_back(encoder, &target).unwrap();
    let swapped = state.config.format == wgpu::TextureFormat::Bgra8Unorm;
    let drawn_at = |x: u32, y: u32| {
        let at = ((y * width + x) * 4) as usize;
        match swapped {
            true => [drawn[at + 2], drawn[at + 1], drawn[at]],
            false => [drawn[at], drawn[at + 1], drawn[at + 2]],
        }
    };
    let asset = image::open(&picture).unwrap().to_rgb8();
    let near = |a: [u8; 3], b: [u8; 3]| (0..3).all(|channel| a[channel].abs_diff(b[channel]) <= 4);
    for y in [20, 150, 280] {
        for x in [10, 60, 110] {
            assert!(
                near(drawn_at(x, y), asset.get_pixel(x, y).0),
                "left of the line"
            );
        }
        for x in [130, 300, 470] {
            let turned = asset.get_pixel(x, y).0.map(|channel| 255 - channel);
            assert!(near(drawn_at(x, y), turned), "right of the line");
        }
        assert_eq!(drawn_at(120, y), [255; 3], "the line");
    }

    // The picture fills a preview of its own size.
    state.handle(Command::Resize(480, 300));
    state.handle(Command::Split(true));
    assert_eq!(state.split, Some(0.5));
    state.dirty = false;
    let mouse = state.mouse;
    let at = |x: f32, down: bool| Command::Mouse {
        position: (x, 100.0),
        down,
    };
    state.handle(at(244.0, true));
    state.handle(Command::Pan(50.0, 0.0));
    state.handle(at(120.0, true));
    assert_eq!(state.split, Some(0.25));
    state.handle(at(120.0, false));
    assert_eq!((state.mouse, state.dirty), (mouse, false));
    assert_eq!(state.picture_rect(), [0.0, 0.0, 480.0, 300.0]);

    // A press away from the line is the shaders' to read, and leaves the line alone.
    state.handle(at(400.0, true));
    state.handle(at(300.0, true));
    assert_eq!(state.split, Some(0.25));
    assert_ne!(state.mouse, mouse);
    state.handle(Command::Split(false));
    assert_eq!(state.split, None);
}

/// A video's timeline is drawn along the bottom of the preview, which leaves the picture
/// the room above it, and its mark is at the frame on screen.
#[test]
fn a_timeline_is_drawn_under_a_video() {
    let (mut state, _events) = headless();
    let strip = Strip {
        height: 48.0,
        inset: 24.0,
        scale: 2.0,
    };
    state.handle(Command::Timeline(strip));
    state.handle(Command::Resize(640, 528));
    // A picture has the whole preview: the test card is 640 by 400.
    assert_eq!(state.picture_rect(), [0.0, 64.0, 640.0, 400.0]);
    // The video is 64 by 48, which fits the 480 rows above the timeline ten times over.
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    assert_eq!(state.picture_rect(), [0.0, 0.0, 640.0, 480.0]);

    state.handle(Command::Trim(Trim::Set((Some(1.0), None))));
    state.handle(Command::Seek(2.0));
    state.seek();
    let target = state.create_export_target(640, 528);
    let mut encoder = state.device.create_command_encoder(&Default::default());
    state.draw_timeline(
        &mut encoder,
        &target.create_view(&Default::default()),
        (640, 528),
    );
    let drawn = state.read_back(encoder, &target).unwrap();
    let light = |x: f64, y: u32| {
        let at = ((y * 640 + x.round() as u32) * 4) as usize;
        drawn[at..at + 3]
            .iter()
            .map(|&channel| u32::from(channel))
            .sum::<u32>()
            / 3
    };
    // The line is 592 pixels long, from the first frame's time to the last frame's.
    let last = 4.0 - 1.0 / 30.0;
    let along = |time: f64| 24.0 + 592.0 * time / last;
    let middle = 480 + 24;
    assert!(
        light(along(2.0), middle) > 200,
        "the mark at the frame on screen"
    );
    assert!(light(along(2.0), middle - 12) > 200, "the mark is tall");
    // Before the part that is kept the line is faint, and within it less so.
    let (before, within) = (light(along(0.5), middle), light(along(1.5), middle));
    assert!(
        before > 10 && before < within && within < 200,
        "{before} {within}"
    );
    assert!(
        light(along(1.0), middle - 8) > before,
        "the start of the part"
    );
    assert_eq!(light(along(1.5), middle - 12), 0, "the ground");
    assert_eq!(
        light(along(1.5), 479),
        0,
        "nothing is drawn above the timeline"
    );
}

/// A video is gone through a frame at a time, and no further than the part that is kept.
#[test]
fn a_video_is_stepped_through() {
    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    let frame = 1.0 / 30.0;
    let step = |state: &mut State, frames: &[i32]| {
        for &frames in frames {
            state.handle(Command::Step(frames));
        }
        state.seek();
        (state.playback.as_ref().unwrap().shown / frame).round() as i32
    };
    assert_eq!(step(&mut state, &[1]), 1);
    // Steps that come before one is taken are all taken.
    assert_eq!(step(&mut state, &[1, 1, 1]), 4);
    assert_eq!(step(&mut state, &[-1]), 3);
    assert_eq!(step(&mut state, &[-9]), 0, "not before the first frame");
    assert_eq!(step(&mut state, &[500]), 119, "nor past the last");

    state.handle(Command::Trim(Trim::Set((Some(1.0), Some(2.0)))));
    assert_eq!(step(&mut state, &[-200]), 30);
    assert_eq!(step(&mut state, &[200]), 60);
    assert_eq!(step(&mut state, &[-1]), 59);
}

/// A shader that reads how loud the sound is gets that of the frame it draws, in the preview
/// and in a file, and the sound is not decoded for one that does not.
#[test]
fn shaders_are_told_how_loud_the_sound_is() {
    let (mut state, _events) = headless();
    // Silence for a second, a tone for half of one, then the tone at a quarter of that.
    state.handle(Command::Asset(Some(root().join("tests/fixtures/beep.mp4"))));
    show_as_it_is(&mut state);
    state.listen(true);
    assert!(matches!(state.sound, Sound::Unread));
    assert_eq!(state.level, 0.0);

    // The picture is as light as the sound is loud.
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: "fn shade(uv: vec2f) -> vec4f { return vec4f(vec3f(u.level), 1.0); }".into(),
            values: Vec::new(),
            off: false,
        }],
        id: 1,
        restart: true,
    });
    for (time, level) in [(0.5, 0.0), (1.25, 1.0), (1.75, 0.25)] {
        state.handle(Command::Seek(time));
        state.seek();
        state.listen(true);
        assert!(
            (state.level - level).abs() < 0.05,
            "{} at {time}",
            state.level
        );
    }

    let path = scratch("level.mp4");
    state.export_video(&path, 0.0, None).unwrap();
    let mut video = Video::open(&path).unwrap();
    let light = std::iter::from_fn(|| video.next_frame())
        .map(|frame| {
            frame
                .with_bytes(|bytes, _| f32::from(bytes[1]) / 255.0)
                .unwrap()
        })
        .collect::<Vec<_>>();
    std::fs::remove_file(&path).ok();
    assert_eq!(light.len(), 60);
    for (frame, level) in [(15, 0.0), (37, 1.0), (52, 0.25)] {
        assert!(
            (light[frame] - level).abs() < 0.08,
            "{} in frame {frame}",
            light[frame]
        );
    }

    // Another asset has its own sound, or none.
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    state.listen(true);
    assert_eq!(state.level, 0.0);
}

/// The sound is told where a video is when it starts, when it goes somewhere its clock
/// would not have taken it and when it stops, and not for every frame between.
#[test]
fn the_sound_is_told_where_a_video_is() {
    let (mut state, events) = headless();
    let cues = || {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Sound(cue) => Some(cue),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let places = |cues: Vec<Cue>| {
        cues.into_iter()
            .map(|cue| match cue {
                Cue::Play { at, .. } => (at * 100.0).round() as i32,
                cue => panic!("{cue:?}"),
            })
            .collect::<Vec<_>>()
    };
    let path = root().join("tests/fixtures/tone.mp4");
    state.handle(Command::Asset(Some(path.clone())));
    assert_eq!(cues(), [Cue::Source(Some(path))]);

    state.cue();
    assert_eq!(places(cues()), [0]);
    // A video that plays on is where the sound takes it to be.
    state.advance_video(0.001);
    state.cue();
    assert_eq!(cues(), []);
    // One that has gone elsewhere is not.
    state.handle(Command::Seek(2.0));
    state.seek();
    state.cue();
    assert_eq!(places(cues()), [200]);

    state.handle(Command::Paused(true));
    state.cue();
    state.cue();
    assert_eq!(cues(), [Cue::Stop]);
    state.handle(Command::Paused(false));
    state.cue();
    assert_eq!(places(cues()), [200]);

    // A file is written while the preview stands still.
    state
        .export_video(&scratch("cue.mp4"), 0.0, Some(360))
        .unwrap();
    assert_eq!(cues(), [Cue::Stop]);
    state.cue();
    assert_eq!(places(cues()).len(), 1);

    // A picture has no sound to tell.
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    state.cue();
    assert_eq!(cues(), [Cue::Source(None)]);
}

#[test]
fn the_pixel_under_the_pointer_is_told() {
    let (mut state, events) = headless();
    let picture = root().join("tests/fixtures/picture.png");
    state.handle(Command::Asset(Some(picture.clone())));
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }"
                .to_string(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    });
    // The picture is 480 by 300, so in a preview of 960 by 1000 it is 600 tall, 200 down.
    state.handle(Command::Resize(960, 1000));
    let mut targets = state.create_targets(480, 300);
    let mut encoder = state.device.create_command_encoder(&Default::default());
    let shown = base_view(&targets.shown);
    state.draw_chain(
        &mut encoder,
        &mut targets,
        &shown,
        None,
        wgpu::Color::BLACK,
        0.0,
        0.0,
        0,
    );
    state.queue.submit([encoder.finish()]);
    state.targets = Some(targets);

    let told = |state: &mut State, command: Command| {
        state.handle(command);
        // As if the window had been left alone for long enough.
        state.probed.1 = Instant::now() - PROBE_AT_REST;
        state.probe();
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Pixel(pixel) => Some(pixel),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let point = |x, y| Command::Mouse {
        position: (x, y),
        down: false,
    };

    let asset = image::open(&picture).unwrap().to_rgb8();
    let pixel = Pixel {
        x: 120,
        y: 75,
        shaded: [255, 0, 0],
        asset: asset.get_pixel(120, 75).0,
    };
    assert_eq!(told(&mut state, point(240.0, 350.0)), [Some(pixel)]);
    // Elsewhere within the same pixel of the picture there is nothing new to tell.
    assert_eq!(told(&mut state, point(241.0, 351.0)), []);
    let corner = told(&mut state, point(959.0, 799.0));
    assert_eq!(corner.len(), 1);
    assert_eq!(corner[0].map(|pixel| (pixel.x, pixel.y)), Some((479, 299)));
    // Beside the picture, and out of the preview, there is no pixel.
    assert_eq!(told(&mut state, point(240.0, 100.0)), [None]);
    assert_eq!(told(&mut state, point(240.0, 350.0)), [Some(pixel)]);
    assert_eq!(told(&mut state, Command::PointerLeft), [None]);
}

/// A shader that dims its own last frame by a little each time is at black in the end. With
/// a history of 8 bits it stopped where a fiftieth of a level no longer rounded away.
#[test]
fn a_slow_fade_reaches_black() {
    let (mut state, _events) = headless();
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: "fn shade(uv: vec2f) -> vec4f {
                if u.frame == 0u { return vec4f(1.0, 0.5, 0.25, 1.0); }
                return vec4f(prev(uv).rgb * 0.98, 1.0);
            }"
            .to_string(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    });
    let target = state.create_export_target(8, 8);
    let mut targets = state.create_targets(8, 8);
    let mut pixels = Vec::new();
    for frame in 0..600 {
        pixels = state
            .render_to(
                &target,
                &mut targets,
                frame as f32 / 30.0,
                1.0 / 30.0,
                frame,
            )
            .unwrap();
        if frame == 34 {
            // Halfway down in 34 frames, as 0.98 to that power is a half.
            assert!(
                pixels[..3]
                    .iter()
                    .any(|&channel| (126..=130).contains(&channel))
            );
        }
    }
    assert_eq!(pixels[..3], [0, 0, 0]);
}

/// A shader that blurs what it is given reads the smaller copies of the history of the
/// shader before it, which are kept the way the history is.
#[test]
fn a_history_is_read_blurred_by_the_next_shader() {
    let (mut state, events) = headless();
    let chain = ["echo", "bloom"].map(|shader| looks::Pass {
        shader: shader.into(),
        off: false,
        values: None,
    });
    let scope = state.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let (_, _, rgb) = render(&mut state, &events, &chain).unwrap();
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    assert!(rgb.iter().any(|&channel| channel > 0));
}

/// How many frames the video of [`counting_video`] has.
const COUNTED: usize = 45;

/// Makes a video of a second and a half in which each frame is a gray of its own.
fn counting_video(name: &str) -> PathBuf {
    let path = scratch(name);
    std::fs::remove_file(&path).ok();
    let mut writer = Writer::create(&path, 64, 48, 30.0, None, (None, None)).unwrap();
    for index in 0..COUNTED {
        let gray = 10 + index as u8 * 5;
        let frame = [gray, gray, gray, 255].repeat(64 * 48);
        writer.append(&frame, index as f64 / 30.0).unwrap();
    }
    writer.finish().unwrap();
    path
}

/// Which frame of that video a gray is of.
fn counted(gray: u8) -> usize {
    ((f32::from(gray) - 10.0) / 5.0).round() as usize
}

/// A chain that shows its second picture alone.
fn show_second(path: &Path) -> Command {
    Command::Chain {
        passes: vec![PassSource {
            source: format!(
                "// @texture {}\nfn shade(uv: vec2f) -> vec4f {{ return tex(uv); }}",
                path.display()
            ),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    }
}

/// Which frame of its second video the preview shows.
fn second_shown(state: &mut State) -> usize {
    state.follow(state.place_in_time());
    let target = state.create_export_target(64, 48);
    let mut targets = state.create_targets(64, 48);
    let pixels = state.render_to(&target, &mut targets, 0.0, 0.0, 0).unwrap();
    counted(pixels[(24 * 64 + 32) * 4])
}

/// Which frame of its second video each frame of an exported file shows.
fn seconds_exported(path: &Path) -> Vec<usize> {
    let mut video = Video::open(path).unwrap();
    std::iter::from_fn(|| video.next_frame())
        .map(|frame| {
            frame
                .with_bytes(|bytes, stride| counted(bytes[(24 * stride + 32 * 4) as usize]))
                .unwrap()
        })
        .collect()
}

/// A second picture that is a video shows the frame that goes with the asset's, wherever
/// the asset's video is taken, and starts over when it is the shorter of the two.
#[test]
fn a_second_video_keeps_step_with_the_first() {
    let (mut state, events) = headless();
    let second = counting_video("second.mp4");
    // Four seconds, at 30 frames a second.
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    state.handle(show_second(&second));
    for event in events.try_iter() {
        if let Event::Chain { results, .. } = event {
            assert!(results.iter().all(|result| result.is_ok()));
        }
    }
    assert_eq!(second_shown(&mut state), 0);

    // Forward, back, further than a second, and past the second video's end, twice.
    for frame in [1usize, 2, 10, 5, 44, 45, 46, 100, 0, 89, 90] {
        state.handle(Command::Seek(frame as f64 / 30.0));
        state.seek();
        assert_eq!(
            second_shown(&mut state),
            frame % COUNTED,
            "at frame {frame}"
        );
    }
    state.handle(Command::Step(-1));
    state.seek();
    assert_eq!(second_shown(&mut state), 89 % COUNTED, "a step back");

    // Playing over the end of both: each frame of one comes with its frame of the other.
    state.handle(Command::Seek(3.8));
    state.seek();
    for _ in 0..20 {
        state.advance_video(1.0 / 30.0);
        let shown = state.playback.as_ref().unwrap().shown;
        let frame = (shown * 30.0).round() as usize;
        assert_eq!(
            second_shown(&mut state),
            frame % COUNTED,
            "playing, {shown}"
        );
    }

    // A part is exported with the frames that go with it, not from the second's start.
    state.handle(Command::Trim(Trim::Set((Some(1.0), Some(2.0)))));
    let file = scratch("second-export.mp4");
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let wanted = (30..=60).map(|frame| frame % COUNTED).collect::<Vec<_>>();
    assert_eq!(seconds_exported(&file), wanted);
    // The preview is back at the part's start, with the second video.
    assert_eq!(second_shown(&mut state), 30);

    std::fs::remove_file(&file).ok();
    std::fs::remove_file(&second).ok();
}

/// Over a picture, a second video follows the shaders' clock, and the preview is drawn
/// again only when it has another frame.
#[test]
fn a_second_video_plays_over_a_picture() {
    let (mut state, _events) = headless();
    let second = counting_video("over-picture.mp4");
    let size = image::RgbImage::new(64, 48);
    let still = scratch("still.png");
    size.save(&still).unwrap();
    state.handle(Command::Asset(Some(still.clone())));
    state.handle(show_second(&second));

    for (time, frame) in [(0.0, 0), (0.51, 15), (1.49, 44), (1.51, 0), (0.2, 6)] {
        state.time = time;
        assert_eq!(second_shown(&mut state), frame, "at {time}");
    }
    // As if the picture were on screen, which without a window it never is.
    state.unpresented = false;
    state.dirty = false;
    state.follow(0.21);
    assert!(!state.dirty, "the same frame is still on");
    let wait = state.time_until_next_frame().unwrap();
    assert!(
        wait > Duration::ZERO && wait <= Duration::from_millis(34),
        "{wait:?}"
    );
    state.follow(0.24);
    assert!(state.dirty, "there is another frame");
    state.dirty = false;
    state.paused = true;
    assert_eq!(state.time_until_next_frame(), None);
    state.paused = false;
    state.bypass = true;
    assert_eq!(state.time_until_next_frame(), None);
    state.bypass = false;

    let file = scratch("over-picture-export.mp4");
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 2.0, None).unwrap().unwrap();
    let wanted = (0..60).map(|frame| frame % COUNTED).collect::<Vec<_>>();
    assert_eq!(seconds_exported(&file), wanted);

    for path in [&file, &second, &still] {
        std::fs::remove_file(path).ok();
    }
}

/// A video plays at its own speed however far apart its frames are, and a stall does not
/// make it jump.
#[test]
fn a_video_of_few_frames_plays_at_its_own_speed() {
    for frame_rate in [30.0f64, 5.0, 2.0, 0.5] {
        let path = scratch(&format!("slow-{frame_rate}.mp4"));
        std::fs::remove_file(&path).ok();
        let mut writer =
            Writer::create(&path, 64, 48, frame_rate as f32, None, (None, None)).unwrap();
        let frame = [90, 90, 90, 255].repeat(64 * 48);
        for index in 0..8 {
            writer.append(&frame, index as f64 / frame_rate).unwrap();
        }
        writer.finish().unwrap();

        let (mut state, _events) = headless();
        state.handle(Command::Asset(Some(path.clone())));
        // As the render thread does it, with each wait a little longer than was asked for.
        let late = Duration::from_millis(2);
        let mut passed = Duration::ZERO;
        while passed.as_secs_f64() < 6.0 / frame_rate {
            state.unpresented = false;
            state.dirty = false;
            let wait = state.time_until_next_frame().unwrap();
            state.tick(wait + late, wait);
            passed += wait + late;
        }
        let shown = state.playback.as_ref().unwrap().shown;
        assert!(
            (shown - 6.0 / frame_rate).abs() < 0.01,
            "{frame_rate} fps: at {shown} s after {passed:?}"
        );
        assert!((state.time - passed.as_secs_f64()).abs() < 0.001);

        let before = state.time;
        state.tick(Duration::from_secs(20), Duration::ZERO);
        assert!(state.time - before < 0.11, "a stall is not made up for");
        std::fs::remove_file(&path).ok();
    }
}

/// Shows the position in the asset in red and its length in green, a hundredth of a second
/// or a tenth to each step.
const PLACE: &str = "fn shade(uv: vec2f) -> vec4f {
    return vec4f(u.position * 100.0 / 255.0, u.length * 10.0 / 255.0, 0.0, 1.0);
}";

fn show_place(state: &mut State) {
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: PLACE.to_string(),
            values: Vec::new(),
            off: false,
        }],
        id: 0,
        restart: true,
    });
}

/// The position and the length that [`PLACE`] shows in the preview, in seconds.
fn place_shown(state: &mut State) -> (f32, f32) {
    state.follow(state.place_in_time());
    let target = state.create_export_target(64, 48);
    let mut targets = state.create_targets(64, 48);
    let pixels = state.render_to(&target, &mut targets, 0.0, 0.0, 0).unwrap();
    let pixel = &pixels[(24 * 64 + 32) * 4..][..4];
    let red = match state.config.format {
        wgpu::TextureFormat::Bgra8Unorm => pixel[2],
        _ => pixel[0],
    };
    (f32::from(red) / 100.0, f32::from(pixel[1]) / 10.0)
}

/// Shaders are told where in the part of the video that is kept a frame is, the same in the
/// preview as in the file, and are drawn no more often for it.
#[test]
fn shaders_are_told_the_place_in_the_video() {
    let near = |shown: (f32, f32), wanted: (f32, f32)| {
        let off = (shown.0 - wanted.0).abs().max((shown.1 - wanted.1).abs());
        assert!(off < 0.051, "{shown:?}, not {wanted:?}");
    };
    let (mut state, _events) = headless();
    // Four seconds, at 30 frames a second.
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    show_place(&mut state);
    for time in [0.0, 2.0, 0.5] {
        state.handle(Command::Seek(time));
        state.seek();
        near(place_shown(&mut state), (time as f32, 4.0));
    }
    assert!(!state.animates(), "the place changes only with the frame");

    // Of a part, it is the place in the part. The picture changes with it, though the frame
    // is the same.
    state.dirty = false;
    state.handle(Command::Trim(Trim::Set((Some(0.4), Some(2.4)))));
    state.follow(state.place_in_time());
    assert!(state.dirty);
    near(place_shown(&mut state), (0.1, 2.0));
    // Outside it, it is the nearer end.
    state.handle(Command::Seek(0.0));
    state.seek();
    near(place_shown(&mut state), (0.0, 2.0));

    let file = scratch("place.mp4");
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let mut video = Video::open(&file).unwrap();
    let red = |frame: Frame| {
        frame
            .with_bytes(|bytes, stride| bytes[(24 * stride + 32 * 4 + 2) as usize])
            .unwrap()
    };
    // The red of the file's frames grows from nothing by the time that passes.
    let reds = std::iter::from_fn(|| video.next_frame())
        .map(red)
        .collect::<Vec<_>>();
    assert_eq!(reds.len(), 61);
    for (index, red) in reds.iter().enumerate() {
        let wanted = index as f32 / 30.0 * 100.0;
        assert!((f32::from(*red) - wanted).abs() < 8.0, "{index}: {red}");
    }
    std::fs::remove_file(&file).ok();
}

/// Over a picture, the place is that in the video an export would make of it.
#[test]
fn shaders_are_told_the_place_over_a_picture() {
    let (mut state, _events) = headless();
    state.handle(Command::Asset(None));
    show_place(&mut state);
    state.handle(Command::StillSeconds(2));
    assert!(state.animates());
    for (time, position) in [(0.0, 0.0), (1.5, 1.5), (2.5, 0.5)] {
        state.time = time;
        let shown = place_shown(&mut state);
        assert!(
            (shown.0 - position).abs() < 0.02 && shown.1 == 2.0,
            "{shown:?}"
        );
    }
    state.paused = true;
    assert!(!state.animates());
}

/// A pass can read another second picture than its shader names, each its own.
#[test]
fn a_pass_has_its_own_second_picture() {
    let (mut state, events) = headless();
    let mut size_read = |texture: Option<&str>| {
        state.handle(Command::Chain {
            passes: vec![PassSource {
                source: "// @texture textures/noise.png\nfn shade(uv: vec2f) -> vec4f { return tex(uv); }"
                    .to_string(),
                values: shader::values_of(&[], texture.map(str::to_string)),
                off: false,
            }],
            id: 0,
            restart: false,
        });
        let error = events.try_iter().find_map(|event| match event {
            Event::Chain { results, .. } => results.into_iter().next()?.err(),
            _ => None,
        });
        let second = state.passes[0].second.as_ref().unwrap();
        (second.texture.width(), error.map(|error| error.message))
    };
    assert_eq!(size_read(None), (256, None));
    let (width, error) = size_read(Some("test-pattern.png"));
    assert!(width != 256 && error.is_none());
    // One that is not there is an error, and the last one stays.
    let (kept, error) = size_read(Some("nothing.png"));
    assert_eq!(kept, width);
    assert!(error.unwrap().contains("assets/nothing.png"));
    assert_eq!(size_read(None), (256, None));
}

/// Shows a second video alone, with lines that say how it is timed.
fn show_timed(state: &mut State, second: &Path, lines: &str, values: &[(&str, &str)]) {
    state.handle(Command::Chain {
        passes: vec![PassSource {
            source: format!(
                "// @texture {}\n{lines}\nfn shade(uv: vec2f) -> vec4f {{ return tex(uv); }}",
                second.display()
            ),
            values: values
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            off: false,
        }],
        id: 0,
        restart: true,
    });
    assert!(state.passes[0].error.is_none());
}

/// Which frame of its second video the preview shows at a time of the asset's.
fn second_at(state: &mut State, time: f64) -> usize {
    state.handle(Command::Seek(time));
    state.seek();
    second_shown(state)
}

/// A second video can start later than the asset, or have started before it, and play faster
/// or slower, the same in the preview as in the file.
#[test]
fn a_second_video_has_an_offset_and_a_speed() {
    const LINES: &str = "// @offset 0 -10 10\n// @speed 1 0 4";
    let (mut state, _events) = headless();
    let second = counting_video("timed.mp4");
    // Four seconds, at 30 frames a second.
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));

    show_timed(&mut state, &second, LINES, &[]);
    assert_eq!(second_at(&mut state, 0.5), 15);
    show_timed(
        &mut state,
        &second,
        LINES,
        &[("@offset", "1"), ("@speed", "0.5")],
    );
    // The first frame waits for the start. Going back and forth makes no difference.
    for (time, frame) in [(0.0, 0), (0.9, 0), (2.0, 15), (3.0, 30), (1.0, 0), (1.2, 3)] {
        assert_eq!(second_at(&mut state, time), frame, "at {time}");
    }
    show_timed(&mut state, &second, LINES, &[("@offset", "-0.5")]);
    assert_eq!(second_at(&mut state, 0.0), 15);
    show_timed(&mut state, &second, LINES, &[("@speed", "2")]);
    assert_eq!(second_at(&mut state, 0.5), 30);
    assert_eq!(second_at(&mut state, 1.0), 60 % COUNTED);
    show_timed(&mut state, &second, LINES, &[("@speed", "0")]);
    assert_eq!(second_at(&mut state, 3.0), 0);

    // A slider moves it at once, on a frame that stays.
    let mut params = state.passes[0].set.clone();
    shader::set_values(&mut params, &[("@speed".into(), "1".into())]);
    state.handle(Command::Params { pass: 0, params });
    assert_eq!(
        second_shown(&mut state),
        0,
        "three seconds is twice its length"
    );
    assert_eq!(second_at(&mut state, 2.0), 15);

    let file = scratch("timed-export.mp4");
    std::fs::remove_file(&file).ok();
    show_timed(
        &mut state,
        &second,
        LINES,
        &[("@offset", "1.5"), ("@speed", "2")],
    );
    state.handle(Command::Trim(Trim::Set((Some(1.0), Some(2.0)))));
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let wanted = (30..=60usize)
        .map(|frame| frame.saturating_sub(45) * 2)
        .collect::<Vec<_>>();
    assert_eq!(seconds_exported(&file), wanted);

    std::fs::remove_file(&file).ok();
    std::fs::remove_file(&second).ok();
}

/// Over a picture, a second video that is slowed down or yet to start is not looked at more
/// often than it changes.
#[test]
fn a_timed_second_video_is_waited_for() {
    let (mut state, _events) = headless();
    let second = counting_video("waited-for.mp4");
    state.handle(Command::Asset(None));
    let mut wait = |values: &[(&str, &str)], time: f64| {
        show_timed(
            &mut state,
            &second,
            "// @offset 0 -10 10\n// @speed 1 0 4",
            values,
        );
        state.follow(time);
        state.unpresented = false;
        state.dirty = false;
        state
            .time_until_next_frame()
            .map(|wait| (wait.as_secs_f64() * 30.0).round())
    };
    assert_eq!(wait(&[], 0.0), Some(1.0));
    assert_eq!(wait(&[("@speed", "0.5")], 0.0), Some(2.0));
    // It starts in half a second, and its second frame is a frame's time later.
    assert_eq!(wait(&[("@offset", "0.5")], 0.0), Some(16.0));
    assert_eq!(wait(&[("@speed", "0")], 0.0), None);
    std::fs::remove_file(&second).ok();
}

/// A shader that changes over to a second video has it start with the change, wherever that
/// is in the part that is kept.
#[test]
fn a_second_video_starts_with_the_change() {
    const LINES: &str = "// @offset 0 -10 10
// @param moment 1 0 1
// @param seconds 1 0.1 5
// @change moment seconds";
    let (mut state, _events) = headless();
    let second = counting_video("changed-to.mp4");
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    let progress = |state: &State| state.change(&state.passes[0]);

    // The change takes the last of the four seconds.
    show_timed(&mut state, &second, LINES, &[]);
    for (time, frame, change) in [(1.0, 0, 0.0), (3.0, 0, 0.0), (3.5, 15, 0.5), (3.9, 27, 0.9)] {
        assert_eq!(second_at(&mut state, time), frame, "at {time}");
        assert!((progress(&state) - change).abs() < 0.001, "at {time}");
    }
    // Of a part, it is the last second of the part.
    state.handle(Command::Trim(Trim::Set((Some(0.5), Some(2.5)))));
    assert_eq!(second_at(&mut state, 2.0), 15);
    assert!((progress(&state) - 0.5).abs() < 0.001);
    // The offset counts from the change.
    show_timed(&mut state, &second, LINES, &[("@offset", "0.2")]);
    assert_eq!(second_at(&mut state, 2.0), 9);

    let file = scratch("changed-export.mp4");
    std::fs::remove_file(&file).ok();
    show_timed(&mut state, &second, LINES, &[]);
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let wanted = (0..=60usize)
        .map(|frame| frame.saturating_sub(30))
        .collect::<Vec<_>>();
    assert_eq!(seconds_exported(&file), wanted);

    // Over a picture, it starts again every time the preview starts over.
    state.handle(Command::Asset(None));
    state.handle(Command::StillSeconds(2));
    for (time, frame) in [(0.5, 0), (1.5, 15), (2.5, 0), (3.5, 15)] {
        state.time = time;
        assert_eq!(second_shown(&mut state), frame, "at {time}");
    }
    std::fs::remove_file(&file).ok();
    std::fs::remove_file(&second).ok();
}

/// Every shader that changes over to a second picture starts on the asset alone and ends on
/// the second alone, so that nothing jumps at either end.
#[test]
fn changes_go_from_the_asset_to_the_second_picture() {
    let (mut state, _events) = headless();
    state.handle(Command::Asset(Some(
        root().join("tests/fixtures/picture.png"),
    )));
    let (width, height) = (state.texture.width(), state.texture.height());
    let mut draw = |source: &str, position: f64| {
        state.handle(Command::Chain {
            passes: vec![PassSource {
                source: source.to_string(),
                // Whatever was last picked in the app.
                values: vec![("@fit".to_string(), "fill".to_string())],
                off: false,
            }],
            id: 0,
            restart: true,
        });
        assert!(state.passes[0].error.is_none());
        let target = state.create_export_target(width, height);
        let mut targets = state.create_targets(width, height);
        state.place = [position, LENGTH];
        state.render_to(&target, &mut targets, 0.0, 0.0, 0).unwrap()
    };
    let asset = draw(shader::PASSTHROUGH, 0.0);
    let second = draw(
        "// @texture test-pattern.png\n// @fit fill\n\
         fn shade(uv: vec2f) -> vec4f { return tex(uv); }",
        0.0,
    );
    let off = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 3).count();
    let mut checked = 0;
    let shaders = crate::library::Library::open(&root());
    for path in &shaders.shaders {
        let source = std::fs::read_to_string(path).unwrap();
        if shader::compile(&source).unwrap().change.is_none() {
            continue;
        }
        let texture = shader::parse_texture(&source).unwrap().unwrap();
        let mut source = source.clone();
        source.replace_range(texture.name_range, "test-pattern.png");
        let name = shaders.shader_name(path);
        assert_eq!(off(&draw(&source, 0.0), &asset), 0, "{name} at its start");
        assert_eq!(off(&draw(&source, LENGTH), &second), 0, "{name} at its end");
        checked += 1;
    }
    assert!(checked >= 5);
}

/// A second picture of another shape covers the frame, is held within it, or is pulled into
/// its shape.
#[test]
fn a_second_picture_is_fitted_to_the_frame() {
    // Gray with the place in the picture, or blue where there is a bar.
    const SOURCE: &str = "// @texture SECOND
// @fit fill
fn shade(uv: vec2f) -> vec4f {
    return vec4f(tex(uv).rg, select(1.0, 0.0, tex_inside(uv)), 1.0);
}";
    let second = scratch("fitted.png");
    // Twice as wide as it is high. Red grows to the right and green down.
    image::RgbImage::from_fn(200, 100, |x, y| image::Rgb([x as u8, y as u8, 0]))
        .save(&second)
        .unwrap();
    let (mut state, _events) = headless();
    let mut drawn = |fit: &str, size: (u32, u32), at: (u32, u32)| {
        state.handle(Command::Chain {
            passes: vec![PassSource {
                source: SOURCE.replace("SECOND", &second.display().to_string()),
                values: vec![("@fit".to_string(), fit.to_string())],
                off: false,
            }],
            id: 0,
            restart: true,
        });
        assert!(state.passes[0].error.is_none());
        let target = state.create_export_target(size.0, size.1);
        let mut targets = state.create_targets(size.0, size.1);
        let pixels = state.render_to(&target, &mut targets, 0.0, 0.0, 0).unwrap();
        let pixel = &pixels[((at.1 * size.0 + at.0) * 4) as usize..][..4];
        match state.config.format {
            wgpu::TextureFormat::Bgra8Unorm => [pixel[2], pixel[1], pixel[0]],
            _ => [pixel[0], pixel[1], pixel[2]],
        }
    };
    let near = |drawn: [u8; 3], wanted: [u8; 3]| {
        let close = drawn.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 2);
        assert!(close, "{drawn:?}, not {wanted:?}");
    };
    // Over a square, the middle half of it is seen, or all of it between bars.
    near(drawn("fill", (100, 100), (0, 0)), [50, 0, 0]);
    near(drawn("fill", (100, 100), (99, 99)), [149, 99, 0]);
    near(drawn("fit", (100, 100), (0, 0)), [0, 0, 255]);
    near(drawn("fit", (100, 100), (0, 26)), [0, 2, 0]);
    near(drawn("fit", (100, 100), (99, 74)), [199, 98, 0]);
    near(drawn("fit", (100, 100), (99, 76)), [0, 0, 255]);
    near(drawn("stretch", (100, 100), (0, 0)), [0, 0, 0]);
    near(drawn("stretch", (100, 100), (99, 99)), [199, 99, 0]);
    // Over a frame that is wider still, the other way around.
    near(drawn("fill", (400, 100), (0, 0)), [0, 25, 0]);
    near(drawn("fit", (400, 100), (50, 50)), [0, 0, 255]);
    near(drawn("fit", (400, 100), (200, 50)), [100, 50, 0]);
    // One of the frame's own shape is seen whole however it is laid.
    for fit in ["fill", "fit", "stretch"] {
        near(drawn(fit, (200, 100), (199, 99)), [199, 99, 0]);
    }
    std::fs::remove_file(&second).ok();
}

/// A number can go from one value to another over the part of the video that is kept, the same
/// in the preview as in the file. The preview is drawn no more often for it than it has to be.
#[test]
fn a_number_moves_over_the_video() {
    let (mut state, _events) = headless();
    let show = |state: &mut State, level: &str| {
        state.handle(Command::Chain {
            passes: vec![PassSource {
                source: "// @param level 0.5 0 1
fn shade(uv: vec2f) -> vec4f { return vec4f(vec3f(params.level), 1.0); }"
                    .to_string(),
                values: vec![("level".to_string(), level.to_string())],
                off: false,
            }],
            id: 0,
            restart: true,
        });
    };
    let shown = |state: &mut State| {
        state.follow(state.place_in_time());
        let target = state.create_export_target(8, 8);
        let mut targets = state.create_targets(8, 8);
        let pixels = state.render_to(&target, &mut targets, 0.0, 0.0, 0).unwrap();
        (f32::from(pixels[0]) / 2.55).round()
    };
    // Four seconds, at 30 frames a second.
    state.handle(Command::Asset(Some(root().join("tests/fixtures/tone.mp4"))));
    show(&mut state, "0.2->1");
    for (time, level) in [(0.0, 20.0), (2.0, 60.0), (3.0, 80.0), (1.0, 40.0)] {
        state.handle(Command::Seek(time));
        state.seek();
        assert_eq!(shown(&mut state), level, "at {time}");
    }
    assert!(!state.animates(), "it moves only with the frame");

    // It goes by the part that is kept, and a slider takes hold at once.
    state.dirty = false;
    state.handle(Command::Trim(Trim::Set((Some(0.0), Some(2.0)))));
    state.follow(state.place_in_time());
    assert!(state.dirty);
    assert_eq!(shown(&mut state), 60.0);
    let mut params = state.passes[0].set.clone();
    shader::set_values(&mut params, &[("level".into(), "1->0".into())]);
    state.handle(Command::Params { pass: 0, params });
    assert_eq!(shown(&mut state), 50.0);
    // Standing still again, it is where it starts.
    let mut params = state.passes[0].set.clone();
    shader::set_values(&mut params, &[("level".into(), "0.3".into())]);
    state.handle(Command::Params { pass: 0, params });
    assert_eq!(shown(&mut state), 30.0);

    let file = scratch("moving.mp4");
    std::fs::remove_file(&file).ok();
    show(&mut state, "0->1");
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let mut video = Video::open(&file).unwrap();
    let grays = std::iter::from_fn(|| video.next_frame())
        .map(|frame| {
            frame
                .with_bytes(|bytes, stride| bytes[(24 * stride + 32 * 4) as usize])
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(grays.len(), 61);
    for (index, gray) in grays.iter().enumerate() {
        let wanted = index as f32 / 60.0 * 255.0;
        assert!((f32::from(*gray) - wanted).abs() < 6.0, "{index}: {gray}");
    }

    // Over a picture it moves by itself, and one that stands still is not drawn again.
    state.handle(Command::Asset(None));
    state.handle(Command::StillSeconds(2));
    show(&mut state, "0->1");
    assert!(state.animates());
    state.time = 3.0;
    assert_eq!(shown(&mut state), 50.0);
    for still in ["0.5", "0.5->0.5"] {
        show(&mut state, still);
        assert!(!state.animates(), "{still}");
    }
    std::fs::remove_file(&file).ok();
}

/// A shader that puts what it is drawn over in one channel, to tell two clips apart where
/// both are on screen.
fn only(channel: &str) -> PassSource {
    PassSource {
        source: format!(
            "fn shade(uv: vec2f) -> vec4f {{
                var color = vec4f(0.0, 0.0, 0.0, 1.0);
                color.{channel} = src(uv).g;
                return color;
            }}"
        ),
        values: Vec::new(),
        off: false,
    }
}

/// A transition that shows both clips at once, and how far it is in blue.
const BOTH: &str = "// @texture none.png
// @param moment 0.5 0 1
// @param seconds 0.4 0.1 2
// @change moment seconds
fn shade(uv: vec2f) -> vec4f { return vec4f(src(uv).r, tex(uv).g, u.change, 1.0); }";

/// A clip of a part of a file, in seconds.
fn clip(path: &Path, from: f64, seconds: Option<f64>) -> crate::sequence::Clip {
    crate::sequence::Clip {
        line: 1,
        path: path.to_path_buf(),
        modified: None,
        from,
        seconds,
        fit: shader::Fit::Fit,
        passes: Vec::new(),
        look: None,
        change: None,
    }
}

fn leads(source: &str, seconds: Option<f64>) -> Option<crate::sequence::Change> {
    Some(crate::sequence::Change {
        line: 2,
        shader: "both".to_string(),
        source: source.to_string(),
        values: Vec::new(),
        seconds,
    })
}

fn plan(clips: Vec<crate::sequence::Clip>) -> Plan {
    Plan {
        size: None,
        rate: None,
        passes: Vec::new(),
        look: None,
        clips,
    }
}

/// The middle pixel of the asset in the preview, in red, green and blue.
fn asset_pixel(state: &State) -> [u8; 3] {
    let (width, height) = (state.texture.width(), state.texture.height());
    let encoder = state.device.create_command_encoder(&Default::default());
    let pixels = state.read_back(encoder, &state.texture).unwrap();
    let pixel = &pixels[((height / 2 * width + width / 2) * 4) as usize..][..4];
    match state.texture.format() {
        wgpu::TextureFormat::Bgra8Unorm => [pixel[2], pixel[1], pixel[0]],
        _ => [pixel[0], pixel[1], pixel[2]],
    }
}

/// The clips of a sequence follow each other frame by frame, the same in the preview as in
/// the file, and however a frame is gone to.
#[test]
fn a_sequence_plays_its_clips_in_order() {
    let first = counting_video("sequence-first.mp4");
    let (mut state, _events) = headless();
    let two = plan(vec![clip(&first, 1.0, None), clip(&first, 0.2, Some(0.3))]);
    assert_eq!(state.show_sequence(two, true).0, []);
    let wanted = (30..45).chain(6..15).collect::<Vec<_>>();

    let file = scratch("sequence.mp4");
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    assert_eq!(seconds_exported(&file), wanted);

    let shown = |state: &mut State, frame: usize| {
        state.handle(Command::Seek(frame as f64 / 30.0));
        state.seek();
        counted(asset_pixel(state)[1])
    };
    for frame in [0, 14, 15, 23, 3, 20, 16, 14] {
        assert_eq!(shown(&mut state, frame), wanted[frame], "frame {frame}");
    }
    // Played on from there, it goes over the cut, and after the last frame starts over.
    let mut played = Vec::new();
    // A hair on, so that the steps do not add up to just before a frame.
    state.advance_video(0.001);
    for _ in 0..12 {
        state.advance_video(1.0 / 30.0);
        played.push(counted(asset_pixel(&state)[1]));
    }
    assert_eq!(played[..9], wanted[15..24]);
    assert!(played[9..].contains(&30), "{played:?}");

    // A kept part goes by the sequence's time.
    state.handle(Command::Trim(Trim::Set((
        Some(13.0 / 30.0),
        Some(16.0 / 30.0),
    ))));
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    assert_eq!(seconds_exported(&file), wanted[13..17]);
    std::fs::remove_file(&file).ok();
    std::fs::remove_file(first).ok();
}

/// Both clips play on through a transition, each through its own look, and it takes its time
/// out of theirs.
#[test]
fn a_transition_has_both_clips_in_it() {
    let video = counting_video("sequence-transition.mp4");
    let (mut state, _events) = headless();
    let make = |seconds| {
        let mut before = clip(&video, 0.0, Some(1.0));
        before.passes = vec![only("r")];
        before.change = leads(BOTH, seconds);
        let mut after = clip(&video, 0.5, Some(1.0));
        after.passes = vec![only("g")];
        plan(vec![before, after])
    };
    // As long as the shader has it, and then as long as the sequence does.
    for (seconds, frames) in [(None, 12), (Some(0.2), 6)] {
        assert_eq!(state.show_sequence(make(seconds), true).0, []);
        let playback = state.playback.as_ref().unwrap();
        assert_eq!(
            (playback.source.duration() * 30.0).round() as usize,
            60 - frames
        );
        let starts = 30 - frames;
        for frame in [starts - 1, starts, starts + 3, 29, 30, 40, starts + 1] {
            state.handle(Command::Seek(frame as f64 / 30.0));
            state.seek();
            let [red, green, blue] = asset_pixel(&state);
            if frame < 30 {
                assert_eq!(counted(red), frame, "the first clip at {frame}");
            } else {
                assert_eq!(red, 0, "the first clip is over at {frame}");
            }
            if frame >= starts {
                assert_eq!(counted(green), 15 + frame - starts, "the second at {frame}");
            }
            let done = match frame {
                _ if frame < starts || frame >= 30 => 0.0,
                _ => (frame - starts) as f32 / frames as f32,
            };
            assert!((f32::from(blue) / 255.0 - done).abs() < 0.01, "{blue}");
        }
    }
    std::fs::remove_file(video).ok();
}

/// A clip's look is told the clip's own place and time, whatever is before it.
#[test]
fn a_look_goes_by_its_own_clip() {
    let video = counting_video("sequence-look.mp4");
    let picture = root().join("tests/fixtures/picture.png");
    let (mut state, _events) = headless();
    let mut second = clip(&picture, 0.0, Some(2.0));
    second.passes = vec![PassSource {
        source: "// @param grows 0->1 0 1
fn shade(uv: vec2f) -> vec4f {
    return vec4f(u.position / u.length, u.time / 2.0, params.grows, 1.0);
}"
        .to_string(),
        values: Vec::new(),
        off: false,
    }];
    let sequence = plan(vec![clip(&video, 0.0, Some(1.0)), second]);
    assert_eq!(state.show_sequence(sequence, true).0, []);
    for (time, along) in [(1.0, 0.0), (2.0, 0.5), (2.5, 0.75)] {
        state.handle(Command::Seek(time));
        state.seek();
        for channel in asset_pixel(&state) {
            let off = (f32::from(channel) / 255.0 - along).abs();
            assert!(off < 0.01, "{:?} at {time}", asset_pixel(&state));
        }
    }
    std::fs::remove_file(video).ok();
}

/// Clips of other shapes are laid over the frame, whose size is the first clip's or the
/// sequence's own.
#[test]
fn clips_are_fitted_to_the_frame() {
    let video = counting_video("sequence-fit.mp4");
    let picture = root().join("tests/fixtures/picture.png");
    let (mut state, _events) = headless();
    let mut wide = clip(&picture, 0.0, Some(1.0));
    wide.passes = vec![PassSource {
        source: "fn shade(uv: vec2f) -> vec4f { return vec4f(1.0); }".to_string(),
        values: Vec::new(),
        off: false,
    }];
    let white_rows = |state: &mut State, fit| {
        let mut wide = wide.clone();
        wide.fit = fit;
        let sequence = plan(vec![clip(&video, 0.0, Some(0.5)), wide]);
        assert_eq!(state.show_sequence(sequence, true).0, []);
        assert_eq!((state.texture.width(), state.texture.height()), (64, 48));
        state.handle(Command::Seek(1.0));
        state.seek();
        let encoder = state.device.create_command_encoder(&Default::default());
        let pixels = state.read_back(encoder, &state.texture).unwrap();
        // It is opaque, bars and all.
        assert!(pixels.chunks_exact(4).all(|pixel| pixel[3] == 255));
        pixels
            .chunks_exact(64 * 4)
            .filter(|row| row[32 * 4] == 255)
            .count()
    };
    // The picture is 480 × 300, which across 64 pixels is 40 high.
    assert_eq!(white_rows(&mut state, shader::Fit::Fit), 40);
    assert_eq!(white_rows(&mut state, shader::Fit::Fill), 48);
    assert_eq!(white_rows(&mut state, shader::Fit::Stretch), 48);

    let mut sized = plan(vec![clip(&video, 0.0, None)]);
    sized.size = Some((100, 50));
    sized.rate = Some(10.0);
    assert_eq!(state.show_sequence(sized, true).0, []);
    assert_eq!((state.texture.width(), state.texture.height()), (100, 50));
    // At a rate of its own, it shows the frame each of its frames falls on.
    let file = scratch("sequence-rate.mp4");
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let shown = seconds_exported(&file);
    assert_eq!(shown.len(), 15);
    std::fs::remove_file(&file).ok();
    std::fs::remove_file(video).ok();
}

/// An edit goes on from where the sequence was, and one that cannot be played leaves the
/// last one that could.
#[test]
fn a_sequence_is_edited_while_it_plays() {
    let video = counting_video("sequence-edit.mp4");
    let (mut state, events) = headless();
    let first = plan(vec![clip(&video, 0.0, Some(1.0)), clip(&video, 0.5, None)]);
    assert_eq!(state.show_sequence(first.clone(), true).0, []);
    state.handle(Command::Paused(true));
    state.handle(Command::Seek(0.5));
    state.seek();
    assert_eq!(counted(asset_pixel(&state)[1]), 15);

    // The clips change places.
    let mut turned = first.clone();
    turned.clips.reverse();
    assert_eq!(state.show_sequence(turned, false).0, []);
    assert_eq!(counted(asset_pixel(&state)[1]), 30);

    let lines = |problems: Vec<Problem>| {
        problems
            .into_iter()
            .map(|problem| problem.line)
            .collect::<Vec<_>>()
    };
    let broken = |change: &dyn Fn(&mut Plan)| {
        let mut plan = first.clone();
        plan.clips[1].line = 5;
        change(&mut plan);
        plan
    };
    let cases: [Plan; 6] = [
        broken(&|plan| plan.clips[1].from = 9.0),
        broken(&|plan| plan.clips[1].seconds = Some(9.0)),
        broken(&|plan| plan.clips[1].path = scratch("nothing.mp4")),
        broken(&|plan| {
            let mut look = only("r");
            look.source.push('}');
            plan.clips[1].passes = vec![look];
        }),
        broken(&|plan| plan.clips[0].change = leads(BOTH, Some(1.2))),
        // A shader that is no transition.
        broken(&|plan| plan.clips[0].change = leads(&only("r").source, None)),
    ];
    for (case, line) in cases.into_iter().zip([5, 5, 5, 5, 2, 2]) {
        assert_eq!(lines(state.show_sequence(case, false).0), [line]);
        assert_eq!(counted(asset_pixel(&state)[1]), 30, "it stays as it was");
    }
    // One that is opened with an error does not leave another in its place.
    let case = broken(&|plan| plan.clips[1].from = 9.0);
    assert_eq!(lines(state.show_sequence(case, true).0), [5]);
    assert!(state.playback.is_none());
    assert!(matches!(
        events
            .try_iter()
            .filter(|event| matches!(event, Event::Asset(_)))
            .last(),
        Some(Event::Asset(Err(_)))
    ));
    std::fs::remove_file(video).ok();
}

/// The strip in the window goes by where the preview has the clips, and however far an edge is
/// pulled there, what comes of it can be played.
#[test]
fn a_trim_in_the_strip_can_be_played() {
    use crate::strip::Edge;

    let video = counting_video("sequence-strip.mp4");
    let picture = root().join("tests/fixtures/picture.png");
    let (mut state, _events) = headless();
    let mut clips = vec![
        clip(&video, 0.25, Some(1.0)),
        clip(&picture, 0.0, Some(1.0)),
        clip(&video, 0.0, None),
    ];
    clips[0].change = leads(BOTH, Some(0.4));
    clips[1].change = leads(BOTH, Some(0.3));
    let (problems, layout) = state.show_sequence(plan(clips.clone()), true);
    assert_eq!(problems, []);
    let layout = layout.unwrap();
    let starts = layout
        .places
        .iter()
        .map(|place| (place.start, place.frames, place.overlap));
    assert_eq!(
        starts.collect::<Vec<_>>(),
        [(0, 30, 12), (18, 30, 9), (39, 45, 0)]
    );
    assert_eq!(layout.places[1].whole, None);

    for index in 0..3 {
        for edge in [Edge::Start, Edge::End] {
            for by in [-20.0, -0.37, -0.02, 0.11, 0.5, 20.0] {
                let Some(cut) = layout.trim(index, edge, by) else {
                    continue;
                };
                let mut clips = clips.clone();
                clips[index].from = cut.from;
                clips[index].seconds = (!cut.to_the_end).then_some(cut.seconds);
                let (problems, _) = state.show_sequence(plan(clips), false);
                assert_eq!(problems, [], "clip {index}, {edge:?}, {by} s");
            }
        }
    }

    // One that cannot be played still tells where its clips are, for a drag to mend it.
    clips[0].change = leads(BOTH, Some(3.0));
    let (problems, layout) = state.show_sequence(plan(clips.clone()), false);
    assert!(!problems.is_empty());
    assert_eq!(layout.unwrap().places.len(), 3);
    // One with a clip that is not there does not.
    clips[2].path = scratch("nothing.mp4");
    assert_eq!(state.show_sequence(plan(clips), false).1, None);
    std::fs::remove_file(video).ok();
}

/// Cutting a clip in two changes no frame of the sequence, wherever it is cut, with the times
/// as they are written in the text.
#[test]
fn a_cut_leaves_every_frame_as_it_was() {
    use crate::{library::Library, sequence};

    let video = counting_video("sequence-cut.mp4");
    let library = Library::open(&root());
    let (mut state, _events) = headless();
    let mut show = |text: &str, restart| {
        let plan = sequence::read(text, &library).unwrap();
        let (problems, layout) = state.show_sequence(plan, restart);
        assert_eq!(problems, [], "{text}");
        let layout = layout.unwrap();
        let shown = (0..layout.frames())
            .map(|frame| {
                state.handle(Command::Seek(f64::from(frame) / 30.0));
                state.seek();
                counted(asset_pixel(&state)[1])
            })
            .collect::<Vec<_>>();
        (layout, shown)
    };
    for trim in ["", "from = 0.2\nto = 1.1\n", "seconds = 0.7\n"] {
        let mut text = format!("[{}]\n{trim}", video.display());
        let (mut layout, whole) = show(&text, true);
        assert_eq!(layout.cut(0.0), None);
        // Each time in what is left of the last cut.
        for (cuts, frame) in [1, 2, 6, 7, 11, 17].into_iter().enumerate() {
            let (index, pieces) = layout.cut(f64::from(frame) / 30.0).unwrap();
            assert_eq!(index, cuts);
            text = sequence::edit::split(&text, index, pieces);
            let (after, shown) = show(&text, false);
            assert_eq!(shown, whole, "{text}");
            assert_eq!(after.places.len(), cuts + 2);
            assert_eq!(after.places[cuts + 1].start, frame);
            layout = after;
        }
    }
    std::fs::remove_file(video).ok();
}

/// A transition that is set to something else while it is in the preview draws what it does
/// when it is opened that way, and is itself again when the line is taken out.
#[test]
fn a_transition_follows_its_sliders() {
    let picture = root().join("tests/fixtures/picture.png");
    let source = format!(
        "// @param tint 0.2 0 1\n{}",
        BOTH.replace("return ", "return params.tint + 0.0 * ")
    );
    let make = |tint: Option<&str>| {
        let mut before = clip(&picture, 0.0, Some(1.0));
        before.change = leads(&source, Some(0.5));
        if let (Some(change), Some(tint)) = (&mut before.change, tint) {
            change.values = vec![("tint".to_string(), tint.to_string())];
        }
        plan(vec![before, clip(&picture, 0.0, Some(1.0))])
    };
    let (mut state, _events) = headless();
    let mut red = |tint, restart| {
        assert_eq!(state.show_sequence(make(tint), restart).0, []);
        state.handle(Command::Seek(0.7));
        state.seek();
        asset_pixel(&state)[0]
    };
    assert_eq!(red(None, true), 51);
    assert_eq!(red(Some("0.6"), false), 153);
    assert_eq!(red(Some("1"), false), 255);
    assert_eq!(red(None, false), 51);
    assert_eq!(red(Some("0.6"), true), 153);
}

/// Clips of one picture through one shader are each set for themselves, while they play, and
/// draw what they do when the sequence is opened that way.
#[test]
fn clips_set_a_look_for_themselves() {
    let picture = root().join("tests/fixtures/picture.png");
    let source = "// @param tint 0.2 0 1\n\
                  fn shade(uv: vec2f) -> vec4f { return vec4f(params.tint); }";
    let make = |tints: &[&str]| {
        let clips = tints.iter().map(|tint| {
            let mut clip = clip(&picture, 0.0, Some(1.0));
            clip.passes = vec![PassSource {
                source: source.to_string(),
                values: vec![("tint".to_string(), tint.to_string())],
                off: false,
            }];
            clip
        });
        plan(clips.collect())
    };
    let shown = |state: &mut State, tints: &[&str], restart| {
        assert_eq!(state.show_sequence(make(tints), restart).0, []);
        (0..tints.len())
            .map(|clip| {
                state.handle(Command::Seek(clip as f64 + 0.5));
                state.seek();
                asset_pixel(state)[0]
            })
            .collect::<Vec<_>>()
    };
    let compiled = |state: &State| match &state.playback.as_ref().unwrap().source {
        Source::Sequence(reel) => reel.pipelines(),
        Source::Video(_) => panic!("it is a sequence"),
    };
    let (mut state, _events) = headless();
    assert_eq!(shown(&mut state, &["0.2", "0.6"], true), [51, 153]);
    let before = compiled(&state);
    // Moving a slider compiles nothing, and leaves the other clip alone.
    assert_eq!(shown(&mut state, &["0.2", "1"], false), [51, 255]);
    assert_eq!(shown(&mut state, &["0", "1"], false), [0, 255]);
    assert!(compiled(&state) == before);
    // A clip that was there keeps its own when another is taken out or put before it.
    assert_eq!(shown(&mut state, &["1"], false), [255]);
    assert!(compiled(&state)[0] == before[1]);
    assert_eq!(
        shown(&mut state, &["0.6", "1", "0->1"], false),
        [153, 255, 128]
    );
    assert!(compiled(&state)[1] == before[1]);
}

/// Has a sequence drawn through one shader over all of it.
fn over_all(mut plan: Plan, source: &str, values: &[(&str, &str)]) -> Plan {
    let own = |(name, value): &(&str, &str)| (name.to_string(), value.to_string());
    plan.passes = vec![PassSource {
        source: source.to_string(),
        values: values.iter().map(own).collect(),
        off: false,
    }];
    plan.look = Some(crate::sequence::Look {
        line: 7,
        name: "all".to_string(),
        passes: Vec::new(),
    });
    plan
}

/// How bright the middle of each frame of a file is.
fn grays(path: &Path) -> Vec<u8> {
    let mut video = Video::open(path).unwrap();
    std::iter::from_fn(|| video.next_frame())
        .map(|frame| {
            let (_, height) = frame.size();
            let middle = |bytes: &[u8], stride: usize| bytes[height as usize / 2 * stride + 128];
            frame
                .with_bytes(|bytes, stride| middle(bytes, stride as usize))
                .unwrap()
        })
        .collect()
}

/// A look over the whole sequence draws the finished frame, whether that is a clip with a look
/// of its own or a transition, and setting it compiles nothing.
#[test]
fn a_look_is_drawn_over_the_whole_sequence() {
    let video = counting_video("sequence-whole.mp4");
    let (mut state, _events) = headless();
    let make = || {
        let mut before = clip(&video, 0.0, Some(1.0));
        before.passes = vec![only("r")];
        before.change = leads(BOTH, Some(0.4));
        let mut after = clip(&video, 0.5, Some(1.0));
        after.passes = vec![only("g")];
        plan(vec![before, after])
    };
    let source = "// @param least 0 0 1
fn shade(uv: vec2f) -> vec4f {
    let color = src(uv);
    return vec4f(color.g, color.r, max(color.b, params.least), 1.0);
}";
    let shown = |state: &mut State| {
        [0, 10, 17, 18, 24, 29, 30, 40].map(|frame| {
            state.handle(Command::Seek(f64::from(frame) / 30.0));
            state.seek();
            asset_pixel(state)
        })
    };
    let compiled = |state: &State| match &state.playback.as_ref().unwrap().source {
        Source::Sequence(reel) => reel.pipelines(),
        Source::Video(_) => panic!("it is a sequence"),
    };
    assert_eq!(state.show_sequence(make(), true).0, []);
    let plain = shown(&mut state);
    assert_eq!(compiled(&state).len(), 2);

    let least = |least| over_all(make(), source, &[("least", least)]);
    assert_eq!(state.show_sequence(least("0"), false).0, []);
    let swapped = plain.map(|[red, green, blue]| [green, red, blue]);
    assert_eq!(shown(&mut state), swapped);
    let before = compiled(&state);
    assert_eq!(state.show_sequence(least("0.8"), false).0, []);
    let lit = swapped.map(|[red, green, blue]| [red, green, blue.max(204)]);
    assert_eq!(shown(&mut state), lit);
    assert!(compiled(&state) == before);

    // One that does not compile is told on its line, and what is on screen stays.
    let broken = over_all(make(), "fn shade(uv: vec2f) -> vec4f { return 1; }", &[]);
    let problems = state.show_sequence(broken, false).0;
    assert_eq!((problems.len(), problems[0].line), (1, 7));
    assert_eq!(shown(&mut state), lit);
    // Without one, everything is as it was.
    assert_eq!(state.show_sequence(make(), false).0, []);
    assert_eq!(shown(&mut state), plain);
    std::fs::remove_file(video).ok();
}

/// A look over the whole sequence goes by the sequence's time, or that of the part that is
/// kept, and what builds on its own output starts over with it.
#[test]
fn a_look_over_all_goes_by_the_sequence() {
    let picture = root().join("tests/fixtures/picture.png");
    let two = || {
        plan(vec![
            clip(&picture, 0.0, Some(1.0)),
            clip(&picture, 0.0, Some(1.0)),
        ])
    };
    let (mut state, _events) = headless();
    let source = "// @param grows 0->1 0 1
fn shade(uv: vec2f) -> vec4f {
    return vec4f(u.position / u.length, params.grows, u.time / 2.0, 1.0);
}";
    let place = over_all(two(), source, &[]);
    assert_eq!(state.show_sequence(place, true).0, []);
    let at = |state: &mut State, time: f64| {
        state.handle(Command::Seek(time));
        state.seek();
        asset_pixel(state).map(|channel| (f32::from(channel) / 25.5).round() as u32)
    };
    assert_eq!(at(&mut state, 0.4), [2, 2, 2]);
    assert_eq!(at(&mut state, 1.6), [8, 8, 8]);
    state.handle(Command::Trim(Trim::Set((Some(1.0), None))));
    assert_eq!(at(&mut state, 1.6), [6, 6, 8]);
    state.handle(Command::Trim(Trim::Set((None, None))));

    let steps = "fn shade(uv: vec2f) -> vec4f {
    return vec4f(prev(uv).rgb + 4.0 / 255.0, 1.0);
}";
    assert_eq!(state.show_sequence(over_all(two(), steps, &[]), true).0, []);
    for _ in 0..2 {
        for frame in 0..5 {
            state.handle(Command::Seek(f64::from(frame) / 30.0));
            state.seek();
            assert_eq!(asset_pixel(&state)[0], 4 * (frame as u8 + 1));
        }
    }
}

/// A number goes through its points in a clip, over all of a sequence and in a file, each by
/// the part that it is over.
#[test]
fn points_are_gone_through_in_a_sequence() {
    let picture = root().join("tests/fixtures/picture.png");
    let source = |channel: &str| {
        format!(
            "// @param hit 0 0 1\n\
             fn shade(uv: vec2f) -> vec4f {{\n\
                 return vec4f(src(uv).rgb * {channel} + vec3f(params.hit) * (1.0 - {channel}), 1.0);\n\
             }}"
        )
    };
    let hit = |text: &str| vec![("hit".to_string(), text.to_string())];
    let mut second = clip(&picture, 0.0, Some(1.0));
    second.passes = vec![PassSource {
        source: source("vec3f(0.0)"),
        values: hit("0->1@50%->0.5@80%->0"),
        off: false,
    }];
    let sequence = plan(vec![clip(&picture, 0.0, Some(1.0)), second]);
    // Green and blue are the clip's, and red is of the whole.
    let sequence = over_all(
        sequence,
        &source("vec3f(0.0, 1.0, 1.0)"),
        &[("hit", "1->0@50%->1@75%->1")],
    );
    let (mut state, _events) = headless();
    assert_eq!(state.show_sequence(sequence, true).0, []);
    let mut at = |time: f64| {
        state.handle(Command::Seek(time));
        state.seek();
        let [red, green, _] = asset_pixel(&state);
        [red, green].map(|channel| (f32::from(channel) / 25.5).round() as u32)
    };
    assert_eq!(at(0.5)[0], 5);
    assert_eq!(at(1.0), [0, 0]);
    assert_eq!(at(1.3), [6, 6]);
    assert_eq!(at(1.5), [10, 10]);
    assert_eq!(at(1.8), [10, 5]);

    let path = scratch("sequence-points.mp4");
    std::fs::remove_file(&path).ok();
    state.export_video(&path, 5.0, None).unwrap().unwrap();
    let grays = grays(&path);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(grays.len(), 60);
    // The hit is in the middle of the second clip, and gone again by its end.
    assert!(grays[45] > 240 && grays[31] < 60, "{grays:?}");
    assert!(grays[59] < grays[54] && grays[54] < grays[45], "{grays:?}");
}

/// A file holds what clips are set to and the look over all of them, as the preview does.
#[test]
fn an_exported_sequence_has_every_look() {
    let picture = root().join("tests/fixtures/picture.png");
    let (mut state, _events) = headless();
    let clips = ["0.4", "0.8"].map(|tint| {
        let mut clip = clip(&picture, 0.0, Some(0.2));
        clip.passes = vec![PassSource {
            source: "// @param tint 0 0 1\n\
                     fn shade(uv: vec2f) -> vec4f { return vec4f(vec3f(params.tint), 1.0); }"
                .to_string(),
            values: vec![("tint".to_string(), tint.to_string())],
            off: false,
        }];
        clip
    });
    let half = "// @param by 1 0 1\n\
                fn shade(uv: vec2f) -> vec4f { return vec4f(src(uv).rgb * params.by, 1.0); }";
    let sequence = over_all(plan(clips.to_vec()), half, &[("by", "0.5")]);
    assert_eq!(state.show_sequence(sequence, true).0, []);
    let file = scratch("sequence-looks.mp4");
    std::fs::remove_file(&file).ok();
    state.export_video(&file, 5.0, None).unwrap().unwrap();
    let shown = grays(&file);
    assert_eq!(shown.len(), 12);
    for (frame, gray) in shown.into_iter().enumerate() {
        let wanted = if frame < 6 { 51 } else { 102 };
        assert!(gray.abs_diff(wanted) <= 3, "{gray} in frame {frame}");
    }
    std::fs::remove_file(&file).ok();
}

/// However many clips there are, only those on screen and the one that is next are held, and
/// nothing is drawn while a sequence stands still.
#[test]
fn a_sequence_holds_only_the_clips_it_shows() {
    let video = counting_video("sequence-many.mp4");
    let picture = root().join("tests/fixtures/picture.png");
    let (mut state, _events) = headless();
    let clips = (0..12)
        .map(|index| {
            let path = if index % 3 == 2 { &picture } else { &video };
            let mut clip = clip(path, 0.0, Some(1.2));
            clip.change = (index < 11).then(|| leads(BOTH, None)).flatten();
            clip
        })
        .collect();
    assert_eq!(state.show_sequence(plan(clips), true).0, []);
    let mut most = 0;
    for _ in 0..200 {
        state.advance_video(1.0 / 20.0);
        let Some(Playback {
            source: Source::Sequence(reel),
            ..
        }) = &state.playback
        else {
            panic!("it is a sequence");
        };
        most = most.max(reel.loaded());
    }
    assert!((2..=3).contains(&most), "{most} clips were held at once");

    state.handle(Command::Paused(true));
    state.dirty = false;
    state.unpresented = false;
    assert_eq!(state.time_until_next_frame(), None);
    std::fs::remove_file(video).ok();
}

/// How long the preview is held up by each frame of a sequence, for a look at the numbers:
/// `cargo test --release hitches -- --ignored --nocapture`.
#[test]
#[ignore = "it measures and has nothing to hold the result against"]
fn sequence_hitches() {
    let video = root().join("assets/mandelbrot.mp4");
    let picture = root().join("assets/mandelbrot.png");
    let push = std::fs::read_to_string(root().join("shaders/push.wgsl")).unwrap();
    let (mut state, _events) = headless();
    let clips = [&video, &picture, &video, &picture]
        .into_iter()
        .enumerate()
        .map(|(index, path)| {
            let mut clip = clip(path, 0.0, Some(2.0));
            clip.passes = vec![only("r")];
            clip.change = (index < 3).then(|| leads(&push, Some(0.5))).flatten();
            clip
        })
        .collect::<Vec<_>>();
    let opened = Instant::now();
    assert_eq!(state.show_sequence(plan(clips.clone()), true).0, []);
    println!("opened in {:?}", opened.elapsed());
    let edited = Instant::now();
    assert_eq!(state.show_sequence(plan(clips), false).0, []);
    println!("opened again after an edit in {:?}", edited.elapsed());
    let mut times = (0..190)
        .map(|frame| {
            let start = Instant::now();
            state.advance_video(1.0 / 30.0);
            state
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            (start.elapsed(), frame)
        })
        .collect::<Vec<_>>();
    times.sort();
    println!("half the frames take up to {:?}", times[95].0);
    println!("the longest: {:?}", &times[182..]);
}

/// Every transition in `shaders/` leads from one clip to the next: it starts as the first
/// and is close to the second when it ends.
#[test]
fn every_transition_can_lead_to_the_next_clip() {
    let picture = root().join("assets/mandelbrot.png");
    let other = root().join("assets/test-pattern.png");
    let (mut state, _events) = headless();
    for shader in [
        "transition",
        "push",
        "zoom-through",
        "glitch-cut",
        "luma-wipe",
    ] {
        let source = std::fs::read_to_string(root().join(format!("shaders/{shader}.wgsl")));
        let mut before = clip(&picture, 0.0, Some(3.0));
        before.change = leads(&source.unwrap(), Some(1.0));
        let sequence = plan(vec![before, clip(&other, 0.0, Some(3.0))]);
        assert_eq!(state.show_sequence(sequence, true).0, [], "{shader}");
        let mut frame = |number: u32| {
            state.handle(Command::Seek(f64::from(number) / 30.0));
            state.seek();
            let encoder = state.device.create_command_encoder(&Default::default());
            state.read_back(encoder, &state.texture).unwrap()
        };
        let difference = |a: &[u8], b: &[u8]| {
            let total: u64 = a
                .iter()
                .zip(b)
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
            total as f64 / a.len() as f64
        };
        let (alone, starts, middle, over) = (frame(10), frame(60), frame(75), frame(90));
        assert!(
            difference(&alone, &starts) < 1.0,
            "{shader} starts elsewhere"
        );
        assert!(difference(&alone, &middle) > 3.0, "{shader} does nothing");
        assert!(difference(&over, &middle) > 3.0, "{shader} jumps");
        let ends = frame(89);
        assert!(
            difference(&ends, &over) < difference(&middle, &over),
            "{shader} does not get there"
        );
    }
}
