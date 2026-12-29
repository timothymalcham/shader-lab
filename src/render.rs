//! The preview. A thread of its own draws the selected asset through the selected shader,
//! straight into the Metal layer of a native view, and only when something changed.

use crate::{
    gif::Gif,
    sequence::{Plan, Problem},
    shader::{self, CompileError, PARAMS_SIZE, Param, ParamKind},
    strip::Layout,
    video::{self, Clip, Frame, Loudness, Range, Video, Writer},
};
use anyhow::{Context as _, Result};
use objc2_metal::{
    MTLDevice as _, MTLPixelFormat, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::VecDeque,
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::NonNull,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod reel;

use reel::Reel;

pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v"];
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff"];

pub fn is_video(path: &Path) -> bool {
    has_extension(path, VIDEO_EXTENSIONS)
}

pub fn is_asset(path: &Path) -> bool {
    is_video(path) || has_extension(path, IMAGE_EXTENSIONS)
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extensions.contains(&extension.to_ascii_lowercase().as_str()))
}

pub enum Command {
    /// The size of the preview in physical pixels.
    Resize(u32, u32),
    /// The shaders the asset is drawn through, each reading what the one before it drew.
    Chain {
        passes: Vec<PassSource>,
        /// Echoed in the [`Event::Chain`] that reports how compiling went.
        id: u64,
        /// Whether this is a different chain rather than an edit, which restarts its clock.
        restart: bool,
    },
    /// The parameters of one shader of the chain.
    Params {
        pass: usize,
        params: Vec<Param>,
    },
    /// `None` shows the built-in test card.
    Asset(Option<PathBuf>),
    /// Shows a sequence. One that cannot be played leaves the one on screen there, unless
    /// `restart`.
    Sequence {
        plan: Box<Plan>,
        /// Echoed in the [`Event::Sequence`] that reports what is wrong with it.
        id: u64,
        /// Whether this is a different sequence rather than an edit, which keeps its place.
        restart: bool,
    },
    /// How many seconds long the video is that an export makes of a picture.
    StillSeconds(u32),
    Paused(bool),
    /// Where the pointer is in the preview, in physical pixels from its top left corner, and
    /// whether the mouse button is held down.
    Mouse {
        position: (f32, f32),
        down: bool,
    },
    /// Makes the picture in the preview larger or smaller by `factor`, keeping in place what
    /// is at `at`, in physical pixels from the preview's top left corner.
    Zoom {
        factor: f32,
        at: (f32, f32),
    },
    /// Moves the picture in the preview by a distance in physical pixels.
    Pan(f32, f32),
    /// Shows the picture at a number of physical pixels for each of its own, or with `None`
    /// as large as fits the preview.
    Scale(Option<f32>),
    /// Shows the asset as it is, without the shader.
    Bypass(bool),
    /// Shows the asset as it is left of a line down the picture, which a drag moves.
    Split(bool),
    Restart,
    /// Saves the picture as it is now to a PNG file.
    ExportFrame {
        path: PathBuf,
        /// See [`export_size`].
        size: Option<u32>,
    },
    /// Saves the video, drawn through the shader, to an MP4 file, or to a GIF file if that
    /// is how the path ends.
    ExportVideo {
        path: PathBuf,
        /// How long the video of an asset that is not one is. A video keeps its own length,
        /// or that of the part of it that is kept.
        seconds: f32,
        /// See [`export_size`].
        size: Option<u32>,
    },
    /// Keeps a part of the video: the preview plays it over and an export holds only it.
    Trim(Trim),
    /// Shows the frame of the video that is on screen this many seconds into it.
    Seek(f64),
    /// The pointer has left the preview.
    PointerLeft,
    /// Shows the frame of the video this many frames on from the one on screen, or back
    /// from it when that is below zero, though none outside the part that is kept.
    Step(i32),
    /// Has the preview tell which frame is on screen, with an [`Event::Now`].
    Now(Ask),
    /// The room at the bottom of the preview where a video's timeline is drawn.
    Timeline(Strip),
}

/// What the time of the frame on screen is asked for, as the video may be playing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    /// To cut a clip there.
    Cut,
    /// To have a parameter, counted among those shown, go through a point there.
    AddPoint(usize),
    /// To move a point of a parameter there.
    MovePoint { param: usize, point: usize },
}

/// The measures of the timeline, in physical pixels.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Strip {
    pub height: f32,
    /// How far from the sides of the preview the line starts and ends.
    pub inset: f32,
    /// How many physical pixels a point of the window is.
    pub scale: f32,
}

/// A change to which part of a video is kept.
#[derive(Clone, Copy)]
pub enum Trim {
    /// It starts at the frame that is on screen.
    Start,
    /// It ends with the frame that is on screen.
    End,
    /// All of it is kept.
    Clear,
    /// It is this part.
    Set(Range),
}

/// A file an export wrote.
pub struct Exported {
    pub path: PathBuf,
    /// What about the file is not as would be expected.
    pub note: Option<String>,
}

/// The size a picture of `size` is exported at when its shorter side is to be no longer
/// than `shorter`. The picture keeps its shape, and is never made larger than it is.
pub fn export_size((width, height): (u32, u32), shorter: Option<u32>) -> (u32, u32) {
    let side = width.min(height);
    match shorter {
        Some(shorter) if shorter < side => {
            let scale = f64::from(shorter) / f64::from(side);
            let scaled = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
            (scaled(width), scaled(height))
        }
        _ => (width, height),
    }
}

/// The file a video export goes to.
enum Sink {
    Mp4(Writer),
    Gif(Gif),
}

/// One shader of a chain as the window describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct PassSource {
    pub source: String,
    /// The values the pass has for its parameters where they are not the shader's defaults,
    /// each spelled as the shader's file would spell it.
    pub values: Vec<(String, String)>,
    /// Whether the pass is switched off: compiled, so that its errors show, but not drawn.
    pub off: bool,
}

pub enum Event {
    Chain {
        id: u64,
        /// For each shader of the chain, the parameters it declares with the values it has.
        results: Vec<Result<Vec<Param>, CompileError>>,
    },
    Asset(Result<AssetInfo, String>),
    /// What keeps a sequence from being played, which is nothing for one that is.
    Sequence {
        id: u64,
        problems: Vec<Problem>,
        /// Where its clips are, or would be if it could be played. `None` when that is not known.
        layout: Option<Layout>,
    },
    /// Frames drawn per second, sent when it changes. Zero while nothing is animating.
    FrameRate(u32),
    /// How large the picture is in the preview, in physical pixels for each of its own, and
    /// whether that is the size that fits. Sent when it changes.
    Scale {
        scale: f32,
        fits: bool,
    },
    /// How much of the video being exported is done, from 0 to 1.
    ExportProgress(f32),
    /// The file an export wrote, or `Ok(None)` if it was cancelled.
    Exported(Result<Option<Exported>, String>),
    /// The part of the video that is kept.
    Trim(Range),
    /// The time of the frame of video on screen, in seconds. It does not come while the
    /// video plays, since each one has the window drawn again: it comes when the video
    /// stops, and at once when the video is gone through by hand.
    Position(f64),
    /// The time of the frame that was on screen when it was asked for.
    Now(Ask, f64),
    /// What the sound of the video is to do. The window is not drawn again for it.
    Sound(Cue),
    /// What is under the pointer, or `None` when it is not over the picture. Sent when it
    /// changes, though no more than a few times a second for a picture that changes under
    /// a pointer at rest.
    Pixel(Option<Pixel>),
}

/// A pixel of the picture: where it is, counted from the top left, and its color as the
/// shaders left it and as the asset has it, in red, green and blue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pixel {
    pub x: u32,
    pub y: u32,
    pub shaded: [u8; 3],
    pub asset: [u8; 3],
}

/// How long the window is left alone after it is told of the pixel under a pointer that
/// has moved, and under one at rest over a picture that changes.
const PROBE_MOVED: Duration = Duration::from_millis(33);
const PROBE_AT_REST: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq)]
pub enum Cue {
    /// The video whose sound there is to play, if the asset is one with sound.
    Source(Option<PathBuf>),
    /// The video is playing, and was `at` seconds in at the moment `when`. It comes when
    /// the video starts or goes somewhere its clock would not have taken it, and now and
    /// then besides, for a sound that has drifted.
    Play {
        at: f64,
        when: Instant,
    },
    Stop,
}

/// How often the sound is told where a video that plays on undisturbed is.
const CUE_INTERVAL: Duration = Duration::from_secs(2);
/// How much later than planned a frame may come with the clocks still keeping time. After
/// a longer stall, such as the window being hidden, the animation goes on from where it was.
const STALL: Duration = Duration::from_millis(100);
/// How far a video's clock may be from where the sound was told it would be, in seconds,
/// before the sound is told again. A clock that only runs on is within a frame of it.
const CUE_SLACK: f64 = 0.04;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AssetInfo {
    pub width: u32,
    pub height: u32,
    /// The video's own frame rate, or `None` for an image.
    pub video_frame_rate: Option<f32>,
    /// How long the video is, in seconds.
    pub video_seconds: Option<f64>,
}

#[derive(Clone)]
pub struct Renderer {
    commands: flume::Sender<Command>,
    cancel_export: Arc<AtomicBool>,
}

impl Renderer {
    /// Starts drawing into `view`, an `NSView` that outlives the returned handle's thread.
    ///
    /// Must be called on the main thread. `background` is the color around the asset, and
    /// `assets_dir` the folder of the pictures that shaders name with `// @texture`.
    ///
    /// # Safety
    ///
    /// `view` must point to a live `NSView` that stays alive for the rest of the process.
    pub unsafe fn new(
        view: NonNull<c_void>,
        background: [f64; 3],
        assets_dir: PathBuf,
    ) -> Result<(Self, flume::Receiver<Event>)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        // SAFETY: The caller keeps the view alive.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_window_handle::RawDisplayHandle::AppKit(
                    raw_window_handle::AppKitDisplayHandle::new(),
                )),
                raw_window_handle: raw_window_handle::RawWindowHandle::AppKit(
                    raw_window_handle::AppKitWindowHandle::new(view),
                ),
            })
        }
        .context("could not create a surface for the preview")?;

        let (commands, command_receiver) = flume::unbounded();
        let (events, event_receiver) = flume::unbounded();
        let cancel_export = Arc::new(AtomicBool::new(false));
        let cancel = cancel_export.clone();
        std::thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                match State::new(
                    instance,
                    Some(surface),
                    background,
                    events.clone(),
                    cancel,
                    assets_dir,
                ) {
                    Ok(mut state) => state.run(command_receiver),
                    Err(error) => {
                        events.send(Event::Asset(Err(format!("{error:#}")))).ok();
                    }
                };
            })?;
        Ok((
            Self {
                commands,
                cancel_export,
            },
            event_receiver,
        ))
    }

    /// Stops the video export that is under way.
    pub fn cancel_export(&self) {
        self.cancel_export.store(true, Ordering::Relaxed);
    }

    pub fn send(&self, command: Command) {
        self.commands.send(command).ok();
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    resolution: [f32; 2],
    asset_size: [f32; 2],
    time: f32,
    delta: f32,
    frame: u32,
    mouse_down: f32,
    mouse: [f32; 2],
    texture_size: [f32; 2],
    level: f32,
    position: f32,
    length: f32,
    change: f32,
    texture_fit: [f32; 2],
}

/// How loud the sound of the video is, once a shader has asked.
enum Sound {
    Unread,
    /// It is being decoded, away from the preview.
    Reading(std::thread::JoinHandle<Option<Loudness>>),
    /// `None` when the video has no sound that can be decoded.
    Read(Option<Loudness>),
}

/// The most physical pixels the preview gives a pixel of the picture.
const MAX_ZOOM: f32 = 32.0;
/// How near the line of the split view a press has to be to take hold of it, in physical
/// pixels.
const SPLIT_REACH: f32 = 12.0;

/// The frame rate of a video made from an asset that has none.
const STILL_FRAME_RATE: f32 = 30.0;

/// What a shader's own last frame is kept in for it to read back: 16 bits a channel, so
/// that a picture dimmed a little every frame goes all the way to black. At the 8 bits of
/// a file, a step too small to round away is where it would stay.
const HISTORY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The smaller copies of a texture, each half the size of the one before. For each: what
/// reads the copy before it, and the copy itself to draw into.
struct Mips(Vec<(wgpu::BindGroup, wgpu::TextureView)>);

/// How many copies a texture of a size has, itself included, down to a single pixel.
fn mip_level_count(width: u32, height: u32) -> u32 {
    width.max(height).max(1).ilog2() + 1
}

