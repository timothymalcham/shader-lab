//! The window: the asset on the left, the shader's code on the right.

use crate::{
    library::Library,
    looks::{self, Look},
    presets::{self, Preset},
    render::{
        self, Ask, AssetInfo, Command, Cue, Event, Exported, PassSource, Pixel, Renderer, Strip,
        Trim,
    },
    sequence::{self, Plan, Problem, edit},
    session::{self, Session},
    shader::{self, CompileError, Param, ParamKind},
    strip::{Edge, Layout, Spot},
    video::Range,
};
use anyhow::{Context as _, Result};
use gpui::{
    Anchor, AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase, DragMoveEvent, Entity,
    ExternalPaths, FocusHandle, Focusable as _, HoverListenerMode, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NativeView, PathPromptOptions, PinchEvent, Pixels, Point, Rgba,
    ScrollEvent, SharedString, Stateful, Subscription, Task, Window, actions, canvas, div,
    prelude::*, px, relative,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    input::{Editor, EditorState, Input, InputEvent, InputState, Position, Redo, TabSize, Undo},
    menu::{DropdownMenu as _, PopupMenuItem},
    resizable::{h_resizable, resizable_panel},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
};
use objc2::{MainThreadMarker, MainThreadOnly as _, rc::Retained};
use objc2_app_kit::NSView;
use objc2_foundation::NSRect;
use std::{
    cell::Cell,
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::NonNull,
    rc::Rc,
    time::Duration,
};

actions!(
    shader_lab,
    [
        NextShader,
        PreviousShader,
        NextAsset,
        PreviousAsset,
        OpenAsset,
        NewShader,
        NewSequence,
        TogglePause,
        StepForward,
        StepBack,
        Restart,
        ToggleOriginal,
        ToggleSplit,
        ToggleSound,
        ZoomToFit,
        ZoomToActualSize,
        ExportFrame,
        ExportVideo,
        ExportGif,
        TrimStart,
        TrimEnd,
        TrimClear,
        CutClip,
        RemoveClip,
        UndoClip,
        RedoClip,
        Quit
    ]
);

/// How long the editor is left alone before its text is written to the shader's file.
const SAVE_DELAY: Duration = Duration::from_millis(400);
const LIST_WIDTH: f32 = 168.;

/// One shader of the chain the asset is drawn through.
struct ChainPass {
    path: PathBuf,
    /// The shader's text as the preview last got it.
    source: String,
    /// The pass's own parameter values, which a pass of a look has. Its sliders change these
    /// and leave the shader's file alone. A pass without them follows the file.
    values: Option<Vec<(String, String)>>,
    /// Whether the pass is switched off: it keeps its place, and the picture skips it.
    off: bool,
}

impl ChainPass {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            source: String::new(),
            values: None,
            off: false,
        }
    }

    /// The shader's parameters with the values this pass has for them.
    fn params(&self) -> Vec<Param> {
        let mut params = shader::parse_params(&self.source).unwrap_or_default();
        if let Some(values) = &self.values {
            shader::set_values(&mut params, values);
        }
        params
    }

    /// The path in `assets/` of the second picture this pass reads, if its shader reads one.
    fn texture(&self) -> Option<String> {
        shader::chosen_texture(&self.source, self.values.as_deref().unwrap_or_default())
    }
}

/// Where saving the picture to a file stands.
enum Export {
    Idle,
    /// `progress` runs from 0 to 1, and only a video's is reported.
    Running {
        video: bool,
        progress: f32,
    },
    Done(Exported),
    Failed(String),
}

/// A part of the timeline that can be dragged.
#[derive(Clone, Copy, PartialEq)]
enum Grip {
    /// The mark at the frame in the preview.
    Playhead,
    /// The start of the part of the video that is kept.
    In,
    /// The end of it.
    Out,
}

/// Where the line of the timeline is in the window: its left end and its length.
#[derive(Clone, Copy)]
struct Track {
    left: Pixels,
    width: Pixels,
}

/// A clip in the strip as it is written there.
struct ClipLabel {
    name: String,
    look: Option<String>,
    /// The transition to the next clip.
    change: Option<String>,
}

/// A clip or a transition of the strip that is held by the pointer.
struct Hold {
    spot: Spot,
    /// The edge that is being moved. `None` moves the whole clip.
    edge: Option<Edge>,
    /// The sequence as it was when the clip was taken hold of, which every move goes by.
    text: String,
    layout: Layout,
    /// Where the strip is in the window.
    bounds: Bounds<Pixels>,
    /// Where the pointer took hold.
    grabbed_at: Point<Pixels>,
    /// The gap the clip would be put in.
    gap: Option<usize>,
    /// The sequence with the edge where it is now.
    trimmed: Option<String>,
    /// Where the pointer has gone while the preview was busy with the last move.
    waiting: Option<Pixels>,
}

/// A file from the list of assets on its way to the strip, and the name that goes with the
/// pointer.
#[derive(Clone)]
struct AssetDrag {
    path: PathBuf,
    name: String,
}

impl Render for AssetDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dragged(&self.name, cx)
    }
}

/// A shader from the list on its way to a gap in the strip, to be the transition there.
#[derive(Clone)]
struct ChangeDrag {
    name: String,
    /// How long it takes by itself.
    seconds: f64,
}

impl Render for ChangeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dragged(&self.name, cx)
    }
}

/// A look, or a shader by itself, on its way to a clip in the strip or to all of it.
#[derive(Clone)]
struct LookDrag {
    name: String,
    /// How a clip names it.
    look: String,
}

impl Render for LookDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dragged(&self.name, cx)
    }
}

/// What the sliders under the text of a sequence set: a transition, or a shader of the look of
/// a clip or of the whole sequence.
struct Target<'a> {
    spot: Spot,
    /// What the names of its lines start with.
    prefix: String,
    /// Its parameters without what the sequence sets.
    params: Vec<Param>,
    values: &'a [(String, String)],
}

/// The name of what is dragged, at the pointer.
fn dragged(name: &str, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .text_xs()
        .child(name.to_string())
}

/// How long the status has something to say about a key that did nothing.
const NOTE_TIME: Duration = Duration::from_secs(3);
/// How tall the strip of a sequence's clips is, in points.
const STRIP_HEIGHT: f32 = 44.0;
/// How tall the bar under it is that has the look of the whole sequence.
const WHOLE_HEIGHT: f32 = 20.0;
/// How far a clip has to be pulled before it leaves its place.
const PULL: f32 = 4.0;

/// How near the pointer has to be to an end of the kept part to take hold of it.
const GRIP_REACH: f32 = 6.0;
/// How much of the bottom of the preview a video's timeline takes, in points.
const TIMELINE_HEIGHT: f32 = 24.0;
/// How far from the sides of the preview the timeline's line starts and ends.
const TIMELINE_INSET: f32 = 12.0;

/// A kind of file an export writes.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Png,
    Mp4,
    Gif,
}

/// What sets a parameter.
enum Control {
    /// A slider for a number, one for what it has become by the end of the video, which is
    /// shown for a number that moves, and one for each point it goes through on the way.
    Slider {
        start: Entity<SliderState>,
        end: Entity<SliderState>,
        between: Vec<Entity<SliderState>>,
    },
    Color(Entity<ColorPickerState>),
    /// A switch has no state besides the parameter's value.
    Switch,
    /// A button for each way to lay a second picture over the asset.
    Fit,
}

/// Which value of a number a slider sets.
#[derive(Clone, Copy)]
enum Part {
    Start,
    End,
    /// That of a point between them.
    Point(usize),
}

impl Control {
    /// Puts the control at a value of its parameter.
    fn show(&self, kind: &ParamKind, window: &mut Window, cx: &mut App) {
        match (self, kind) {
            (
                Self::Slider {
                    start,
                    end,
                    between: sliders,
                },
                ParamKind::Number {
                    value, to, between, ..
                },
            ) => {
                let points = sliders.iter().zip(between);
                let points = points.map(|(slider, point)| (slider, point.value));
                for (slider, value) in points.chain([(start, *value), (end, to.unwrap_or(*value))])
                {
                    slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
                }
            }
            (Self::Color(picker), ParamKind::Color(color)) => {
                picker.update(cx, |picker, cx| picker.set_value(hsla(*color), window, cx));
            }
            _ => {}
        }
    }
}

pub struct Lab {
    library: Library,
    /// Assets opened from outside `assets/`, which last until the app quits.
    opened_assets: Vec<PathBuf>,
    shader: Option<PathBuf>,
    /// `None` shows the test card, or the sequence if one is open.
    asset: Option<PathBuf>,

    /// The sequence in the preview.
    sequence: Option<PathBuf>,
    /// Whether the editor has the sequence's text, and not a shader's. The chain is empty
    /// then, and one with shaders in it is drawn over the whole sequence.
    sequence_open: bool,
    /// The chain that was open before the sequence's text, with the pass being edited and the
    /// look. It comes back with the next asset.
    set_aside: Option<(Vec<ChainPass>, usize, Option<String>)>,
    /// The sequence as the preview last got it.
    plan: Option<Plan>,
    /// The id of the newest version of the sequence, and that of the one before it was opened.
    sequence_id: u64,
    sequence_since: u64,
    /// Whether the preview has shown the sequence, in this version or an earlier one.
    sequence_shown: bool,
    /// What keeps the newest version from being played.
    problems: Vec<Problem>,
    /// Where the clips are in the version of the sequence that `layout_id` tells, for the strip.
    layout: Option<Layout>,
    layout_id: u64,
    labels: Vec<ClipLabel>,
    /// The clip or the transition of the strip that was last clicked. The sliders under the
    /// text of a sequence are those of the transition, or of the clip's look, or of the look
    /// over all of it.
    spot: Option<Spot>,
    /// The shader of that look that has its sliders shown.
    look_pass: usize,
    /// The look of the whole sequence, as the labels are of the clips.
    whole_look: Option<String>,
    hold: Option<Hold>,
    /// The gap that a file or a shader being dragged over the strip would go in.
    drop_gap: Option<usize>,
    /// The clip that a look being dragged over the strip would go on.
    drop_clip: Option<usize>,
    /// The slider that was moved on while the preview was busy with its last move.
    param_waiting: Option<usize>,
    /// Why a key did nothing, in the place of the status for a while.
    note: Option<&'static str>,
    note_over: Option<Task<()>>,
    /// What the strip changed while the editor had a shader's text, before and after, and what
    /// of it was undone. The editor keeps the rest among its own changes.
    strip_edits: Vec<(String, String)>,
    strip_undone: Vec<(String, String)>,
    strip_focus: FocusHandle,

    /// The shaders the asset is drawn through, in order. `shader` is the one at `pass`.
    chain: Vec<ChainPass>,
    /// The pass whose shader is in the editor.
    pass: usize,
    /// The shader of another pass that does not compile.
    chain_error: Option<String>,

    editor: Entity<EditorState>,
    /// The selected shader's file as this app last read or wrote it, which tells an edit made
    /// elsewhere from the app's own save.
    on_disk: String,
    unsaved: bool,
    save: Option<Task<()>>,

    renderer: Renderer,
    native_view: NativeView,
    _view: Retained<NSView>,
    preview_size: Rc<Cell<(u32, u32)>>,
    /// The preview's top left corner in the window, for placing the pointer in it.
    preview_origin: Rc<Cell<Point<Pixels>>>,

    /// The id of the newest compile request, whose result is the one to show.
    compile_id: u64,
    error: Option<CompileError>,
    /// The parameters of the shader on screen, each with the control that sets it.
    params: Vec<(Param, Control)>,
    /// The saved sets of parameter values of the shader on screen.
    presets: Vec<Preset>,
    /// Where the name of a preset to save is typed.
    preset_name: Entity<InputState>,
    looks: Vec<Look>,
    /// The look that was last opened or saved, which saving without a name replaces.
    look: Option<String>,
    look_name: Entity<InputState>,
    /// Where what is open is kept for the next time the app starts.
    session_path: PathBuf,
    /// The session as it was last written, or is about to be.
    session: String,
    session_save: Option<Task<()>>,
    _param_subscriptions: Vec<Subscription>,
    asset_info: Option<AssetInfo>,
    asset_error: Option<String>,
    frame_rate: u32,
    /// How many physical pixels the preview gives each pixel of the picture, and whether that
    /// is the size at which the picture fits.
    scale: (f32, bool),
    /// Where the pointer was when a drag of the picture last moved it.
    dragged_from: Option<Point<Pixels>>,
    /// Where exported pictures and videos go.
    exports_dir: PathBuf,
    /// How many seconds long the video of an image is.
    still_seconds: u32,
    /// The longest the shorter side of an export is to be. `None` is the asset's own size.
    export_size: Option<u32>,
    /// What plays the sound of the video in the preview.
    sound: crate::sound::Player,
    muted: bool,
    /// Whether the sound is being looked in on until it can be put where the picture is.
    sound_waited_for: bool,
    /// What of the picture is under the pointer, while it is over it.
    pixel: Option<Pixel>,
    /// The part of the video that is kept.
    trim: Range,
    /// The time of the frame of video in the preview, in seconds.
    position: f64,
    /// What on the timeline is being dragged.
    grip: Option<Grip>,
    export: Export,
    paused: bool,
    original: bool,
    /// Whether the asset as it is is shown beside the picture.
    split: bool,

    focus_handle: FocusHandle,
    /// What the preview has when the keys that go through a video are its own.
    preview_focus: FocusHandle,
    _watcher: Option<notify::RecommendedWatcher>,
    _subscriptions: Vec<Subscription>,
}

