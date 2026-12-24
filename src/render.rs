//! The preview. A thread of its own draws the selected asset through the selected shader,
//! straight into the Metal layer of a native view, and only when something changed.

use crate::{
    shader::{self, CompileError, MAX_PARAMS, Param},
    video::{Frame, Video},
};
use anyhow::{Context as _, Result};
use std::{
    borrow::Cow,
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::Arc,
    time::{Duration, Instant},
};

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
    Shader {
        source: String,
        /// Echoed in the [`Event::Shader`] that reports how compiling went.
        id: u64,
        /// Whether this is a different shader rather than an edit, which restarts its clock.
        restart: bool,
    },
    /// The values of the shader's parameters, in the order it declares them.
    Params([f32; MAX_PARAMS]),
    /// `None` shows the built-in test card.
    Asset(Option<PathBuf>),
    Paused(bool),
    /// Shows the asset as it is, without the shader.
    Bypass(bool),
    Restart,
}

pub enum Event {
    Shader {
        id: u64,
        /// The parameters the shader declares, at their defaults.
        result: Result<Vec<Param>, CompileError>,
    },
    Asset(Result<AssetInfo, String>),
    /// Frames drawn per second, sent when it changes. Zero while nothing is animating.
    FrameRate(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AssetInfo {
    pub width: u32,
    pub height: u32,
    /// The video's own frame rate, or `None` for an image.
    pub video_frame_rate: Option<f32>,
}

#[derive(Clone)]
pub struct Renderer {
    commands: flume::Sender<Command>,
}

impl Renderer {
    /// Starts drawing into `view`, an `NSView` that outlives the returned handle's thread.
    ///
    /// Must be called on the main thread. `background` is the color around the asset.
    ///
    /// # Safety
    ///
    /// `view` must point to a live `NSView` that stays alive for the rest of the process.
    pub unsafe fn new(
        view: NonNull<c_void>,
        background: [f64; 3],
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
        std::thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                match State::new(instance, surface, background, events.clone()) {
                    Ok(mut state) => state.run(command_receiver),
                    Err(error) => {
                        events.send(Event::Asset(Err(format!("{error:#}")))).ok();
                    }
                };
            })?;
        Ok((Self { commands }, event_receiver))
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
    _padding: u32,
}

struct Playback {
    video: Video,
    /// The decoded frame that follows the one on screen.
    next: Option<Frame>,
    /// Seconds into the video.
    clock: f64,
}

struct State {
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    events: flume::Sender<Event>,
    background: wgpu::Color,

    bind_group_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    params_buffer: wgpu::Buffer,
    passthrough: wgpu::RenderPipeline,
    /// The selected shader, once one has compiled.
    pipeline: Option<wgpu::RenderPipeline>,
    animated: bool,

    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    playback: Option<Playback>,