/// A texture at its full size alone, which is what can be drawn into.
fn base_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    level_view(texture, 0)
}

fn level_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// A picture a shader names with `// @texture`.
#[derive(Clone)]
struct Second {
    path: PathBuf,
    /// When the file was last written, to tell when it has to be read again.
    modified: Option<std::time::SystemTime>,
    texture: wgpu::Texture,
    /// What decodes it, when it is a video.
    moving: Option<Rc<RefCell<Moving>>>,
}

/// A second picture that is a video.
struct Moving {
    clip: Clip,
    /// Seconds from the time last shown to when there is another frame to show.
    until_next: f64,
    /// A frame still where the decoder left it, on its way into the picture's texture.
    incoming: Option<Adopted>,
}

/// A frame of video where the decoder left it, as a texture the GPU can copy from.
type Adopted = (wgpu::Texture, Frame);

/// One shader of the chain.
struct Pass {
    source: String,
    /// The last version of the source that compiled. Until one has, the pass draws what it
    /// reads unchanged.
    pipeline: Option<wgpu::RenderPipeline>,
    animated: bool,
    /// Whether the shader reads what it drew in the frame before.
    feedback: bool,
    /// Whether the shader reads what it is given blurred.
    blurs: bool,
    /// Whether the shader reads where the pointer is.
    pointed: bool,
    /// Whether the shader reads how loud the asset's sound is.
    listens: bool,
    /// Whether the shader reads where in the video it is.
    positioned: bool,
    /// The change the shader makes once in the asset.
    change: Option<shader::Change>,
    /// The second picture to read, which may be another than the source names.
    texture: Option<String>,
    /// The picture the shader reads beside what it is drawn over.
    second: Option<Second>,
    /// The parameters as the source has them.
    params: Vec<Param>,
    /// The parameters with the values they are set to.
    set: Vec<Param>,
    /// Why the source as it is now does not compile.
    error: Option<CompileError>,
    uniform_buffer: wgpu::Buffer,
    params_buffer: wgpu::Buffer,
}

impl Pass {
    /// Whether a parameter goes from one value to another over the video.
    fn moves(&self) -> bool {
        self.set.iter().any(|param| param.kind.moves())
    }

    /// Whether what is drawn depends on where in the video it is.
    fn is_placed(&self) -> bool {
        self.positioned || self.moves()
    }
}

/// What the chain draws through for an output of one size.
struct Targets {
    size: (u32, u32),
    /// A pair of textures that the passes before the last take turns drawing into.
    textures: Vec<wgpu::Texture>,
    /// For each pass that reads its own previous frame, the two textures it alternates
    /// between: it draws into one while reading the other.
    history: Vec<Option<[wgpu::Texture; 2]>>,
    /// Which of a history's two textures is drawn into next.
    turn: usize,
    /// What each pass reads, for either turn.
    bind_groups: [Vec<wgpu::BindGroup>; 2],
    /// For either turn, what copies the last pass's history to the output, when it has one.
    copies: [Option<wgpu::BindGroup>; 2],
    /// The finished picture, which the preview keeps to show at whatever size it has.
    shown: wgpu::Texture,
    shows: wgpu::BindGroup,
    /// The same, but showing each pixel of the picture as a square, for looking at closely.
    shows_pixels: wgpu::BindGroup,
    texture_mips: Vec<Mips>,
    history_mips: Vec<Option<[Mips; 2]>>,
    shown_mips: Mips,
    /// Whether `shown` has its smaller copies.
    /// How many of the shown picture's smaller copies hold the picture it has now.
    mipped: usize,
    /// Whether `shown` has a picture yet.
    drawn: bool,
}

/// What a video on screen is read from.
enum Source {
    Video(Video),
    Sequence(Box<Reel>),
}

/// A frame of a video on screen.
enum Shot {
    Decoded(Frame),
    /// A frame of a sequence by its number, which is made when it is shown.
    Numbered(u32, f64),
}

impl Shot {
    /// Seconds from the start of the video.
    fn time(&self) -> f64 {
        match self {
            Self::Decoded(frame) => frame.time,
            Self::Numbered(_, time) => *time,
        }
    }
}

impl Source {
    fn frame_rate(&self) -> f32 {
        match self {
            Self::Video(video) => video.frame_rate,
            Self::Sequence(reel) => reel.rate,
        }
    }

    /// Seconds.
    fn duration(&self) -> f64 {
        match self {
            Self::Video(video) => video.duration,
            Self::Sequence(reel) => reel.duration(),
        }
    }

    /// Which part of it is read. A later start is gone to at the next [`Self::rewind`].
    fn set_range(&mut self, range: Range) {
        match self {
            Self::Video(video) => video.set_range(range),
            Self::Sequence(reel) => reel.set_range(range),
        }
    }

    fn rewind(&mut self) -> Result<()> {
        match self {
            Self::Video(video) => video.rewind(),
            Self::Sequence(reel) => {
                reel.rewind();
                Ok(())
            }
        }
    }

    fn seek(&mut self, time: f64) -> Result<()> {
        match self {
            Self::Video(video) => video.seek(time),
            Self::Sequence(reel) => {
                reel.seek(time);
                Ok(())
            }
        }
    }

    fn next_shot(&mut self) -> Option<Shot> {
        match self {
            Self::Video(video) => video.next_frame().map(Shot::Decoded),
            Self::Sequence(reel) => reel.next_shot(),
        }
    }
}

struct Playback {
    source: Source,
    /// The frame that follows the one on screen.
    next: Option<Shot>,
    /// Seconds into the video.
    clock: f64,
    /// The time of the frame on screen.
    shown: f64,
}

/// What is made once and serves every [`State`]: the preview's, and that of each clip of a
/// sequence.
#[derive(Clone)]
struct Shared {
    instance: wgpu::Instance,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    background: wgpu::Color,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    pixel_sampler: wgpu::Sampler,
    passthrough: wgpu::RenderPipeline,
    mip_pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    show: wgpu::RenderPipeline,
    mip_params_buffer: wgpu::Buffer,
    blank: wgpu::Texture,
    timeline: wgpu::RenderPipeline,
    timeline_params: Vec<Param>,
    assets_dir: PathBuf,
}

/// An asset, the chain it is drawn through, and where in time it is.
struct State {
    instance: wgpu::Instance,
    /// Where the preview is shown. `None` draws to files only, as the tests do.
    surface: Option<wgpu::Surface<'static>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    events: flume::Sender<Event>,
    cancel_export: Arc<AtomicBool>,
    background: wgpu::Color,

    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    /// Reads the nearest pixel instead of mixing the ones around a place.
    pixel_sampler: wgpu::Sampler,
    passthrough: wgpu::RenderPipeline,
    /// The chain, which always has at least one pass.
    passes: Vec<Pass>,
    /// The passes that are switched off, which wait here with what they compiled to.
    parked: Vec<Pass>,
    /// For each pass of the chain as the window has it, its place in `passes`, or `None`
    /// for one that is switched off.
    places: Vec<Option<usize>>,
    /// The preview's targets, made when it next draws.
    targets: Option<Targets>,

    texture: wgpu::Texture,
    texture_mips: Mips,
    /// Whether the asset's smaller copies hold the picture the asset has now.
    texture_mipped: std::cell::Cell<bool>,
    /// A frame of video still where the decoder left it, on its way into `texture`.
    incoming: RefCell<Option<Adopted>>,
    /// The frames the GPU may not have finished reading, kept from being decoded over: those
    /// of each of the last few times the chain was drawn.
    in_flight: RefCell<VecDeque<Vec<Adopted>>>,
    /// What draws a texture of each format into its next smaller copy.
    mip_pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    /// What puts the finished picture on screen.
    show: wgpu::RenderPipeline,
    mip_params_buffer: wgpu::Buffer,
    /// What `prev` reads in a shader that does not use it.
    blank: wgpu::Texture,
    playback: Option<Playback>,
    /// The file the video on screen comes from.
    video_path: Option<PathBuf>,
    sound: Sound,
    /// Where the pointer is in the preview, in physical pixels, while it is over it.
    pointer: Option<(f32, f32)>,
    /// Whether what is under the pointer may have changed, and whether by the pointer's
    /// moving.
    probe_due: Option<bool>,
    /// What the window was last told is under the pointer, and when.
    probed: (Option<Pixel>, Instant),
    /// Whether the video has sound for the window to play.
    sounds: bool,
    /// What the sound was last told of where the video is, while it plays.
    cued: Option<(f64, Instant)>,
    /// What shaders are told of how loud the sound is at the frame being drawn.
    level: f32,
    /// What they are told of where the frame is: its position in the part of the video that
    /// is kept, and the length of that part.
    place: [f64; 2],
    /// How many seconds long the video is that an export makes of a picture.
    still_seconds: f32,
    /// For a clip of a sequence, where in its video it starts and how long it is on screen.
    part: Option<(f64, f64)>,
    /// What every shader's second picture is instead of the one it names: for a transition of
    /// a sequence, the clip it leads to.
    stand_in: Option<wgpu::Texture>,

    /// Where the pictures are that shaders name with `// @texture`.
    assets_dir: PathBuf,
    paused: bool,
    /// How many physical pixels the preview gives each pixel of the picture. `None` is
    /// however many make the picture fit.
    zoom: Option<f32>,
    /// The place on the picture, in the coordinates of `uv`, at the middle of the preview.
    center: [f32; 2],
    /// The last [`Event::Scale`] sent.
    reported_scale: Option<(f32, bool)>,
    /// How far across the picture the line is that has the asset as it is on its left.
    split: Option<f32>,
    /// Whether the pointer took hold of that line when its button went down.
    holds_split: bool,
    /// The part of the video that the preview plays and an export holds.
    trim: Range,
    /// The last [`Event::Trim`] sent.
    reported_trim: Range,
    /// Where in the video to go to once the commands that have come are all read, so that
    /// dragging along the video decodes one frame and not one for every move of the pointer.
    sought: Option<f64>,
    /// The last [`Event::Position`] sent.
    reported_position: f64,
    /// Where a video's timeline is drawn.
    strip: Strip,
    timeline: wgpu::RenderPipeline,
    /// What the timeline's shader is told, with the values it starts from.
    timeline_params: Vec<Param>,
    timeline_uniform_buffer: wgpu::Buffer,
    timeline_params_buffer: wgpu::Buffer,
    timeline_bind_group: wgpu::BindGroup,
    /// Where the pointer is over the picture, in the coordinates of `uv`.
    mouse: [f32; 2],
    mouse_down: bool,
    bypass: bool,
    time: f64,
    frame: u32,
    /// Whether the preview no longer shows what it should.
    /// Whether the chain has something new to draw.
    dirty: bool,
    /// Whether the picture has to reach the screen again, as after the preview changed size.
    unpresented: bool,
    /// Whether the last frame could not be shown, as when the window is hidden. Nothing
    /// moves on until one can be: a frame of video that is never drawn would only pile up.
    hidden: bool,
    /// When a chain that builds on its own output next takes a step over a still asset.
    next_step: Instant,
    /// The uniforms of the pass that puts the finished picture on screen.
    show_uniform_buffer: wgpu::Buffer,
    reported_frame_rate: u32,
}