impl Lab {
    pub fn new(root: &Path, window: &mut Window, cx: &mut Context<Self>) -> Result<Self> {
        let library = Library::open(root);

        let mtm = MainThreadMarker::new().context("the window must open on the main thread")?;
        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        view.setWantsLayer(true);
        let view_ptr = NonNull::from(&*view).cast::<c_void>();
        // SAFETY: The view is a new `NSView` in no hierarchy, and this struct keeps it alive.
        let native_view = unsafe { NativeView::new(view_ptr, window, cx)? };
        let background = cx.theme().background;
        native_view.set_background(background, cx);
        let background = Rgba::from(background);
        // SAFETY: As above.
        let (renderer, events) = unsafe {
            Renderer::new(
                view_ptr,
                [
                    f64::from(background.r),
                    f64::from(background.g),
                    f64::from(background.b),
                ],
                library.assets_dir.clone(),
            )?
        };

        let preset_name = cx.new(|cx| InputState::new(window, cx).placeholder("Preset name"));
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("wgsl")
                .line_number(true)
                .tab_size(TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .soft_wrap(false)
        });
        let look_name = cx.new(|cx| InputState::new(window, cx).placeholder("Look name"));
        let looks = looks::load_all(&library.looks_dir);
        let subscriptions = vec![
            cx.subscribe_in(
                &look_name,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.save_look(window, cx);
                    }
                },
            ),
            cx.subscribe_in(&editor, window, Self::on_editor_event),
            cx.subscribe_in(
                &preset_name,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.save_preset(window, cx);
                    }
                },
            ),
        ];

        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv_async().await {
                if this
                    .update_in(cx, |this, window, cx| {
                        this.on_render_event(event, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let (changed, changes) = flume::unbounded::<()>();
        let watcher = library
            .watch(move || {
                changed.send(()).ok();
            })
            .ok();
        cx.spawn_in(window, async move |this, cx| {
            while changes.recv_async().await.is_ok() {
                // One save is often several events.
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                while changes.try_recv().is_ok() {}
                if this
                    .update_in(cx, |this, window, cx| this.library_changed(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            library,
            opened_assets: Vec::new(),
            shader: None,
            asset: None,
            sequence: None,
            sequence_open: false,
            set_aside: None,
            plan: None,
            sequence_id: 0,
            sequence_since: 0,
            sequence_shown: false,
            problems: Vec::new(),
            layout: None,
            layout_id: 0,
            labels: Vec::new(),
            spot: None,
            look_pass: 0,
            whole_look: None,
            hold: None,
            drop_gap: None,
            drop_clip: None,
            param_waiting: None,
            note: None,
            note_over: None,
            strip_edits: Vec::new(),
            strip_undone: Vec::new(),
            strip_focus: cx.focus_handle(),
            chain: Vec::new(),
            pass: 0,
            chain_error: None,
            editor,
            on_disk: String::new(),
            unsaved: false,
            save: None,
            renderer,
            native_view,
            _view: view,
            preview_size: Rc::new(Cell::new((0, 0))),
            preview_origin: Rc::new(Cell::new(Point::default())),
            compile_id: 0,
            error: None,
            params: Vec::new(),
            presets: Vec::new(),
            preset_name,
            looks,
            look: None,
            look_name,
            session_path: session::path(root),
            session: String::new(),
            session_save: None,
            _param_subscriptions: Vec::new(),
            asset_info: None,
            asset_error: None,
            frame_rate: 0,
            scale: (1.0, true),
            dragged_from: None,
            exports_dir: root.join("exports"),
            still_seconds: 5,
            export_size: None,
            sound: crate::sound::Player::new(mtm),
            muted: false,
            sound_waited_for: false,
            pixel: None,
            trim: (None, None),
            position: 0.0,
            grip: None,
            export: Export::Idle,
            paused: false,
            original: false,
            split: false,
            focus_handle: cx.focus_handle(),
            preview_focus: cx.focus_handle(),
            _watcher: watcher,
            _subscriptions: subscriptions,
        };
        match session::load(root) {
            Some(session) => this.restore(session, window, cx),
            None => this.select_asset(this.library.assets.first().cloned(), window, cx),
        }
        if this.chain.is_empty()
            && !this.sequence_open
            && let Some(shader) = this.library.shaders.first().cloned()
        {
            this.select_shader(shader, window, cx);
        }
        this.session = session::format(&this.session_now());
        this.focus_handle.focus(window, cx);
        Ok(this)
    }

    fn assets(&self) -> impl Iterator<Item = &PathBuf> {
        self.library.assets.iter().chain(&self.opened_assets)
    }

    /// Puts a shader in the place of the one being edited.
    fn select_shader(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.write_unsaved(cx);
        let pass = ChainPass::new(path);
        if self.chain.len() < 2 {
            self.look = None;
        }
        match self.chain.get_mut(self.pass) {
            Some(place) => *place = pass,
            None => {
                self.chain = vec![pass];
                self.pass = 0;
            }
        }
        // A lone shader starts its clock again, as a different picture.
        self.edit_pass(self.pass, self.chain.len() == 1, window, cx);
    }

    /// Adds a shader to the chain, after the one being edited.
    fn add_pass(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.write_unsaved(cx);
        let index = (self.pass + 1).min(self.chain.len());
        self.chain.insert(index, ChainPass::new(path));
        self.edit_pass(index, false, window, cx);
    }

    fn select_pass(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.pass && index < self.chain.len() {
            self.write_unsaved(cx);
            self.edit_pass(index, false, window, cx);
        }
    }

    fn remove_pass(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.chain.len() < 2 || index >= self.chain.len() {
            return;
        }
        self.chain.remove(index);
        if index == self.pass {
            self.write_unsaved(cx);
            self.edit_pass(index.min(self.chain.len() - 1), false, window, cx);
        } else {
            if index < self.pass {
                self.pass -= 1;
            }
            self.compile(self.editor.read(cx).value().to_string(), false);
            cx.notify();
        }
    }

    /// Swaps a pass with the one before it.
    fn move_pass_up(&mut self, index: usize, cx: &mut Context<Self>) {
        if index == 0 || index >= self.chain.len() {
            return;
        }
        self.chain.swap(index - 1, index);
        if self.pass == index {
            self.pass -= 1;
        } else if self.pass == index - 1 {
            self.pass += 1;
        }
        self.compile(self.editor.read(cx).value().to_string(), false);
        cx.notify();
    }

    /// Switches a pass off, or on again.
    /// Tells the renderer where the pointer is in the preview, for shaders that follow it.
    fn point(&mut self, position: Point<Pixels>, down: bool, window: &Window) {
        // A drag moves the picture, which only goes anywhere when it is zoomed in.
        if let (true, Some(from)) = (down, self.dragged_from) {
            let scale = window.scale_factor();
            self.renderer.send(Command::Pan(
                f32::from(position.x - from.x) * scale,
                f32::from(position.y - from.y) * scale,
            ));
        }
        self.dragged_from = down.then_some(position);
        self.renderer.send(Command::Mouse {
            position: self.in_preview(position, window),
            down,
        });
    }

    /// A place in the window as physical pixels from the preview's top left corner.
    fn in_preview(&self, position: Point<Pixels>, window: &Window) -> (f32, f32) {
        let scale = window.scale_factor();
        let origin = self.preview_origin.get();
        (
            f32::from(position.x - origin.x) * scale,
            f32::from(position.y - origin.y) * scale,
        )
    }

    /// Makes the picture larger or smaller around a place in the window.
    fn zoom(&self, factor: f32, position: Point<Pixels>, window: &Window) {
        self.renderer.send(Command::Zoom {
            factor,
            at: self.in_preview(position, window),
        });
    }

    fn toggle_pass(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(pass) = self.chain.get_mut(index) {
            pass.off = !pass.off;
            self.compile(self.editor.read(cx).value().to_string(), false);
            cx.notify();
        }
    }

    /// Opens a pass's shader in the editor.
    fn edit_pass(
        &mut self,
        index: usize,
        restart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.chain[index].path.clone();
        let source = std::fs::read_to_string(&path).unwrap_or_default();
        let from_sequence = std::mem::take(&mut self.sequence_open);
        self.set_aside = None;
        self.editor.update(cx, |editor, cx| {
            if from_sequence {
                editor.set_highlighter("wgsl", cx);
            }
            editor.set_value(source.clone(), window, cx)
        });
        self.on_disk = source.clone();
        self.presets = presets::load(&path);
        self.shader = Some(path);
        self.pass = index;
        self.compile(source, restart);
        cx.notify();
    }

    fn select_asset(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.write_unsaved(cx);
        self.sequence = None;
        self.plan = None;
        self.problems.clear();
        self.clear_strip();
        // The text of the sequence goes with it, and the shaders from before are back.
        if self.sequence_open {
            let (mut chain, mut pass, look) = self.set_aside.take().unwrap_or_default();
            chain.retain(|pass| pass.path.exists());
            if chain.is_empty() {
                chain.extend(self.library.shaders.first().cloned().map(ChainPass::new));
            }
            pass = pass.min(chain.len().saturating_sub(1));
            self.chain = chain;
            self.look = look;
            if self.chain.is_empty() {
                self.sequence_open = false;
            } else {
                self.edit_pass(pass, true, window, cx);
            }
        }
        self.asset = path.clone();
        self.asset_error = None;
        self.renderer.send(Command::Asset(path));
        cx.notify();
    }

    /// Shows a sequence as its file has it, and puts its text in the editor.
    fn open_sequence(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.write_unsaved(cx);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if !self.chain.is_empty() {
            let chain = std::mem::take(&mut self.chain);
            self.set_aside = Some((chain, self.pass, self.look.take()));
        }
        self.pass = 0;
        self.look = None;
        self.shader = None;
        self.chain_error = None;
        self.params.clear();
        self._param_subscriptions.clear();
        self.presets.clear();
        self.asset = None;
        self.asset_error = None;
        self.sequence_open = true;
        let another = self.sequence.as_ref() != Some(&path);
        self.sequence = Some(path);
        self.editor.update(cx, |editor, cx| {
            editor.set_highlighter("sequence", cx);
            editor.set_value(text.clone(), window, cx)
        });
        self.on_disk = text.clone();
        self.compile(String::new(), another);
        if another {
            self.plan = None;
            self.clear_strip();
            self.sequence_shown = false;
            self.sequence_since = self.sequence_id;
        }
        self.show_sequence(&text, cx);
        self.show_target(window, cx);
        cx.notify();
    }

    /// Has the preview play the sequence as `text` describes it, if it is not doing so.
    fn show_sequence(&mut self, text: &str, cx: &mut Context<Self>) {
        match sequence::read(text, &self.library) {
            Ok(plan) => {
                if self.plan.as_ref() != Some(&plan) {
                    self.sequence_id += 1;
                    self.renderer.send(Command::Sequence {
                        plan: Box::new(plan.clone()),
                        id: self.sequence_id,
                        restart: !self.sequence_shown,
                    });
                    self.plan = Some(plan);
                }
                self.tell_problems(Vec::new(), cx);
            }
            Err(problems) => {
                // What the preview has to say of an earlier version is of no use now.
                self.sequence_id += 1;
                self.plan = None;
                if edit::clips(text) == 0 {
                    self.layout = None;
                    self.labels.clear();
                    self.whole_look = None;
                }
                if !self.sequence_shown {
                    self.renderer.send(Command::Asset(None));
                }
                self.tell_problems(problems, cx);
            }
        }
    }

    /// Shows what is wrong with the sequence, under its text if that is in the editor.
    fn tell_problems(&mut self, problems: Vec<Problem>, cx: &mut Context<Self>) {
        self.problems = problems;
        if !self.sequence_open {
            return;
        }
        let text = self.editor.read(cx).value().to_string();
        // The whole of a problem's line, without the space around what is on it.
        let range = |line: usize| {
            let content = text.lines().nth(line.saturating_sub(1)).unwrap_or_default();
            let start = content.as_ptr() as usize - text.as_ptr() as usize;
            let indent = content.len() - content.trim_start().len();
            start + indent..start + content.trim_end().len().max(indent)
        };
        let marks = self
            .problems
            .iter()
            .map(|problem| (range(problem.line), problem.message.clone()))
            .collect::<Vec<_>>();
        self.error = self.problems.first().map(|first| CompileError {
            message: self
                .problems
                .iter()
                .map(|problem| format!("line {}: {}", problem.line, problem.message))
                .collect::<Vec<_>>()
                .join("\n"),
            line: Some(first.line as u32),
            range: None,
        });
        self.mark(marks, cx);
        cx.notify();
    }

    /// Underlines parts of the editor's text, each with what is wrong with it.
    fn mark(&self, marks: Vec<(std::ops::Range<usize>, String)>, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            let source = text.to_string();
            if let Some(diagnostics) = editor.diagnostics_mut() {
                diagnostics.reset(&text);
                for (range, message) in marks {
                    diagnostics.push(gpui_base::input::Diagnostic::new(
                        position(&source, range.start)..position(&source, range.end),
                        message,
                    ));
                }
            }
            cx.notify();
        });
    }

    fn new_sequence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.library.unused_sequence_path();
        if std::fs::write(&path, sequence::template(&self.library)).is_ok() {
            self.library.rescan();
            self.open_sequence(path, window, cx);
        }
    }

    /// Shows the chain, with `source` as the text of the shader being edited.
    fn compile(&mut self, source: String, restart: bool) {
        // A shader on its own has no switch, so it cannot be left off.
        if let [only] = &mut self.chain[..] {
            only.off = false;
        }
        // Every pass that uses the shader gets the edit.
        for pass in &mut self.chain {
            if Some(&pass.path) == self.shader.as_ref() {
                pass.source = source.clone();
            }
        }
        self.compile_id += 1;
        self.renderer.send(Command::Chain {
            passes: self
                .chain
                .iter()
                .map(|pass| PassSource {
                    source: pass.source.clone(),
                    values: pass.values.clone().unwrap_or_default(),
                    off: pass.off,
                })
                .collect(),
            id: self.compile_id,
            restart,
        });
    }

    /// Writes the editor's text to its file, if it has edits the file lacks.
    fn write_unsaved(&mut self, cx: &App) {
        self.save = None;
        if !std::mem::take(&mut self.unsaved) {
            return;
        }
        let open = match self.sequence_open {
            true => &self.sequence,
            false => &self.shader,
        };
        let Some(path) = open else {
            return;
        };
        let source = self.editor.read(cx).value().to_string();
        if std::fs::write(path, &source).is_ok() {
            self.on_disk = source;
        }
    }

    fn on_editor_event(
        &mut self,
        _: &Entity<EditorState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            self.source_changed(cx);
        }
    }

    /// Shows the editor's text at once, and writes it to the file when edits pause.
    fn source_changed(&mut self, cx: &mut Context<Self>) {
        let source = self.editor.read(cx).value().to_string();
        if self.sequence_open {
            self.show_sequence(&source, cx);
        } else if self.shader.is_some() {
            self.compile(source, false);
        } else {
            return;
        }
        self.unsaved = true;
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| this.write_unsaved(cx)).ok();
        }));
    }

    fn on_render_event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            // Nothing of the window shows where the sound is, so it is not drawn again.
            Event::Sound(cue) => {
                let kept = match cue {
                    Cue::Source(path) => {
                        self.sound.open(path.as_deref());
                        true
                    }
                    Cue::Play { at, when } => self.sound.follow(Some((at, when))),
                    Cue::Stop => self.sound.follow(None),
                };
                self.sound_kept(kept, cx);
                return;
            }
            Event::Chain { id, results } => {
                // The text in the editor is not a shader's while a sequence's is.
                if id != self.compile_id || self.sequence_open {
                    return;
                }
                self.chain_error = results
                    .iter()
                    .zip(&self.chain)
                    .enumerate()
                    .find(|(index, (result, pass))| {
                        *index != self.pass && !pass.off && result.is_err()
                    })
                    .map(|(_, (_, pass))| self.library.shader_name(&pass.path));
                match results.into_iter().nth(self.pass) {
                    Some(Ok(params)) => {
                        self.error = None;
                        self.set_params(params, window, cx);
                    }
                    Some(Err(error)) => self.error = Some(error),
                    None => self.error = None,
                }
                let marks = self.error.iter().filter_map(|error| {
                    let summary = error.message.lines().next().unwrap_or_default();
                    Some((error.range.clone()?, summary.to_string()))
                });
                self.mark(marks.collect(), cx);
            }
            Event::Sequence {
                id,
                problems,
                layout,
            } => {
                if self.sequence.is_none() || id <= self.sequence_since {
                    return;
                }
                self.sequence_shown |= problems.is_empty();
                if id != self.sequence_id {
                    return;
                }
                if let (Some(layout), Some(plan)) = (layout, &self.plan) {
                    let name = |path: &Path| self.library.asset_name(path);
                    self.labels = plan
                        .clips
                        .iter()
                        .map(|clip| ClipLabel {
                            name: name(&clip.path),
                            look: clip.look.as_ref().map(|look| look.name.clone()),
                            change: clip.change.as_ref().map(|change| change.shader.clone()),
                        })
                        .collect();
                    self.whole_look = plan.look.as_ref().map(|look| look.name.clone());
                    self.spot = self.spot.filter(|spot| match spot {
                        Spot::Whole => plan.look.is_some(),
                        Spot::Clip(index) => *index < layout.places.len(),
                        Spot::Change(index) => layout.change(*index).is_some(),
                    });
                    self.layout = Some(layout);
                    self.layout_id = id;
                }
                if !problems.is_empty() {
                    // The same text is worth another try, as when a file has come back.
                    self.plan = None;
                }
                self.tell_problems(problems, cx);
                if let Some(x) = self.hold.as_mut().and_then(|hold| hold.waiting.take()) {
                    self.pull_edge(x, cx);
                }
                match self.param_waiting.take() {
                    Some(index) => self.show_param(index, cx),
                    None => self.show_target(window, cx),
                }
            }
            Event::Now(ask, time) => self.answer(ask, time, window, cx),
            Event::Asset(Ok(info)) => {
                self.asset_info = Some(info);
                // A sequence comes again with every change to it, and stays where it is.
                if self.sequence.is_none() {
                    self.position = 0.0;
                }
                self.grip = None;
                self.asset_error = None;
            }
            Event::Asset(Err(error)) => {
                self.asset_info = None;
                self.asset_error = Some(error);
            }
            Event::FrameRate(frame_rate) => self.frame_rate = frame_rate,
            Event::Scale { scale, fits } => self.scale = (scale, fits),
            Event::Trim(trim) => {
                self.trim = trim;
                self.end_sound();
            }
            Event::Position(position) => self.position = position,
            Event::Pixel(pixel) => self.pixel = pixel,
            Event::ExportProgress(progress) => {
                if let Export::Running {
                    progress: shown, ..
                } = &mut self.export
                {
                    *shown = progress;
                }
            }
            Event::Exported(result) => {
                self.export = match result {
                    Ok(Some(exported)) => Export::Done(exported),
                    Ok(None) => Export::Idle,
                    Err(error) => Export::Failed(error),
                };
            }
        }
        cx.notify();
    }

    /// Shows a control for each parameter, keeping the controls of parameters that are still
    /// there so that one being dragged is not replaced under the pointer.
    fn set_params(&mut self, params: Vec<Param>, window: &mut Window, cx: &mut Context<Self>) {
        let same_controls = self.params.len() == params.len()
            && self.params.iter().zip(&params).all(|((old, _), new)| {
                old.name == new.name
                    && match (&old.kind, &new.kind) {
                        (
                            ParamKind::Number {
                                min, max, between, ..
                            },
                            ParamKind::Number {
                                min: new_min,
                                max: new_max,
                                between: new_between,
                                ..
                            },
                        ) => (min, max, between.len()) == (new_min, new_max, new_between.len()),
                        (ParamKind::Color(_), ParamKind::Color(_)) => true,
                        (ParamKind::Toggle(_), ParamKind::Toggle(_)) => true,
                        (ParamKind::Fit(_), ParamKind::Fit(_)) => true,
                        _ => false,
                    }
            });
        if same_controls {
            for ((old, control), new) in self.params.iter_mut().zip(params) {
                if old.kind != new.kind {
                    control.show(&new.kind, window, cx);
                }
                *old = new;
            }
            return;
        }

        self._param_subscriptions.clear();
        self.params = params
            .into_iter()
            .enumerate()
            .map(|(index, param)| {
                let control = match &param.kind {
                    ParamKind::Number {
                        value,
                        to,
                        between,
                        min,
                        max,
                    } => {
                        let (min, max) = (*min, *max);
                        let mut slider = |value: f32, part: Part| {
                            let slider = cx.new(|_| {
                                SliderState::new()
                                    .min(min)
                                    .max(max)
                                    .step(ParamKind::step(min, max))
                                    .default_value(value)
                            });
                            self._param_subscriptions.push(cx.subscribe_in(
                                &slider,
                                window,
                                move |this, _, event: &SliderEvent, window, cx| match event {
                                    SliderEvent::Change(value) => {
                                        this.set_number(index, part, value.end(), cx)
                                    }
                                    // The text is only edited once the drag is over.
                                    SliderEvent::Release(value) => {
                                        this.set_number(index, part, value.end(), cx);
                                        this.write_param(index, window, cx);
                                    }
                                },
                            ));
                            slider
                        };
                        Control::Slider {
                            start: slider(*value, Part::Start),
                            end: slider(to.unwrap_or(*value), Part::End),
                            between: between
                                .iter()
                                .enumerate()
                                .map(|(at, point)| slider(point.value, Part::Point(at)))
                                .collect(),
                        }
                    }
                    ParamKind::Color(color) => {
                        let picker = cx.new(|cx| {
                            ColorPickerState::new(window, cx).default_value(hsla(*color))
                        });
                        // The picker is drawn by this view, so opening it has to redraw it.
                        self._param_subscriptions
                            .push(cx.observe(&picker, |_, _, cx| cx.notify()));
                        self._param_subscriptions.push(cx.subscribe_in(
                            &picker,
                            window,
                            move |this, _, event: &ColorPickerEvent, window, cx| {
                                let ColorPickerEvent::Change(Some(color)) = event else {
                                    return;
                                };
                                let color = Rgba::from(*color);
                                let color = [color.r, color.g, color.b]
                                    .map(|channel| (channel * 255.0).round() as u8);
                                if this.set_kind(index, ParamKind::Color(color), cx) {
                                    this.write_param(index, window, cx);
                                }
                            },
                        ));
                        Control::Color(picker)
                    }
                    ParamKind::Toggle(_) => Control::Switch,
                    ParamKind::Fit(_) => Control::Fit,
                };
                (param, control)
            })
            .collect();
    }

    /// Sets one of the values that a number has over the video.
    fn set_number(&mut self, index: usize, part: Part, new: f32, cx: &mut Context<Self>) {
        let Some((param, _)) = self.params.get(index) else {
            return;
        };
        let mut kind = param.kind.clone();
        if let ParamKind::Number {
            value, to, between, ..
        } = &mut kind
        {
            match part {
                Part::Start => *value = new,
                Part::End => *to = Some(new),
                Part::Point(at) => {
                    if let Some(point) = between.get_mut(at) {
                        point.value = new;
                    }
                }
            }
            self.set_kind(index, kind, cx);
        }
    }

    /// Changes which values a number has over the video, and with them its sliders.
    fn change_course(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut f32, &mut Vec<shader::Point>, &mut Option<f32>),
    ) {
        let Some((param, _)) = self.params.get(index) else {
            return;
        };
        let mut kind = param.kind.clone();
        let ParamKind::Number {
            value, to, between, ..
        } = &mut kind
        else {
            return;
        };
        change(value, between, to);
        // As it will be read back, so that this is not taken for another value then.
        let kind = kind.with_text(&kind.text()).unwrap_or(kind);
        if !self.set_kind(index, kind, cx) {
            return;
        }
        let params = self.params.drain(..).map(|(param, _)| param).collect();
        self.set_params(params, window, cx);
        self.write_param(index, window, cx);
    }

    /// Has a number move over the video, at first to where it is already, or stay as it starts.
    fn toggle_moving(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.change_course(index, window, cx, |value, between, to| {
            between.clear();
            *to = match to {
                Some(_) => None,
                None => Some(*value),
            };
        });
    }

    /// The part of the video, or of the sequence, that the numbers of the sliders move over:
    /// when it starts and how long it is, in seconds. `None` over a picture, which has no
    /// playhead to put a point at.
    fn span(&self) -> Option<(f64, f64)> {
        let clip = match self.spot.filter(|_| self.sequence_open) {
            Some(Spot::Clip(index)) => {
                let place = self.layout.as_ref()?.places.get(index)?;
                Some((place.start, place.frames))
            }
            Some(Spot::Change(index)) => {
                let (start, end) = self.layout.as_ref()?.change(index)?;
                Some((start, end - start))
            }
            Some(Spot::Whole) | None => None,
        };
        if let Some((start, frames)) = clip {
            let rate = f64::from(self.layout.as_ref()?.rate);
            return Some((f64::from(start) / rate, f64::from(frames.max(1)) / rate));
        }
        let start = self.trim.0.unwrap_or(0.0);
        let end = self.trim.1.or(self.asset_info?.video_seconds)?;
        (end > start).then_some((start, end - start))
    }

    /// How many seconds a frame of the video is on screen.
    fn frame_seconds(&self) -> f64 {
        let rate = self.asset_info.and_then(|info| info.video_frame_rate);
        1.0 / f64::from(rate.unwrap_or(30.0).max(1.0))
    }

    /// The time of a point, which is that of a frame.
    fn time_of(&self, point: shader::Point) -> Option<f64> {
        let ((start, length), frame) = (self.span()?, self.frame_seconds());
        Some(((start + f64::from(point.at) * length) / frame).round() * frame)
    }

    /// Does what the time of the frame on screen was asked for.
    fn answer(&mut self, ask: Ask, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        let (index, moved) = match ask {
            Ask::Cut => return self.cut_clip(time, window, cx),
            Ask::AddPoint(param) => (param, None),
            Ask::MovePoint { param, point } => (param, Some(point)),
        };
        // The clips may be changing places right now.
        if self.sequence_open && self.layout_now().is_none() {
            return;
        }
        let Some((start, length)) = self.span() else {
            return;
        };
        let Some(ParamKind::Number { between, .. }) =
            self.params.get(index).map(|(param, _)| &param.kind)
        else {
            return;
        };
        let near = self.frame_seconds() / 2.0;
        let taken = between.iter().enumerate().any(|(at, point)| {
            Some(at) != moved
                && self
                    .time_of(*point)
                    .is_some_and(|there| (there - time).abs() < near)
        });
        let since = time - start;
        let note = match () {
            _ if since < -near || since > length + near => {
                Some(match self.spot.filter(|_| self.sequence_open) {
                    Some(Spot::Clip(_)) => "The playhead is not in this clip",
                    Some(Spot::Change(_)) => "The playhead is not in this transition",
                    _ => "The playhead is not between In and Out",
                })
            }
            _ if since < near => Some("The first slider is for the start"),
            _ if since > length - near => Some("The second slider is for the end"),
            _ if taken => Some("There is a point here already"),
            _ => None,
        };
        if let Some(note) = note {
            self.tell_note(note, cx);
            return;
        }
        let at = (since / length) as f32;
        let now = self.params[index].0.kind.number_at(at);
        self.change_course(index, window, cx, |value, between, to| {
            // One that is added changes nothing until its slider does.
            let mut point = shader::Point {
                at,
                value: now.unwrap_or(*value),
            };
            if let Some(moved) = moved.filter(|moved| *moved < between.len()) {
                point.value = between.remove(moved).value;
            }
            to.get_or_insert(*value);
            let place = between.partition_point(|other| other.at <= at);
            between.insert(place, point);
        });
    }

    fn remove_point(
        &mut self,
        index: usize,
        point: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_course(index, window, cx, |_, between, _| {
            if point < between.len() {
                between.remove(point);
            }
        });
    }

    /// Stops the video at a point.
    fn go_to_point(&mut self, point: shader::Point, cx: &mut Context<Self>) {
        let Some(time) = self.time_of(point) else {
            return;
        };
        if !self.paused {
            self.paused = true;
            self.renderer.send(Command::Paused(true));
        }
        self.go_to(time);
        cx.notify();
    }

    /// Shows a parameter's new value in the preview, without touching the shader's text.
    /// Returns whether the value is a new one.
    fn set_kind(&mut self, index: usize, kind: ParamKind, cx: &mut Context<Self>) -> bool {
        let Some((param, _)) = self.params.get_mut(index) else {
            return false;
        };
        if param.kind == kind {
            return false;
        }
        param.kind = kind;
        if self.sequence_open {
            self.show_param(index, cx);
            cx.notify();
            return true;
        }
        let params = self
            .params
            .iter()
            .map(|(param, _)| param.clone())
            .collect::<Vec<_>>();
        match self.chain.get_mut(self.pass) {
            // A pass of a look keeps the value to itself.
            Some(pass) if pass.values.is_some() => {
                pass.values = Some(shader::values_of(&params, pass.texture()));
                self.renderer.send(Command::Params {
                    pass: self.pass,
                    params,
                });
            }
            // The value is on its way to the shader's file, which other passes follow too.
            _ => {
                for (pass, _) in self.chain.iter().enumerate().filter(|(_, pass)| {
                    pass.values.is_none() && Some(&pass.path) == self.shader.as_ref()
                }) {
                    let params = params.clone();
                    self.renderer.send(Command::Params { pass, params });
                }
            }
        }
        cx.notify();
        true
    }

    /// Makes a parameter's value its default in the shader's text, which is what saves it.
    fn write_param(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.sequence_open {
            self.param_waiting = None;
            if let Some(text) = self.param_text(index, cx) {
                self.change_sequence(text, window, cx);
            }
            return;
        }
        // A pass of a look has its values in the look, not in the shader.
        if self.pass_has_own_values() {
            return;
        }
        let Some((param, _)) = self.params.get(index) else {
            return;
        };
        let source = self.editor.read(cx).value().to_string();
        // The text may have been edited since the sliders were made.
        let Some(declared) = shader::parse_params(&source).ok().and_then(|params| {
            params
                .into_iter()
                .find(|declared| declared.name == param.name)
        }) else {
            return;
        };
        let text = param.kind.text();
        if source[declared.value_range.clone()] == text {
            return;
        }

        self.replace_in_source(declared.value_range, text, window, cx);
    }

    /// Has the selected pass read another second picture: a path in `assets/`. Like the value
    /// of a parameter, it goes into the look when the pass is of one, and otherwise into the
    /// shader's file.
    fn set_texture(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.sequence_open {
            if let (Some((spot, _, look)), Some(text)) =
                (self.selected_pass(), self.sequence_text(cx))
                && self.second().as_ref() != Some(&name)
            {
                let line = format!("{}.{}", look.key, shader::TEXTURE);
                let text = edit::put(&text, spot, &line, &name);
                self.change_sequence(text, window, cx);
            }
            return;
        }
        let source = self.editor.read(cx).value().to_string();
        let Some(pass) = self.chain.get_mut(self.pass) else {
            return;
        };
        if pass.texture().as_ref() == Some(&name) {
            return;
        }
        if pass.values.is_some() {
            pass.values = Some(shader::values_of(&pass.params(), Some(name)));
            self.compile(source, false);
            cx.notify();
        } else if let Ok(Some(declared)) = shader::parse_texture(&source) {
            self.replace_in_source(declared.name_range, name, window, cx);
        }
    }

    /// Replaces a part of the shader's text, which shows and saves it.
    fn replace_in_source(
        &mut self,
        range: std::ops::Range<usize>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            // The edit goes through the selection, which is then put back where it was.
            let selection = editor.selected_range();
            let scroll = editor.scroll_offset();
            let moved = |offset: usize| {
                if offset >= range.end {
                    offset + text.len() - range.len()
                } else {
                    offset.min(range.start)
                }
            };
            editor.set_selected_range(range.clone(), cx);
            editor.replace(text.clone(), window, cx);
            editor.set_selected_range(moved(selection.start)..moved(selection.end), cx);
            editor.set_scroll_offset(scroll, cx);
        });
        self.source_changed(cx);
    }

    fn pass_has_own_values(&self) -> bool {
        self.chain
            .get(self.pass)
            .is_some_and(|pass| pass.values.is_some())
    }

    /// The chain as a look would hold it: each pass's shader and the values it has.
    fn look_passes(&self) -> Vec<looks::Pass> {
        self.chain
            .iter()
            .map(|pass| looks::Pass {
                shader: self.library.shader_name(&pass.path),
                off: pass.off,
                values: Some(shader::values_of(&pass.params(), pass.texture())),
            })
            .collect()
    }

    /// The chain that a look or a session describes. Shaders that are no longer in the
    /// library are left out.
    fn chain_of(&self, passes: &[looks::Pass]) -> Vec<ChainPass> {
        passes
            .iter()
            .filter_map(|saved| {
                let path = self
                    .library
                    .shaders
                    .iter()
                    .find(|path| self.library.shader_name(path) == saved.shader)?;
                Some(ChainPass {
                    path: path.clone(),
                    source: std::fs::read_to_string(path).ok()?,
                    values: saved.values.clone(),
                    off: saved.off,
                })
            })
            .collect()
    }

    /// What is open, as the next start of the app is to find it.
    fn session_now(&self) -> Session {
        Session {
            sequence: self
                .sequence
                .as_ref()
                .map(|path| self.library.sequence_name(path)),
            asset: self.asset.as_ref().map(|path| {
                path.strip_prefix(&self.library.assets_dir)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned()
            }),
            look: self.look.clone(),
            editing: self.pass,
            still_seconds: Some(self.still_seconds),
            export_size: self.export_size,
            muted: self.muted,
            passes: self
                .chain
                .iter()
                .map(|pass| looks::Pass {
                    shader: self.library.shader_name(&pass.path),
                    off: pass.off,
                    values: pass.values.clone(),
                })
                .collect(),
        }
    }

    /// Opens what was open when the app last ran, as far as it is still there.
    fn restore(&mut self, session: Session, window: &mut Window, cx: &mut Context<Self>) {
        let asset = match &session.asset {
            // A path outside `assets/` is a whole one, which joining leaves as it is.
            Some(name) => {
                let path = self.library.assets_dir.join(name);
                match path.is_file() && render::is_asset(&path) {
                    true => {
                        if !self.library.assets.contains(&path) {
                            self.opened_assets.push(path.clone());
                        }
                        Some(path)
                    }
                    false => self.library.assets.first().cloned(),
                }
            }
            None => None,
        };
        let sequence = session.sequence.as_ref().and_then(|name| {
            let mut sequences = self.library.sequences.iter();
            sequences.find(|path| self.library.sequence_name(path) == *name)
        });
        match sequence.cloned() {
            Some(path) => self.open_sequence(path, window, cx),
            None => self.select_asset(asset, window, cx),
        }
        if let Some(seconds) = session.still_seconds.filter(|seconds| *seconds > 0) {
            self.still_seconds = seconds;
            self.renderer.send(Command::StillSeconds(seconds));
        }
        self.export_size = session.export_size.filter(|size| *size > 0);
        self.muted = session.muted;
        let kept = self.sound.set_muted(self.muted);
        self.sound_kept(kept, cx);
        let chain = self.chain_of(&session.passes);
        if chain.is_empty() {
            return;
        }
        self.look = session
            .look
            .filter(|name| self.looks.iter().any(|look| look.name == *name));
        let editing = session.editing.min(chain.len() - 1);
        self.chain = chain;
        self.edit_pass(editing, true, window, cx);
    }

    /// Writes the session once it has stopped changing. Nothing is written while it is as
    /// the file has it.
    fn remember_session(&mut self, cx: &mut Context<Self>) {
        let session = session::format(&self.session_now());
        if session == self.session {
            return;
        }
        self.session = session;
        self.session_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, _| this.write_session()).ok();
        }));
    }

    fn write_session(&mut self) {
        self.session_save = None;
        if let Err(error) = std::fs::write(&self.session_path, &self.session) {
            eprintln!("the session could not be saved: {error}");
        }
    }

    /// Whether the chain is the look's: the same shaders with the same values. A parameter
    /// the look says nothing about counts at the shader's default.
    fn look_is_active(&self, look: &Look) -> bool {
        look.passes.len() == self.chain.len()
            && look.passes.iter().zip(&self.chain).all(|(saved, pass)| {
                saved.shader == self.library.shader_name(&pass.path) && saved.off == pass.off && {
                    let values = saved.values.as_deref().unwrap_or_default();
                    let mut defaults = shader::parse_params(&pass.source).unwrap_or_default();
                    shader::set_values(&mut defaults, values);
                    defaults
                        .iter()
                        .map(|param| &param.kind)
                        .eq(pass.params().iter().map(|param| &param.kind))
                        && shader::chosen_texture(&pass.source, values) == pass.texture()
                }
            })
    }

    /// Saves the chain and its values under the name typed, or as the look that is open.
    fn save_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chain.is_empty() {
            return;
        }
        let passes = self.look_passes();
        let mut name = looks::clean_name(&self.look_name.read(cx).value());
        if name.is_empty() {
            name = self.look.clone().unwrap_or_else(|| {
                let shaders = passes
                    .iter()
                    .map(|pass| looks::clean_name(&pass.shader))
                    .collect::<Vec<_>>()
                    .join(" + ");
                (1..)
                    .map(|number| match number {
                        1 => shaders.clone(),
                        _ => format!("{shaders} {number}"),
                    })
                    .find(|name| self.looks.iter().all(|look| look.name != *name))
                    .expect("an unused name exists")
            });
        }
        // From here the passes are the look's, with values of their own.
        for (pass, saved) in self.chain.iter_mut().zip(&passes) {
            pass.values = saved.values.clone();
        }
        let look = Look { name, passes };
        if let Err(error) = looks::save(&self.library.looks_dir, &look) {
            eprintln!("the look could not be saved: {error}");
            return;
        }
        self.look = Some(look.name.clone());
        self.looks.retain(|saved| saved.name != look.name);
        self.looks.push(look);
        self.looks
            .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        self.look_name
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// Replaces the chain with a look's, which also puts an edited look back as it was saved.
    fn open_look(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(look) = self.looks.get(index).cloned() else {
            return;
        };
        let chain = self.chain_of(&look.passes);
        if chain.is_empty() {
            return;
        }
        self.write_unsaved(cx);
        self.chain = chain;
        self.look = Some(look.name);
        self.edit_pass(0, true, window, cx);
    }

    fn delete_look(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.looks.len() {
            return;
        }
        let look = self.looks.remove(index);
        if let Err(error) = looks::delete(&self.library.looks_dir, &look.name) {
            eprintln!("the look could not be deleted: {error}");
        }
        if self.look.as_ref() == Some(&look.name) {
            self.look = None;
        }
        cx.notify();
    }

    /// Whether every parameter has the value the preset gives it.
    fn preset_is_active(&self, preset: &Preset) -> bool {
        // How a second picture is shown goes with the picture, which presets leave alone too.
        let mut params = self
            .params
            .iter()
            .filter(|(param, _)| !param.is_for_second());
        params.all(|(param, _)| {
            preset
                .value(&param.name)
                .and_then(|text| param.kind.with_text(text))
                .as_ref()
                == Some(&param.kind)
        })
    }

    /// Gives every parameter the preset names the value it holds for it.
    fn apply_preset(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preset) = self.presets.get(index).cloned() else {
            return;
        };
        for index in 0..self.params.len() {
            let (param, control) = &self.params[index];
            let Some(kind) = preset
                .value(&param.name)
                .and_then(|text| param.kind.with_text(text))
            else {
                continue;
            };
            control.show(&kind, window, cx);
            self.set_kind(index, kind, cx);
            self.write_param(index, window, cx);
        }
        cx.notify();
    }

    /// Saves the parameters as they are under the name typed, replacing a preset of that name.
    fn save_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shader) = self.shader.clone() else {
            return;
        };
        if self.params.is_empty() {
            return;
        }
        let mut name = presets::clean_name(&self.preset_name.read(cx).value());
        if name.is_empty() {
            name = (1..)
                .map(|number| format!("Preset {number}"))
                .find(|name| self.presets.iter().all(|preset| preset.name != *name))
                .expect("an unused name exists");
        }
        let preset = Preset {
            name,
            values: self
                .params
                .iter()
                .filter(|(param, _)| !param.is_for_second())
                .map(|(param, _)| (param.name.clone(), param.kind.text()))
                .collect(),
        };
        match self
            .presets
            .iter_mut()
            .find(|saved| saved.name == preset.name)
        {
            Some(saved) => *saved = preset,
            None => self.presets.push(preset),
        }
        self.store_presets(&shader);
        self.preset_name
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn delete_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(shader) = self.shader.clone() else {
            return;
        };
        if index < self.presets.len() {
            self.presets.remove(index);
            self.store_presets(&shader);
            cx.notify();
        }
    }

    fn store_presets(&mut self, shader: &Path) {
        if let Err(error) = presets::save(shader, &self.presets) {
            eprintln!("presets could not be saved: {error}");
        }
    }

    fn render_presets(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let active = self
            .presets
            .iter()
            .position(|preset| self.preset_is_active(preset));
        div()
            .flex_none()
            .pb_1()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("presets")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .overflow_x_scroll()
                    .when(self.presets.is_empty(), |this| {
                        this.child(div().text_color(theme.muted_foreground).child("No presets"))
                    })
                    .children(self.presets.iter().enumerate().map(|(index, preset)| {
                        Button::new(("preset", index))
                            .label(preset.name.clone())
                            .ghost()
                            .xsmall()
                            .selected(active == Some(index))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_preset(index, window, cx);
                            }))
                    })),
            )
            .when_some(active, |this, index| {
                this.child(
                    Button::new("delete-preset")
                        .label("Delete")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| this.delete_preset(index, cx))),
                )
            })
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .child(Input::new(&self.preset_name).xsmall()),
            )
            .child(
                Button::new("save-preset")
                    .label("Save")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| this.save_preset(window, cx))),
            )
    }

    /// What the sliders of the selected look are of, and what to do with it.
    fn render_look_title(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (spot, drawn, look) = self.selected_look().filter(|_| self.sequence_open)?;
        let shown = self.look_pass.min(look.passes.len().saturating_sub(1));
        // Lines of the sequence's own add to what the look has, or stand in for it.
        let is_set = |at: usize| {
            let (pass, look) = (drawn.get(at), look.passes.get(at));
            pass.zip(look)
                .is_some_and(|(pass, look)| pass.values != look.saved)
        };
        let passes = (look.passes.len() > 1).then(|| {
            div().flex().flex_wrap().flex_none().gap_1().children(
                look.passes.iter().enumerate().map(|(at, pass)| {
                    let mark = if is_set(at) { " •" } else { "" };
                    Button::new(("look-pass", at))
                        .label(format!("{}{mark}", pass.key))
                        .ghost()
                        .xsmall()
                        .selected(at == shown)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_look_pass(at, window, cx);
                        }))
                }),
            )
        });
        let label = match spot {
            Spot::Clip(index) => self.labels.get(index).map(|label| label.name.as_str()),
            _ => Some("the whole sequence"),
        };
        let title = format!("{} on {}", look.name, label.unwrap_or("the clip"));
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .pb_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(title),
                        )
                        .when(is_set(shown), |this| {
                            this.child(
                                Button::new("reset-look")
                                    .label("Reset")
                                    .ghost()
                                    .xsmall()
                                    .tooltip("Go back to the values it has everywhere else")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.reset_look(window, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("undress-clip")
                                .label("Take off")
                                .ghost()
                                .xsmall()
                                .tooltip(match spot {
                                    Spot::Clip(_) => "Show the clip as it is",
                                    _ => "Show the sequence as it is",
                                })
                                .on_click(cx.listener(move |this, _, window, cx| match spot {
                                    Spot::Clip(index) => this.dress_clip(index, None, window, cx),
                                    _ => this.dress_whole(None, window, cx),
                                })),
                        ),
                )
                .children(passes),
        )
    }

    /// The menu that picks the second picture of the shader on screen, if it reads one.
    fn render_texture(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let current = self.second()?;
        let theme = cx.theme();
        // An asset from outside the folder goes by its whole path.
        let names = self
            .assets()
            .map(|path| {
                path.strip_prefix(&self.library.assets_dir)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        let lab = cx.entity();
        let picked = current.clone();
        Some(
            div()
                .h(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(120.))
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child("second picture"),
                )
                .child(
                    Button::new("texture")
                        .label(format!("{current} ▾"))
                        .outline()
                        .xsmall()
                        .tooltip("The picture or video this shader reads beside the asset")
                        // The sliders are at the bottom of the window.
                        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                            names.iter().fold(
                                menu.max_h(px(320.)).scrollable(true),
                                |menu, name| {
                                    let (lab, name) = (lab.clone(), name.clone());
                                    // An em space is about as wide as the mark.
                                    let mark = if name == picked { "✓" } else { "\u{2003}" };
                                    menu.item(
                                        PopupMenuItem::new(format!("{mark} {name}")).on_click(
                                            move |_, window, cx| {
                                                lab.update(cx, |this, cx| {
                                                    this.set_texture(name.clone(), window, cx);
                                                });
                                            },
                                        ),
                                    )
                                },
                            )
                        }),
                ),
        )
    }

    /// Picks up what changed in `shaders/` and `assets/`, such as a shader an agent rewrote.
    fn library_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library.rescan();
        self.looks = looks::load_all(&self.library.looks_dir);
        if let Some(path) = self.sequence.clone() {
            self.sequence_changed(path, window, cx);
        }
        if self.sequence_open {
            cx.notify();
            return;
        }

        // Passes go with their files, and the others follow what is on disk.
        let edited = self.shader.clone();
        let passes = self.chain.len();
        let kept_before = self.chain[..self.pass.min(passes)]
            .iter()
            .filter(|pass| pass.path.exists())
            .count();
        self.chain.retain(|pass| pass.path.exists());
        let mut stale = self.chain.len() != passes;
        for pass in &mut self.chain {
            if Some(&pass.path) != edited.as_ref()
                && let Ok(source) = std::fs::read_to_string(&pass.path)
                && source != pass.source
            {
                pass.source = source;
                stale = true;
            }
        }

        match edited {
            Some(path) if path.exists() => {
                self.pass = kept_before;
                // An agent may have written presets too.
                self.presets = presets::load(&path);
                if let Ok(source) = std::fs::read_to_string(&path)
                    && source != self.on_disk
                {
                    self.save = None;
                    self.unsaved = false;
                    self.on_disk = source.clone();
                    self.editor.update(cx, |editor, cx| {
                        editor.set_value(source.clone(), window, cx)
                    });
                    self.compile(source, false);
                } else if stale {
                    self.compile(self.editor.read(cx).value().to_string(), false);
                }
            }
            _ => {
                self.save = None;
                self.unsaved = false;
                self.shader = None;
                self.pass = kept_before.min(self.chain.len().saturating_sub(1));
                if !self.chain.is_empty() {
                    self.edit_pass(self.pass, false, window, cx);
                } else if let Some(first) = self.library.shaders.first().cloned() {
                    self.select_shader(first, window, cx);
                } else {
                    self.compile(String::new(), false);
                }
            }
        }

        let asset_is_listed = self
            .asset
            .as_ref()
            .is_some_and(|asset| self.assets().any(|path| path == asset));
        if self.sequence.is_none()
            && !asset_is_listed
            && (self.asset.is_some() || !self.library.assets.is_empty())
        {
            self.select_asset(self.library.assets.first().cloned(), window, cx);
        }
        cx.notify();
    }

    /// Picks up a change to the sequence, or to a clip, a look or a shader it may use.
    fn sequence_changed(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            // It goes with its file, and so does what of it was not yet saved.
            self.save = None;
            self.unsaved = false;
            self.select_asset(self.library.assets.first().cloned(), window, cx);
            return;
        };
        if !self.sequence_open {
            self.show_sequence(&text, cx);
            return;
        }
        if text != self.on_disk {
            self.save = None;
            self.unsaved = false;
            self.on_disk = text.clone();
            self.editor
                .update(cx, |editor, cx| editor.set_value(text, window, cx));
        }
        let text = self.editor.read(cx).value().to_string();
        self.show_sequence(&text, cx);
    }

    fn add_assets(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let mut first = None;
        for path in paths.into_iter().filter(|path| render::is_asset(path)) {
            if !self.assets().any(|known| *known == path) {
                self.opened_assets.push(path.clone());
            }
            first.get_or_insert(path);
        }
        if let Some(first) = first {
            self.select_asset(Some(first), window, cx);
        }
    }

    fn step_shader(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let shaders = &self.library.shaders;
        if let Some(path) = stepped(shaders.iter(), self.shader.as_ref(), step) {
            self.select_shader(path, window, cx);
        }
    }

    fn step_asset(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = stepped(self.assets(), self.asset.as_ref(), step) {
            self.select_asset(Some(path), window, cx);
        }
    }

    fn open_asset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update_in(cx, |this, window, cx| this.add_assets(paths, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn new_shader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.library.unused_shader_path();
        if std::fs::write(&path, shader::TEMPLATE).is_ok() {
            self.library.rescan();
            self.select_shader(path, window, cx);
        }
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.paused = !self.paused;
        self.renderer.send(Command::Paused(self.paused));
        cx.notify();
    }

    /// Stops a video and goes this many frames on in it, or back.
    fn step(&mut self, frames: i32, cx: &mut Context<Self>) {
        if self.video_times().is_none() {
            return;
        }
        if !self.paused {
            self.paused = true;
            self.renderer.send(Command::Paused(true));
        }
        // Where that is comes back from the preview, which knows where the video was.
        self.renderer.send(Command::Step(frames));
        cx.notify();
    }

    /// Plays the sound of videos, or stops playing it.
    fn toggle_sound(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        let kept = self.sound.set_muted(self.muted);
        self.sound_kept(kept, cx);
        cx.notify();
    }

    /// Has the sound stop where the kept part of the video does: when its last frame has
    /// had its time on screen.
    fn end_sound(&mut self) {
        let end = self
            .trim
            .1
            .zip(self.video_times())
            .map(|(end, (frame_rate, _))| end + 1.0 / frame_rate);
        self.sound.set_end(end);
    }

    /// Has the sound put where the picture is a little later, if it could not be yet: the
    /// player takes a moment to be ready for a video it has just been given.
    fn sound_kept(&mut self, kept: bool, cx: &mut Context<Self>) {
        if kept || self.sound_waited_for {
            return;
        }
        self.sound_waited_for = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
                let Ok(kept) = this.update(cx, |this, _| this.sound.keep_step()) else {
                    return;
                };
                if kept {
                    break;
                }
            }
            this.update(cx, |this, _| this.sound_waited_for = false)
                .ok();
        })
        .detach();
    }

    /// Shows the asset as it is beside the picture, or the picture alone again.
    fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.split = !self.split;
        self.renderer.send(Command::Split(self.split));
        cx.notify();
    }

    fn toggle_original(&mut self, cx: &mut Context<Self>) {
        self.original = !self.original;
        self.renderer.send(Command::Bypass(self.original));
        cx.notify();
    }

    /// Saves the picture to a new file in `exports/`, named after the asset and the shader.
    fn export(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if matches!(self.export, Export::Running { .. }) {
            return;
        }
        // What is in the preview then is the last version that could be played.
        if self.sequence.is_some() && !self.problems.is_empty() {
            self.export = Export::Failed("the sequence has errors".to_string());
            cx.notify();
            return;
        }
        let stem = |path: &Option<PathBuf>, fallback: &str| {
            path.as_deref()
                .and_then(Path::file_stem)
                .map_or(fallback.to_string(), |stem| {
                    stem.to_string_lossy().into_owned()
                })
        };
        let drawn = self
            .chain
            .iter()
            .filter(|pass| !pass.off)
            .map(|pass| stem(&Some(pass.path.clone()), "shader"))
            .collect::<Vec<_>>();
        let shader = match self.original || drawn.is_empty() {
            true => "original".to_string(),
            false => drawn.join("+"),
        };
        let name = match &self.sequence {
            // A sequence has its looks in it.
            Some(_) if self.chain.is_empty() => stem(&self.sequence, "sequence"),
            Some(_) => format!("{}-{shader}", stem(&self.sequence, "sequence")),
            None => format!("{}-{shader}", stem(&self.asset, "test-card")),
        };
        let extension = match kind {
            Kind::Png => "png",
            Kind::Mp4 => "mp4",
            Kind::Gif => "gif",
        };
        if let Err(error) = std::fs::create_dir_all(&self.exports_dir) {
            self.export = Export::Failed(format!("exports/ could not be created: {error}"));
            cx.notify();
            return;
        }
        // An export never replaces an earlier one.
        let path = (1..)
            .map(|count| match count {
                1 => self.exports_dir.join(format!("{name}.{extension}")),
                _ => self.exports_dir.join(format!("{name}-{count}.{extension}")),
            })
            .find(|path| !path.exists())
            .expect("an unused name exists");

        let size = self.export_size;
        self.renderer.send(match kind {
            Kind::Png => Command::ExportFrame { path, size },
            Kind::Mp4 | Kind::Gif => Command::ExportVideo {
                path,
                seconds: self.still_seconds as f32,
                size,
            },
        });
        self.export = Export::Running {
            video: kind != Kind::Png,
            progress: 0.0,
        };
        cx.notify();
    }

    /// The video's frame rate, and the time of its last frame in seconds.
    fn video_times(&self) -> Option<(f64, f64)> {
        let info = self.asset_info?;
        let frame_rate = f64::from(info.video_frame_rate?.max(1.0));
        let last = (info.video_seconds? - 1.0 / frame_rate).max(1.0 / frame_rate);
        Some((frame_rate, last))
    }

    /// Takes hold of what is on the timeline at `x`: an end of the kept part, or else the
    /// playhead, which comes to the pointer.
    fn grab_timeline(&mut self, x: Pixels, track: Track, cx: &mut Context<Self>) {
        let Some((_, last)) = self.video_times() else {
            return;
        };
        let at = |time: f64| track.left + track.width * (time / last).clamp(0.0, 1.0) as f32;
        let near = |time: f64| f32::from(x - at(time)).abs() <= GRIP_REACH;
        let (start, end) = (self.trim.0.unwrap_or(0.0), self.trim.1.unwrap_or(last));
        // Where the ends are close together, the one on the pointer's side is taken.
        cx.notify();
        self.grip = Some(match (near(start), near(end)) {
            (true, true) if x > at((start + end) / 2.0) => Grip::Out,
            (true, _) => Grip::In,
            (false, true) => Grip::Out,
            (false, false) => Grip::Playhead,
        });
        self.drag_timeline(x, track, cx);
    }

    /// Moves what is held on the timeline to `x`, and shows the frame there.
    fn drag_timeline(&mut self, x: Pixels, track: Track, cx: &mut Context<Self>) {
        let (Some(grip), Some((frame_rate, last))) = (self.grip, self.video_times()) else {
            return;
        };
        let along = (f32::from(x - track.left) / f32::from(track.width).max(1.0)).clamp(0.0, 1.0);
        // Only the times of frames can be gone to.
        let frame = 1.0 / frame_rate;
        let time = ((f64::from(along) * last * frame_rate).round() * frame).min(last);
        let time = match grip {
            Grip::Playhead => time,
            Grip::In => time.min(self.trim.1.unwrap_or(last) - frame).max(0.0),
            Grip::Out => time.max(self.trim.0.unwrap_or(0.0) + frame).min(last),
        };
        // An end at the video's own end is no end.
        let trim = match grip {
            Grip::Playhead => self.trim,
            Grip::In => ((time > frame / 2.0).then_some(time), self.trim.1),
            Grip::Out => (self.trim.0, (time < last - frame / 2.0).then_some(time)),
        };
        // While the video plays, where it is is not known here.
        if trim == self.trim && time == self.position && self.paused {
            return;
        }
        if trim != self.trim {
            self.trim = trim;
            self.end_sound();
            self.renderer.send(Command::Trim(Trim::Set(trim)));
        }
        self.position = time;
        self.renderer.send(Command::Seek(time));
        cx.notify();
    }

    /// What takes the pointer on a video's timeline, which the preview draws along its own
    /// bottom edge: nothing to see, laid over that edge. `None` when the asset is not a video.
    fn render_timeline(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        self.video_times()?;
        let grip = self.grip;
        let lab = cx.entity();
        Some(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let inset = px(TIMELINE_INSET);
                    let track = Track {
                        left: bounds.origin.x + inset,
                        width: (bounds.size.width - inset * 2.0).max(px(1.)),
                    };
                    window.on_mouse_event({
                        let lab = lab.clone();
                        move |event: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                // The picture above is not what was pressed.
                                cx.stop_propagation();
                                lab.update(cx, |this, cx| {
                                    this.preview_focus.focus(window, cx);
                                    this.grab_timeline(event.position.x, track, cx)
                                });
                            }
                        }
                    });
                    // The pointer is followed wherever it goes in the window while it
                    // holds on.
                    if grip.is_some() {
                        window.on_mouse_event({
                            let lab = lab.clone();
                            move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Bubble {
                                    cx.stop_propagation();
                                    lab.update(cx, |this, cx| {
                                        // A quick click is over before this listens for
                                        // its end.
                                        if event.pressed_button != Some(MouseButton::Left) {
                                            this.grip = None;
                                            cx.notify();
                                            return;
                                        }
                                        this.drag_timeline(event.position.x, track, cx)
                                    });
                                }
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                cx.stop_propagation();
                                lab.update(cx, |this, cx| {
                                    this.grip = None;
                                    cx.notify();
                                });
                            }
                        });
                    }
                },
            )
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(px(TIMELINE_HEIGHT)),
        )
    }

    /// A row for each point that a number goes through, under the number's own.
    fn render_points(&self, index: usize, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some((param, Control::Slider { between, .. })) = self.params.get(index) else {
            return Vec::new();
        };
        let ParamKind::Number {
            between: points,
            min,
            max,
            ..
        } = &param.kind
        else {
            return Vec::new();
        };
        let near = self.frame_seconds() / 2.0;
        let id = |name: &str, at: usize| SharedString::from(format!("{name}-{index}-{at}"));
        between
            .iter()
            .zip(points)
            .enumerate()
            .map(|(at, (slider, point))| {
                let point = *point;
                let time = self.time_of(point);
                let place = match time {
                    Some(time) => format!("{time:.2} s"),
                    None => shader::percent(point.at),
                };
                div()
                    .h(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().w(px(120.)).flex_none().flex().justify_end().child(
                            Button::new(id("point", at))
                                .label(place)
                                .ghost()
                                .xsmall()
                                // Where the video is while it plays is not known here.
                                .selected(
                                    self.paused
                                        && time.is_some_and(|time| {
                                            (time - self.position).abs() < near
                                        }),
                                )
                                .disabled(time.is_none())
                                .tooltip("Go to this point")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.go_to_point(point, cx)),
                                ),
                        ),
                    )
                    .child(div().flex_1().child(Slider::new(slider)))
                    .child(
                        div()
                            .w(px(52.))
                            .flex_none()
                            .flex()
                            .gap_1()
                            .when(time.is_some(), |this| {
                                this.child(
                                    Button::new(id("move-point", at))
                                        .label("⇥")
                                        .ghost()
                                        .xsmall()
                                        .tooltip("Move this point to the playhead")
                                        .on_click(cx.listener(move |this, _, _, _| {
                                            this.renderer.send(Command::Now(Ask::MovePoint {
                                                param: index,
                                                point: at,
                                            }));
                                        })),
                                )
                            })
                            .child(
                                Button::new(id("remove-point", at))
                                    .label("×")
                                    .ghost()
                                    .xsmall()
                                    .tooltip("Remove this point")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.remove_point(index, at, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .min_w(px(64.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(shader::number_text(point.value, *min, *max)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The transition that is selected in the strip, as the newest version of the sequence has
    /// it.
    fn selected_change(&self) -> Option<(usize, &sequence::Change)> {
        let Some(Spot::Change(index)) = self.spot else {
            return None;
        };
        let clip = self.plan.as_ref()?.clips.get(index)?;
        Some((index, clip.change.as_ref()?))
    }

    /// The look that is selected, of a clip in the strip or of the whole sequence, with the
    /// shaders it comes to there.
    fn selected_look(&self) -> Option<(Spot, &[PassSource], &sequence::Look)> {
        let (spot, plan) = (self.spot?, self.plan.as_ref()?);
        let (passes, look) = match spot {
            Spot::Clip(index) => {
                let clip = plan.clips.get(index)?;
                (&clip.passes, &clip.look)
            }
            Spot::Whole => (&plan.passes, &plan.look),
            Spot::Change(_) => return None,
        };
        Some((spot, passes, look.as_ref()?))
    }

    /// The shader of the selected look whose sliders are shown.
    fn selected_pass(&self) -> Option<(Spot, &PassSource, &sequence::LookPass)> {
        let (spot, passes, look) = self.selected_look()?;
        let at = self.look_pass.min(look.passes.len().checked_sub(1)?);
        Some((spot, passes.get(at)?, look.passes.get(at)?))
    }

    fn target(&self) -> Option<Target<'_>> {
        if let Some((index, change)) = self.selected_change() {
            return Some(Target {
                spot: Spot::Change(index),
                prefix: String::new(),
                params: shader::transition_params(&change.source),
                values: &change.values,
            });
        }
        let (spot, pass, look) = self.selected_pass()?;
        let mut params = shader::parse_params(&pass.source).unwrap_or_default();
        shader::set_values(&mut params, &look.saved);
        Some(Target {
            spot,
            prefix: format!("{}.", look.key),
            params,
            values: &pass.values,
        })
    }

    /// Puts the sliders of what is selected in the strip under the text of the sequence.
    fn show_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sequence_open {
            return;
        }
        let params = self.target().map(|target| {
            let mut params = target.params;
            shader::set_values(&mut params, target.values);
            params
        });
        self.set_params(params.unwrap_or_default(), window, cx);
    }

    /// The sequence with a slider where it is now.
    fn param_text(&self, index: usize, cx: &App) -> Option<String> {
        let (param, _) = self.params.get(index)?;
        let target = self.target()?;
        let text = self.sequence_text(cx)?;
        let name = format!("{}{}", target.prefix, param.name);
        // What the shader's file or the look has goes without saying.
        let same = |own: &Param| own.name == param.name && own.kind == param.kind;
        if !edit::has(&text, target.spot, &name) && target.params.iter().any(same) {
            return Some(text);
        }
        Some(edit::put(&text, target.spot, &name, &param.kind.text()))
    }

    /// Shows the sequence with a slider where it is now. The text is left as it is until the
    /// slider is let go of.
    fn show_param(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.layout_id != self.sequence_id {
            self.param_waiting = Some(index);
        } else if let Some(text) = self.param_text(index, cx) {
            self.show_sequence(&text, cx);
        }
    }

    /// The second picture of the shader whose sliders are shown, if it reads one.
    fn second(&self) -> Option<String> {
        if !self.sequence_open {
            return self.chain.get(self.pass)?.texture();
        }
        // That of a transition is the clip after it.
        let (_, pass, _) = self.selected_pass()?;
        shader::chosen_texture(&pass.source, &pass.values)
    }

    fn select_look_pass(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.look_pass = at;
        self.param_waiting = None;
        self.show_target(window, cx);
        cx.notify();
    }

    /// Has the selected look be as it is saved again.
    fn reset_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((spot, _, look)), Some(text)) = (self.selected_pass(), self.sequence_text(cx))
        else {
            return;
        };
        let text = edit::undress(&text, spot, &look.key);
        self.change_sequence(text, window, cx);
    }

    /// Follows a look that is dragged over the strip.
    fn drag_look(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let along = f64::from(position.x - bounds.origin.x) / f64::from(bounds.size.width);
        let clip = self
            .layout_now()
            .filter(|_| bounds.contains(&position))
            .and_then(|layout| layout.clip_at(along * f64::from(layout.frames())));
        if self.drop_clip != clip {
            self.drop_clip = clip;
            cx.notify();
        }
    }

    /// Gives a clip a look, or with `None` takes the one it has.
    fn dress_clip(
        &mut self,
        index: usize,
        look: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(layout), Some(text)) = (self.layout_now(), self.sequence_text(cx)) else {
            return;
        };
        // The clip is gone to if it is not on screen by itself already.
        let time = match self.paused {
            true => layout.middle(index),
            false => layout.time_at(index, Edge::Start),
        };
        let there = self.paused && layout.is_alone(index, self.position);
        self.spot = Some(Spot::Clip(index));
        self.look_pass = 0;
        self.strip_focus.focus(window, cx);
        let text = edit::dress(&text, Spot::Clip(index), look);
        self.change_sequence(text.clone(), window, cx);
        self.show_in_text(&text, Spot::Clip(index), cx);
        if !there {
            self.go_to(time);
        }
        self.show_target(window, cx);
        cx.notify();
    }

    /// Gives the whole sequence a look, or with `None` takes the one it has.
    fn dress_whole(&mut self, look: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(_), Some(text)) = (self.layout_now(), self.sequence_text(cx)) else {
            return;
        };
        self.spot = look.map(|_| Spot::Whole);
        self.look_pass = 0;
        self.strip_focus.focus(window, cx);
        let text = edit::dress(&text, Spot::Whole, look);
        self.change_sequence(text.clone(), window, cx);
        self.show_in_text(&text, Spot::Whole, cx);
        self.show_target(window, cx);
        cx.notify();
    }

    /// Selects the look of the whole sequence, for its sliders.
    fn select_whole(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.strip_focus.focus(window, cx);
        if self.whole_look.is_none() {
            return;
        }
        if self.spot != Some(Spot::Whole) {
            self.look_pass = 0;
        }
        self.spot = Some(Spot::Whole);
        if let Some(text) = self.sequence_text(cx) {
            self.show_in_text(&text, Spot::Whole, cx);
        }
        self.show_target(window, cx);
        cx.notify();
    }

    fn clear_strip(&mut self) {
        self.layout = None;
        self.labels.clear();
        self.whole_look = None;
        self.spot = None;
        self.look_pass = 0;
        self.hold = None;
        self.drop_gap = None;
        self.drop_clip = None;
        self.param_waiting = None;
        self.position = 0.0;
        self.strip_edits.clear();
        self.strip_undone.clear();
    }

    /// Where the clips are, if that is known of the newest version of the sequence.
    fn layout_now(&self) -> Option<&Layout> {
        self.layout
            .as_ref()
            .filter(|_| self.layout_id == self.sequence_id)
    }

    /// The text of the sequence in the preview, saved or not.
    fn sequence_text(&self, cx: &App) -> Option<String> {
        let path = self.sequence.as_ref()?;
        match self.sequence_open {
            true => Some(self.editor.read(cx).value().to_string()),
            false => std::fs::read_to_string(path).ok(),
        }
    }

    /// Changes the text of the sequence from the strip, as one step to undo.
    fn change_sequence(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = self.sequence_text(cx) else {
            return;
        };
        if before == text {
            // The preview may have been shown something else on the way here.
            self.show_sequence(&text, cx);
            return;
        }
        if !self.sequence_open {
            self.strip_edits.push((before.clone(), text.clone()));
            self.strip_undone.clear();
        }
        self.put_sequence(&before, text, window, cx);
    }

    fn put_sequence(
        &mut self,
        before: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sequence_open {
            // Only what differs, so that the rest of the text stays where it is in view.
            let (range, new) = difference(before, &text);
            self.replace_in_source(range, new.to_string(), window, cx);
        } else if let Some(path) = &self.sequence
            && std::fs::write(path, &text).is_ok()
        {
            self.show_sequence(&text, cx);
        }
        cx.notify();
    }

    /// Takes back the last change to the sequence, or makes it again.
    fn step_history(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.hold = None;
        if self.sequence_open {
            let editor = self.editor.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| match back {
                true => editor.dispatch_action(&Undo, window, cx),
                false => editor.dispatch_action(&Redo, window, cx),
            });
            return;
        }
        let edit = match back {
            true => self.strip_edits.pop(),
            false => self.strip_undone.pop(),
        };
        let (Some((before, after)), Some(now)) = (edit, self.sequence_text(cx)) else {
            return;
        };
        let (from, to, other) = match back {
            true => (&after, &before, &mut self.strip_undone),
            false => (&before, &after, &mut self.strip_edits),
        };
        // The file was changed elsewhere since, and that is not to be lost.
        if *from != now {
            return;
        }
        other.push((before.clone(), after.clone()));
        self.put_sequence(&now, to.clone(), window, cx);
    }

    /// Takes hold of the clip under the pointer, or of its edge.
    fn grab_clip(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.strip_focus.focus(window, cx);
        self.hold = None;
        let before = self.spot.take();
        if let (Some(layout), Some(text)) = (self.layout_now().cloned(), self.sequence_text(cx)) {
            let in_frames = f64::from(layout.frames()) / f64::from(bounds.size.width.max(px(1.)));
            let at = f64::from(position.x - bounds.origin.x) * in_frames;
            if let Some((spot, edge)) = layout.at(at, f64::from(GRIP_REACH) * in_frames) {
                self.spot = Some(spot);
                self.go_to(match spot {
                    Spot::Clip(index) => layout.time_at(index, edge.unwrap_or(Edge::Start)),
                    Spot::Change(index) => layout.halfway(index),
                    Spot::Whole => self.position,
                });
                self.show_in_text(&text, spot, cx);
                self.hold = Some(Hold {
                    spot,
                    edge,
                    text,
                    layout,
                    bounds,
                    grabbed_at: position,
                    gap: None,
                    trimmed: None,
                    waiting: None,
                });
            }
        }
        if self.spot != before {
            self.look_pass = 0;
        }
        self.show_target(window, cx);
        cx.notify();
    }

    /// Puts the cursor of the editor at the section of a clip or of a transition.
    fn show_in_text(&self, text: &str, spot: Spot, cx: &mut Context<Self>) {
        if self.sequence_open
            && let Some(offset) = edit::place(text, spot)
        {
            // Not `set_cursor_position`, which gives the editor the focus: its cursor would go on
            // blinking once that is taken back.
            self.editor.update(cx, |editor, cx| {
                editor.set_selected_range(offset..offset, cx);
            });
        }
    }

    fn go_to(&mut self, time: f64) {
        self.position = time;
        self.renderer.send(Command::Seek(time));
    }

    /// Follows the pointer with the clip that is held.
    fn drag_clip(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(hold) = &mut self.hold else {
            return;
        };
        if hold.edge.is_some() {
            self.pull_edge(position.x, cx);
            return;
        }
        // A transition is between the clips it is between.
        if !matches!(hold.spot, Spot::Clip(_)) {
            return;
        }
        let pulled = f32::from(position.x - hold.grabbed_at.x).abs();
        if hold.gap.is_none() && pulled < PULL {
            return;
        }
        let along = f64::from(position.x - hold.bounds.origin.x)
            / f64::from(hold.bounds.size.width.max(px(1.)));
        let gap = hold.layout.gap(along * f64::from(hold.layout.frames()));
        if hold.gap != Some(gap) {
            hold.gap = Some(gap);
            cx.notify();
        }
    }

    /// Moves the held edge to the pointer and shows the frame there. The text is left as it is
    /// until the edge is let go of.
    fn pull_edge(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let busy = self.layout_id != self.sequence_id;
        let Some(hold) = &mut self.hold else {
            return;
        };
        if busy {
            hold.waiting = Some(x);
            return;
        }
        let Some((text, time)) = hold.pulled(x) else {
            return;
        };
        if hold.trimmed.as_ref().unwrap_or(&hold.text) == &text {
            return;
        }
        hold.trimmed = Some(text.clone());
        self.show_sequence(&text, cx);
        self.go_to(time);
        cx.notify();
    }

    /// Writes down what became of the clip that is held.
    fn release_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hold) = self.hold.take() else {
            return;
        };
        cx.notify();
        // Another version came from elsewhere in the meantime, and is not to be lost.
        if self.sequence_text(cx).as_ref() != Some(&hold.text) {
            return;
        }
        if hold.edge.is_some() {
            let last = hold.waiting.and_then(|x| hold.pulled(x));
            if let Some((_, time)) = last {
                self.go_to(time);
            }
            if let Some(text) = last.map(|(text, _)| text).or(hold.trimmed) {
                self.change_sequence(text, window, cx);
            }
        } else if let (Spot::Clip(index), Some(gap)) = (hold.spot, hold.gap)
            && edit::landing(index, gap) != index
        {
            self.spot = Some(Spot::Clip(edit::landing(index, gap)));
            self.change_sequence(edit::shift(&hold.text, index, gap), window, cx);
        }
    }

    /// Cuts the clip that is on screen in two, before the frame at a time.
    fn cut_clip(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(layout), Some(text)) = (self.layout_now(), self.sequence_text(cx)) else {
            return;
        };
        let Some((index, pieces)) = layout.cut(time) else {
            let during = layout.is_during_change(time);
            self.tell_note(
                match during {
                    true => "A transition cannot be cut",
                    false => "There is a cut here already",
                },
                cx,
            );
            return;
        };
        let second = Spot::Clip(index + 1);
        let text = edit::split(&text, index, pieces);
        self.hold = None;
        self.spot = Some(second);
        self.strip_focus.focus(window, cx);
        self.change_sequence(text.clone(), window, cx);
        self.show_in_text(&text, second, cx);
    }

    fn tell_note(&mut self, note: &'static str, cx: &mut Context<Self>) {
        self.note = Some(note);
        self.note_over = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTE_TIME).await;
            this.update(cx, |this, cx| {
                this.note = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn remove_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout_now().is_some()
            && let (Some(spot), Some(text)) = (self.spot.take(), self.sequence_text(cx))
        {
            self.hold = None;
            let text = match spot {
                Spot::Clip(index) => edit::remove(&text, index),
                Spot::Change(index) => edit::join(&text, index),
                Spot::Whole => edit::dress(&text, Spot::Whole, None),
            };
            self.change_sequence(text, window, cx);
            self.show_target(window, cx);
        }
    }

    /// Follows files that are dragged over the strip.
    fn drag_files(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let gap = bounds.contains(&position).then(|| {
            let along = f64::from(position.x - bounds.origin.x) / f64::from(bounds.size.width);
            match self.layout_now() {
                Some(layout) => Some(layout.gap(along * f64::from(layout.frames()))),
                // One without clips has no layout, and one with errors has none that holds.
                None => (edit::clips(&self.sequence_text(cx)?) == 0).then_some(0),
            }
        });
        let gap = gap.flatten();
        if self.drop_gap != gap {
            self.drop_gap = gap;
            cx.notify();
        }
    }

    /// Puts files in the sequence where they were dropped.
    fn drop_files(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let (Some(gap), Some(mut text)) = (self.drop_gap.take(), self.sequence_text(cx)) else {
            return;
        };
        let paths = paths.iter().filter(|path| render::is_asset(path));
        for (index, path) in paths.enumerate() {
            let name = sequence::clip_name(path, &self.library);
            text = edit::insert(&text, gap + index, &name);
            self.spot = Some(Spot::Clip(gap + index));
        }
        self.strip_focus.focus(window, cx);
        self.change_sequence(text, window, cx);
    }

    /// Follows a shader that is dragged over the strip to be a transition.
    fn drag_change(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let along = f64::from(position.x - bounds.origin.x) / f64::from(bounds.size.width);
        let gap = self
            .layout_now()
            .filter(|_| bounds.contains(&position))
            .and_then(|layout| layout.joint(along * f64::from(layout.frames())));
        if self.drop_gap != gap {
            self.drop_gap = gap;
            cx.notify();
        }
    }

    /// Has a shader lead from one clip to the next where it was dropped.
    fn drop_change(&mut self, drag: &ChangeDrag, window: &mut Window, cx: &mut Context<Self>) {
        let gap = self.drop_gap.take();
        cx.notify();
        let (Some(gap), Some(layout), Some(text)) =
            (gap, self.layout_now(), self.sequence_text(cx))
        else {
            return;
        };
        let index = gap - 1;
        let seconds = layout.change_seconds(gap, drag.seconds);
        // One that is there already leaves its length to this one, if it is written down.
        let halfway = match edit::has(&text, Spot::Change(index), "seconds") {
            true => layout.halfway(index),
            false => layout.with_change(index, seconds).halfway(index),
        };
        let text = edit::lead(&text, gap, &drag.name, seconds);
        self.spot = Some(Spot::Change(index));
        self.strip_focus.focus(window, cx);
        self.change_sequence(text.clone(), window, cx);
        self.show_in_text(&text, Spot::Change(index), cx);
        self.go_to(halfway);
    }

    /// The clips of the sequence, under the timeline and as long as it.
    fn render_strip(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        self.sequence.as_ref()?;
        let theme = cx.theme();
        let places = self
            .layout
            .as_ref()
            .map_or(&[][..], |layout| &layout.places);
        // While an edge is held the scale stays, and what is on its other side stays put.
        let trimming = self.hold.as_ref().filter(|hold| hold.edge.is_some());
        let frames = trimming
            .map(|hold| &hold.layout)
            .or(self.layout.as_ref())
            .map_or(1, Layout::frames) as f32;
        let moved = trimming
            .and_then(|hold| {
                let then = &hold.layout.places;
                match (hold.spot, hold.edge?) {
                    (Spot::Clip(index), Edge::Start) => {
                        Some(then.get(index)?.frames as f32 - places.get(index)?.frames as f32)
                    }
                    (Spot::Change(index), Edge::End) => {
                        let (then, now) = (then.get(index + 1)?, places.get(index + 1)?);
                        Some(then.start as f32 - now.start as f32)
                    }
                    _ => None,
                }
            })
            .unwrap_or(0.0);
        let along = |frame: f32| relative((frame + moved) / frames);
        let part = |of: u32, all: u32| relative(of as f32 / all.max(1) as f32);

        let clips = places.iter().zip(&self.labels).enumerate();
        let clips = clips
            .map(|(index, (place, label))| {
                let selected = self.spot == Some(Spot::Clip(index));
                let before = index.checked_sub(1).map_or(0, |at| places[at].overlap);
                let held = self.hold.as_ref().is_some_and(|hold| {
                    hold.spot == Spot::Clip(index) && (hold.gap.is_some() || hold.trimmed.is_some())
                });
                let length = match (held, place.whole) {
                    (true, Some(_)) => {
                        format!("{:.2}–{:.2} s", place.from, place.from + place.seconds)
                    }
                    _ => match &label.look {
                        Some(look) => format!("{:.2} s · {look}", place.seconds),
                        None => format!("{:.2} s", place.seconds),
                    },
                };
                // Where a look would go is marked as what is selected is.
                let selected = match self.drop_clip {
                    Some(clip) => clip == index,
                    None => selected,
                };
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(along(place.start as f32))
                    .w(relative(place.frames as f32 / frames))
                    .child(
                        div()
                            .size_full()
                            .relative()
                            .overflow_hidden()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if selected {
                                theme.ring
                            } else {
                                theme.background
                            })
                            .bg(if selected {
                                theme.secondary_active
                            } else {
                                theme.secondary
                            })
                            .when(
                                held && self.hold.as_ref().is_some_and(|h| h.gap.is_some()),
                                |this| this.opacity(0.5),
                            )
                            // The name is where only this clip is on screen.
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(part(before, place.frames))
                                    .right(part(place.overlap, place.frames))
                                    .px(px(7.))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .justify_center()
                                    .text_xs()
                                    .child(div().truncate().child(label.name.clone()))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(length),
                                    ),
                            ),
                    )
            })
            .collect::<Vec<_>>();

        let layout = self.layout.as_ref();
        let range = |spot: Spot| match spot {
            Spot::Clip(index) => layout?.own(index),
            Spot::Change(index) => layout?.change(index),
            Spot::Whole => None,
        };
        let changes = self
            .labels
            .iter()
            .enumerate()
            .filter_map(|(index, label)| {
                let spot = Spot::Change(index);
                let (start, end) = range(spot)?;
                let selected = self.spot == Some(spot);
                let name = label.change.clone().unwrap_or_default();
                let seconds = f64::from(end - start) / f64::from(layout?.rate);
                let tip = format!("{name}, {seconds:.2} s");
                let pulled = trimming.is_some_and(|hold| hold.spot == spot);
                let shown = match pulled {
                    true => format!("{seconds:.2} s"),
                    false => name,
                };
                Some(
                    div()
                        .id(("change", index))
                        .absolute()
                        .top_0()
                        .h_full()
                        .left(along(start as f32))
                        .w(relative((end - start) as f32 / frames))
                        .rounded(px(4.))
                        .overflow_hidden()
                        .flex()
                        // Under the button that takes it out.
                        .items_end()
                        .justify_center()
                        .pb(px(2.))
                        .border_1()
                        .border_color(match selected {
                            true => theme.ring,
                            false => gpui::transparent_black(),
                        })
                        .bg(theme.blue.opacity(if selected { 0.55 } else { 0.35 }))
                        .cursor_pointer()
                        .text_xs()
                        .child(div().truncate().px(px(2.)).child(shown))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                        }),
                )
            })
            .collect::<Vec<_>>();

        // Over everything, to show what can be pulled.
        let light = theme.foreground.opacity(0.35);
        let edges = (0..places.len())
            .flat_map(|index| [Spot::Clip(index), Spot::Change(index)])
            .filter_map(range)
            .flat_map(|(start, end)| [(start, 0.0), (end, -GRIP_REACH)])
            .enumerate()
            .map(|(id, (frame, shift))| {
                div()
                    .id(("edge", id))
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(along(frame as f32))
                    .ml(px(shift))
                    .w(px(GRIP_REACH))
                    .rounded(px(3.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(move |style| style.bg(light))
            })
            .collect::<Vec<_>>();

        let remove = self
            .spot
            .filter(|_| self.hold.is_none())
            .and_then(|spot| Some((spot, range(spot)?)))
            .map(|(spot, (_, end))| {
                div()
                    .absolute()
                    .top(px(1.))
                    .left(along(end as f32))
                    .ml(px(-28.))
                    // It can be over the name of a short clip.
                    .rounded(px(4.))
                    .bg(theme.secondary_active)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("remove-clip")
                            .label("×")
                            .ghost()
                            .xsmall()
                            .tooltip(match spot {
                                Spot::Clip(_) => "Take the clip out",
                                _ => "Take the transition out",
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.remove_clip(window, cx);
                            })),
                    )
            });

        let gap = self
            .drop_gap
            .or_else(|| {
                let hold = self.hold.as_ref()?;
                let Spot::Clip(index) = hold.spot else {
                    return None;
                };
                hold.gap.filter(|gap| edit::landing(index, *gap) != index)
            })
            .map(|gap| {
                let at = self
                    .layout
                    .as_ref()
                    .map_or(0.0, |layout| layout.gap_at(gap));
                div()
                    .absolute()
                    .top(px(-3.))
                    .bottom(px(-3.))
                    .left(along(at as f32))
                    .ml(px(-1.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(theme.foreground)
            });

        // What is shown of a version with an error is an earlier one, which cannot be changed.
        let stale = self.layout_now().is_none() && !self.problems.is_empty();
        let empty = places.is_empty();
        let cursor = self
            .hold
            .as_ref()
            .and_then(|hold| match (hold.edge, hold.gap) {
                (Some(_), _) => Some(CursorStyle::ResizeLeftRight),
                (None, Some(_)) => Some(CursorStyle::ClosedHand),
                (None, None) => None,
            });
        let lab = cx.entity();
        let pointer = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if let Some(cursor) = cursor {
                    window.set_window_cursor_style(cursor);
                }
                window.on_mouse_event({
                    let lab = lab.clone();
                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            cx.stop_propagation();
                            lab.update(cx, |this, cx| {
                                this.grab_clip(event.position, bounds, window, cx)
                            });
                        }
                    }
                });
                // The pointer is followed wherever it goes in the window while it holds on.
                window.on_mouse_event({
                    let lab = lab.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble && lab.read(cx).hold.is_some() {
                            cx.stop_propagation();
                            lab.update(cx, |this, cx| match event.pressed_button {
                                Some(MouseButton::Left) => this.drag_clip(event.position, cx),
                                _ => this.release_clip(window, cx),
                            });
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && lab.read(cx).hold.is_some() {
                        cx.stop_propagation();
                        lab.update(cx, |this, cx| this.release_clip(window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let clips = div()
            .id("clips")
            .relative()
            .flex_none()
            .h(px(STRIP_HEIGHT))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<AssetDrag>, _, cx| {
                    this.drag_files(event.event.position, event.bounds, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.drag_files(event.event.position, event.bounds, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ChangeDrag>, _, cx| {
                    this.drag_change(event.event.position, event.bounds, cx);
                }),
            )
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<LookDrag>, _, cx| {
                this.drag_look(event.event.position, event.bounds, cx);
            }))
            .on_drop(cx.listener(|this, drag: &LookDrag, window, cx| {
                if let Some(index) = this.drop_clip.take() {
                    this.dress_clip(index, Some(&drag.look), window, cx);
                }
            }))
            .on_drop(cx.listener(|this, drag: &ChangeDrag, window, cx| {
                this.drop_change(drag, window, cx);
            }))
            .on_drop(cx.listener(|this, drag: &AssetDrag, window, cx| {
                this.drop_files(std::slice::from_ref(&drag.path), window, cx);
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_files(paths.paths(), window, cx);
            }))
            .child(pointer)
            .child(
                div()
                    .absolute()
                    .size_full()
                    // A clip that is made longer than there is room for ends out of sight.
                    .when(trimming.is_some(), |this| this.overflow_hidden())
                    .when(stale, |this| this.opacity(0.4))
                    .when(!empty, |this| this.cursor(CursorStyle::OpenHand))
                    .children(clips)
                    .children(changes)
                    .children(edges)
                    .children(remove),
            )
            .when(empty, |this| {
                this.child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_dashed()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Drag assets here"),
                )
            })
            .children(gap);
        let whole = (!empty).then(|| self.render_whole(stale, cx));
        Some(
            div()
                .id("strip")
                .key_context("Strip")
                .track_focus(&self.strip_focus)
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .mx(px(12. + TIMELINE_INSET))
                .mb_3()
                .on_action(
                    cx.listener(|this, _: &RemoveClip, window, cx| this.remove_clip(window, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &UndoClip, window, cx| {
                        this.step_history(true, window, cx)
                    }),
                )
                .on_action(cx.listener(|this, _: &RedoClip, window, cx| {
                    this.step_history(false, window, cx)
                }))
                .child(clips)
                .children(whole),
        )
    }

    /// The look of the whole sequence, as long as the strip above it, or the place to drop one.
    fn render_whole(&self, stale: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let selected = self.spot == Some(Spot::Whole);
        let (ring, active) = (theme.ring, theme.secondary_active);
        let bar = div()
            .id("whole")
            .relative()
            .flex_none()
            .h(px(WHOLE_HEIGHT))
            .px(px(7.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .border_1()
            .text_xs()
            .when(stale, |this| this.opacity(0.4))
            .drag_over::<LookDrag>(move |style, _, _, _| style.border_color(ring).bg(active))
            .on_drop(cx.listener(|this, drag: &LookDrag, window, cx| {
                this.dress_whole(Some(&drag.look), window, cx);
            }));
        let Some(look) = self.whole_look.clone() else {
            return bar
                .border_dashed()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .truncate()
                        .child("Drag a look here for the whole sequence"),
                );
        };
        bar.border_color(if selected { ring } else { theme.background })
            .bg(if selected { active } else { theme.secondary })
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.select_whole(window, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{look} on the whole sequence")),
            )
            .when(selected, |this| {
                this.child(
                    Button::new("remove-whole")
                        .label("×")
                        .ghost()
                        .xsmall()
                        .tooltip("Take the look off")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.dress_whole(None, window, cx);
                        })),
                )
            })
    }

    /// Moves on to the next size an export can have.
    fn step_export_size(&mut self, cx: &mut Context<Self>) {
        const CHOICES: [Option<u32>; 5] = [None, Some(1080), Some(720), Some(480), Some(360)];
        let next = CHOICES
            .iter()
            .position(|size| *size == self.export_size)
            .map_or(0, |index| (index + 1) % CHOICES.len());
        self.export_size = CHOICES[next];
        cx.notify();
    }

    /// Moves on to the next length a video of an image can have.
    fn step_still_seconds(&mut self, cx: &mut Context<Self>) {
        const CHOICES: [u32; 5] = [2, 5, 10, 30, 60];
        let next = CHOICES
            .iter()
            .position(|seconds| *seconds == self.still_seconds)
            .map_or(0, |index| (index + 1) % CHOICES.len());
        self.still_seconds = CHOICES[next];
        self.renderer
            .send(Command::StillSeconds(self.still_seconds));
        cx.notify();
    }

    fn asset_is_video(&self) -> bool {
        self.asset_info
            .is_some_and(|info| info.video_frame_rate.is_some())
    }

    fn render_asset_side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = std::iter::once((None, "Test card".to_string()))
            .chain(
                self.assets()
                    .map(|path| (Some(path.clone()), self.library.asset_name(path))),
            )
            .enumerate()
            .map(|(index, (path, name))| {
                let selected = self.sequence.is_none() && self.asset == path;
                // Only the strip of a sequence takes one.
                let dragged = self
                    .sequence
                    .as_ref()
                    .and(path.clone())
                    .map(|path| AssetDrag {
                        path,
                        name: name.clone(),
                    });
                row(("asset", index), name, selected, cx)
                    .when_some(dragged, |row, dragged| {
                        row.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_asset(path.clone(), window, cx);
                    }))
            })
            .collect::<Vec<_>>();

        let sequences = self
            .library
            .sequences
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let selected = self.sequence.as_ref() == Some(path);
                let (name, path) = (self.library.sequence_name(path), path.clone());
                row(("sequence", index), name, selected, cx).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.open_sequence(path.clone(), window, cx);
                    },
                ))
            })
            .collect::<Vec<_>>();

        let status = match (&self.asset_error, &self.asset_info) {
            _ if self.sequence.is_some() && !self.problems.is_empty() => {
                match self.sequence_shown {
                    true => "Showing the last version that worked".to_string(),
                    false => "The sequence has errors".to_string(),
                }
            }
            (Some(error), _) => error.clone(),
            (None, Some(info)) => {
                let mut status = format!("{} × {}", info.width, info.height);
                status.push_str(&format!(" · {:.0}%", self.scale.0 * 100.0));
                // Short enough to be read whole beside the buttons of a video.
                match (info.video_frame_rate, self.frame_rate) {
                    (Some(video), 0) => status.push_str(&format!(" · {video:.0} fps")),
                    (Some(video), drawn) => {
                        status.push_str(&format!(" · {video:.0} fps, drawn at {drawn}"));
                    }
                    (None, 0) => {}
                    (None, drawn) => status.push_str(&format!(" · drawing {drawn} fps")),
                }
                status
            }
            (None, None) => String::new(),
        };
        // An export's outcome takes the status's place until the next one.
        let (status, failed) = match &self.export {
            _ if let Some(note) = self.note => (note.to_string(), false),
            Export::Idle => (
                status,
                self.asset_error.is_some() || !self.problems.is_empty(),
            ),
            Export::Running { video: false, .. } => ("Exporting…".to_string(), false),
            Export::Running { progress, .. } => {
                (format!("Exporting {:.0}%", progress * 100.0), false)
            }
            Export::Done(exported) => {
                let name = exported.path.file_name().unwrap_or_default();
                let mut status = format!("Saved {}", name.to_string_lossy());
                if let Some(note) = &exported.note {
                    status.push_str(&format!(" ({note})"));
                }
                (status, false)
            }
            Export::Failed(error) => (format!("Export failed: {error}"), true),
        };
        let exporting = matches!(self.export, Export::Running { .. });
        let exporting_video = matches!(self.export, Export::Running { video: true, .. });
        let exported = match &self.export {
            Export::Done(exported) => Some(exported.path.clone()),
            _ => None,
        };
        let export_size = match self.export_size {
            Some(size) => format!("{size}p"),
            None => "Full size".to_string(),
        };
        let export_size_tip = match self.asset_info {
            Some(info) => {
                let (width, height) =
                    render::export_size((info.width, info.height), self.export_size);
                format!("Exports are {width} × {height}. Click to change.")
            }
            None => "The size of exports. Click to change.".to_string(),
        };
        let seconds = |time: f64| format!("{time:.2}");
        let trim = match self.trim {
            (Some(start), Some(end)) => format!("{}–{} s", seconds(start), seconds(end)),
            (Some(start), None) => format!("from {} s", seconds(start)),
            (None, Some(end)) => format!("to {} s", seconds(end)),
            (None, None) => String::new(),
        };
        let trimmed = self.trim != (None, None);
        // Where a playing video is, its timeline shows. Telling it here as well would have
        // the window drawn again for every frame.
        let trim = match self.asset_info.and_then(|info| info.video_seconds) {
            Some(length) if self.paused || self.grip.is_some() => {
                let kept = if trimmed {
                    format!(" · kept {trim}")
                } else {
                    String::new()
                };
                format!("{} / {} s{kept}", seconds(self.position), seconds(length))
            }
            Some(_) if trimmed => format!("kept {trim}"),
            _ => trim,
        };

        // While the pointer is over the picture, what is under it takes the status's place:
        // where it is, its color as the shaders leave it, and its color in the asset.
        let readout = self.pixel.map(|pixel| {
            let color = |[red, green, blue]: [u8; 3]| {
                let hex = u32::from_be_bytes([0, red, green, blue]);
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .size(px(10.))
                            .rounded(px(2.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(gpui::rgb(hex)),
                    )
                    .child(format!("#{hex:06X}"))
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().flex_none().child(format!("{}, {}", pixel.x, pixel.y)))
                .child(color(pixel.shaded))
                .child(div().flex_none().child("asset"))
                .child(color(pixel.asset))
        });

        let timeline = self.render_timeline(cx);
        let strip = self.render_strip(cx);
        let renderer = self.renderer.clone();
        let preview_size = self.preview_size.clone();
        let preview_origin = self.preview_origin.clone();
        // The renderer draws in physical pixels, and only this element knows how many it has.
        let measure = canvas(
            move |bounds, window, _| {
                let scale = window.scale_factor();
                preview_origin.set(bounds.origin);
                let size = (
                    (f32::from(bounds.size.width) * scale).round() as u32,
                    (f32::from(bounds.size.height) * scale).round() as u32,
                );
                if preview_size.replace(size) != size {
                    renderer.send(Command::Resize(size.0, size.1));
                    renderer.send(Command::Timeline(Strip {
                        height: TIMELINE_HEIGHT * scale,
                        inset: TIMELINE_INSET * scale,
                        scale,
                    }));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        div()
            .size_full()
            .flex()
            .child(
                list("assets", cx)
                    .border_r_1()
                    .child(
                        header("Sequence", cx).child(
                            Button::new("new-sequence")
                                .label("New")
                                .ghost()
                                .xsmall()
                                .tooltip("Clips one after another, as one video")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.new_sequence(window, cx)
                                    }),
                                ),
                        ),
                    )
                    .children(sequences)
                    .child(
                        header("Asset", cx).child(
                            Button::new("open-asset")
                                .label("Open…")
                                .ghost()
                                .xsmall()
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.open_asset(window, cx)),
                                ),
                        ),
                    )
                    .children(rows),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .m_3()
                            .child(measure)
                            .child(self.native_view.clone())
                            // The view would take the pointer for itself. This takes it first.
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full()
                                    .id("preview")
                                    .occlude()
                                    .key_context("Preview")
                                    .track_focus(&self.preview_focus)
                                    // A key that steps through a video leaves the pointer
                                    // where it is.
                                    .hover_listener_mode(
                                        HoverListenerMode::InputModalityIndependent,
                                    )
                                    .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                                        if !*hovered {
                                            this.renderer.send(Command::PointerLeft);
                                        }
                                    }))
                                    .on_mouse_move(cx.listener(
                                        |this, event: &MouseMoveEvent, window, _| {
                                            let down =
                                                event.pressed_button == Some(MouseButton::Left);
                                            this.point(event.position, down, window);
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                            this.preview_focus.focus(window, cx);
                                            this.point(event.position, true, window);
                                        }),
                                    )
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, event: &MouseUpEvent, window, _| {
                                            this.point(event.position, false, window);
                                        }),
                                    )
                                    .on_scroll(cx.listener(
                                        |this, event: &ScrollEvent, window, _| {
                                            let delta = event.delta.pixel_delta(px(20.));
                                            // A notch of a wheel is about a fifth larger.
                                            let factor = (f32::from(delta.y) * 0.01).exp();
                                            this.zoom(
                                                factor.clamp(0.5, 2.0),
                                                event.position,
                                                window,
                                            );
                                        },
                                    ))
                                    .on_pinch(cx.listener(
                                        |this, event: &PinchEvent, window, _| {
                                            this.zoom(1.0 + event.delta, event.position, window);
                                        },
                                    )),
                            )
                            .children(timeline),
                    )
                    .children(strip)
                    .child(
                        div()
                            .h(px(36.))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(
                                Button::new("pause")
                                    .label(if self.paused { "Play" } else { "Pause" })
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_pause(cx))),
                            )
                            .child(
                                Button::new("restart")
                                    .label("Restart")
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.renderer.send(Command::Restart);
                                    })),
                            )
                            .child(
                                Button::new("original")
                                    .label("Original")
                                    .ghost()
                                    .xsmall()
                                    .selected(self.original)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_original(cx)),
                                    ),
                            )
                            .child(
                                Button::new("split")
                                    .label("Split")
                                    .ghost()
                                    .xsmall()
                                    .selected(self.split)
                                    .tooltip(
                                        "The asset as it is on the left of a line. Drag the line.",
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_split(cx))),
                            )
                            .when(
                                // A sequence is silent.
                                self.sequence.is_none()
                                    && self
                                        .asset_info
                                        .is_some_and(|info| info.video_seconds.is_some()),
                                |row| {
                                    row.child(
                                        Button::new("sound")
                                            .label("Sound")
                                            .ghost()
                                            .xsmall()
                                            .selected(!self.muted)
                                            .tooltip("Play the video's sound with the picture.")
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.toggle_sound(cx)),
                                            ),
                                    )
                                },
                            )
                            .when(self.sequence.is_some(), |row| {
                                row.child(
                                    Button::new("cut-clip")
                                        .label("Cut")
                                        .ghost()
                                        .xsmall()
                                        .tooltip("Cut the clip in two at the frame on screen (C)")
                                        .on_click(cx.listener(|this, _, _, _| {
                                            this.renderer.send(Command::Now(Ask::Cut));
                                        })),
                                )
                            })
                            .child(
                                Button::new("zoom-to-fit")
                                    .label("Fit")
                                    .ghost()
                                    .xsmall()
                                    .selected(self.scale.1)
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.renderer.send(Command::Scale(None));
                                    })),
                            )
                            .child(
                                Button::new("zoom-to-actual-size")
                                    .label("1:1")
                                    .ghost()
                                    .xsmall()
                                    .selected(!self.scale.1 && self.scale.0 == 1.0)
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.renderer.send(Command::Scale(Some(1.0)));
                                    })),
                            )
                            .child(div().flex_1())
                            .when_some(exported, |this, path| {
                                this.child(
                                    Button::new("reveal-export")
                                        .label("Reveal")
                                        .ghost()
                                        .xsmall()
                                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                                )
                            })
                            .child(match readout {
                                Some(readout) => readout.into_any_element(),
                                None => div()
                                    .text_xs()
                                    .text_color(if failed {
                                        theme.danger
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .truncate()
                                    .child(status)
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        div()
                            .h(px(32.))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .pr_1()
                                    .child("Export"),
                            )
                            .child(
                                Button::new("export-frame")
                                    .label("PNG")
                                    .ghost()
                                    .xsmall()
                                    .disabled(exporting)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.export(Kind::Png, cx)),
                                    ),
                            )
                            .when(!exporting_video, |this| {
                                this.child(
                                    Button::new("export-video")
                                        .label("MP4")
                                        .ghost()
                                        .xsmall()
                                        .disabled(exporting)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.export(Kind::Mp4, cx)
                                            }),
                                        ),
                                )
                                .child(
                                    Button::new("export-gif")
                                        .label("GIF")
                                        .ghost()
                                        .xsmall()
                                        .disabled(exporting)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.export(Kind::Gif, cx)
                                            }),
                                        ),
                                )
                            })
                            .when(exporting_video, |this| {
                                this.child(
                                    Button::new("cancel-export")
                                        .label("Cancel")
                                        .ghost()
                                        .xsmall()
                                        .on_click(cx.listener(|this, _, _, _| {
                                            this.renderer.cancel_export();
                                        })),
                                )
                            })
                            .child(
                                Button::new("export-size")
                                    .label(export_size)
                                    .ghost()
                                    .xsmall()
                                    .disabled(exporting)
                                    .tooltip(export_size_tip)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.step_export_size(cx)),
                                    ),
                            )
                            .when(self.asset_is_video(), |this| {
                                this.child(
                                    Button::new("trim-start")
                                        .label("In")
                                        .ghost()
                                        .xsmall()
                                        .disabled(exporting)
                                        .selected(self.trim.0.is_some())
                                        .tooltip("Start the video at the frame on screen.")
                                        .on_click(cx.listener(|this, _, _, _| {
                                            this.renderer.send(Command::Trim(Trim::Start));
                                        })),
                                )
                                .child(
                                    Button::new("trim-end")
                                        .label("Out")
                                        .ghost()
                                        .xsmall()
                                        .disabled(exporting)
                                        .selected(self.trim.1.is_some())
                                        .tooltip("End the video with the frame on screen.")
                                        .on_click(cx.listener(|this, _, _, _| {
                                            this.renderer.send(Command::Trim(Trim::End));
                                        })),
                                )
                                .when(trimmed, |this| {
                                    this.child(
                                        Button::new("trim-clear")
                                            .label("Whole")
                                            .ghost()
                                            .xsmall()
                                            .disabled(exporting)
                                            .tooltip("Keep the whole video.")
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.renderer.send(Command::Trim(Trim::Clear));
                                            })),
                                    )
                                })
                            })
                            .when(!self.asset_is_video(), |this| {
                                this.child(
                                    Button::new("still-seconds")
                                        .label(format!("{} s", self.still_seconds))
                                        .ghost()
                                        .xsmall()
                                        .disabled(exporting)
                                        .tooltip(
                                            "How long the video of an image is. Click to change.",
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.step_still_seconds(cx)
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(trim),
                            ),
                    ),
            )
    }

    fn render_shader_side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let texture = self.render_texture(cx);
        let has_second = texture.is_some();
        // Only a video can be timed.
        let second_moves = self
            .second()
            .is_some_and(|name| render::is_video(Path::new(&name)));
        let rows = self
            .library
            .shaders
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let selected = self.shader.as_ref() == Some(path);
                let name = self.library.shader_name(path);
                // Only the strip of a sequence takes one.
                let change = self
                    .sequence
                    .as_ref()
                    .and_then(|_| {
                        let mut transitions = self.library.transitions.iter();
                        transitions.find(|(transition, _)| transition == path)
                    })
                    .map(|(_, seconds)| ChangeDrag {
                        name: name.clone(),
                        seconds: *seconds,
                    });
                // Any other goes on a clip.
                let look = (self.sequence.is_some() && change.is_none()).then(|| LookDrag {
                    look: sequence::shader_look(&name, &self.library),
                    name: name.clone(),
                });
                let (path, added) = (path.clone(), path.clone());
                row(("shader", index), name, selected, cx)
                    .when_some(look, |row, look| {
                        row.on_drag(look, |look, _, _, cx| cx.new(|_| look.clone()))
                            .tooltip(|window, cx| {
                                let tip = "Drag it onto a clip, or under the strip for the whole sequence";
                                gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                            })
                    })
                    .when_some(change, |row, change| {
                        row.on_drag(change, |change, _, _, cx| cx.new(|_| change.clone()))
                            .tooltip(|window, cx| {
                                let tip = "Drag it between two clips to lead from one to the other";
                                gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                            })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_shader(path.clone(), window, cx);
                    }))
                    .child(
                        Button::new(("add-pass", index))
                            .label("+")
                            .ghost()
                            .xsmall()
                            .tooltip("Add to the chain")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.add_pass(added.clone(), window, cx);
                            })),
                    )
            })
            .collect::<Vec<_>>();
        let looks = self
            .looks
            .iter()
            .enumerate()
            .map(|(index, look)| {
                // The open look stays marked while the chain has changes it lacks.
                let open = self.look.as_ref() == Some(&look.name);
                let active = self.look_is_active(look);
                let name = match open && !active {
                    true => format!("{} •", look.name),
                    false => look.name.clone(),
                };
                let drag = self.sequence.is_some().then(|| LookDrag {
                    name: look.name.clone(),
                    look: look.name.clone(),
                });
                row(("look", index), name, open || active, cx)
                    .when_some(drag, |row, look| {
                        row.on_drag(look, |look, _, _, cx| cx.new(|_| look.clone()))
                            .tooltip(|window, cx| {
                                let tip = "Drag it onto a clip, or under the strip for the whole sequence";
                                gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                            })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_look(index, window, cx);
                    }))
                    .child(
                        Button::new(("delete-look", index))
                            .label("×")
                            .ghost()
                            .xsmall()
                            .tooltip("Delete the look")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.delete_look(index, cx);
                            })),
                    )
            })
            .collect::<Vec<_>>();
        // A chain of one is the shader on its own, which the list below already shows.
        let passes = (self.chain.len() > 1)
            .then(|| {
                self.chain.iter().enumerate().map(|(index, pass)| {
                    let name = format!("{}. {}", index + 1, self.library.shader_name(&pass.path));
                    row(("pass", index), name, index == self.pass, cx)
                        .when(pass.off && index != self.pass, |this| {
                            this.text_color(theme.muted_foreground)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_pass(index, window, cx);
                        }))
                        .child(
                            Button::new(("toggle-pass", index))
                                .label(if pass.off { "○" } else { "●" })
                                .ghost()
                                .xsmall()
                                .tooltip(if pass.off { "Switch on" } else { "Switch off" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_pass(index, cx);
                                })),
                        )
                        .when(index > 0, |this| {
                            this.child(
                                Button::new(("move-pass", index))
                                    .label("↑")
                                    .ghost()
                                    .xsmall()
                                    .tooltip("Move earlier")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.move_pass_up(index, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new(("remove-pass", index))
                                .label("×")
                                .ghost()
                                .xsmall()
                                .tooltip("Remove from the chain")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.remove_pass(index, window, cx);
                                })),
                        )
                })
            })
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();

        let change_title = self
            .selected_change()
            .filter(|_| self.sequence_open)
            .and_then(|(index, change)| {
                let (from, to) = (self.labels.get(index)?, self.labels.get(index + 1)?);
                Some(format!(
                    "{}, from {} to {}",
                    change.shader, from.name, to.name
                ))
            });
        let look_title = self.render_look_title(cx);
        let has_playhead = self.span().is_some();
        let edited_look = self
            .looks
            .iter()
            .find(|look| self.look.as_ref() == Some(&look.name) && !self.look_is_active(look))
            .map(|look| look.name.clone());

        let (status, status_color) = match (&self.shader, &self.error, &self.chain_error) {
            (None, None, _) if self.sequence_open => {
                let clips = self.plan.as_ref().map_or(0, |plan| plan.clips.len());
                let seconds = self.asset_info.and_then(|info| info.video_seconds);
                let mut status = match clips {
                    1 => "1 clip".to_string(),
                    _ => format!("{clips} clips"),
                };
                // It is not known until the preview has opened them.
                if let Some(seconds) = seconds {
                    status.push_str(&format!(", {seconds:.2} s"));
                }
                (status, theme.success)
            }
            (None, Some(error), _) if self.sequence_open => (
                format!("Error on line {}", error.line.unwrap_or(1)),
                theme.danger,
            ),
            (None, ..) => ("No shader".to_string(), theme.muted_foreground),
            (Some(_), None, None) => ("Compiled".to_string(), theme.success),
            (Some(_), None, Some(name)) => (format!("Error in {name}"), theme.danger),
            (Some(_), Some(error), _) => (
                match error.line {
                    Some(line) => format!("Error on line {line}"),
                    None => "Error".to_string(),
                },
                theme.danger,
            ),
        };

        div()
            .size_full()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div().flex_1().min_h_0().child(
                            Editor::new(&self.editor)
                                .appearance(false)
                                .bordered(false)
                                .h_full(),
                        ),
                    )
                    .when_some(self.error.as_ref(), |this, error| {
                        this.child(
                            div()
                                .id("error")
                                .max_h(px(200.))
                                .overflow_y_scroll()
                                .p_3()
                                .border_t_1()
                                .border_color(theme.border)
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .text_color(theme.danger)
                                .children(
                                    error
                                        .message
                                        .lines()
                                        .map(|line| div().child(preformatted(line))),
                                ),
                        )
                    })
                    // A sequence with an error is not in the preview to be changed.
                    .when(
                        match self.sequence_open {
                            true => {
                                self.problems.is_empty()
                                    && (change_title.is_some() || look_title.is_some())
                            }
                            false => texture.is_some() || !self.params.is_empty(),
                        },
                        |this| {
                        this.child(
                            div()
                                .id("params")
                                .max_h(px(300.))
                                .overflow_y_scroll()
                                .flex_none()
                                .px_3()
                                .py_2()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_xs()
                                .when(!self.params.is_empty() && !self.sequence_open, |this| {
                                    this.child(self.render_presets(cx))
                                })
                                .when_some(change_title, |this, title| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .pb_1()
                                            .text_color(theme.muted_foreground)
                                            .child(title),
                                    )
                                })
                                .children(look_title)
                                .when(self.pass_has_own_values(), |this| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .pb_1()
                                            .text_color(theme.muted_foreground)
                                            .child("These values are the look's. The shader's file keeps its own."),
                                    )
                                })
                                .children(texture)
                                .children(self.params.iter().enumerate().filter(
                                    |(_, (param, _))| match param.name.as_str() {
                                        shader::OFFSET | shader::SPEED => second_moves,
                                        shader::FIT => has_second,
                                        _ => true,
                                    },
                                ).flat_map(
                                    |(index, (param, control))| {
                                        let row = div()
                                            .h(px(22.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .w(px(120.))
                                                    .flex_none()
                                                    .truncate()
                                                    .text_color(theme.muted_foreground)
                                                    .child(match param.name.as_str() {
                                                        shader::OFFSET => "starts after".into(),
                                                        shader::SPEED => "speed".into(),
                                                        shader::FIT => "scaled to".into(),
                                                        name => SharedString::from(name.to_string()),
                                                    }),
                                            )
                                            .child(match control {
                                                Control::Slider { start, end, .. } => {
                                                    let ParamKind::Number { to, .. } = &param.kind else {
                                                        unreachable!("a slider sets a number");
                                                    };
                                                    let slider = |slider| {
                                                        div().flex_1().child(Slider::new(slider))
                                                    };
                                                    div()
                                                        .flex_1()
                                                        .flex()
                                                        .items_center()
                                                        .gap_3()
                                                        .child(slider(start))
                                                        .when(to.is_some(), |this| {
                                                            this.child(slider(end))
                                                        })
                                                        // The sliders of the rest end where these do.
                                                        .child(div().w(px(52.)).flex_none().flex().gap_1().when(
                                                            !param.fixed,
                                                            |this| {
                                                                this.child(
                                                                    Button::new(("move", index))
                                                                        .label("→")
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .selected(to.is_some())
                                                                        .tooltip(match (self.sequence_open, self.spot) {
                                                                            (true, Some(Spot::Change(_))) => "Go from one value to another over the transition",
                                                                            (true, Some(Spot::Whole)) => "Go from one value to another over the sequence",
                                                                            (true, _) => "Go from one value to another over the clip",
                                                                            _ => "Go from one value to another over the video",
                                                                        })
                                                                        .on_click(cx.listener(
                                                                            move |this, _, window, cx| {
                                                                                this.toggle_moving(index, window, cx);
                                                                            },
                                                                        )),
                                                                )
                                                                .when(has_playhead, |this| {
                                                                    this.child(
                                                                        Button::new(("add-point", index))
                                                                            .label("+")
                                                                            .ghost()
                                                                            .xsmall()
                                                                            .tooltip("Add a point at the playhead")
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, _| {
                                                                                    this.renderer.send(Command::Now(
                                                                                        Ask::AddPoint(index),
                                                                                    ));
                                                                                },
                                                                            )),
                                                                    )
                                                                })
                                                            },
                                                        ))
                                                }
                                                Control::Fit => div().flex_1().flex().gap_1().children(
                                                    shader::Fit::ALL.into_iter().map(|fit| {
                                                        let kind = ParamKind::Fit(fit);
                                                        let shown = param.kind == kind;
                                                        Button::new(fit.text())
                                                            .label(fit.text())
                                                            .ghost()
                                                            .xsmall()
                                                            .selected(shown)
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    if this.set_kind(index, kind.clone(), cx) {
                                                                        this.write_param(index, window, cx);
                                                                    }
                                                                },
                                                            ))
                                                    }),
                                                ),
                                                Control::Color(picker) => div()
                                                    .flex_1()
                                                    .child(ColorPicker::new(picker).xsmall()),
                                                Control::Switch => div().flex_1().flex().child(
                                                    Switch::new(("toggle", index))
                                                        .small()
                                                        .checked(
                                                            param.kind == ParamKind::Toggle(true),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, on: &bool, window, cx| {
                                                                let kind = ParamKind::Toggle(*on);
                                                                if this.set_kind(index, kind, cx) {
                                                                    this.write_param(
                                                                        index, window, cx,
                                                                    );
                                                                }
                                                            },
                                                        )),
                                                ),
                                            })
                                            .child(
                                                div()
                                                    .min_w(px(64.))
                                                    .flex_none()
                                                    .flex()
                                                    .justify_end()
                                                    .font_family(theme.mono_font_family.clone())
                                                    // The buttons say it themselves.
                                                    .when(!matches!(control, Control::Fit), |this| {
                                                        this.child(param.kind.short_text())
                                                    }),
                                            );
                                        std::iter::once(row.into_any_element())
                                            .chain(self.render_points(index, cx))
                                            .collect::<Vec<_>>()
                                    },
                                )),
                        )
                    })
                    .child(
                        div()
                            .h(px(36.))
                            .px_3()
                            .flex()
                            .items_center()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .text_color(status_color)
                            .child(status),
                    ),
            )
            .child(
                list("shaders", cx)
                    .border_l_1()
                    .child(
                        header("Look", cx).child(
                            Button::new("save-look")
                                .label("Save")
                                .ghost()
                                .xsmall()
                                .tooltip(match &edited_look {
                                    Some(name) => format!("Save the changes to {name}"),
                                    None => "Save the chain and its values as a look".to_string(),
                                })
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.save_look(window, cx)),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .pb_1()
                            .child(Input::new(&self.look_name).xsmall()),
                    )
                    .children(looks)
                    .when(!passes.is_empty(), |this| {
                        this.child(header("Chain", cx)).children(passes)
                    })
                    .child(
                        header("Shader", cx).child(
                            Button::new("new-shader")
                                .label("New")
                                .ghost()
                                .xsmall()
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.new_shader(window, cx)),
                                ),
                        ),
                    )
                    .children(rows),
            )
    }
}