    paused: bool,
    bypass: bool,
    time: f64,
    frame: u32,
    /// Whether the preview no longer shows what it should.
    dirty: bool,
    reported_frame_rate: u32,
}

impl State {
    fn new(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        background: [f64; 3],
        events: flume::Sender<Event>,
    ) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // Shaders are small work for either GPU, and the integrated one draws less power.
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("no GPU is available")?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("preview"),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))?;
        // A mistake in a shader must never take the app down.
        device.on_uncaptured_error(Arc::new(|error| eprintln!("wgpu: {error}")));

        let capabilities = surface.get_capabilities(&adapter);
        // Shaders work on the gamma-encoded values that files store, so nothing may convert
        // them on the way in or out.
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(|format| format.remove_srgb_suffix() == *format)
            .or(capabilities.formats.first().copied())
            .context("the preview surface supports no format")?;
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
            ..Default::default()
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size_of::<[f32; MAX_PARAMS]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let passthrough = shader::compile(shader::PASSTHROUGH)
            .map_err(|error| anyhow::anyhow!(error.message))
            .and_then(|compiled| {
                create_pipeline(&device, &pipeline_layout, format, compiled.module)
                    .map_err(|message| anyhow::anyhow!(message))
            })
            .context("the built-in shader does not compile")?;

        let (width, height, pixels) = test_card();
        let texture = create_texture(&device, width, height, wgpu::TextureFormat::Rgba8Unorm);
        write_texture(&queue, &texture, &pixels, width * 4);
        let bind_group = create_bind_group(
            &device,
            &bind_group_layout,
            &uniform_buffer,
            &params_buffer,
            &texture,
            &sampler,
        );

        Ok(Self {
            _instance: instance,
            surface,
            device,
            queue,
            config,
            events,
            background: wgpu::Color {
                r: background[0],
                g: background[1],
                b: background[2],
                a: 1.0,
            },
            bind_group_layout,
            pipeline_layout,
            sampler,
            uniform_buffer,
            params_buffer,
            passthrough,
            pipeline: None,
            animated: false,
            texture,
            bind_group,
            playback: None,
            paused: false,
            bypass: false,
            time: 0.0,
            frame: 0,
            dirty: true,
            reported_frame_rate: 0,
        })
    }

    fn run(&mut self, commands: flume::Receiver<Command>) {
        let mut last_tick = Instant::now();
        let mut drawn = 0u32;
        let mut counted_since = Instant::now();
        loop {
            // AVFoundation and Metal hand out autoreleased objects on every frame.
            let disconnected = objc2::rc::autoreleasepool(|_| {
                let first = match self.time_until_next_frame() {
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
                for command in first.into_iter().chain(commands.try_iter()) {
                    self.handle(command);
                }

                let now = Instant::now();
                // A stall, such as the window being hidden, must not jump the animation.
                let delta = (now - last_tick).as_secs_f64().min(0.1);
                last_tick = now;
                if !self.paused {
                    self.time += delta;
                    self.advance_video(delta);
                }
                if self.dirty || self.animates() {
                    if self.draw(delta as f32) {
                        drawn += 1;
                    } else {
                        // Nothing can be drawn while the window is hidden.
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }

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

    /// Whether the picture changes over time without any command arriving.
    fn animates(&self) -> bool {
        !self.paused && self.animated && !self.bypass && self.pipeline.is_some()
    }

    /// How long to wait for a command before drawing again. `None` waits indefinitely.
    fn time_until_next_frame(&self) -> Option<Duration> {
        if self.dirty || self.animates() {
            // Presenting already waits for the display's refresh.
            return Some(Duration::ZERO);
        }
        if self.paused {
            return None;
        }
        let playback = self.playback.as_ref()?;
        let next = playback.next.as_ref()?;
        Some(Duration::from_secs_f64(
            (next.time - playback.clock).clamp(0.0, 1.0),
        ))
    }

    fn report_frame_rate(&mut self, frame_rate: u32) {
        if self.reported_frame_rate != frame_rate {
            self.reported_frame_rate = frame_rate;
            self.events.send(Event::FrameRate(frame_rate)).ok();
        }
    }

    fn handle(&mut self, command: Command) {
        self.dirty = true;
        match command {
            Command::Resize(width, height) => {
                if (width, height) == (self.config.width, self.config.height) {
                    return;
                }
                self.config.width = width;
                self.config.height = height;
                if width > 0 && height > 0 {
                    self.surface.configure(&self.device, &self.config);
                }
            }
            Command::Shader {
                source,
                id,
                restart,
            } => {
                let result = shader::compile(&source).and_then(|mut compiled| {
                    let animated = compiled.animated;
                    let pipeline = create_pipeline(
                        &self.device,
                        &self.pipeline_layout,
                        self.config.format,
                        std::mem::take(&mut compiled.module),
                    )
                    .map_err(|message| CompileError {
                        message,
                        line: None,
                        range: None,
                    })?;
                    self.pipeline = Some(pipeline);
                    self.animated = animated;
                    let mut values = [0.0; MAX_PARAMS];
                    for (value, param) in values.iter_mut().zip(&compiled.params) {
                        *value = param.value;
                    }
                    self.queue
                        .write_buffer(&self.params_buffer, 0, bytemuck::cast_slice(&values));
                    Ok(compiled.params)
                });
                // A shader that fails to compile leaves the last working one on screen.
                if restart {
                    self.time = 0.0;
                    self.frame = 0;
                }
                self.events.send(Event::Shader { id, result }).ok();
            }
            Command::Asset(path) => {
                let result = self.load_asset(path.as_deref());
                self.events
                    .send(Event::Asset(result.map_err(|error| format!("{error:#}"))))
                    .ok();
            }
            Command::Params(values) => {
                self.queue
                    .write_buffer(&self.params_buffer, 0, bytemuck::cast_slice(&values));
            }
            Command::Paused(paused) => self.paused = paused,
            Command::Bypass(bypass) => self.bypass = bypass,
            Command::Restart => {
                self.time = 0.0;
                self.frame = 0;
                self.rewind_video();
            }
        }
    }

    fn load_asset(&mut self, path: Option<&Path>) -> Result<AssetInfo> {
        let Some(path) = path else {
            let (width, height, pixels) = test_card();
            self.playback = None;
            self.set_texture_size(width, height, wgpu::TextureFormat::Rgba8Unorm);
            write_texture(&self.queue, &self.texture, &pixels, width * 4);
            return Ok(AssetInfo {
                width,
                height,
                video_frame_rate: None,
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
            };
            let next = video.next_frame();
            self.playback = Some(Playback {
                video,
                next,
                clock: first.time,
            });
            return Ok(info);
        }

        let limit = self.device.limits().max_texture_dimension_2d;
        let image = decode_image(path, limit)?;
        let (width, height) = image.dimensions();
        self.playback = None;
        self.set_texture_size(width, height, wgpu::TextureFormat::Rgba8Unorm);
        write_texture(&self.queue, &self.texture, &image, width * 4);
        Ok(AssetInfo {
            width,
            height,
            video_frame_rate: None,
        })
    }

    fn set_texture_size(&mut self, width: u32, height: u32, format: wgpu::TextureFormat) {
        if (self.texture.width(), self.texture.height(), self.texture.format())
            == (width, height, format)
        {
            return;
        }
        self.texture = create_texture(&self.device, width, height, format);
        self.bind_group = create_bind_group(
            &self.device,
            &self.bind_group_layout,
            &self.uniform_buffer,
            &self.params_buffer,
            &self.texture,
            &self.sampler,
        );
    }

    fn upload(&mut self, frame: &Frame) {
        if frame.size() != (self.texture.width(), self.texture.height()) {
            return;
        }
        frame.with_bytes(|bytes, stride| write_texture(&self.queue, &self.texture, bytes, stride));
        self.dirty = true;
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
                Some(frame) if frame.time <= playback.clock => {
                    newest = Some(frame);
                    playback.next = playback.video.next_frame();
                }
                Some(frame) => {
                    playback.next = Some(frame);
                    break;
                }
                None => {
                    // The end of the video: start over, a frame's time after the last frame.
                    let interval = 1.0 / f64::from(playback.video.frame_rate.max(1.0));
                    if playback.video.rewind().is_ok() {
                        playback.next = playback.video.next_frame();
                        playback.clock = playback
                            .next
                            .as_ref()
                            .map_or(0.0, |frame| frame.time - interval);
                    }
                    break;
                }
            }
        }
        if let Some(next) = &playback.next
            && next.time < playback.clock
        {
            playback.clock = next.time;
        }
        if let Some(frame) = newest {
            self.upload(&frame);
        }
        self.playback = Some(playback);
    }

    fn rewind_video(&mut self) {
        let Some(mut playback) = self.playback.take() else {
            return;
        };
        if playback.video.rewind().is_ok()
            && let Some(first) = playback.video.next_frame()
        {
            self.upload(&first);
            playback.clock = first.time;
            playback.next = playback.video.next_frame();
        }
        self.playback = Some(playback);
    }

    /// Draws a frame, and returns whether it reached the screen.
    fn draw(&mut self, delta: f32) -> bool {
        if self.config.width == 0 || self.config.height == 0 {
            self.dirty = false;
            return true;
        }
        let target = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(target)
            | wgpu::CurrentSurfaceTexture::Suboptimal(target) => target,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return false;
            }
            _ => return false,
        };

        // The asset keeps its shape, centered in the preview.
        let (surface_width, surface_height) =
            (self.config.width as f32, self.config.height as f32);
        let (asset_width, asset_height) =
            (self.texture.width() as f32, self.texture.height() as f32);
        let scale = (surface_width / asset_width).min(surface_height / asset_height);
        let width = (asset_width * scale).round().clamp(1.0, surface_width);
        let height = (asset_height * scale).round().clamp(1.0, surface_height);
        let x = ((surface_width - width) / 2.0).floor();
        let y = ((surface_height - height) / 2.0).floor();

        self.queue.write_buffer(
            &self.uniform_buffer,
            0,
            bytemuck::bytes_of(&Uniforms {
                resolution: [width, height],
                asset_size: [asset_width, asset_height],
                time: self.time as f32,
                delta,
                frame: self.frame,
                _padding: 0,
            }),
        );

        let view = target.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.background),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let pipeline = match &self.pipeline {
                Some(pipeline) if !self.bypass => pipeline,
                _ => &self.passthrough,
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_viewport(x, y, width, height, 0.0, 1.0);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(target);

        self.frame = self.frame.wrapping_add(1);
        self.dirty = false;
        true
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
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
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
                resource: wgpu::BindingResource::TextureView(
                    &texture.create_view(&Default::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: params.as_entire_binding(),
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
