//! The window: the asset in the preview on the left, the shader's code on the right.

use crate::{
    ink::{self, BLACK, Fader, LINE, LINE_HEIGHT, QUIET, SMALL_SIZE, TEXT, TEXT_SIZE, Word, small},
    library::{self, Library},
    originals::Originals,
    picker::{Choice, Picked, Picker},
    presets::{self, Preset},
    render::{self, Ask, AssetInfo, Command, Cue, Event, Exported, Pixel, Renderer, Strip, Trim},
    session::{self, Session},
    shader::{self, CompileError, Param, ParamKind},
    video::Range,
};
use anyhow::{Context as _, Result};
use gpui::{
    Anchor, AnyElement, App, Context, DispatchPhase, Entity, ExternalPaths, FocusHandle,
    Focusable as _, HoverListenerMode, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    NativeView, PathPromptOptions, PinchEvent, Pixels, Point, Rgba, ScrollEvent, SharedString,
    Subscription, Task, Window, actions, canvas, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Editor, EditorState, GutterStyle, Input, InputEvent, InputState, Position, TabSize},
    menu::{DropdownMenu as _, PopupMenuItem},
    resizable::{h_resizable, resizable_panel},
    slider::{SliderEvent, SliderState},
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
        UploadAsset,
        NewShader,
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
        Quit
    ]
);

/// How long the editor is left alone before its text is written to the shader's file.
const SAVE_DELAY: Duration = Duration::from_millis(400);
/// How long the status has something to say that is not about the asset.
const NOTE_TIME: Duration = Duration::from_secs(4);
/// The rows of a shader's controls, and the columns in them.
const ROW_HEIGHT: f32 = 28.0;
const NAME_WIDTH: f32 = 132.0;
const MARKS_WIDTH: f32 = 46.0;
const VALUE_WIDTH: f32 = 64.0;
const RESET_WIDTH: f32 = 42.0;
/// How tall the bar at the top of either side is, in points.
const BAR_HEIGHT: f32 = 76.0;

/// How near the pointer has to be to an end of the kept part to take hold of it.
const GRIP_REACH: f32 = 6.0;
/// How much of the bottom of the preview a video's timeline takes, in points.
const TIMELINE_HEIGHT: f32 = 48.0;
/// How far from the sides of the preview the timeline's line starts and ends.
const TIMELINE_INSET: f32 = 20.0;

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
    /// A slider each for a color's hue, saturation and lightness, which all go from 0 to 1.
    Color([Entity<SliderState>; 3]),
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
            (Self::Color(sliders), ParamKind::Color(color)) => {
                for (slider, value) in sliders.iter().zip(hsl(*color)) {
                    slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
                }
            }
            _ => {}
        }
    }
}

pub struct Lab {
    library: Library,
    /// `None` when there are no shaders, which shows the asset as it is.
    shader: Option<PathBuf>,
    /// `None` shows the test card.
    asset: Option<PathBuf>,
    shaders: Entity<Picker>,
    assets: Entity<Picker>,

    /// What is told in the place of the status for a while.
    note: Option<SharedString>,
    note_over: Option<Task<()>>,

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
    /// What the controls have changed was before.
    originals: Originals,
    /// Where the name of a preset to save is typed.
    preset_name: Entity<InputState>,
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
        let background = BLACK;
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