impl Render for Lab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Everything that changes what is open ends in a redraw, so this sees it all.
        self.remember_session(cx);
        let theme = cx.theme();
        div()
            .id("lab")
            .key_context("Lab")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .on_action(
                cx.listener(|this, _: &NextShader, window, cx| this.step_shader(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousShader, window, cx| {
                    this.step_shader(-1, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &NextAsset, window, cx| this.step_asset(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousAsset, window, cx| this.step_asset(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenAsset, window, cx| this.open_asset(window, cx)))
            .on_action(cx.listener(|this, _: &NewShader, window, cx| this.new_shader(window, cx)))
            .on_action(
                cx.listener(|this, _: &NewSequence, window, cx| this.new_sequence(window, cx)),
            )
            .on_action(cx.listener(|this, _: &TogglePause, _, cx| this.toggle_pause(cx)))
            .on_action(cx.listener(|this, _: &StepForward, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &StepBack, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &CutClip, _, _| {
                if this.sequence.is_some() {
                    this.renderer.send(Command::Now(Ask::Cut));
                }
            }))
            .on_action(cx.listener(|this, _: &Restart, _, _| {
                this.renderer.send(Command::Restart);
            }))
            .on_action(cx.listener(|this, _: &ToggleOriginal, _, cx| this.toggle_original(cx)))
            .on_action(cx.listener(|this, _: &ToggleSplit, _, cx| this.toggle_split(cx)))
            .on_action(cx.listener(|this, _: &ToggleSound, _, cx| this.toggle_sound(cx)))
            .on_action(cx.listener(|this, _: &ZoomToFit, _, _| {
                this.renderer.send(Command::Scale(None));
            }))
            .on_action(cx.listener(|this, _: &ZoomToActualSize, _, _| {
                this.renderer.send(Command::Scale(Some(1.0)));
            }))
            .on_action(cx.listener(|this, _: &ExportFrame, _, cx| this.export(Kind::Png, cx)))
            .on_action(cx.listener(|this, _: &ExportVideo, _, cx| this.export(Kind::Mp4, cx)))
            .on_action(cx.listener(|this, _: &ExportGif, _, cx| this.export(Kind::Gif, cx)))
            .on_action(cx.listener(|this, _: &TrimStart, _, _| {
                this.renderer.send(Command::Trim(Trim::Start));
            }))
            .on_action(cx.listener(|this, _: &TrimEnd, _, _| {
                this.renderer.send(Command::Trim(Trim::End));
            }))
            .on_action(cx.listener(|this, _: &TrimClear, _, _| {
                this.renderer.send(Command::Trim(Trim::Clear));
            }))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                this.write_unsaved(cx);
                this.session = session::format(&this.session_now());
                this.write_session();
                cx.quit();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_assets(paths.paths().to_vec(), window, cx);
            }))
            .child(
                h_resizable("sides")
                    .child(resizable_panel().child(self.render_asset_side(cx)))
                    .child(resizable_panel().child(self.render_shader_side(cx))),
            )
    }
}