impl State {
    fn new(
        instance: wgpu::Instance,
        surface: Option<wgpu::Surface<'static>>,
        background: [f64; 3],
        events: flume::Sender<Event>,
        cancel_export: Arc<AtomicBool>,
        assets_dir: PathBuf,
    ) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // Shaders are small work for either GPU, and the integrated one draws less power.
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: surface.as_ref(),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("no GPU is available")?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("preview"),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            }))?;
        // A mistake in a shader must never take the app down.
        device.on_uncaptured_error(Arc::new(|error| eprintln!("wgpu: {error}")));

        // Shaders work on the gamma-encoded values that files store, so nothing may convert
        // them on the way in or out.
        let format = match &surface {
            Some(surface) => {
                let capabilities = surface.get_capabilities(&adapter);
                capabilities
                    .formats
                    .iter()
                    .copied()
                    .find(|format| format.remove_srgb_suffix() == *format)
                    .or(capabilities.formats.first().copied())
                    .context("the preview surface supports no format")?
            }
            // What a window on a Mac has.
            None => wgpu::TextureFormat::Bgra8Unorm,
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: Default::default(),
            width: 0,
            height: 0,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
        };

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let pixel_sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let passthrough = shader::compile(shader::PASSTHROUGH)
            .map_err(|error| anyhow::anyhow!(error.message))
            .and_then(|compiled| {
                create_pipeline(&device, &pipeline_layout, format, compiled.module)
                    .map_err(|message| anyhow::anyhow!(message))
            })
            .context("the built-in shader does not compile")?;

        let built_in = |source: &str, format: wgpu::TextureFormat| {
            shader::compile(source)
                .map_err(|error| anyhow::anyhow!(error.message))
                .and_then(|compiled| {
                    create_pipeline(&device, &pipeline_layout, format, compiled.module)
                        .map_err(|message| anyhow::anyhow!(message))
                })
                .context("a built-in shader does not compile")
        };
        let show = built_in(shader::SHOW, format)?;
        let timeline = shader::compile(shader::TIMELINE)
            .map_err(|error| anyhow::anyhow!(error.message))
            .context("a built-in shader does not compile")?;
        let timeline_params = timeline.params;
        let timeline = create_pipeline(&device, &pipeline_layout, format, timeline.module)
            .map_err(|message| anyhow::anyhow!(message))?;
        let mut mip_pipelines = Vec::new();
        for target in [
            format,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Bgra8Unorm,
            HISTORY_FORMAT,
        ] {
            if mip_pipelines.iter().all(|(made, _)| *made != target) {
                mip_pipelines.push((target, built_in(shader::PASSTHROUGH, target)?));
            }
        }
        let mip_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: PARAMS_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blank = create_texture(&device, 1, 1, wgpu::TextureFormat::Rgba8Unorm);
        let shared = Shared {
            instance,
            device,
            queue,
            config,
            background: wgpu::Color {
                r: background[0],
                g: background[1],
                b: background[2],
                a: 1.0,
            },
            bind_group_layout,
            pipeline_layout,
            sampler,
            pixel_sampler,
            passthrough,
            mip_pipelines,
            show,
            mip_params_buffer,
            blank,
            timeline,
            timeline_params,
            assets_dir,
        };
        let mut state = Self::over(shared, surface, events, cancel_export);
        state.load_asset(None)?;
        Ok(state)
    }

    /// One more state on the same GPU, with a chain and an asset of its own. Nothing of it is
    /// shown by itself, and nobody is told of its events.
    fn sibling(&self) -> Self {
        let shared = Shared {
            instance: self.instance.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
            config: self.config.clone(),
            background: self.background,
            bind_group_layout: self.bind_group_layout.clone(),
            pipeline_layout: self.pipeline_layout.clone(),
            sampler: self.sampler.clone(),
            pixel_sampler: self.pixel_sampler.clone(),
            passthrough: self.passthrough.clone(),
            mip_pipelines: self.mip_pipelines.clone(),
            show: self.show.clone(),
            mip_params_buffer: self.mip_params_buffer.clone(),
            blank: self.blank.clone(),
            timeline: self.timeline.clone(),
            timeline_params: self.timeline_params.clone(),
            assets_dir: self.assets_dir.clone(),
        };
        let (events, _) = flume::unbounded();
        Self::over(shared, None, events, Arc::default())
    }

    /// A state that has no asset yet, only a pixel in its place.
    fn over(
        shared: Shared,
        surface: Option<wgpu::Surface<'static>>,
        events: flume::Sender<Event>,
        cancel_export: Arc<AtomicBool>,
    ) -> Self {
        let Shared {
            instance,
            device,
            queue,
            config,
            background,
            bind_group_layout,
            pipeline_layout,
            sampler,
            pixel_sampler,
            passthrough,
            mip_pipelines,
            show,
            mip_params_buffer,
            blank,
            timeline,
            timeline_params,
            assets_dir,
        } = shared;
        let texture = create_texture(&device, 1, 1, wgpu::TextureFormat::Rgba8Unorm);
        let passes = vec![create_pass(&device)];
        let timeline_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let timeline_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: PARAMS_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let timeline_bind_group = create_bind_group(
            &device,
            &bind_group_layout,
            &timeline_uniform_buffer,
            &timeline_params_buffer,
            &blank,
            &blank,
            &blank,
            &sampler,
        );
        let show_uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut state = Self {
            instance,
            surface,
            device,
            queue,
            config,
            events,
            cancel_export,
            background,
            bind_group_layout,
            pipeline_layout,
            sampler,
            pixel_sampler,
            passthrough,
            passes,
            parked: Vec::new(),
            places: Vec::new(),
            targets: None,
            texture,
            texture_mips: Mips(Vec::new()),
            texture_mipped: Default::default(),
            incoming: Default::default(),
            in_flight: Default::default(),
            mip_pipelines,
            show,
            mip_params_buffer,
            blank,
            playback: None,
            video_path: None,
            sound: Sound::Unread,
            pointer: None,
            probe_due: None,
            probed: (None, Instant::now()),
            sounds: false,
            cued: None,
            level: 0.0,
            place: [0.0; 2],
            still_seconds: 5.0,
            part: None,
            stand_in: None,
            assets_dir,
            zoom: None,
            center: [0.5; 2],
            reported_scale: None,
            split: None,
            holds_split: false,
            trim: (None, None),
            reported_trim: (None, None),
            sought: None,
            reported_position: -1.0,
            strip: Strip::default(),
            timeline,
            timeline_params,
            timeline_uniform_buffer,
            timeline_params_buffer,
            timeline_bind_group,
            paused: false,
            mouse: [0.5; 2],
            mouse_down: false,
            bypass: false,
            time: 0.0,
            frame: 0,
            dirty: true,
            unpresented: true,
            hidden: false,
            next_step: Instant::now(),
            show_uniform_buffer,
            reported_frame_rate: 0,
        };
        state.texture_mips = state.create_mips(&state.texture);
        state
    }

    fn run(&mut self, commands: flume::Receiver<Command>) {
        let mut last_tick = Instant::now();
        let mut drawn = 0u32;
        let mut counted_since = Instant::now();
        loop {
            // AVFoundation and Metal hand out autoreleased objects on every frame.
            let disconnected = objc2::rc::autoreleasepool(|_| {
                let wait = self.time_until_next_frame();
                let first = match wait {
                    Some(wait) if wait.is_zero() => commands.try_recv().ok(),
                    Some(wait) => match commands.recv_timeout(wait) {
                        Ok(command) => Some(command),
                        Err(flume::RecvTimeoutError::Timeout) => None,
                        Err(flume::RecvTimeoutError::Disconnected) => return true,
                    },
                    None => {
                        self.report_frame_rate(0);
                        drawn = 0;
                        match commands.recv() {
                            Ok(command) => {
                                last_tick = Instant::now();
                                counted_since = last_tick;
                                Some(command)
                            }
                            Err(_) => return true,
                        }
                    }
                };
                // The time that has passed belongs to what was playing until now, not to what
                // a command changes it to.
                let now = Instant::now();
                let delta = self.tick(now - last_tick, wait.unwrap_or_default());
                last_tick = now;
                for command in first.into_iter().chain(commands.try_iter()) {
                    self.handle(command);
                }
                let scale = Some((self.scale(), self.zoom.is_none()));
                if scale != self.reported_scale {
                    self.reported_scale = scale;
                    if let Some((scale, fits)) = scale {
                        self.events.send(Event::Scale { scale, fits }).ok();
                    }
                }
                if self.trim != self.reported_trim {
                    self.reported_trim = self.trim;
                    self.events.send(Event::Trim(self.trim)).ok();
                }
                let sought = self.seek();
                self.report_position(sought);

                self.follow(self.place_in_time());
                self.listen(false);
                self.cue();
                // A chain that builds on its own output takes its steps at the rate an export
                // would, so that it builds the same picture.
                let paced = self.step_interval();
                let due = paced.is_some_and(|interval| {
                    let due = now >= self.next_step;
                    if due {
                        self.next_step = (self.next_step + interval).max(now);
                    }
                    due
                });
                let step = match paced {
                    Some(_) => due,
                    None => self.dirty || self.animates(),
                };
                if step || self.unpresented {
                    self.hidden = !self.draw(delta as f32, step);
                    if self.hidden {
                        // Nothing can be drawn while the window is hidden. What was written
                        // to the GPU for the frame is held until something is submitted.
                        self.queue.submit([]);
                        self.unpresented = true;
                        std::thread::sleep(Duration::from_millis(100));
                    } else {
                        drawn += 1;
                        // The picture may be another under a pointer that has not moved.
                        if step && self.pointer.is_some() {
                            self.probe_due.get_or_insert(false);
                        }
                    }
                }
                self.probe();

                let counted = counted_since.elapsed();
                if counted >= Duration::from_secs(1) {
                    self.report_frame_rate((drawn as f64 / counted.as_secs_f64()).round() as u32);
                    drawn = 0;
                    counted_since = Instant::now();
                }
                false
            });
            if disconnected {
                return;
            }
        }
    }

    /// Moves the clocks on by the time that has passed since they were last moved, `waited`
    /// of which was spent waiting on purpose, and returns by how much they were moved.
    fn tick(&mut self, passed: Duration, waited: Duration) -> f64 {
        let delta = passed.min(waited + STALL).as_secs_f64();
        if !self.paused && !self.hidden {
            self.time += delta;
            self.advance_video(delta);
        }
        delta
    }

    /// Whether the chain has a shader that reads what it drew in the frame before.
    fn feeds_back(&self) -> bool {
        !self.bypass
            && self
                .passes
                .iter()
                .any(|pass| pass.feedback && pass.pipeline.is_some())
    }

    /// Whether the picture is drawn again at every refresh of the display.
    fn animates(&self) -> bool {
        !self.paused
            && !self.bypass
            // Feedback takes a step for each frame of an export instead.
            && !self.feeds_back()
            && self
                .passes
                .iter()
                .any(|pass| {
                    // Over a video, the place in it changes only when the frame does.
                    let moves = pass.animated || pass.is_placed() && self.playback.is_none();
                    moves && pass.pipeline.is_some()
                })
    }

    /// How far apart the steps of a chain with feedback are over an asset that is not a
    /// video. Over a video, it takes a step whenever the video shows a new frame.
    fn step_interval(&self) -> Option<Duration> {
        (!self.paused && self.playback.is_none() && self.feeds_back())
            .then(|| Duration::from_secs_f32(1.0 / STILL_FRAME_RATE))
    }

    /// How long to wait for a command before drawing again. `None` waits indefinitely.
    fn time_until_next_frame(&self) -> Option<Duration> {
        if self.unpresented {
            return Some(Duration::ZERO);
        }
        if self.step_interval().is_some() {
            return Some(self.next_step.saturating_duration_since(Instant::now()));
        }
        if self.dirty || self.animates() {
            // Presenting already waits for the display's refresh.
            return Some(Duration::ZERO);
        }
        // Sound that is being decoded is looked in on until it is there.
        let sound = matches!(self.sound, Sound::Reading(_)).then_some(Duration::from_millis(50));
        // What is under the pointer is told when the window has been left alone a while.
        let sound = match (sound, self.probe_wait()) {
            (Some(sound), Some(probe)) => Some(sound.min(probe)),
            (sound, probe) => sound.or(probe),
        };
        if self.paused {
            return sound;
        }
        let frame = self
            .playback
            .as_ref()
            .and_then(|playback| Some((playback.next.as_ref()?.time(), playback.clock)))
            .map(|(next, clock)| Duration::from_secs_f64((next - clock).clamp(0.0, 1.0)));
        // Over a video, second pictures change only when it does.
        let second = match self.playback {
            Some(_) => None,
            None => self
                .moving()
                .map(|(_, _, moving)| moving.borrow().until_next)
                // One that stands still has no next frame.
                .filter(|wait| wait.is_finite())
                .min_by(f64::total_cmp)
                .map(|wait| Duration::from_secs_f64(wait.min(1.0))),
        };
        [frame, sound, second].into_iter().flatten().min()
    }

    /// The second pictures that are videos, each with the pass that reads it and the texture
    /// it is shown in. There are none to see in the asset as it is.
    fn moving(&self) -> impl Iterator<Item = (&Pass, &wgpu::Texture, &RefCell<Moving>)> {
        self.passes
            .iter()
            .filter(|_| !self.bypass)
            .filter_map(|pass| Some((pass, pass.second.as_ref()?)))
            .filter_map(|(pass, second)| Some((pass, &second.texture, &**second.moving.as_ref()?)))
    }

    /// The time that second pictures are shown at: that of the video's frame on screen, so
    /// that the two are always seen together the same way, or over a picture the shaders'
    /// clock.
    fn place_in_time(&self) -> f64 {
        match &self.playback {
            Some(playback) => playback.shown,
            None => self.time,
        }
    }

    /// Where a time is in the part of the video that is kept, and how long that part is.
    /// Over a picture, that is the video an export would make of it, over and over.
    fn place_in_part(&self, time: f64) -> [f64; 2] {
        if let Some((start, length)) = self.part {
            return [(time - start).clamp(0.0, length), length];
        }
        match &self.playback {
            Some(playback) => {
                let start = self.trim.0.unwrap_or(0.0);
                let length = self.trim.1.unwrap_or(playback.source.duration()) - start;
                [(time - start).clamp(0.0, length.max(0.0)), length]
            }
            None => {
                let length = f64::from(self.still_seconds);
                [time % length, length]
            }
        }
    }

    /// How far the change that a pass makes is, from 0 to 1.
    fn change(&self, pass: &Pass) -> f32 {
        let [position, length] = self.place;
        pass.change.as_ref().map_or(0.0, |change| {
            let (start, seconds) = change.times(&pass.set, length);
            ((position - start) / seconds.max(0.001)).clamp(0.0, 1.0) as f32
        })
    }

    /// How many seconds a pass's second video has played, by its own clock, when the asset is
    /// at a time, and how fast that clock runs. Before the video starts it is below zero.
    fn played(&self, pass: &Pass, time: f64) -> (f64, f64) {
        let set = |name, default| f64::from(shader::number(&pass.set, name).unwrap_or(default));
        let (offset, speed) = (set(shader::OFFSET, 0.0), set(shader::SPEED, 1.0));
        // A shader that changes over to the video has it start with the change.
        let since = match &pass.change {
            Some(change) => self.place[0] - change.times(&pass.set, self.place[1]).0,
            None => time,
        };
        ((since - offset) * speed, speed)
    }

    /// Brings everything that goes by the asset's place in time to a time: what shaders are
    /// told of it, and the second pictures that are videos.
    fn follow(&mut self, time: f64) {
        let place = self.place_in_part(time);
        let mut changed = place != self.place
            && self
                .passes
                .iter()
                .any(|pass| pass.is_placed() && pass.pipeline.is_some());
        self.place = place;
        for (pass, texture, moving) in self.moving() {
            let mut moving = moving.borrow_mut();
            let (played, speed) = self.played(pass, time);
            // Its first frame is on until it starts.
            let shown = moving.clip.go_to(played);
            moving.until_next = (moving.clip.until_next() - played.min(0.0)) / speed;
            if let Some(frame) = shown
                && frame.size() == (texture.width(), texture.height())
            {
                moving.incoming = self.bring(&frame, texture);
                changed = true;
            }
        }
        self.dirty |= changed;
    }

    /// How long until the window may be told what is under the pointer, if it is to be.
    fn probe_wait(&self) -> Option<Duration> {
        let wait = match self.probe_due? {
            true => PROBE_MOVED,
            false => PROBE_AT_REST,
        };
        Some(wait.saturating_sub(self.probed.1.elapsed()))
    }

    /// Tells the window what is under the pointer, if that may have changed and the window
    /// has been left alone long enough.
    fn probe(&mut self) {
        if self.probe_wait().is_none_or(|wait| !wait.is_zero()) {
            return;
        }
        self.probe_due = None;
        let pixel = self
            .pointer
            .and_then(|pointer| self.pixel_at(pointer))
            .and_then(|(x, y)| self.read_pixel(self.targets.as_ref()?, x, y));
        if pixel != self.probed.0 {
            self.probed = (pixel, Instant::now());
            self.events.send(Event::Pixel(pixel)).ok();
        }
    }

    /// The pixel of the picture that is at a place in the preview, if one is.
    fn pixel_at(&self, (x, y): (f32, f32)) -> Option<(u32, u32)> {
        let (surface, asset) = self.sizes();
        let [left, top, width, height] = self.picture_rect();
        let inside = x >= left.max(0.0)
            && y >= top.max(0.0)
            && x < (left + width).min(surface[0])
            // The timeline is not the picture.
            && y < (top + height).min(surface[1]);
        inside.then(|| {
            (
                (((x - left) / width * asset[0]) as u32).min(asset[0] as u32 - 1),
                (((y - top) / height * asset[1]) as u32).min(asset[1] as u32 - 1),
            )
        })
    }

    /// Reads a pixel of the picture back from the GPU: of what the chain last drew into
    /// `targets`, and of the asset.
    fn read_pixel(&self, targets: &Targets, x: u32, y: u32) -> Option<Pixel> {
        let (shown, asset) = (&targets.shown, &self.texture);
        if (shown.width(), shown.height()) != (asset.width(), asset.height())
            || x >= asset.width()
            || y >= asset.height()
        {
            return None;
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (texture, offset) in [(shown, 0), (asset, 4)] {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: None,
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.queue.submit([encoder.finish()]);
        let (mapped, on_mapped) = flume::bounded(1);
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            mapped.send(result).ok();
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        on_mapped.recv().ok()?.ok()?;
        let bytes = buffer.get_mapped_range(..).ok()?;
        let color = |texture: &wgpu::Texture, bytes: &[u8]| match texture.format() {
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => {
                Some([bytes[0], bytes[1], bytes[2]])
            }
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
                Some([bytes[2], bytes[1], bytes[0]])
            }
            _ => None,
        };
        Some(Pixel {
            x,
            y,
            shaded: color(shown, &bytes[..4])?,
            asset: color(asset, &bytes[4..])?,
        })
    }

    /// Tells the sound where the video is, if it is not where the sound would take it to be.
    fn cue(&mut self) {
        let clock = self
            .playback
            .as_ref()
            .filter(|_| self.sounds && !self.paused && !self.hidden)
            .map(|playback| playback.clock);
        match (clock, self.cued) {
            (Some(clock), cued) => {
                let in_step = cued.is_some_and(|(at, when)| {
                    let since = when.elapsed();
                    since < CUE_INTERVAL && (at + since.as_secs_f64() - clock).abs() < CUE_SLACK
                });
                if !in_step {
                    let when = Instant::now();
                    self.cued = Some((clock, when));
                    self.events
                        .send(Event::Sound(Cue::Play { at: clock, when }))
                        .ok();
                }
            }
            (None, Some(_)) => {
                self.cued = None;
                self.events.send(Event::Sound(Cue::Stop)).ok();
            }
            (None, None) => {}
        }
    }

    /// Finds how loud the video's sound is at the frame on screen, if a shader of the chain
    /// reads that. The sound is decoded once, when one first does, and away from the
    /// preview unless `wait` has the preview wait for it.
    fn listen(&mut self, wait: bool) {
        let listens = self
            .passes
            .iter()
            .any(|pass| pass.listens && pass.pipeline.is_some());
        let (true, Some(path)) = (listens, &self.video_path) else {
            self.level = 0.0;
            return;
        };
        if matches!(self.sound, Sound::Unread) {
            let path = path.clone();
            self.sound = Sound::Reading(std::thread::spawn(move || Loudness::read(&path)));
        }
        match std::mem::replace(&mut self.sound, Sound::Unread) {
            Sound::Reading(reading) if wait || reading.is_finished() => {
                self.sound = Sound::Read(reading.join().ok().flatten());
                self.dirty = true;
            }
            sound => self.sound = sound,
        }
        self.level = match &self.playback {
            Some(playback) => self.level_at(playback.shown),
            None => 0.0,
        };
    }

    /// How loud the video's sound is `time` seconds in, as far as it is known.
    fn level_at(&self, time: f64) -> f32 {
        match &self.sound {
            Sound::Read(Some(loudness)) => loudness.at(time),
            _ => 0.0,
        }
    }

    fn report_frame_rate(&mut self, frame_rate: u32) {
        if self.reported_frame_rate != frame_rate {
            self.reported_frame_rate = frame_rate;
            self.events.send(Event::FrameRate(frame_rate)).ok();
        }
    }

    /// The size of the preview and of the picture, in physical pixels and in its own.
    fn sizes(&self) -> ([f32; 2], [f32; 2]) {
        (
            [
                (self.config.width as f32).max(1.0),
                (self.config.height as f32 - self.strip_height()).max(1.0),
            ],
            [self.texture.width() as f32, self.texture.height() as f32],
        )
    }

    /// How much of the bottom of the preview a video's timeline takes, in physical pixels.
    fn strip_height(&self) -> f32 {
        match self.playback {
            Some(_) => self
                .strip
                .height
                .min(self.config.height as f32 / 2.0)
                .floor(),
            None => 0.0,
        }
    }

    /// How many physical pixels each pixel of the picture gets when the picture fits.
    fn fitting_scale(&self) -> f32 {
        let (surface, asset) = self.sizes();
        (surface[0] / asset[0]).min(surface[1] / asset[1])
    }

    /// How many physical pixels each pixel of the picture gets in the preview.
    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fitting_scale())
    }

    /// Where the picture is in the preview, in physical pixels: x, y, width and height. The
    /// picture keeps its shape, and is centered unless it is zoomed in and moved.
    fn picture_rect(&self) -> [f32; 4] {
        let (surface, asset) = self.sizes();
        let scale = self.scale();
        let mut rect = [0.0; 4];
        for axis in 0..2 {
            let mut length = (asset[axis] * scale).round().max(1.0);
            if self.zoom.is_none() {
                length = length.min(surface[axis]);
            }
            // Whole pixels, so that at 1:1 each pixel of the picture is one of the screen.
            rect[axis] = (surface[axis] / 2.0 - self.center[axis] * length).round();
            rect[axis + 2] = length;
        }
        rect
    }

    /// Shows the picture at a scale, with the place on it that is at `from` in the preview
    /// moved to `at`, though no further aside than leaves the preview full.
    fn place(&mut self, scale: Option<f32>, from: (f32, f32), at: (f32, f32)) {
        let (surface, asset) = self.sizes();
        let [x, y, width, height] = self.picture_rect();
        let held = [(from.0 - x) / width, (from.1 - y) / height];
        let at = [at.0, at.1];

        let fitting = self.fitting_scale();
        self.zoom = scale
            .map(|scale| scale.clamp(fitting.min(1.0), MAX_ZOOM.max(fitting)))
            // Zoomed out as far as it goes, a picture larger than the preview fits it again.
            .filter(|&scale| scale > fitting || fitting > 1.0);
        let scale = self.scale();
        for axis in 0..2 {
            let length = (asset[axis] * scale).round().max(1.0);
            self.center[axis] = if self.zoom.is_none() || length <= surface[axis] {
                0.5
            } else {
                let center = (surface[axis] / 2.0 - at[axis]) / length + held[axis];
                let edge = surface[axis] / 2.0 / length;
                center.clamp(edge, 1.0 - edge)
            };
        }
    }

    /// A place in the preview as a place on the picture, in the coordinates of `uv`. A place
    /// beside the picture is the nearest one on its edge.
    fn over_picture(&self, (x, y): (f32, f32)) -> [f32; 2] {
        let [left, top, width, height] = self.picture_rect();
        [
            ((x - left) / width).clamp(0.0, 1.0),
            ((y - top) / height).clamp(0.0, 1.0),
        ]
    }

    fn handle(&mut self, command: Command) {
        // A new size only moves the picture that is already drawn.
        match command {
            Command::Resize(..) => self.unpresented = true,
            // Nor does a new view of it draw it again.
            Command::Zoom { factor, at } => {
                self.place(Some(self.scale() * factor), at, at);
                self.unpresented = true;
                return;
            }
            Command::Pan(..) if self.holds_split => return,
            Command::Split(on) => {
                // The line starts in the middle of what is in view.
                self.split = on.then_some(self.center[0]);
                self.holds_split = false;
                self.unpresented = true;
                return;
            }
            Command::Pan(x, y) => {
                let (surface, _) = self.sizes();
                let middle = (surface[0] / 2.0, surface[1] / 2.0);
                self.place(self.zoom, middle, (middle.0 + x, middle.1 + y));
                self.unpresented = true;
                return;
            }
            Command::Scale(scale) => {
                let (surface, _) = self.sizes();
                let middle = (surface[0] / 2.0, surface[1] / 2.0);
                self.place(scale, middle, middle);
                self.unpresented = true;
                return;
            }
            // Nor does keeping a part of the video, which shows from the next frame on.
            Command::Timeline(strip) => {
                self.strip = strip;
                self.unpresented = true;
                return;
            }
            Command::Trim(edit) => {
                // The timeline shows the part.
                self.unpresented = true;
                let Some(playback) = &mut self.playback else {
                    return;
                };
                let now = playback.shown;
                match edit {
                    // A part that would end before it starts loses its other end.
                    Trim::Start => {
                        let end = self.trim.1.filter(|end| *end > now);
                        self.trim = (Some(now), end);
                    }
                    Trim::End => {
                        let start = self.trim.0.filter(|start| *start < now);
                        self.trim = (start, Some(now));
                    }
                    Trim::Clear => self.trim = (None, None),
                    Trim::Set((start, end)) => {
                        if let (Some(start), Some(end)) = (start, end)
                            && start >= end
                        {
                            return;
                        }
                        self.trim = (start, end);
                    }
                }
                playback.source.set_range(self.trim);
                // The frame after the one on screen is already decoded, and may be past
                // the new end.
                if let (Some(end), Some(next)) = (self.trim.1, &playback.next)
                    && next.time() > end
                {
                    playback.next = None;
                }
                return;
            }
            Command::Seek(time) => {
                self.sought = Some(time);
                return;
            }
            Command::Now(ask) => {
                if let Some(playback) = &self.playback {
                    let now = self.sought.unwrap_or(playback.shown);
                    self.events.send(Event::Now(ask, now)).ok();
                }
                return;
            }
            Command::Step(frames) => {
                if let Some(playback) = &self.playback {
                    let frame = 1.0 / f64::from(playback.source.frame_rate().max(1.0));
                    let last = (playback.source.duration() - frame).max(0.0);
                    let start = self.trim.0.unwrap_or(0.0);
                    let end = self.trim.1.unwrap_or(last).max(start);
                    // Steps that come faster than they are taken add up.
                    let from = self.sought.unwrap_or(playback.shown);
                    self.sought = Some((from + f64::from(frames) * frame).clamp(start, end));
                }
                return;
            }
            // The pointer only matters to a shader that reads it.
            Command::PointerLeft => {
                self.pointer = None;
                self.probe_due = Some(true);
                return;
            }
            Command::Mouse { position, down } => {
                self.pointer = Some(position);
                self.probe_due = Some(true);
                // A press on the line takes hold of it, and it follows the pointer until
                // the button is let go. Shaders are not told of that drag.
                if down && !self.mouse_down && !self.holds_split {
                    let [x, _, width, _] = self.picture_rect();
                    self.holds_split = self
                        .split
                        .is_some_and(|split| (x + split * width - position.0).abs() <= SPLIT_REACH);
                }
                if self.holds_split {
                    if down {
                        self.split = Some(self.over_picture(position)[0]);
                        self.unpresented = true;
                    } else {
                        self.holds_split = false;
                    }
                    return;
                }
                let mouse = self.over_picture(position);
                let moved = (mouse, down) != (self.mouse, self.mouse_down);
                self.mouse = mouse;
                self.mouse_down = down;
                let read = self
                    .passes
                    .iter()
                    .any(|pass| pass.pointed && pass.pipeline.is_some());
                self.dirty |= moved && read && !self.bypass;
                return;
            }
            _ => self.dirty = true,
        }
        match command {
            Command::Resize(width, height) => {
                if (width, height) == (self.config.width, self.config.height) {
                    return;
                }
                self.config.width = width;
                self.config.height = height;
                if width > 0
                    && height > 0
                    && let Some(surface) = &self.surface
                {
                    surface.configure(&self.device, &self.config);
                }
            }
            Command::Chain {
                passes,
                id,
                restart,
            } => {
                let results = self.set_chain(passes, restart);
                self.events.send(Event::Chain { id, results }).ok();
            }
            Command::Sequence { plan, id, restart } => {
                let (problems, layout) = self.show_sequence(*plan, restart);
                self.events
                    .send(Event::Sequence {
                        id,
                        problems,
                        layout,
                    })
                    .ok();
            }
            Command::Asset(path) => {
                let result = self.load_asset(path.as_deref());
                let sound = self
                    .video_path
                    .clone()
                    .filter(|path| video::sound_kind(path).is_some());
                self.sounds = sound.is_some();
                self.cued = None;
                self.events.send(Event::Sound(Cue::Source(sound))).ok();
                self.events
                    .send(Event::Asset(result.map_err(|error| format!("{error:#}"))))
                    .ok();
            }
            Command::Params { pass, params } => {
                if let Some(Some(place)) = self.places.get(pass)
                    && let Some(pass) = self.passes.get_mut(*place)
                {
                    let bytes = shader::pack_params(&params, 0.0);
                    self.queue.write_buffer(&pass.params_buffer, 0, &bytes);
                    pass.set = params;
                }
            }
            Command::StillSeconds(seconds) => self.still_seconds = seconds.max(1) as f32,
            Command::Paused(paused) => self.paused = paused,
            Command::Mouse { .. }
            | Command::Zoom { .. }
            | Command::Pan(..)
            | Command::Scale(..)
            | Command::Trim(..)
            | Command::Seek(..)
            | Command::Step(..)
            | Command::Now(..)
            | Command::PointerLeft
            | Command::Timeline(..)
            | Command::Split(..) => {}
            Command::Bypass(bypass) => self.bypass = bypass,
            Command::Restart => {
                self.time = 0.0;
                self.frame = 0;
                self.targets = None;
                if let Some(Playback {
                    source: Source::Sequence(reel),
                    ..
                }) = &mut self.playback
                {
                    reel.forget();
                }
                self.rewind_video();
            }
            Command::ExportFrame { path, size } => {
                let result = self
                    .export_frame(&path, size)
                    .map(|()| Some(Exported { path, note: None }));
                self.events
                    .send(Event::Exported(
                        result.map_err(|error| format!("{error:#}")),
                    ))
                    .ok();
            }
            Command::ExportVideo {
                path,
                seconds,
                size,
            } => {
                let result = self.export_video(&path, seconds, size);
                self.events
                    .send(Event::Exported(
                        result.map_err(|error| format!("{error:#}")),
                    ))
                    .ok();
            }
        }
    }

    /// Puts shaders in the place of the chain's, and returns for each the parameters it
    /// declares with the values it has, or why it does not compile.
    fn set_chain(
        &mut self,
        passes: Vec<PassSource>,
        restart: bool,
    ) -> Vec<Result<Vec<Param>, CompileError>> {
        // A pass keeps its place's last working shader while its source has an error.
        // What the passes are tied to when they are drawn: their own earlier frames,
        // and the pictures they name.
        let shape_of = |passes: &[Pass]| {
            passes
                .iter()
                .map(|pass| {
                    let second = pass.second.as_ref();
                    (
                        pass.feedback,
                        second.map(|second| (second.path.clone(), second.modified)),
                    )
                })
                .collect::<Vec<_>>()
        };
        let shape = shape_of(&self.passes);
        let mut drawn = std::mem::take(&mut self.passes).into_iter();
        let mut parked = std::mem::take(&mut self.parked).into_iter();
        let mut previous = std::mem::take(&mut self.places)
            .into_iter()
            .map(|place| match place {
                Some(_) => drawn.next(),
                None => parked.next(),
            });
        let mut results = Vec::with_capacity(passes.len());
        for PassSource {
            source,
            values,
            off,
        } in passes
        {
            let mut pass = previous
                .next()
                .flatten()
                .unwrap_or_else(|| create_pass(&self.device));
            let compiled = pass.pipeline.is_some() || pass.error.is_some();
            let texture = shader::chosen_texture(&source, &values);
            if !compiled || pass.source != source || pass.texture != texture {
                self.compile(&mut pass, source, texture);
            }
            results.push(match &pass.error {
                Some(error) => Err(error.clone()),
                None => {
                    let mut params = pass.params.clone();
                    shader::set_values(&mut params, &values);
                    self.queue.write_buffer(
                        &pass.params_buffer,
                        0,
                        &shader::pack_params(&params, 0.0),
                    );
                    pass.set.clone_from(&params);
                    Ok(params)
                }
            });
            if off {
                self.places.push(None);
                self.parked.push(pass);
            } else {
                self.places.push(Some(self.passes.len()));
                self.passes.push(pass);
            }
        }
        drop(previous);
        if self.passes.is_empty() {
            self.passes.push(create_pass(&self.device));
        }
        // What the shaders have drawn so far outlives an edit to them.
        if restart || shape_of(&self.passes) != shape {
            self.targets = None;
        }
        if restart {
            self.time = 0.0;
            self.frame = 0;
        }
        results
    }

    /// Compiles a pass's source, for it to read the second picture named by `texture`.
    fn compile(&self, pass: &mut Pass, source: String, texture: Option<String>) {
        let result = shader::compile(&source).and_then(|mut compiled| {
            let second = match (&mut compiled.texture, &texture) {
                (Some(declared), Some(name)) => {
                    declared.name.clone_from(name);
                    Some(self.load_second(pass.second.as_ref(), declared)?)
                }
                _ => None,
            };
            // A shader that reads its last frame back draws into its history.
            let format = match compiled.feedback {
                true => HISTORY_FORMAT,
                false => self.config.format,
            };
            let pipeline =
                create_pipeline(&self.device, &self.pipeline_layout, format, compiled.module)
                    .map_err(|message| CompileError {
                        message,
                        line: None,
                        range: None,
                    })?;
            Ok((
                pipeline,
                compiled.animated,
                compiled.feedback,
                compiled.blurs,
                compiled.pointed,
                compiled.listens,
                compiled.positioned,
                compiled.change,
                second,
                compiled.params,
            ))
        });
        pass.source = source;
        pass.texture = texture;
        match result {
            Ok((
                pipeline,
                animated,
                feedback,
                blurs,
                pointed,
                listens,
                positioned,
                change,
                second,
                params,
            )) => {
                pass.listens = listens;
                pass.positioned = positioned;
                pass.change = change;
                pass.pipeline = Some(pipeline);
                pass.animated = animated;
                pass.feedback = feedback;
                pass.blurs = blurs;
                pass.pointed = pointed;
                pass.second = second;
                pass.params = params;
                pass.error = None;
            }
            Err(error) => pass.error = Some(error),
        }
    }

    /// Reads the picture a shader names, unless `loaded` is that picture as the file is now.
    fn load_second(
        &self,
        loaded: Option<&Second>,
        name: &shader::TextureName,
    ) -> Result<Second, CompileError> {
        if let Some(texture) = &self.stand_in {
            return Ok(Second {
                path: PathBuf::new(),
                modified: None,
                texture: texture.clone(),
                moving: None,
            });
        }
        let path = self.assets_dir.join(&name.name);
        let modified = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok();
        if let Some(loaded) = loaded
            && (&loaded.path, loaded.modified) == (&path, modified)
        {
            return Ok(loaded.clone());
        }
        let unreadable = |error: anyhow::Error| CompileError {
            message: format!(
                "error: the texture assets/{} cannot be read: {error:#}",
                name.name
            ),
            line: Some(name.line),
            range: Some(name.range.clone()),
        };
        if is_video(&path) {
            let (clip, first) = Clip::open(&path).map_err(unreadable)?;
            let (width, height) = first.size();
            let format = wgpu::TextureFormat::Bgra8Unorm;
            let texture = create_texture(&self.device, width, height, format);
            let incoming = self.bring(&first, &texture);
            return Ok(Second {
                path,
                modified,
                texture,
                moving: Some(Rc::new(RefCell::new(Moving {
                    clip,
                    until_next: 0.0,
                    incoming,
                }))),
            });
        }
        let limit = self.device.limits().max_texture_dimension_2d;
        let image = decode_image(&path, limit).map_err(unreadable)?;
        let (width, height) = image.dimensions();
        let texture = create_texture(&self.device, width, height, wgpu::TextureFormat::Rgba8Unorm);
        write_texture(&self.queue, &texture, &image, width * 4);
        Ok(Second {
            path,
            modified,
            texture,
            moving: None,
        })
    }

    /// Makes what the chain needs to draw an output of the given size.
    fn create_targets(&self, width: u32, height: u32) -> Targets {
        let texture = |format: wgpu::TextureFormat| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mip_level_count(width, height),
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let textures = match self.passes.len() {
            0 | 1 => Vec::new(),
            _ => vec![texture(self.config.format), texture(self.config.format)],
        };
        let history = self
            .passes
            .iter()
            .map(|pass| {
                pass.feedback
                    .then(|| [texture(HISTORY_FORMAT), texture(HISTORY_FORMAT)])
            })
            .collect::<Vec<_>>();

        // Where a pass's picture is, for the pass after it to read.
        let drawn = |index: usize, turn: usize| match &history[index] {
            Some(history) => &history[turn],
            None => &textures[index % 2],
        };
        let bind_groups = [0, 1].map(|turn| {
            self.passes
                .iter()
                .enumerate()
                .map(|(index, pass)| {
                    create_bind_group(
                        &self.device,
                        &self.bind_group_layout,
                        &pass.uniform_buffer,
                        &pass.params_buffer,
                        match index {
                            0 => &self.texture,
                            _ => drawn(index - 1, turn),
                        },
                        match &history[index] {
                            Some(history) => &history[1 - turn],
                            None => &self.blank,
                        },
                        match &pass.second {
                            Some(second) => &second.texture,
                            None => &self.blank,
                        },
                        &self.sampler,
                    )
                })
                .collect()
        });
        let copies = [0, 1].map(|turn| {
            let last = self.passes.len().checked_sub(1)?;
            let history = history[last].as_ref()?;
            Some(create_bind_group(
                &self.device,
                &self.bind_group_layout,
                &self.passes[last].uniform_buffer,
                &self.passes[last].params_buffer,
                &history[turn],
                &self.blank,
                &self.blank,
                &self.sampler,
            ))
        });
        let shown = texture(self.config.format);
        let shows = create_bind_group(
            &self.device,
            &self.bind_group_layout,
            &self.show_uniform_buffer,
            &self.passes[0].params_buffer,
            &shown,
            &self.blank,
            &self.texture,
            &self.sampler,
        );
        let shows_pixels = create_bind_group(
            &self.device,
            &self.bind_group_layout,
            &self.show_uniform_buffer,
            &self.passes[0].params_buffer,
            &shown,
            &self.blank,
            &self.texture,
            &self.pixel_sampler,
        );
        let texture_mips = textures
            .iter()
            .map(|texture| self.create_mips(texture))
            .collect();
        let history_mips = history
            .iter()
            .map(|history| {
                history
                    .as_ref()
                    .map(|[a, b]| [self.create_mips(a), self.create_mips(b)])
            })
            .collect();
        let shown_mips = self.create_mips(&shown);
        Targets {
            texture_mips,
            history_mips,
            shown_mips,
            mipped: 0,
            size: (width, height),
            textures,
            history,
            turn: 0,
            bind_groups,
            copies,
            shown,
            shows,
            shows_pixels,
            drawn: false,
        }
    }

    fn create_mips(&self, texture: &wgpu::Texture) -> Mips {
        Mips(
            (1..texture.mip_level_count())
                .map(|level| {
                    let reads = create_bind_group_of_views(
                        &self.device,
                        &self.bind_group_layout,
                        &self.show_uniform_buffer,
                        &self.mip_params_buffer,
                        &level_view(texture, level - 1),
                        &self.blank.create_view(&Default::default()),
                        &self.blank.create_view(&Default::default()),
                        &self.sampler,
                    );
                    (reads, level_view(texture, level))
                })
                .collect(),
        )
    }

    /// Fills in a texture's smaller copies from the picture it holds.
    fn draw_mips(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        format: wgpu::TextureFormat,
        mips: &[(wgpu::BindGroup, wgpu::TextureView)],
    ) {
        let Some((_, pipeline)) = self.mip_pipelines.iter().find(|(made, _)| *made == format)
        else {
            return;
        };
        for (reads, level) in mips {
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: level,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render.set_pipeline(pipeline);
            render.set_bind_group(0, reads, &[]);
            render.draw(0..3, 0..1);
        }
    }

    /// Draws the asset through the chain into `output`, which `targets` were made for.
    /// `viewport` is where in the output the picture goes, or all of it.
    #[allow(clippy::too_many_arguments)]
    fn draw_chain(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &mut Targets,
        output: &wgpu::TextureView,
        viewport: Option<[f32; 4]>,
        clear: wgpu::Color,
        time: f32,
        delta: f32,
        frame: u32,
    ) {
        // A frame of video goes from the decoder's memory to the asset's on the GPU.
        // So does one of a second picture.
        let mut brought = Vec::new();
        let asset = (&self.texture, self.incoming.borrow_mut().take());
        let seconds = self
            .moving()
            .map(|(_, texture, moving)| (texture, moving.borrow_mut().incoming.take()));
        for (texture, incoming) in std::iter::once(asset).chain(seconds) {
            let Some((frame, held)) = incoming else {
                continue;
            };
            if frame.size() == texture.size() && frame.format() == texture.format() {
                encoder.copy_texture_to_texture(
                    frame.as_image_copy(),
                    texture.as_image_copy(),
                    frame.size(),
                );
            }
            brought.push((frame, held));
        }
        if !brought.is_empty() {
            let mut in_flight = self.in_flight.borrow_mut();
            in_flight.push_back(brought);
            while in_flight.len() > 3 {
                in_flight.pop_front();
            }
        }
        let size = [targets.size.0 as f32, targets.size.1 as f32];
        let turn = targets.turn;
        // Showing the original is the first pass alone, drawing what it reads.
        let count = if self.bypass { 1 } else { self.passes.len() };
        let draw = |encoder: &mut wgpu::CommandEncoder,
                    view: &wgpu::TextureView,
                    to_output: bool,
                    pipeline: &wgpu::RenderPipeline,
                    bind_group: &wgpu::BindGroup| {
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(match to_output {
                            true => clear,
                            false => wgpu::Color::TRANSPARENT,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            render.set_pipeline(pipeline);
            render.set_bind_group(0, bind_group, &[]);
            if to_output && let Some([x, y, width, height]) = viewport {
                render.set_viewport(x, y, width, height, 0.0, 1.0);
            }
            render.draw(0..3, 0..1);
        };

        for (index, pass) in self.passes.iter().take(count).enumerate() {
            if pass.moves() {
                let along = (self.place[0] / self.place[1].max(0.001)) as f32;
                self.queue.write_buffer(
                    &pass.params_buffer,
                    0,
                    &shader::pack_params(&pass.set, along.clamp(0.0, 1.0)),
                );
            }
            self.queue.write_buffer(
                &pass.uniform_buffer,
                0,
                bytemuck::bytes_of(&Uniforms {
                    resolution: size,
                    // What the pass reads: the asset, or the pass before it.
                    asset_size: match index {
                        0 => [self.texture.width() as f32, self.texture.height() as f32],
                        _ => size,
                    },
                    time,
                    delta,
                    frame,
                    mouse_down: f32::from(self.mouse_down),
                    level: self.level,
                    position: self.place[0] as f32,
                    length: self.place[1] as f32,
                    change: self.change(pass),
                    texture_fit: pass.second.as_ref().map_or([1.0; 2], |second| {
                        shader::fit(&pass.set).spread(
                            size,
                            [
                                second.texture.width() as f32,
                                second.texture.height() as f32,
                            ],
                        )
                    }),
                    mouse: self.mouse,
                    texture_size: pass.second.as_ref().map_or([1.0; 2], |second| {
                        [
                            second.texture.width() as f32,
                            second.texture.height() as f32,
                        ]
                    }),
                }),
            );

            // A pass that reads its input blurred needs the input's smaller copies.
            if pass.blurs && pass.pipeline.is_some() && !self.bypass {
                match index {
                    // The asset's copies last until the asset changes.
                    0 => {
                        if !self.texture_mipped.replace(true) {
                            self.draw_mips(encoder, self.texture.format(), &self.texture_mips.0);
                        }
                    }
                    _ => {
                        let (format, mips) = match &targets.history_mips[index - 1] {
                            Some(history) => (HISTORY_FORMAT, &history[turn]),
                            None => (self.config.format, &targets.texture_mips[(index - 1) % 2]),
                        };
                        self.draw_mips(encoder, format, &mips.0);
                    }
                }
            }

            let last = index + 1 == count;
            let pipeline = match &pass.pipeline {
                Some(pipeline) if !self.bypass => pipeline,
                _ => &self.passthrough,
            };
            let bind_group = &targets.bind_groups[turn][index];
            match &targets.history[index] {
                // The pass draws where it can read the picture back in the next frame.
                Some(history) if !self.bypass => {
                    let view = base_view(&history[turn]);
                    draw(encoder, &view, false, pipeline, bind_group);
                    if last && let Some(copy) = &targets.copies[turn] {
                        draw(encoder, output, true, &self.passthrough, copy);
                    }
                }
                _ if last => draw(encoder, output, true, pipeline, bind_group),
                _ => {
                    let view = base_view(&targets.textures[index % 2]);
                    draw(encoder, &view, false, pipeline, bind_group);
                }
            }
        }
        if !self.bypass {
            targets.turn = 1 - turn;
        }
    }

    fn export_frame(&mut self, path: &Path, size: Option<u32>) -> Result<()> {
        self.follow(self.place_in_time());
        // A shader that builds on its own output goes on from what the preview has built.
        let feedback = self.feeds_back();
        let (width, height) = (self.texture.width(), self.texture.height());
        let file = export_size((width, height), size);
        let mut targets = match self.targets.take() {
            Some(targets) if feedback && targets.size == (width, height) => targets,
            preview => {
                self.targets = preview;
                self.create_targets(width, height)
            }
        };
        let feedback = feedback && self.targets.is_none();
        let target = self.create_export_target(file.0, file.1);
        let pixels = self.render_to(&target, &mut targets, self.time as f32, 0.0, self.frame);
        if feedback {
            self.targets = Some(targets);
        }
        let pixels = pixels?;
        // The preview is opaque whatever alpha the shader returns, and so is the file.
        let rgb = pixels
            .chunks_exact(4)
            .flat_map(|pixel| match self.config.format {
                wgpu::TextureFormat::Bgra8Unorm => [pixel[2], pixel[1], pixel[0]],
                _ => [pixel[0], pixel[1], pixel[2]],
            })
            .collect::<Vec<_>>();
        image::save_buffer(path, &rgb, file.0, file.1, image::ColorType::Rgb8)?;
        Ok(())
    }

    /// Returns what the export wrote, or `None` if it was cancelled.
    fn export_video(
        &mut self,
        path: &Path,
        seconds: f32,
        size: Option<u32>,
    ) -> Result<Option<Exported>> {
        self.cancel_export.store(false, Ordering::Relaxed);
        self.still_seconds = seconds;
        let gif = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"));
        // The preview stands still until the file is written.
        if self.cued.take().is_some() {
            self.events.send(Event::Sound(Cue::Stop)).ok();
        }
        // Every frame of the file is drawn with the sound that goes with it.
        self.listen(true);
        // A video gets a decoder of its own, so that the preview's place in it is not lost.
        // Any other asset is drawn again and again while the shaders' clock runs.
        let range = match self.playback {
            Some(_) => self.trim,
            None => (None, None),
        };
        let mut video = match (&self.playback, &self.video_path) {
            (Some(playback), _) if let Source::Sequence(reel) = &playback.source => {
                let mut again = reel.again(self)?;
                again.set_range(range);
                again.rewind();
                Some(Source::Sequence(Box::new(again)))
            }
            (_, Some(source)) => Some(Source::Video(Video::open_range(source, range)?)),
            _ => None,
        };
        let frame_rate = video
            .as_ref()
            .map_or(STILL_FRAME_RATE, |video| video.frame_rate());
        let duration = video.as_ref().map_or(f64::from(seconds), |video| {
            range.1.unwrap_or(video.duration()) - range.0.unwrap_or(0.0)
        });
        let asset = (self.texture.width(), self.texture.height());
        // H.264 stores even sides.
        let fitted = |(width, height): (u32, u32)| match gif {
            true => (width, height),
            false => ((width & !1).max(2), (height & !1).max(2)),
        };
        let (width, height) = fitted(export_size(asset, size));
        let target = self.create_export_target(width, height);
        // At the asset's size the chain draws straight into the file's frames. At any other
        // it draws at the asset's size, and the picture is then made smaller.
        let mut targets = match (width, height) == fitted(asset) {
            true => self.create_targets(width, height),
            false => self.create_targets(asset.0, asset.1),
        };
        let mut sink = match gif {
            true => Sink::Gif(Gif::create(path, width, height, frame_rate)?),
            false => Sink::Mp4(Writer::create(
                path,
                width,
                height,
                frame_rate,
                self.video_path.as_deref(),
                range,
            )?),
        };
        let note = match (&sink, &self.video_path) {
            (Sink::Mp4(writer), Some(source)) if !writer.has_sound() => video::sound_kind(source)
                .map(|kind| format!("silent: its sound ({kind}) cannot be copied into an MP4")),
            _ => None,
        };

        let result = (|| {
            let mut start = None;
            let mut previous = 0.0;
            let mut index = 0;
            let mut reported = Instant::now();
            loop {
                if self.cancel_export.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                let time = match &mut video {
                    Some(video) => {
                        let Some(shot) = objc2::rc::autoreleasepool(|_| video.next_shot()) else {
                            break;
                        };
                        objc2::rc::autoreleasepool(|_| self.show(video, &shot))?;
                        self.level = self.level_at(shot.time());
                        objc2::rc::autoreleasepool(|_| self.follow(shot.time()));
                        shot.time() - *start.get_or_insert(shot.time())
                    }
                    None => {
                        let time = f64::from(index) / f64::from(frame_rate);
                        if time >= duration {
                            break;
                        }
                        objc2::rc::autoreleasepool(|_| self.follow(time));
                        time
                    }
                };
                let mut pixels = self.render_to(
                    &target,
                    &mut targets,
                    time as f32,
                    (time - previous) as f32,
                    index,
                )?;
                let bgra = self.config.format == wgpu::TextureFormat::Bgra8Unorm;
                match &mut sink {
                    Sink::Mp4(writer) => {
                        if !bgra {
                            pixels
                                .chunks_exact_mut(4)
                                .for_each(|pixel| pixel.swap(0, 2));
                        }
                        objc2::rc::autoreleasepool(|_| writer.append(&pixels, time))?;
                    }
                    Sink::Gif(gif) => {
                        // The file is opaque whatever alpha the shader returns.
                        pixels.chunks_exact_mut(4).for_each(|pixel| {
                            if bgra {
                                pixel.swap(0, 2);
                            }
                            pixel[3] = 255;
                        });
                        gif.append(&pixels)?;
                    }
                }
                previous = time;
                index += 1;

                if reported.elapsed() >= Duration::from_millis(100) {
                    reported = Instant::now();
                    let progress = (time / duration.max(f64::EPSILON)).clamp(0.0, 1.0);
                    // Drawing its frames is the first half of making a GIF.
                    let progress = match gif {
                        true => progress / 2.0,
                        false => progress,
                    };
                    self.events
                        .send(Event::ExportProgress(progress as f32))
                        .ok();
                    // The preview follows along.
                    self.draw(0.0, true);
                }
            }
            Ok(true)
        })();

        // A GIF is written from its frames once all of them are there.
        let result = result.and_then(|drawn| match &mut sink {
            Sink::Gif(gif) if drawn => {
                let mut reported = Instant::now();
                gif.finish(|progress| {
                    if reported.elapsed() >= Duration::from_millis(100) {
                        reported = Instant::now();
                        self.events
                            .send(Event::ExportProgress(0.5 + progress / 2.0))
                            .ok();
                    }
                    !self.cancel_export.load(Ordering::Relaxed)
                })
            }
            _ => Ok(drawn),
        });

        // The preview's own frame was overwritten.
        self.rewind_video();
        match (result, sink) {
            (Ok(true), Sink::Mp4(writer)) => writer.finish()?,
            (Ok(true), Sink::Gif(_)) => {}
            (result, sink) => {
                if let Sink::Mp4(writer) = sink {
                    writer.cancel();
                }
                std::fs::remove_file(path).ok();
                return result.map(|_| None);
            }
        }
        Ok(Some(Exported {
            path: path.to_path_buf(),
            note,
        }))
    }

    fn create_export_target(&self, width: u32, height: u32) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // The format the shader's pipeline was built for.
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    /// Draws the asset through the chain into `target`, and returns its pixels as tightly
    /// packed rows in the target's format.
    fn render_to(
        &mut self,
        target: &wgpu::Texture,
        targets: &mut Targets,
        time: f32,
        delta: f32,
        frame: u32,
    ) -> Result<Vec<u8>> {
        let (width, height) = (target.width(), target.height());
        // The preview has to put its own values back.
        self.dirty = true;

        let view = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // A file of another size than the chain draws at gets what the chain drew made
        // smaller, the way the preview shows it.
        let scaled = targets.size != (width, height);
        let drawn = match scaled {
            true => base_view(&targets.shown),
            false => view.clone(),
        };
        self.draw_chain(
            &mut encoder,
            targets,
            &drawn,
            None,
            wgpu::Color::BLACK,
            time,
            delta,
            frame,
        );
        if scaled {
            targets.mipped = 0;
            self.show_picture(
                &mut encoder,
                targets,
                &view,
                wgpu::Color::BLACK,
                [0.0, 0.0, width as f32, height as f32],
                (width, height),
                false,
                None,
            );
        }
        self.read_back(encoder, target)
    }

    /// Runs what `encoder` holds, and returns the pixels of `target` as tightly packed rows
    /// in its format.
    fn read_back(
        &self,
        mut encoder: wgpu::CommandEncoder,
        target: &wgpu::Texture,
    ) -> Result<Vec<u8>> {
        let (width, height) = (target.width(), target.height());
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(stride) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        self.queue.submit([encoder.finish()]);

        let (mapped, on_mapped) = flume::bounded(1);
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            mapped.send(result).ok();
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        on_mapped.recv()??;

        let padded = buffer.get_mapped_range(..)?;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in padded.chunks_exact(stride as usize) {
            pixels.extend_from_slice(&row[..(width * 4) as usize]);
        }
        drop(padded);
        Ok(pixels)
    }

    fn load_asset(&mut self, path: Option<&Path>) -> Result<AssetInfo> {
        self.trim = (None, None);
        self.sound = Sound::Unread;
        self.incoming.borrow_mut().take();
        self.texture_mipped.set(false);
        let Some(path) = path else {
            let (width, height, pixels) = test_card();
            self.playback = None;
            self.video_path = None;
            self.set_texture_size(width, height, wgpu::TextureFormat::Rgba8Unorm);
            write_texture(&self.queue, &self.texture, &pixels, width * 4);
            return Ok(AssetInfo {
                width,
                height,
                video_frame_rate: None,
                video_seconds: None,
            });
        };

        if is_video(path) {
            let mut video = Video::open(path)?;
            let first = video.next_frame().context("the video has no frames")?;
            // The decoder can round the track's size up to what the codec stores.
            let (width, height) = first.size();
            self.set_texture_size(width, height, wgpu::TextureFormat::Bgra8Unorm);
            self.upload(&first);
            let info = AssetInfo {
                width,
                height,
                video_frame_rate: Some(video.frame_rate),
                video_seconds: Some(video.duration),
            };
            let next = video.next_frame().map(Shot::Decoded);
            self.video_path = Some(path.to_path_buf());
            self.playback = Some(Playback {
                source: Source::Video(video),
                next,
                clock: first.time,
                shown: first.time,
            });
            return Ok(info);
        }

        let limit = self.device.limits().max_texture_dimension_2d;
        let image = decode_image(path, limit)?;
        let (width, height) = image.dimensions();
        self.playback = None;
        self.video_path = None;
        self.set_texture_size(width, height, wgpu::TextureFormat::Rgba8Unorm);
        write_texture(&self.queue, &self.texture, &image, width * 4);
        Ok(AssetInfo {
            width,
            height,
            video_frame_rate: None,
            video_seconds: None,
        })
    }

    fn set_texture_size(&mut self, width: u32, height: u32, format: wgpu::TextureFormat) {
        if (
            self.texture.width(),
            self.texture.height(),
            self.texture.format(),
        ) == (width, height, format)
        {
            return;
        }
        self.texture = create_texture(&self.device, width, height, format);
        self.texture_mips = self.create_mips(&self.texture);
        self.texture_mipped.set(false);
        self.targets = None;
        // A picture of another size is seen whole first.
        self.zoom = None;
        self.center = [0.5; 2];
    }

    /// Opens a sequence and shows it, and returns what kept it from being. An edited one goes
    /// on from where it was.
    fn show_sequence(&mut self, plan: Plan, restart: bool) -> (Vec<Problem>, Option<Layout>) {
        let mut playback = self.playback.take();
        let old = match &mut playback {
            Some(Playback {
                source: Source::Sequence(reel),
                shown,
                ..
            }) => Some((&mut **reel, *shown)),
            _ => None,
        };
        let shown = old.as_ref().map(|(_, shown)| *shown);
        let restart = restart || shown.is_none();
        let mut reel = match Reel::open(self, plan, old.map(|(reel, _)| reel)) {
            Ok(reel) => reel,
            Err(refusal) => {
                if restart {
                    // Something else on screen would pass for the sequence.
                    self.load_asset(None).ok();
                    self.end_of_sound();
                    let error = "The sequence cannot be played yet".to_string();
                    self.events.send(Event::Asset(Err(error))).ok();
                } else {
                    self.playback = playback;
                }
                return (refusal.problems, refusal.layout);
            }
        };
        let layout = reel.layout.clone();
        let (width, height) = reel.size;
        let duration = reel.duration();
        let info = AssetInfo {
            width,
            height,
            video_frame_rate: Some(reel.rate),
            video_seconds: Some(duration),
        };
        // A kept part that is no longer all there is let go of.
        let outside = |time: Option<f64>| time.is_some_and(|time| time >= duration);
        if restart || outside(self.trim.0) || outside(self.trim.1) {
            self.trim = (None, None);
        }
        reel.set_range(self.trim);
        self.incoming.borrow_mut().take();
        self.video_path = None;
        self.end_of_sound();
        self.set_texture_size(width, height, self.config.format);
        self.playback = Some(Playback {
            source: Source::Sequence(Box::new(reel)),
            next: None,
            clock: 0.0,
            shown: 0.0,
        });
        self.reported_position = -1.0;
        self.events.send(Event::Asset(Ok(info))).ok();
        self.sought = Some(match (restart, shown) {
            (false, Some(shown)) if shown < duration => shown,
            _ => 0.0,
        });
        self.seek();
        (Vec::new(), Some(layout))
    }

    /// Has the window play no sound, for an asset without any.
    fn end_of_sound(&mut self) {
        self.sound = Sound::Unread;
        self.sounds = false;
        self.cued = None;
        self.events.send(Event::Sound(Cue::Source(None))).ok();
    }

    /// Puts a frame of `source` in the asset's place.
    fn show(&mut self, source: &mut Source, shot: &Shot) -> Result<()> {
        match (source, shot) {
            (Source::Sequence(reel), Shot::Numbered(number, _)) => {
                self.texture_mipped.set(false);
                self.dirty = true;
                reel.compose(*number, &self.texture)
            }
            (_, Shot::Decoded(frame)) => {
                self.upload(frame);
                Ok(())
            }
            (Source::Video(_), Shot::Numbered(..)) => unreachable!("a video has no such frame"),
        }
    }

    /// The same for the preview, which goes on without a clip that cannot be read.
    fn show_in_preview(&mut self, source: &mut Source, shot: &Shot) {
        if let Err(error) = self.show(source, shot) {
            eprintln!("{error:#}");
        }
    }

    fn upload(&mut self, frame: &Frame) {
        if frame.size() != (self.texture.width(), self.texture.height()) {
            return;
        }
        *self.incoming.borrow_mut() = self.bring(frame, &self.texture);
        self.texture_mipped.set(false);
        self.dirty = true;
    }

    /// Starts a frame on its way to a texture of its size. Returns what is left to copy when
    /// the chain is next drawn.
    fn bring(&self, frame: &Frame, texture: &wgpu::Texture) -> Option<Adopted> {
        // The GPU reads the frame from where the decoder left it when it can. Copying it
        // through this process costs more than everything else a frame takes.
        let adopted = self.adopt(frame).map(|adopted| (adopted, frame.clone()));
        if adopted.is_none() {
            frame.with_bytes(|bytes, stride| write_texture(&self.queue, texture, bytes, stride));
        }
        adopted
    }

    /// Wraps a frame's memory as a texture, without copying it.
    fn adopt(&self, frame: &Frame) -> Option<wgpu::Texture> {
        let surface = frame.surface()?;
        let (width, height) = frame.size();
        let format = wgpu::TextureFormat::Bgra8Unorm;
        // SAFETY: The texture is made by the device it is given to, with the format, size
        // and levels it is described as. Metal keeps the surface for as long as the texture.
        unsafe {
            let raw = {
                let device = self.device.as_hal::<wgpu::hal::api::Metal>()?;
                let descriptor =
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        MTLPixelFormat::BGRA8Unorm,
                        width as usize,
                        height as usize,
                        false,
                    );
                descriptor.setUsage(MTLTextureUsage::ShaderRead);
                device
                    .raw_device()
                    .newTextureWithDescriptor_iosurface_plane(&descriptor, &surface, 0)?
            };
            let texture = wgpu::hal::metal::Device::texture_from_raw(
                raw,
                format,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent {
                    width,
                    height,
                    depth: 1,
                },
                None,
            );
            Some(
                self.device
                    .create_texture_from_hal::<wgpu::hal::api::Metal>(
                        texture,
                        &wgpu::TextureDescriptor {
                            label: None,
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        },
                        wgpu::TextureUses::COPY_SRC,
                        true,
                    ),
            )
        }
    }

    fn advance_video(&mut self, delta: f64) {
        let Some(mut playback) = self.playback.take() else {
            return;
        };
        playback.clock += delta;

        let mut newest = None;
        // Decoding stops short of catching up when the preview has fallen far behind.
        for _ in 0..4 {
            match playback.next.take() {
                Some(frame) if frame.time() <= playback.clock => {
                    newest = Some(frame);
                    playback.next = playback.source.next_shot();
                }
                Some(frame) => {
                    playback.next = Some(frame);
                    break;
                }
                None => {
                    // The end of the video: start over, a frame's time after the last frame.
                    let interval = 1.0 / f64::from(playback.source.frame_rate().max(1.0));
                    if playback.source.rewind().is_ok() {
                        playback.next = playback.source.next_shot();
                        playback.clock = playback
                            .next
                            .as_ref()
                            .map_or(0.0, |frame| frame.time() - interval);
                    }
                    break;
                }
            }
        }
        if let Some(next) = &playback.next
            && next.time() < playback.clock
        {
            playback.clock = next.time();
        }
        if let Some(frame) = newest {
            self.show_in_preview(&mut playback.source, &frame);
            playback.shown = frame.time();
        }
        self.playback = Some(playback);
    }

    /// Goes to the place in the video that was last asked for, and returns whether there
    /// was one.
    fn seek(&mut self) -> bool {
        let Some(time) = self.sought.take() else {
            return false;
        };
        let Some(mut playback) = self.playback.take() else {
            return false;
        };
        if playback.source.seek(time.max(0.0)).is_ok()
            && let Some(first) = playback.source.next_shot()
        {
            self.show_in_preview(&mut playback.source, &first);
            playback.clock = first.time();
            playback.shown = first.time();
            playback.next = playback.source.next_shot();
            self.dirty = true;
        }
        self.playback = Some(playback);
        true
    }

    /// Tells the window where in the video the preview is, if the video has stopped there
    /// or was taken there by hand, which `now` says. A video that is playing shows where it
    /// is on the timeline, which costs the window nothing.
    fn report_position(&mut self, now: bool) {
        let Some(playback) = &self.playback else {
            return;
        };
        if playback.shown != self.reported_position && (now || self.paused) {
            self.reported_position = playback.shown;
            self.events.send(Event::Position(playback.shown)).ok();
        }
    }

    /// Draws a video's timeline along the bottom of `view`, which is `bounds` in size.
    fn draw_timeline(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        bounds: (u32, u32),
    ) {
        let (Some(playback), height) = (&self.playback, self.strip_height()) else {
            return;
        };
        if height < 1.0 {
            return;
        }
        // The line runs from the first frame's time to the last frame's.
        let video = &playback.source;
        let frame = 1.0 / f64::from(video.frame_rate().max(1.0));
        let last = (video.duration() - frame).max(frame);
        let along = |time: f64| ((time / last).clamp(0.0, 1.0) as f32).to_string();
        let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        let ground = format!(
            "#{:02x}{:02x}{:02x}",
            channel(self.background.r),
            channel(self.background.g),
            channel(self.background.b)
        );
        let values = [
            ("playhead", along(playback.shown)),
            ("start", along(self.trim.0.unwrap_or(0.0))),
            ("end", along(self.trim.1.unwrap_or(last))),
            ("trimmed", u8::from(self.trim != (None, None)).to_string()),
            ("inset", self.strip.inset.to_string()),
            ("scale", self.strip.scale.max(1.0).to_string()),
            ("ground", ground),
        ]
        .map(|(name, value)| (name.to_string(), value));
        let mut params = self.timeline_params.clone();
        shader::set_values(&mut params, &values);
        self.queue.write_buffer(
            &self.timeline_params_buffer,
            0,
            &shader::pack_params(&params, 0.0),
        );
        self.queue.write_buffer(
            &self.timeline_uniform_buffer,
            0,
            bytemuck::bytes_of(&Uniforms {
                resolution: [bounds.0 as f32, height],
                asset_size: [1.0; 2],
                time: 0.0,
                delta: 0.0,
                frame: 0,
                mouse_down: 0.0,
                level: 0.0,
                position: 0.0,
                length: 0.0,
                change: 0.0,
                texture_fit: [1.0; 2],
                mouse: [0.5; 2],
                texture_size: [1.0; 2],
            }),
        );
        let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        render.set_pipeline(&self.timeline);
        render.set_bind_group(0, &self.timeline_bind_group, &[]);
        render.set_viewport(
            0.0,
            bounds.1 as f32 - height,
            bounds.0 as f32,
            height,
            0.0,
            1.0,
        );
        render.draw(0..3, 0..1);
    }

    fn rewind_video(&mut self) {
        let Some(mut playback) = self.playback.take() else {
            return;
        };
        if playback.source.rewind().is_ok()
            && let Some(first) = playback.source.next_shot()
        {
            self.show_in_preview(&mut playback.source, &first);
            playback.clock = first.time();
            playback.shown = first.time();
            playback.next = playback.source.next_shot();
        }
        self.playback = Some(playback);
    }

    /// Draws the picture the chain made into the part `[x, y, width, height]` of `view`,
    /// which is `bounds` in size, over `clear`. `pixels` leaves its pixels unsmoothed.
    #[allow(clippy::too_many_arguments)]
    fn show_picture(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &mut Targets,
        view: &wgpu::TextureView,
        clear: wgpu::Color,
        [x, y, width, height]: [f32; 4],
        bounds: (u32, u32),
        pixels: bool,
        split: Option<f32>,
    ) {
        let (asset_width, asset_height) = (targets.size.0 as f32, targets.size.1 as f32);
        // Only the part of it that is in view is drawn, however far it is zoomed in.
        let (left, top) = (x.max(0.0), y.max(0.0));
        let right = (x + width).min(bounds.0 as f32).max(left + 1.0);
        let bottom = (y + height).min(bounds.1 as f32).max(top + 1.0);
        // A picture shown smaller than it is reads its smaller copies.
        // Only the copies near the size it is shown at are read, so only those are made.
        let needed =
            ((asset_width / width).log2().ceil().max(0.0) as usize).min(targets.shown_mips.0.len());
        if targets.mipped < needed {
            self.draw_mips(encoder, self.config.format, &targets.shown_mips.0[..needed]);
            targets.mipped = needed;
        }
        // The asset as it is, beside the picture, is made smaller the same way.
        if split.is_some() && needed > 0 && !self.texture_mipped.replace(true) {
            self.draw_mips(encoder, self.texture.format(), &self.texture_mips.0);
        }
        self.queue.write_buffer(
            &self.show_uniform_buffer,
            0,
            bytemuck::bytes_of(&Uniforms {
                resolution: [width, height],
                asset_size: [asset_width, asset_height],
                time: split.unwrap_or(-1.0),
                delta: 0.0,
                frame: 0,
                mouse_down: 0.0,
                level: 0.0,
                position: 0.0,
                length: 0.0,
                change: 0.0,
                texture_fit: [1.0; 2],
                mouse: [(left - x) / width, (top - y) / height],
                texture_size: [(right - left) / width, (bottom - top) / height],
            }),
        );
        let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        render.set_pipeline(&self.show);
        let shows = match pixels {
            true => &targets.shows_pixels,
            false => &targets.shows,
        };
        render.set_bind_group(0, shows, &[]);
        render.set_viewport(left, top, right - left, bottom - top, 0.0, 1.0);
        render.draw(0..3, 0..1);
    }

    /// Draws a frame, and returns whether it reached the screen.
    /// Puts the picture on screen, after drawing the asset through the chain again if `step`.
    fn draw(&mut self, delta: f32, step: bool) -> bool {
        if self.config.width == 0 || self.config.height == 0 {
            self.dirty = false;
            self.unpresented = false;
            return true;
        }
        let Some(surface) = &self.surface else {
            return false;
        };
        let target = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(target)
            | wgpu::CurrentSurfaceTexture::Suboptimal(target) => target,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(&self.device, &self.config);
                return false;
            }
            _ => return false,
        };

        // The chain draws at the asset's own size, as an export does, so that the preview
        // shows what an export would hold.
        let size = (self.texture.width(), self.texture.height());
        let mut targets = match self.targets.take() {
            Some(targets) if targets.size == size => targets,
            _ => self.create_targets(size.0, size.1),
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if step || !targets.drawn {
            let shown = base_view(&targets.shown);
            self.draw_chain(
                &mut encoder,
                &mut targets,
                &shown,
                None,
                wgpu::Color::BLACK,
                self.time as f32,
                delta,
                self.frame,
            );
            targets.drawn = true;
            targets.mipped = 0;
            self.frame = self.frame.wrapping_add(1);
            self.dirty = false;
        }

        // The picture keeps its shape, centered in the preview.
        let view = target.texture.create_view(&Default::default());
        self.show_picture(
            &mut encoder,
            &mut targets,
            &view,
            self.background,
            self.picture_rect(),
            (self.config.width, self.config.height),
            // Zoomed in, the picture's own pixels are what there is to see.
            self.zoom.is_some_and(|zoom| zoom >= 1.0),
            // Beside the asset as it is, there is nothing to see of the asset as it is.
            self.split.filter(|_| !self.bypass),
        );
        self.draw_timeline(&mut encoder, &view, (self.config.width, self.config.height));
        self.targets = Some(targets);
        self.queue.submit([encoder.finish()]);
        self.queue.present(target);
        self.unpresented = false;
        true
    }
}