        let preset_name = cx.new(|cx| InputState::new(window, cx).placeholder("preset name"));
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
        let preview_focus = cx.focus_handle();
        // A space pauses what was picked, and a shader is there to be written.
        let assets = cx.new(|cx| {
            let choices = asset_choices(&library);
            Picker::new("asset", choices, preview_focus.clone(), window, cx)
        });
        let shaders = cx.new(|cx| {
            let choices = shader_choices(&library);
            let editor = editor.read(cx).focus_handle(cx);
            Picker::new("shader", choices, editor, window, cx)
        });
        let subscriptions = vec![
            cx.observe(&shaders, |_, _, cx| cx.notify()),
            cx.subscribe_in(&shaders, window, |this, _, event: &Picked, window, cx| {
                this.select_shader(event.0.clone(), window, cx);
            }),
            cx.observe(&assets, |_, _, cx| cx.notify()),
            cx.subscribe_in(&assets, window, |this, _, event: &Picked, _, cx| {
                this.select_asset(event.0.clone(), cx);
            }),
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
            shader: None,
            asset: None,
            shaders,
            assets,
            note: None,
            note_over: None,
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
            originals: Originals::load(root),
            preset_name,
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
            preview_focus,
            _watcher: watcher,
            _subscriptions: subscriptions,
        };
        this.restore(session::load(root), window, cx);
        this.session = session::format(&this.session_now());
        this.focus_handle.focus(window, cx);
        Ok(this)
    }

    /// Opens a shader in the editor and draws the asset through it.
    fn select_shader(
        &mut self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.write_unsaved(cx);
        let source = path
            .as_ref()
            .map(|path| std::fs::read_to_string(path).unwrap_or_default());
        self.on_disk = source.clone().unwrap_or_default();
        self.editor.update(cx, |editor, cx| {
            editor.set_value(self.on_disk.clone(), window, cx)
        });
        self.presets = path.as_deref().map(presets::load).unwrap_or_default();
        // The sliders of the last one go now: this one may not compile.
        self.params.clear();
        self._param_subscriptions.clear();
        self.error = None;
        self.shaders
            .update(cx, |shaders, cx| shaders.set_current(path.clone(), cx));
        self.shader = path;
        self.compile(source, true);
        cx.notify();
    }

    fn select_asset(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.assets
            .update(cx, |assets, cx| assets.set_current(path.clone(), cx));
        self.asset = path.clone();
        self.asset_error = None;
        self.renderer.send(Command::Asset(path));
        cx.notify();
    }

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

    /// Has the preview draw the asset through a shader, or with `None` as it is.
    fn compile(&mut self, source: Option<String>, restart: bool) {
        self.compile_id += 1;
        self.renderer.send(Command::Shader {
            source,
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
        let Some(path) = &self.shader else {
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
        if self.shader.is_none() {
            return;
        }
        let source = self.editor.read(cx).value().to_string();
        self.compile(Some(source), false);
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
            Event::Shader { id, result } => {
                if id != self.compile_id {
                    return;
                }
                self.error = match result {
                    Ok(params) => {
                        self.set_params(params, window, cx);
                        self.compare_originals(cx);
                        None
                    }
                    Err(error) => Some(error),
                };
                let marks = self.error.iter().filter_map(|error| {
                    let summary = error.message.lines().next().unwrap_or_default();
                    Some((error.range.clone()?, summary.to_string()))
                });
                self.mark(marks.collect(), cx);
            }
            Event::Now(ask, time) => self.answer(ask, time, window, cx),
            Event::Asset(Ok(info)) => {
                self.asset_info = Some(info);
                self.position = 0.0;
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
                        Control::Color(hsl(*color).map(|value| {
                            let slider = cx.new(|_| {
                                SliderState::new()
                                    .min(0.0)
                                    .max(1.0)
                                    .step(1.0 / 360.0)
                                    .default_value(value)
                            });
                            self._param_subscriptions.push(cx.subscribe_in(
                                &slider,
                                window,
                                move |this, _, event: &SliderEvent, window, cx| {
                                    this.mix_color(index, cx);
                                    // The text is only edited once the drag is over.
                                    if let SliderEvent::Release(_) = event {
                                        this.write_param(index, window, cx);
                                    }
                                },
                            ));
                            slider
                        }))
                    }
                    ParamKind::Toggle(_) => Control::Switch,
                    ParamKind::Fit(_) => Control::Fit,
                };
                (param, control)
            })
            .collect();
    }

    /// Sets a color to what its sliders are at.
    fn mix_color(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((_, Control::Color(sliders))) = self.params.get(index) else {
            return;
        };
        let [h, s, l] = sliders
            .each_ref()
            .map(|slider| slider.read(cx).value().end());
        let color = Rgba::from(gpui::hsla(h, s, l, 1.0));
        let color = [color.r, color.g, color.b].map(|channel| (channel * 255.0).round() as u8);
        self.set_kind(index, ParamKind::Color(color), cx);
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

    /// The part of the video that the numbers of the sliders move over: when it starts and how
    /// long it is, in seconds. `None` over a picture, which has no playhead to put a point at.
    fn span(&self) -> Option<(f64, f64)> {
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
            Ask::AddPoint(param) => (param, None),
            Ask::MovePoint { param, point } => (param, Some(point)),
        };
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
                Some("The playhead is not between In and Out")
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

    fn go_to(&mut self, time: f64) {
        self.position = time;
        self.renderer.send(Command::Seek(time));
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
        let params = self
            .params
            .iter()
            .map(|(param, _)| param.clone())
            .collect::<Vec<_>>();
        self.renderer.send(Command::Params(params));
        cx.notify();
        true
    }

    /// Makes a parameter's value its default in the shader's text, which is what saves it.
    fn write_param(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((param, _)) = self.params.get(index) else {
            return;
        };
        let (name, text) = (param.name.clone(), param.kind.text());
        self.write_value(&name, text, window, cx);
    }

    fn write_value(
        &mut self,
        name: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.editor.read(cx).value().to_string();
        // The text may have been edited since the sliders were made.
        let Some(declared) = shader::parse_params(&source)
            .ok()
            .and_then(|params| params.into_iter().find(|declared| declared.name == name))
        else {
            return;
        };
        let old = &source[declared.value_range.clone()];
        if old == text {
            return;
        }
        if let Some(shader) = &self.shader {
            let shader = self.library.shader_name(shader);
            self.originals.changed(&shader, name, old, &text);
        }
        self.replace_in_source(declared.value_range, text, window, cx);
    }

    /// Has the values that were typed in the editor, or written by an agent, be the originals.
    fn compare_originals(&mut self, cx: &App) {
        let Some(shader) = &self.shader else {
            return;
        };
        let source = self.editor.read(cx).value();
        if let Ok(params) = shader::parse_params(&source) {
            let values = params
                .iter()
                .map(|param| (param.name.as_str(), &source[param.value_range.clone()]));
            self.originals
                .compare(&self.library.shader_name(shader), values);
        }
    }

    /// The value a parameter had before its control changed it, if it has another now.
    fn original(&self, param: &Param) -> Option<&str> {
        let shader = self.library.shader_name(self.shader.as_ref()?);
        let text = self.originals.get(&shader, &param.name)?;
        (param.kind.with_text(text)? != param.kind).then_some(text)
    }

    /// Puts one parameter back to what it was before its control changed it, or all of them.
    fn reset(&mut self, only: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let params = self.params.iter().enumerate();
        let values = params
            .filter(|(index, _)| only.is_none_or(|only| only == *index))
            .filter_map(|(index, (param, _))| Some((index, self.original(param)?.to_string())))
            .collect();
        self.give_values(values, window, cx);
    }

    /// Gives parameters other values, spelled as in the shader's text.
    fn give_values(
        &mut self,
        values: Vec<(usize, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (index, text) in &values {
            if let Some(kind) = self.params[*index].0.kind.with_text(text) {
                self.set_kind(*index, kind, cx);
            }
        }
        // The controls are made again, as a number can have other points now.
        let params = self.params.drain(..).map(|(param, _)| param).collect();
        self.set_params(params, window, cx);
        for (index, text) in values {
            let name = self.params[index].0.name.clone();
            self.write_value(&name, text, window, cx);
        }
        cx.notify();
    }

    /// Has the shader read another second picture: a path in `assets/`.
    fn set_texture(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.editor.read(cx).value().to_string();
        if let Ok(Some(declared)) = shader::parse_texture(&source)
            && declared.name != name
        {
            self.replace_in_source(declared.name_range, name, window, cx);
        }
    }

    /// The second picture of the shader, if it reads one.
    fn second(&self, cx: &App) -> Option<String> {
        let source = self.editor.read(cx).value();
        let declared = shader::parse_texture(&source).ok()??;
        Some(declared.name)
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

    /// What is open, as the next start of the app is to find it.
    fn session_now(&self) -> Session {
        Session {
            asset: self
                .asset
                .as_ref()
                .map(|path| self.library.asset_name(path)),
            shader: self
                .shader
                .as_ref()
                .map(|path| self.library.shader_name(path)),
            still_seconds: Some(self.still_seconds),
            export_size: self.export_size,
            muted: self.muted,
        }
    }

    /// Opens what was open when the app last ran, as far as it is still there.
    fn restore(&mut self, session: Option<Session>, window: &mut Window, cx: &mut Context<Self>) {
        let assets = &self.library.assets;
        let asset = match &session {
            // It was the test card.
            Some(Session { asset: None, .. }) => None,
            session => session
                .as_ref()
                .and_then(|session| session.asset.as_ref())
                .and_then(|name| {
                    let mut assets = assets.iter();
                    assets.find(|path| self.library.asset_name(path) == *name)
                })
                .or(assets.first())
                .cloned(),
        };
        let session = session.unwrap_or_default();
        let mut shaders = self.library.shaders.iter();
        let shader = shaders
            .find(|path| Some(self.library.shader_name(path)) == session.shader)
            .or(self.library.shaders.first())
            .cloned();
        self.select_asset(asset, cx);
        self.select_shader(shader, window, cx);
        if let Some(seconds) = session.still_seconds.filter(|seconds| *seconds > 0) {
            self.still_seconds = seconds;
            self.renderer.send(Command::StillSeconds(seconds));
        }
        self.export_size = session.export_size.filter(|size| *size > 0);
        self.muted = session.muted;
        let kept = self.sound.set_muted(self.muted);
        self.sound_kept(kept, cx);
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
        let params = self.params.iter().enumerate();
        let values = params
            .filter_map(|(index, (param, _))| {
                let kind = param.kind.with_text(preset.value(&param.name)?)?;
                Some((index, kind.text()))
            })
            .collect();
        self.give_values(values, window, cx);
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
        let mut presets = self.presets.iter();
        let active = presets.position(|preset| self.preset_is_active(preset));
        div()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .mb_2()
            .flex()
            .items_center()
            .gap_3()
            .child(
                small()
                    .w(px(NAME_WIDTH))
                    .flex_none()
                    .italic()
                    .child("presets"),
            )
            .child(
                div()
                    .id("presets")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(self.presets.iter().enumerate().map(|(index, preset)| {
                        Word::new(("preset", index), preset.name.clone())
                            .selected(active == Some(index))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_preset(index, window, cx);
                            }))
                    })),
            )
            .child(
                Word::new("reset-all", "reset all")
                    .disabled(
                        self.params
                            .iter()
                            .all(|(param, _)| self.original(param).is_none()),
                    )
                    .tooltip("Undo everything the controls below have changed")
                    .on_click(cx.listener(|this, _, window, cx| this.reset(None, window, cx))),
            )
            .when_some(active, |this, index| {
                this.child(
                    Word::new("delete-preset", "delete")
                        .tooltip("Delete this preset")
                        .on_click(cx.listener(move |this, _, _, cx| this.delete_preset(index, cx))),
                )
            })
            .child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .border_b_1()
                    .border_color(LINE)
                    .child(
                        Input::new(&self.preset_name)
                            .appearance(false)
                            .px_0()
                            .h(px(ROW_HEIGHT - 1.0))
                            .text_size(px(TEXT_SIZE)),
                    ),
            )
            .child(
                Word::new("save-preset", "save")
                    .tooltip("Save the values below under this name")
                    .on_click(cx.listener(|this, _, window, cx| this.save_preset(window, cx))),
            )
    }

    /// The menu that picks the second picture of the shader on screen, if it reads one.
    fn render_texture(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let current = self.second(cx)?;
        let assets = self.library.assets.iter();
        let names = assets
            .map(|path| self.library.asset_name(path))
            .collect::<Vec<_>>();
        let lab = cx.entity();
        let picked = current.clone();
        Some(
            div()
                .h(px(ROW_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    small()
                        .w(px(NAME_WIDTH))
                        .flex_none()
                        .italic()
                        .child("second picture"),
                )
                .child(
                    Button::new("texture")
                        .ghost()
                        .xsmall()
                        .px_0()
                        // A label would be set in a size of the button's own.
                        .child(div().text_size(px(TEXT_SIZE)).child(current))
                        .tooltip("The picture or video this shader reads beside the asset")
                        // The sliders are at the bottom of the window.
                        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                            names.iter().fold(
                                menu.max_h(px(320.)).scrollable(true),
                                |menu, name| {
                                    let (lab, name) = (lab.clone(), name.clone());
                                    let mark = if name == picked { "•" } else { "\u{a0}" };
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
        let before = (self.library.shaders.clone(), self.library.assets.clone());
        self.library.rescan();
        if self.library.shaders != before.0 {
            let choices = shader_choices(&self.library);
            self.shaders
                .update(cx, |shaders, cx| shaders.set_choices(choices, cx));
        }
        if self.library.assets != before.1 {
            let choices = asset_choices(&self.library);
            self.assets
                .update(cx, |assets, cx| assets.set_choices(choices, cx));
        }

        match self.shader.clone() {
            Some(path) if path.exists() => {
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
                    self.compile(Some(source), false);
                }
            }
            shown => {
                // What was not yet saved of it goes with its file.
                self.save = None;
                self.unsaved = false;
                let first = self.library.shaders.first().cloned();
                if first != shown {
                    self.select_shader(first, window, cx);
                }
            }
        }

        let is_listed = |asset| self.library.assets.contains(asset);
        if !self.asset.as_ref().is_none_or(is_listed) {
            self.select_asset(self.library.assets.first().cloned(), cx);
        }
        cx.notify();
    }

    /// Copies images and videos into `assets/`, and shows the first.
    fn upload(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let count = paths.len();
        let files = paths
            .into_iter()
            .filter(|path| render::is_asset(path))
            .collect::<Vec<_>>();
        if files.len() < count {
            self.tell_note("Only images and videos can be uploaded", cx);
        }
        if files.is_empty() {
            return;
        }
        let assets_dir = self.library.assets_dir.clone();
        // A video can take a while to copy.
        let copies = cx.background_executor().spawn(async move {
            files
                .iter()
                .map(|file| library::import(file, &assets_dir))
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let copies = copies.await;
            this.update_in(cx, |this, window, cx| {
                this.library_changed(window, cx);
                let mut first = None;
                for copy in copies {
                    match copy {
                        Ok(path) => {
                            first.get_or_insert(path);
                        }
                        Err(error) => this.tell_note(format!("{error:#}"), cx),
                    }
                }
                if let Some(first) = first {
                    this.select_asset(Some(first), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn step_shader(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let shaders = &self.library.shaders;
        if let Some(path) = stepped(shaders, self.shader.as_ref(), step) {
            self.select_shader(Some(path), window, cx);
        }
    }

    fn step_asset(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(path) = stepped(&self.library.assets, self.asset.as_ref(), step) {
            self.select_asset(Some(path), cx);
        }
    }

    fn choose_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update_in(cx, |this, window, cx| this.upload(paths, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn new_shader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.library.unused_shader_path();
        match std::fs::write(&path, shader::TEMPLATE) {
            Ok(()) => {
                self.library_changed(window, cx);
                self.select_shader(Some(path), window, cx);
            }
            Err(error) => self.tell_note(format!("The shader could not be made: {error}"), cx),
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
        let stem = |path: &Option<PathBuf>, fallback: &str| {
            path.as_deref()
                .and_then(Path::file_stem)
                .map_or(fallback.to_string(), |stem| {
                    stem.to_string_lossy().into_owned()
                })
        };
        let shader = match self.original {
            true => "original".to_string(),
            false => stem(&self.shader, "original"),
        };
        let name = format!("{}-{shader}", stem(&self.asset, "test-card"));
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
                    .h(px(ROW_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(NAME_WIDTH))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(
                                Word::new(id("point", at), place)
                                    // Where the video is while it plays is not known here.
                                    .selected(
                                        self.paused
                                            && time.is_some_and(|time| {
                                                (time - self.position).abs() < near
                                            }),
                                    )
                                    .disabled(time.is_none())
                                    .tooltip("Go to this point")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.go_to_point(point, cx)
                                    })),
                            ),
                    )
                    .child(Fader::new(slider))
                    .child(
                        div()
                            .w(px(MARKS_WIDTH))
                            .flex_none()
                            .flex()
                            .when(time.is_some(), |this| {
                                this.child(
                                    Word::new(id("move-point", at), "‡")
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
                                Word::new(id("remove-point", at), "×")
                                    .tooltip("Remove this point")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.remove_point(index, at, window, cx);
                                    })),
                            ),
                    )
                    .child(div().w(px(RESET_WIDTH)).flex_none())
                    .child(
                        small()
                            .w(px(VALUE_WIDTH))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(shader::number_text(point.value, *min, *max)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn tell_note(&mut self, note: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.note = Some(note.into());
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

    fn set_export_size(&mut self, size: Option<u32>, cx: &mut Context<Self>) {
        self.export_size = size;
        cx.notify();
    }

    fn set_still_seconds(&mut self, seconds: u32, cx: &mut Context<Self>) {
        self.still_seconds = seconds;
        self.renderer.send(Command::StillSeconds(seconds));
        cx.notify();
    }

    /// Shows the picture through the shader, as it is, or half and half.
    fn set_view(&mut self, original: bool, split: bool, cx: &mut Context<Self>) {
        if self.original != original {
            self.toggle_original(cx);
        }
        if self.split != split {
            self.toggle_split(cx);
        }
    }

    fn asset_is_video(&self) -> bool {
        self.asset_info
            .is_some_and(|info| info.video_frame_rate.is_some())
    }

    fn render_preview_side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match (&self.asset_error, &self.asset_info) {
            (Some(error), _) => error.clone(),
            (None, Some(info)) => {
                let mut status = format!("{} × {}", info.width, info.height);
                status.push_str(&format!(", {:.0}%", self.scale.0 * 100.0));
                // Short enough to be read whole beside the buttons of a video.
                match (info.video_frame_rate, self.frame_rate) {
                    (Some(video), 0) => status.push_str(&format!(", {video:.0} fps")),
                    (Some(video), drawn) => {
                        status.push_str(&format!(", {video:.0} fps, drawn at {drawn}"));
                    }
                    (None, 0) => {}
                    (None, drawn) => status.push_str(&format!(", drawing {drawn} fps")),
                }
                status
            }
            (None, None) => String::new(),
        };
        // What became of an export is told under the words that start one.
        let (outcome, failed) = match &self.export {
            _ if let Some(note) = &self.note => (note.to_string(), false),
            Export::Idle => (String::new(), false),
            Export::Running { video: false, .. } => ("exporting…".to_string(), false),
            Export::Running { progress, .. } => {
                (format!("exporting {:.0}%", progress * 100.0), false)
            }
            Export::Done(exported) => {
                let name = exported.path.file_name().unwrap_or_default();
                let mut outcome = format!("saved {}", name.to_string_lossy());
                if let Some(note) = &exported.note {
                    outcome.push_str(&format!(" ({note})"));
                }
                (outcome, false)
            }
            Export::Failed(error) => (format!("export failed: {error}"), true),
        };
        let exporting = matches!(self.export, Export::Running { .. });
        let exporting_video = matches!(self.export, Export::Running { video: true, .. });
        let exported = match &self.export {
            Export::Done(exported) if self.note.is_none() => Some(exported.path.clone()),
            _ => None,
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
                    format!(", kept {trim}")
                } else {
                    String::new()
                };
                format!("{} / {} s{kept}", seconds(self.position), seconds(length))
            }
            Some(_) if trimmed => format!("kept {trim}"),
            _ => trim,
        };

        // While the pointer is over the picture, what is under it takes the status's place:
        // where it is, its color as the shader leaves it, and its color in the asset.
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
                            .size(px(12.))
                            .border_1()
                            .border_color(LINE)
                            .bg(gpui::rgb(hex)),
                    )
                    .child(format!("{hex:06x}"))
            };
            small()
                .flex()
                .items_center()
                .gap_3()
                .overflow_hidden()
                .child(div().flex_none().child(format!("{}, {}", pixel.x, pixel.y)))
                .child(color(pixel.shaded))
                .child(div().flex_none().italic().child("asset"))
                .child(color(pixel.asset))
        });

        let timeline = self.render_timeline(cx);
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

        let (name, found) = self.assets.update(cx, |assets, cx| {
            (assets.render_name(cx), assets.render_list(cx))
        });
        let word = |id: &'static str, label: &str| Word::new(id, label.to_string());

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                bar()
                    .child(name)
                    .child(
                        Word::new("upload", "upload")
                            .tooltip("Copy images or videos into assets/ (cmd-o)")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_upload(window, cx)),
                            ),
                    )
                    .children(found),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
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
                            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                                if !*hovered {
                                    this.renderer.send(Command::PointerLeft);
                                }
                            }))
                            .on_mouse_move(cx.listener(
                                |this, event: &MouseMoveEvent, window, _| {
                                    let down = event.pressed_button == Some(MouseButton::Left);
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
                            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, _| {
                                let delta = event.delta.pixel_delta(px(20.));
                                // A notch of a wheel is about a fifth larger.
                                let factor = (f32::from(delta.y) * 0.01).exp();
                                this.zoom(factor.clamp(0.5, 2.0), event.position, window);
                            }))
                            .on_pinch(cx.listener(|this, event: &PinchEvent, window, _| {
                                this.zoom(1.0 + event.delta, event.position, window);
                            })),
                    )
                    .children(timeline),
            )
            .child(
                div()
                    .flex_none()
                    // The words are as far in as the name of the asset.
                    .px(px(14.))
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        word("pause", if self.paused { "play" } else { "pause" })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_pause(cx))),
                    )
                    .child(
                        word("restart", "restart")
                            .tooltip("Start over (cmd-r)")
                            .on_click(
                                cx.listener(|this, _, _, _| this.renderer.send(Command::Restart)),
                            ),
                    )
                    .when(self.asset_is_video(), |this| {
                        this.child(
                            word("sound", "sound")
                                .selected(!self.muted)
                                .tooltip("Play the video's sound with the picture")
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_sound(cx))),
                        )
                    })
                    .child(small().flex_none().px(px(6.)).text_color(QUIET).child(trim))
                    .child(div().flex_1())
                    .child(match readout {
                        Some(readout) => readout.into_any_element(),
                        None => small()
                            .min_w_0()
                            .truncate()
                            .px(px(6.))
                            .text_color(QUIET)
                            .child(status)
                            .into_any_element(),
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .px_5()
                    .pt_3()
                    .pb_4()
                    .border_t_1()
                    .border_color(LINE)
                    .flex()
                    .gap_4()
                    .child(self.render_view_settings(exporting, cx))
                    .child(
                        self.render_export_settings(exporting, cx).child(
                            // All of the column, for the name of a file.
                            div()
                                .h(px(ROW_HEIGHT))
                                .text_size(px(SMALL_SIZE))
                                .ml(px(-6.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .when(exporting_video, |this| {
                                    this.child(word("cancel-export", "cancel").on_click(
                                        cx.listener(|this, _, _, _| {
                                            this.renderer.cancel_export();
                                        }),
                                    ))
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .px(px(6.))
                                        .when(failed, |this| this.italic())
                                        .child(outcome),
                                )
                                .when_some(exported, |this, path| {
                                    this.child(
                                        word("reveal-export", "reveal")
                                            .tooltip("Show the file in Finder")
                                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                                    )
                                }),
                        ),
                    ),
            )
    }

    /// What is seen of the asset: through the shader or not, how large, and how much of it.
    fn render_view_settings(&self, exporting: bool, cx: &Context<Self>) -> gpui::Div {
        let view = |label: &'static str, original: bool, split: bool| {
            Word::new(label, label)
                .selected((self.original, self.split && !self.original) == (original, split))
                .on_click(cx.listener(move |this, _, _, cx| this.set_view(original, split, cx)))
        };
        let trim = |label: &'static str, on: bool, trim: Trim| {
            Word::new(label, label)
                .disabled(exporting)
                .selected(on)
                .on_click(cx.listener(move |this, _, _, _| {
                    this.renderer.send(Command::Trim(trim));
                }))
        };
        let length = match self.asset_is_video() {
            true => setting("length").children([
                trim("whole", self.trim == (None, None), Trim::Clear)
                    .tooltip("Keep the whole video"),
                trim("in", self.trim.0.is_some(), Trim::Start)
                    .tooltip("Start the video at the frame on screen"),
                trim("out", self.trim.1.is_some(), Trim::End)
                    .tooltip("End the video with the frame on screen"),
            ]),
            false => setting("length").children([2, 5, 10, 30, 60].map(|seconds| {
                Word::new(("still-seconds", seconds as usize), format!("{seconds}s"))
                    .disabled(exporting)
                    .selected(self.still_seconds == seconds)
                    .tooltip("How long an mp4 or gif of this image is")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_still_seconds(seconds, cx)),
                    )
            })),
        };
        settings()
            .child(
                setting("view").children([
                    view("shader", false, false).tooltip("The asset through the shader"),
                    view("split", false, true)
                        .tooltip("Without the shader left of a line. Drag the line. (cmd-shift-b)"),
                    view("original", true, false).tooltip("The asset without the shader (cmd-b)"),
                ]),
            )
            .child(
                setting("zoom")
                    .child(
                        Word::new("zoom-to-fit", "fit")
                            .selected(self.scale.1)
                            .tooltip("All of it (cmd-0)")
                            .on_click(cx.listener(|this, _, _, _| {
                                this.renderer.send(Command::Scale(None));
                            })),
                    )
                    .child(
                        Word::new("zoom-to-actual-size", "1:1")
                            .selected(!self.scale.1 && self.scale.0 == 1.0)
                            .tooltip("A pixel of it for each of the screen's (cmd-1)")
                            .on_click(cx.listener(|this, _, _, _| {
                                this.renderer.send(Command::Scale(Some(1.0)));
                            })),
                    ),
            )
            .child(length)
    }

    /// How large an export is, and what kind.
    fn render_export_settings(&self, exporting: bool, cx: &Context<Self>) -> gpui::Div {
        let sizes = [None, Some(1080), Some(720), Some(480), Some(360)].map(|size| {
            let tip = match self.asset_info {
                Some(info) => {
                    let (width, height) = render::export_size((info.width, info.height), size);
                    format!("Exports are {width} × {height}")
                }
                None => "The size of exports".to_string(),
            };
            let label = size.map_or("full".to_string(), |size| size.to_string());
            Word::new(("export-size", size.unwrap_or(0) as usize), label)
                .selected(self.export_size == size)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| this.set_export_size(size, cx)))
        });
        let export = |label: &'static str, tip: &'static str, kind: Kind| {
            Word::new(label, label)
                .disabled(exporting)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| this.export(kind, cx)))
        };
        settings()
            .child(setting("size").children(sizes))
            .child(setting("export").children([
                export("png", "Save this frame (cmd-e)", Kind::Png),
                export("mp4", "Save the video (cmd-shift-e)", Kind::Mp4),
                export("gif", "Save it as a gif (cmd-shift-g)", Kind::Gif),
            ]))
    }

    fn render_shader_side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, found) = self.shaders.update(cx, |shaders, cx| {
            (shaders.render_name(cx), shaders.render_list(cx))
        });
        let new_shader = |id: &'static str, label: &'static str| {
            Word::new(id, label)
                .tooltip("Make a new file in shaders/ (cmd-n)")
                .on_click(cx.listener(|this, _, window, cx| this.new_shader(window, cx)))
        };
        let side = div().size_full().flex().flex_col();

        if self.library.shaders.is_empty() {
            return side.child(
                bar()
                    .child(div().flex_1().italic().child("no shaders yet"))
                    .child(new_shader("first-shader", "write one").selected(true)),
            );
        }

        let texture = self.render_texture(cx);
        let has_controls = texture.is_some() || !self.params.is_empty();
        side.child(
            bar()
                .child(name)
                .child(new_shader("new-shader", "new"))
                .children(found),
        )
        .child(
            div().flex_1().min_h_0().child(
                Editor::new(&self.editor)
                    .gutter_style(GutterStyle::default().with_line_number_font_size(px(SMALL_SIZE)))
                    .appearance(false)
                    .bordered(false)
                    .h_full(),
            ),
        )
        .when_some(self.error.as_ref(), |this, error| {
            let title = match error.line {
                Some(line) => format!("error on line {line}"),
                None => "error".to_string(),
            };
            let lines = error.message.lines();
            this.child(
                div()
                    .id("error")
                    .flex_none()
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .px_5()
                    .py_4()
                    .border_t_1()
                    .border_color(LINE)
                    .child(div().italic().child(title))
                    .children(
                        lines.map(|line| small().line_height(px(20.)).child(preformatted(line))),
                    ),
            )
        })
        .when(has_controls, |this| {
            this.child(
                div()
                    .id("params")
                    .max_h(px(340.))
                    .overflow_y_scroll()
                    .flex_none()
                    .px_5()
                    .pt_3()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(LINE)
                    .when(!self.params.is_empty(), |this| {
                        this.child(self.render_presets(cx))
                    })
                    .children(texture)
                    .children(self.render_params(cx)),
            )
        })
    }

    /// A row for each of the shader's parameters, and for each point one goes through.
    fn render_params(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let second = self.second(cx);
        let has_second = second.is_some();
        // Only a video can be timed.
        let second_moves = second.is_some_and(|name| render::is_video(Path::new(&name)));
        let has_playhead = self.span().is_some();
        let mut rows = Vec::new();
        for (index, (param, control)) in self.params.iter().enumerate() {
            let (name, is_shown) = match param.name.as_str() {
                shader::OFFSET => ("starts after", second_moves),
                shader::SPEED => ("speed", second_moves),
                shader::FIT => ("scaled to", has_second),
                name => (name, true),
            };
            if !is_shown {
                continue;
            }
            // A click on the word of a kind sets it.
            let word = |word: &'static str, kind: ParamKind| {
                let is_on = param.kind == kind;
                Word::new(SharedString::from(format!("{word}-{index}")), word)
                    .selected(is_on)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.set_kind(index, kind.clone(), cx) {
                            this.write_param(index, window, cx);
                        }
                    }))
            };
            let (control, value) = match control {
                Control::Slider { start, end, .. } => {
                    let ParamKind::Number { to, .. } = &param.kind else {
                        unreachable!("a slider sets a number");
                    };
                    let moves = to.is_some();
                    let faders = div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(Fader::new(start))
                        .when(moves, |this| this.child(Fader::new(end)))
                        // The faders of all rows end in one place.
                        .child(div().w(px(MARKS_WIDTH)).flex_none().flex().when(
                            !param.fixed,
                            |this| {
                                this.child(
                                    Word::new(("move", index), "»")
                                        .selected(moves)
                                        .tooltip("Go from one value to another over the video")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.toggle_moving(index, window, cx);
                                        })),
                                )
                                .when(has_playhead, |this| {
                                    this.child(
                                        Word::new(("add-point", index), "+")
                                            .tooltip("Add a point at the playhead")
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                this.renderer
                                                    .send(Command::Now(Ask::AddPoint(index)));
                                            })),
                                    )
                                })
                            },
                        ));
                    (faders.into_any_element(), Some(param.kind.short_text()))
                }
                Control::Fit => {
                    let fits = shader::Fit::ALL.into_iter();
                    (
                        ink::words(fits.map(|fit| word(fit.text(), ParamKind::Fit(fit)))),
                        None,
                    )
                }
                Control::Switch => (
                    ink::words([
                        word("on", ParamKind::Toggle(true)),
                        word("off", ParamKind::Toggle(false)),
                    ]),
                    None,
                ),
                Control::Color(sliders) => (
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(18.))
                                .flex_none()
                                .border_1()
                                .border_color(LINE)
                                .map(|this| match param.kind {
                                    ParamKind::Color([r, g, b]) => {
                                        this.bg(gpui::rgb(u32::from_be_bytes([0, r, g, b])))
                                    }
                                    _ => this,
                                }),
                        )
                        .children(["h", "s", "l"].into_iter().zip(sliders).flat_map(
                            |(letter, slider)| {
                                let letter = small().ml_1().italic().child(letter);
                                [
                                    letter.into_any_element(),
                                    Fader::new(slider).into_any_element(),
                                ]
                            },
                        ))
                        .into_any_element(),
                    Some(param.kind.short_text()),
                ),
            };
            let row = div()
                .h(px(ROW_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(NAME_WIDTH))
                        .flex_none()
                        .truncate()
                        .child(name.to_string()),
                )
                .child(control)
                // There is room for it always, so that nothing moves when it comes.
                .child(small().w(px(RESET_WIDTH)).flex_none().when_some(
                    self.original(param),
                    |this, original| {
                        this.child(
                            Word::new(("reset", index), "reset")
                                .tooltip(format!("Back to {original}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.reset(Some(index), window, cx);
                                })),
                        )
                    },
                ))
                .child(
                    small()
                        .min_w(px(VALUE_WIDTH))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .children(value),
                );
            rows.push(row.into_any_element());
            rows.extend(self.render_points(index, cx));
        }
        rows
    }
}