impl Hold {
    /// The sequence with the held edge at `x`, and the time of the frame to show for it.
    fn pulled(&self, x: Pixels) -> Option<(String, f64)> {
        let edge = self.edge?;
        let seconds = f64::from(self.layout.frames()) / f64::from(self.layout.rate);
        let width = f64::from(self.bounds.size.width.max(px(1.)));
        let by = f64::from(x - self.grabbed_at.x) / width * seconds;
        let index = match self.spot {
            Spot::Clip(index) => index,
            Spot::Whole => return None,
            Spot::Change(index) => {
                return Some(match self.layout.stretch(index, edge, by) {
                    Some(seconds) => (
                        edit::stretch(&self.text, index, seconds),
                        self.layout.with_change(index, seconds).halfway(index),
                    ),
                    None => (self.text.clone(), self.layout.halfway(index)),
                });
            }
        };
        let Some(cut) = self.layout.trim(index, edge, by) else {
            return Some((self.text.clone(), self.layout.time_at(index, edge)));
        };
        let mut layout = self.layout.clone();
        layout.places[index].frames =
            ((cut.seconds * f64::from(layout.rate)).round() as u32).max(1);
        let rate = f64::from(layout.rate);
        let seconds = |layout: &Layout| f64::from(layout.places[index].frames) / rate;
        let (was, now) = (seconds(&self.layout), seconds(&layout));
        let text = edit::trim(&self.text, index, edge, cut);
        Some((
            edit::hold_points(&text, index, edge, was, now),
            layout.time_at(index, edge),
        ))
    }
}