fn create_pass(device: &wgpu::Device) -> Pass {
    let buffer = |size: usize| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    Pass {
        source: String::new(),
        pipeline: None,
        animated: false,
        pointed: false,
        listens: false,
        positioned: false,
        change: None,
        texture: None,
        second: None,
        feedback: false,
        blurs: false,
        params: Vec::new(),
        set: Vec::new(),
        error: None,
        uniform_buffer: buffer(size_of::<Uniforms>()),
        params_buffer: buffer(PARAMS_SIZE),
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    module: naga::Module,
) -> Result<wgpu::RenderPipeline, String> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Naga(Cow::Owned(module)),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("sl_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("sl_fragment"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    match pollster::block_on(scope.pop()) {
        Some(error) => Err(error.to_string()),
        None => Ok(pipeline),
    }
}

fn create_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_level_count(width, height),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // It is copied from to tell what is under the pointer.
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn write_texture(queue: &wgpu::Queue, texture: &wgpu::Texture, bytes: &[u8], bytes_per_row: u32) {
    queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: None,
        },
        texture.size(),
    );
}

fn create_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    params: &wgpu::Buffer,
    texture: &wgpu::Texture,
    previous: &wgpu::Texture,
    second: &wgpu::Texture,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    create_bind_group_of_views(
        device,
        layout,
        uniforms,
        params,
        &texture.create_view(&Default::default()),
        &previous.create_view(&Default::default()),
        &second.create_view(&Default::default()),
        sampler,
    )
}