impl Render for Lab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Everything that changes what is open ends in a redraw, so this sees it all.
        self.remember_session(cx);
        div()
            .id("lab")
            .key_context("Lab")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(BLACK)
            .text_color(TEXT)
            .text_size(px(TEXT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .on_action(
                cx.listener(|this, _: &NextShader, window, cx| this.step_shader(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousShader, window, cx| {
                    this.step_shader(-1, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &NextAsset, _, cx| this.step_asset(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousAsset, _, cx| this.step_asset(-1, cx)))
            .on_action(
                cx.listener(|this, _: &UploadAsset, window, cx| this.choose_upload(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NewShader, window, cx| this.new_shader(window, cx)))
            .on_action(cx.listener(|this, _: &TogglePause, _, cx| this.toggle_pause(cx)))
            .on_action(cx.listener(|this, _: &StepForward, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &StepBack, _, cx| this.step(-1, cx)))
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
                this.upload(paths.paths().to_vec(), window, cx);
            }))
            .child(
                h_resizable("sides")
                    .child(resizable_panel().child(self.render_preview_side(cx)))
                    .child(resizable_panel().child(self.render_shader_side(cx))),
            )
    }
}

/// The bar at the top of either side. The window is moved by the part above the names.
fn bar() -> gpui::Div {
    div()
        .relative()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(32.))
                .on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
                    match event.click_count {
                        2 => window.titlebar_double_click(),
                        _ => window.start_window_move(),
                    }
                }),
        )
        .h(px(BAR_HEIGHT))
        .flex_none()
        .pt(px(32.))
        .px_5()
        .flex()
        .items_center()
        .gap_4()
}