/// The part of `before` that is something else in `after`, and what it is there.
fn difference<'a>(before: &str, after: &'a str) -> (std::ops::Range<usize>, &'a str) {
    let same = |pairs: &mut dyn Iterator<Item = (char, char)>| {
        pairs
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>()
    };
    let start = same(&mut before.chars().zip(after.chars()));
    let (old, new) = (&before[start..], &after[start..]);
    let end = same(&mut old.chars().rev().zip(new.chars().rev()));
    (start..before.len() - end, &new[..new.len() - end])
}

/// A parameter's color as the color picker takes it.
fn hsla(color: [u8; 3]) -> gpui::Hsla {
    gpui::Rgba {
        r: f32::from(color[0]) / 255.0,
        g: f32::from(color[1]) / 255.0,
        b: f32::from(color[2]) / 255.0,
        a: 1.0,
    }
    .into()
}

/// The item `step` places after `current` in `items`, wrapping around.
fn stepped<'a>(
    items: impl Iterator<Item = &'a PathBuf>,
    current: Option<&PathBuf>,
    step: isize,
) -> Option<PathBuf> {
    let items = items.collect::<Vec<_>>();
    if items.is_empty() {
        return None;
    }
    let index = match current.and_then(|current| items.iter().position(|item| *item == current)) {
        Some(index) => (index as isize + step).rem_euclid(items.len() as isize) as usize,
        None => 0,
    };
    Some(items[index].clone())
}