fn create_bind_group_of_views(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    params: &wgpu::Buffer,
    texture: &wgpu::TextureView,
    previous: &wgpu::TextureView,
    second: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(texture),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: params.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(previous),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(second),
            },
        ],
    })
}

/// Decodes an image upright, scaled down if a side is longer than `limit`.
fn decode_image(path: &Path, limit: u32) -> Result<image::RgbaImage> {
    use image::ImageDecoder as _;

    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if image.width() > limit || image.height() > limit {
        image = image.resize(limit, limit, image::imageops::FilterType::Triangle);
    }
    Ok(image.into_rgba8())
}

/// What the preview shows when there is no asset: color bars over a gradient and a grid.
fn test_card() -> (u32, u32, Vec<u8>) {
    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 400;
    const BARS: [[u8; 3]; 7] = [
        [235, 235, 235],
        [235, 235, 16],
        [16, 235, 235],
        [16, 235, 16],
        [235, 16, 235],
        [235, 16, 16],
        [16, 16, 235],
    ];
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let color = if y < HEIGHT * 5 / 8 {
                BARS[(x * 7 / WIDTH) as usize]
            } else if y < HEIGHT * 6 / 8 {
                let gray = (x * 255 / (WIDTH - 1)) as u8;
                [gray, gray, gray]
            } else if (x / 20 + y / 20) % 2 == 0 {
                [40, 40, 40]
            } else {
                [200, 200, 200]
            };
            pixels.extend_from_slice(&[color[0], color[1], color[2], 255]);
        }
    }
    (WIDTH, HEIGHT, pixels)
}

#[cfg(test)]
mod tests;