/// One of the two columns of settings under the preview.
fn settings() -> gpui::Div {
    div().flex_1().min_w_0().flex().flex_col()
}

/// What a row of words sets, and room for the words. The words of all rows start in one place.
fn setting(label: &'static str) -> gpui::Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .child(small().w(px(62.)).flex_none().italic().child(label))
}

fn shader_choices(library: &Library) -> Vec<Choice> {
    let shaders = library.shaders.iter().map(|path| Choice {
        name: library.shader_name(path).into(),
        path: Some(path.clone()),
    });
    shaders.collect()
}

fn asset_choices(library: &Library) -> Vec<Choice> {
    let assets = library.assets.iter().map(|path| Choice {
        name: library.asset_name(path).into(),
        path: Some(path.clone()),
    });
    let test_card = Choice {
        name: "test card".into(),
        path: None,
    };
    assets.chain([test_card]).collect()
}

/// A color's hue, saturation and lightness.
fn hsl([r, g, b]: [u8; 3]) -> [f32; 3] {
    let color = gpui::Hsla::from(gpui::rgb(u32::from_be_bytes([0, r, g, b])));
    [color.h, color.s, color.l]
}

/// The item `step` places after `current` in `items`, wrapping around.
fn stepped(items: &[PathBuf], current: Option<&PathBuf>, step: isize) -> Option<PathBuf> {
    if items.is_empty() {
        return None;
    }
    let index = match current.and_then(|current| items.iter().position(|item| item == current)) {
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

/// A line of compiler output with its indentation kept, which layout would otherwise
/// collapse.
fn preformatted(line: &str) -> SharedString {
    if line.is_empty() {
        return "\u{a0}".into();
    }
    // The typeface has none of the lines that the compiler draws with.
    let line = line.replace("┌─", "+-").replace('│', "|");
    line.replace(' ', "\u{a0}").into()
}