/// The line and UTF-16 column of a byte offset, which is how the editor addresses text.
fn position(source: &str, offset: usize) -> Position {
    let before = &source[..offset.min(source.len())];
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    Position::new(
        before.matches('\n').count() as u32,
        before[line_start..].encode_utf16().count() as u32,
    )
}

/// A line of compiler output with its indentation kept, which layout would otherwise collapse.
fn preformatted(line: &str) -> SharedString {
    if line.is_empty() {
        return "\u{a0}".into();
    }
    line.replace(' ', "\u{a0}").into()
}

fn list(id: &'static str, cx: &App) -> Stateful<gpui::Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .w(px(LIST_WIDTH))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_px()
        .pb_2()
        .border_color(theme.border)
        .bg(theme.sidebar)
}

fn header(title: &'static str, cx: &App) -> gpui::Div {
    div()
        .h(px(36.))
        .flex_none()
        .pl_3()
        .pr_1()
        .flex()
        .items_center()
        .justify_between()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(title)
}

fn row(
    id: impl Into<gpui::ElementId>,
    name: String,
    selected: bool,
    cx: &App,
) -> Stateful<gpui::Div> {
    let theme = cx.theme();
    let hover = theme.list_hover;
    div()
        .id(id)
        .mx_1()
        .pl_2()
        .pr_1()
        .h(px(26.))
        .flex_none()
        .flex()
        .items_center()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .when(selected, |this| {
            this.bg(theme.list_active)
                .text_color(theme.accent_foreground)
        })
        .when(!selected, |this| this.hover(move |style| style.bg(hover)))
        .child(div().flex_1().min_w_0().truncate().child(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_differs_is_replaced() {
        for (before, after, range, new) in [
            ("from = 1\nto = 4", "from = 2\nto = 4", 7..8, "2"),
            ("aa", "aaa", 2..2, "a"),
            ("aaa", "aa", 2..3, ""),
            ("é1", "è1", 0..2, "è"),
            ("same", "same", 4..4, ""),
        ] {
            assert_eq!(difference(before, after), (range, new), "{before}");
        }
    }
}
