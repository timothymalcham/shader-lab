//! A sequence being played. Each clip is a [`State`] of its own on the preview's GPU, so that
//! its look draws just what it draws over the clip alone, and so is each transition, with the
//! clip before it as its asset and the clip after it as its second picture. A look over all of
//! it is one more, with the finished frame as its asset.
//!
//! Everything goes by whole frames of the sequence, counted from zero, so that the preview
//! and an export show the same clips at the same places. Only the clips on screen, and the
//! next one from shortly before it is, hold decoders and pictures.

use super::*;
use crate::strip::{Layout, Place};
use crate::{
    sequence::{Change, Clip as ClipPlan, Plan, Problem},
    video::Facts,
};
use std::{collections::HashMap, thread::JoinHandle, time::SystemTime};

/// How many seconds before a clip is on screen it is made ready.
const AHEAD: f32 = 0.5;

/// Why a sequence cannot be played.
pub(super) struct Refusal {
    pub(super) problems: Vec<Problem>,
    /// Where its clips would be, if all of them can be read.
    pub(super) layout: Option<Layout>,
}

pub(super) struct Reel {
    plan: Plan,
    pub(super) layout: Layout,
    /// The size of the frame.
    pub(super) size: (u32, u32),
    /// Frames per second.
    pub(super) rate: f32,
    /// How many frames there are.
    frames: u32,
    parts: Vec<Part>,
    /// Where the two clips of a transition are drawn for it to read. All of them take turns.
    sides: Option<[wgpu::Texture; 2]>,
    /// What the finished frame is drawn through. Its asset is where the clips are drawn then.
    whole: Option<State>,
    /// What is known of the files, so that an edit does not have them all opened again.
    known: HashMap<(PathBuf, Option<SystemTime>), Facts>,
    /// The frame that is read next.
    next: u32,
    range: Range,
    /// Whether reading stops at the end of the range, as with a [`Video`].
    bounded: bool,
}

/// A clip in its place.
struct Part {
    state: State,
    picture: Picture,
    path: PathBuf,
    fit: shader::Fit,
    /// The first frame it is in, and how many it is in.
    start: u32,
    frames: u32,
    /// What leads to the next clip.
    change: Option<Transition>,
}

struct Transition {
    state: State,
    /// How many seconds it takes where the sequence does not say.
    own: f64,
}

/// Where a clip's picture stands.
enum Picture {
    /// It is not needed for now.
    Away,
    /// It is a still that is being read, away from the preview.
    Reading(JoinHandle<Result<image::RgbaImage>>),
    Still,
    Video(Clip),
    /// It cannot be read, and is black.
    Failed,
}

/// Whether two clips show the same through the same.
fn is_same(one: &ClipPlan, other: &ClipPlan) -> bool {
    one.passes == other.passes && is_set_apart(one, other)
}

/// Whether two clips differ at most in what the shaders of their looks are set to.
fn is_set_apart(one: &ClipPlan, other: &ClipPlan) -> bool {
    (&one.path, one.modified) == (&other.path, other.modified)
        && shaders(&one.passes) == shaders(&other.passes)
}

/// What of a look has to be compiled or read again when it changes. Another second picture has
/// to be, and that can fail.
fn shaders(passes: &[PassSource]) -> Vec<(&str, Option<String>, bool)> {
    passes
        .iter()
        .map(|pass| {
            let texture = shader::chosen_texture(&pass.source, &pass.values);
            (pass.source.as_str(), texture, pass.off)
        })
        .collect()
}

/// A state for the new reel: one to go on using from the old, or a new one.
enum Made {
    Kept(usize),
    New(Box<State>),
}

impl Reel {
    /// Opens a sequence on the GPU of `host`. The clips of `old` that are in it as they were
    /// are taken over, and nothing is taken from it if this one cannot be played.
    pub(super) fn open(host: &State, plan: Plan, old: Option<&mut Reel>) -> Result<Self, Refusal> {
        let mut problems = Vec::new();
        let mut tell = |line: usize, message: String| problems.push(Problem { line, message });
        let mut known = HashMap::new();
        for clip in &plan.clips {
            let key = (clip.path.clone(), clip.modified);
            if known.contains_key(&key) {
                continue;
            }
            let facts = old.as_ref().and_then(|old| old.known.get(&key).copied());
            match facts.map_or_else(|| measure(&clip.path), Ok) {
                Ok(facts) => {
                    known.insert(key, facts);
                }
                Err(error) => tell(clip.line, format!("the clip cannot be read: {error:#}")),
            }
        }
        let facts = |clip: &ClipPlan| known.get(&(clip.path.clone(), clip.modified)).copied();

        let videos = || plan.clips.iter().filter(|clip| is_video(&clip.path));
        let rate = plan
            .rate
            .or_else(|| videos().find_map(facts).map(|facts| facts.frame_rate))
            .unwrap_or(STILL_FRAME_RATE)
            .clamp(1.0, 120.0);
        let size = plan
            .size
            .or_else(|| plan.clips.first().and_then(facts).map(|facts| facts.size))
            .unwrap_or((2, 2));
        let limit = host.device.limits().max_texture_dimension_2d;
        let size = (size.0.clamp(2, limit), size.1.clamp(2, limit));
        let frames_in = |seconds: f64| ((seconds * f64::from(rate)).round() as u32).max(1);

        let mut lengths = Vec::new();
        for clip in &plan.clips {
            let length = match facts(clip) {
                Some(facts) if is_video(&clip.path) => {
                    let end = clip
                        .seconds
                        .map_or(facts.seconds, |length| clip.from + length);
                    // An end written with a digit or two can be a little past the last frame.
                    let slack = 1.0 / f64::from(facts.frame_rate.max(1.0));
                    if clip.from >= facts.seconds || end > facts.seconds + slack {
                        tell(
                            clip.line,
                            format!("the video is only {:.2} s long", facts.seconds),
                        );
                    }
                    end - clip.from
                }
                _ => clip.seconds.unwrap_or(1.0),
            };
            lengths.push((length, frames_in(length)));
        }

        let old_sides = old
            .as_ref()
            .filter(|old| old.size == size)
            .and_then(|old| old.sides.clone());
        let sides = plan
            .clips
            .iter()
            .any(|clip| clip.change.is_some())
            .then(|| {
                old_sides.clone().unwrap_or_else(|| {
                    let format = host.config.format;
                    [(); 2].map(|()| create_texture(&host.device, size.0, size.1, format))
                })
            });

        // The clips' looks, and the transitions between them.
        let same_sides = old_sides.is_some();
        // A clip that is as it was goes before one whose look is only set to something else,
        // which is no reason to compile it or read the file again.
        let find = |clip: &ClipPlan, used: &[usize], same: fn(&ClipPlan, &ClipPlan) -> bool| {
            let old = old.as_ref()?;
            (0..old.parts.len()).find(|at| !used.contains(at) && same(&old.plan.clips[*at], clip))
        };
        let mut kept_parts = vec![None; plan.clips.len()];
        let mut used = Vec::new();
        for same in [is_same, is_set_apart] {
            for (clip, kept) in plan.clips.iter().zip(&mut kept_parts) {
                if kept.is_none() {
                    *kept = find(clip, &used, same);
                    used.extend(*kept);
                }
            }
        }
        let mut made = Vec::new();
        let mut used_changes = Vec::new();
        for (index, clip) in plan.clips.iter().enumerate() {
            let state = match kept_parts[index] {
                Some(at) => Made::Kept(at),
                None => {
                    let mut state = host.sibling();
                    for result in state.set_chain(clip.passes.clone(), true) {
                        if let Err(error) = result {
                            tell(
                                clip.line,
                                format!("its look has an error: {}", first(&error)),
                            );
                        }
                    }
                    Made::New(Box::new(state))
                }
            };
            let change = clip
                .change
                .as_ref()
                .zip(sides.as_ref())
                .and_then(|(change, sides)| {
                    // Other values are no reason to compile the shader again.
                    let same = |other: &ClipPlan| {
                        let other = other.change.as_ref();
                        other.is_some_and(|other| other.source == change.source)
                    };
                    let kept = old.as_ref().filter(|_| same_sides).and_then(|old| {
                        (0..old.parts.len()).find(|at| {
                            !used_changes.contains(at)
                                && old.parts[*at].change.is_some()
                                && same(&old.plan.clips[*at])
                        })
                    });
                    let (state, own) = match kept {
                        Some(at) => {
                            used_changes.push(at);
                            let own = old.as_ref().and_then(|old| old.parts[at].change.as_ref());
                            (Made::Kept(at), own.map_or(1.0, |change| change.own))
                        }
                        None => match open_change(host, change, sides) {
                            Ok((state, own)) => (Made::New(Box::new(state)), own),
                            Err(message) => {
                                tell(change.line, message);
                                return None;
                            }
                        },
                    };
                    let seconds = change.seconds.unwrap_or(own);
                    let frames = frames_in(seconds);
                    let after = lengths.get(index + 1).map_or(0, |(_, frames)| *frames);
                    let shorter = lengths[index].1.min(after);
                    if frames > shorter {
                        let shorter = f64::from(shorter) / f64::from(rate);
                        tell(
                            change.line,
                            format!(
                                "the transition takes {seconds:.2} s, and a clip beside it is only \
                             {shorter:.2} s long"
                            ),
                        );
                    }
                    Some((state, frames, own))
                });
            made.push((state, change));
        }
        for (index, pair) in made.windows(2).enumerate() {
            if let [(_, Some((_, before, _))), (_, Some((_, after, _)))] = pair
                && before + after > lengths[index + 1].1
                && *before.max(after) <= lengths[index + 1].1
            {
                tell(
                    plan.clips[index + 1].line,
                    "the transitions before and after the clip take longer than the clip"
                        .to_string(),
                );
            }
        }
        let whole = plan.look.as_ref().filter(|_| !plan.passes.is_empty());
        let whole = whole.map(|look| {
            let kept = old.as_ref().is_some_and(|old| {
                old.whole.is_some()
                    && old.size == size
                    && shaders(&old.plan.passes) == shaders(&plan.passes)
            });
            // The one there is stays as it is until nothing can go wrong any more.
            (!kept).then(|| {
                let mut state = host.sibling();
                state.set_texture_size(size.0, size.1, host.config.format);
                for result in state.set_chain(plan.passes.clone(), true) {
                    if let Err(error) = result {
                        tell(
                            look.line,
                            format!("the look has an error: {}", first(&error)),
                        );
                    }
                }
                state
            })
        });
        let mut layout = Layout {
            rate,
            places: Vec::new(),
        };
        let mut start = 0;
        for ((clip, (seconds, frames)), (_, change)) in plan.clips.iter().zip(&lengths).zip(&made) {
            let overlap = change.as_ref().map_or(0, |(_, frames, _)| *frames);
            layout.places.push(Place {
                start,
                frames: *frames,
                overlap,
                from: clip.from,
                seconds: *seconds,
                whole: facts(clip)
                    .filter(|_| is_video(&clip.path))
                    .map(|facts| facts.seconds),
            });
            // One that does not fit is a problem, told above.
            start += frames.saturating_sub(overlap);
        }
        if !problems.is_empty() {
            problems.sort_by_key(|problem| problem.line);
            let layout = plan
                .clips
                .iter()
                .all(|clip| facts(clip).is_some())
                .then_some(layout);
            return Err(Refusal { problems, layout });
        }

        // From here on nothing can go wrong, and the old one is taken apart.
        let mut old = old;
        let whole = whole.and_then(|new| {
            new.or_else(|| {
                let mut state = old.as_mut()?.whole.take()?;
                state.set_chain(plan.passes.clone(), false);
                Some(state)
            })
        });
        let (mut kept, mut kept_changes) = (Vec::new(), Vec::new());
        for mut part in old
            .map(|old| std::mem::take(&mut old.parts))
            .into_iter()
            .flatten()
        {
            kept_changes.push(part.change.take());
            kept.push(Some(part));
        }
        let mut parts: Vec<Part> = Vec::new();
        for ((clip, place), (state, change)) in plan.clips.iter().zip(&layout.places).zip(made) {
            let Place { start, frames, .. } = *place;
            let once = "each is taken over once";
            let (mut state, picture) = match state {
                Made::New(state) => (*state, Picture::Away),
                Made::Kept(at) => {
                    let mut part = kept[at].take().expect(once);
                    part.state.set_chain(clip.passes.clone(), false);
                    (part.state, part.picture)
                }
            };
            let seconds = |frames: u32| f64::from(frames) / f64::from(rate);
            state.part = Some((clip.from, seconds(frames)));
            state.video_path = is_video(&clip.path).then(|| clip.path.clone());
            let change = change.zip(clip.change.as_ref()).map(|(made, change)| {
                let (state, frames, own) = made;
                let mut state = match state {
                    Made::New(state) => *state,
                    Made::Kept(at) => {
                        let mut state = kept_changes[at].take().expect(once).state;
                        state.set_chain(vec![pass_of(change)], false);
                        state
                    }
                };
                set_length(&mut state, seconds(frames));
                Transition { state, own }
            });
            parts.push(Part {
                state,
                picture,
                path: clip.path.clone(),
                fit: clip.fit,
                start,
                frames,
                change,
            });
        }
        let frames = parts.last().map_or(1, |part| part.start + part.frames);
        Ok(Self {
            plan,
            layout,
            size,
            rate,
            frames,
            parts,
            sides,
            whole,
            known,
            next: 0,
            range: (None, None),
            bounded: true,
        })
    }

    /// The same sequence with decoders of its own.
    pub(super) fn again(&self, host: &State) -> Result<Self> {
        Self::open(host, self.plan.clone(), None).map_err(|refusal| {
            let problem = &refusal.problems[0];
            anyhow::anyhow!("line {}: {}", problem.line, problem.message)
        })
    }

    /// Seconds.
    pub(super) fn duration(&self) -> f64 {
        self.time(self.frames)
    }

    fn time(&self, frame: u32) -> f64 {
        f64::from(frame) / f64::from(self.rate)
    }

    /// The frame that is on screen at a time.
    fn frame_at(&self, time: f64) -> u32 {
        // A frame's own time can come back a hair short of it.
        ((time.max(0.0) * f64::from(self.rate) + 0.01) as u32).min(self.frames - 1)
    }

    pub(super) fn set_range(&mut self, range: Range) {
        self.range = range;
        self.bounded = true;
    }

    pub(super) fn rewind(&mut self) {
        self.next = self.first();
        self.bounded = true;
    }

    /// The first frame that is kept.
    fn first(&self) -> u32 {
        self.range.0.map_or(0, |start| self.frame_at(start))
    }

    pub(super) fn seek(&mut self, time: f64) {
        self.next = self.frame_at(time);
        self.bounded = self
            .range
            .1
            .is_none_or(|end| self.next <= self.frame_at(end));
    }

    pub(super) fn next_shot(&mut self) -> Option<Shot> {
        let number = self.next;
        let past = |end: f64| number > self.frame_at(end);
        if number >= self.frames || self.bounded && self.range.1.is_some_and(past) {
            return None;
        }
        self.next += 1;
        Some(Shot::Numbered(number, self.time(number)))
    }

    /// Has the shaders that build on their own output start over.
    pub(super) fn forget(&mut self) {
        for part in &mut self.parts {
            part.state.targets = None;
        }
        if let Some(whole) = &mut self.whole {
            whole.targets = None;
        }
    }

    /// Draws a frame of the sequence into `output`, which is as large as its frame. A clip
    /// that cannot be read is left black, and is an error the first time.
    pub(super) fn compose(&mut self, frame: u32, output: &wgpu::Texture) -> Result<()> {
        let ahead = (self.rate * AHEAD).ceil() as u32;
        let first = self.first();
        // The preview goes from the last frame to the first.
        let last = self
            .range
            .1
            .map_or(self.frames - 1, |end| self.frame_at(end));
        let turning = frame + ahead > last;
        let mut result = Ok(());
        for part in &mut self.parts {
            if part.holds(frame) {
                let loaded = part.load(true);
                result = result.and(loaded);
            } else if (frame..=frame + ahead).contains(&part.start) || turning && part.holds(first)
            {
                let loaded = part.load(false);
                result = result.and(loaded);
            } else {
                part.unload();
            }
        }

        let rate = f64::from(self.rate);
        let finished = output;
        let output = self.whole.as_ref().map_or(output, |whole| &whole.texture);
        let output = &output.clone();
        let index = self
            .parts
            .iter()
            .rposition(|part| part.start <= frame)
            .unwrap_or(0);
        let (before, after) = self.parts.split_at_mut(index);
        let after = &mut after[0];
        let leaving = before.last_mut().filter(|before| before.holds(frame));
        match (leaving, &self.sides) {
            (Some(before), Some(sides)) => {
                before.draw(frame, rate, &sides[0], self.size);
                after.draw(frame, rate, &sides[1], self.size);
                if let Some(Transition { state, .. }) = &mut before.change {
                    let number = frame - after.start;
                    state.texture_mipped.set(false);
                    draw(
                        state,
                        number,
                        rate,
                        0.0,
                        output,
                        self.size,
                        shader::Fit::Stretch,
                    );
                }
            }
            _ => after.draw(frame, rate, output, self.size),
        }
        let duration = self.duration();
        if let Some(whole) = &mut self.whole {
            // Like a chain over a video, it goes by the part of it that is kept.
            let start = self.range.0.unwrap_or(0.0);
            whole.part = Some((start, self.range.1.unwrap_or(duration) - start));
            whole.texture_mipped.set(false);
            if frame == first && whole.feeds_back() {
                whole.targets = None;
            }
            draw(
                whole,
                frame,
                rate,
                0.0,
                finished,
                self.size,
                shader::Fit::Stretch,
            );
        }
        result
    }

    /// The compiled shader each clip is drawn through first, and then the whole sequence.
    #[cfg(test)]
    pub(super) fn pipelines(&self) -> Vec<Option<wgpu::RenderPipeline>> {
        let states = self.parts.iter().map(|part| &part.state);
        states
            .chain(&self.whole)
            .map(|state| state.passes[0].pipeline.clone())
            .collect()
    }

    /// How many clips hold a picture.
    #[cfg(test)]
    pub(super) fn loaded(&self) -> usize {
        self.parts
            .iter()
            .filter(|part| !matches!(part.picture, Picture::Away))
            .count()
    }
}

impl Part {
    /// Whether the clip is in a frame.
    fn holds(&self, frame: u32) -> bool {
        (self.start..self.start + self.frames).contains(&frame)
    }

    /// Gets the clip's picture, and has it be there when this returns if it is needed `now`.
    fn load(&mut self, now: bool) -> Result<()> {
        if matches!(self.picture, Picture::Away) {
            self.picture = match is_video(&self.path) {
                true => {
                    let from = self.state.part.map_or(0.0, |(from, _)| from);
                    match Clip::open_at(&self.path, from) {
                        Ok((clip, first)) => {
                            let (width, height) = first.size();
                            let format = wgpu::TextureFormat::Bgra8Unorm;
                            self.state.set_texture_size(width, height, format);
                            self.state.upload(&first);
                            Picture::Video(clip)
                        }
                        Err(error) => return Err(self.fail(error)),
                    }
                }
                false => {
                    let limit = self.state.device.limits().max_texture_dimension_2d;
                    let path = self.path.clone();
                    Picture::Reading(std::thread::spawn(move || decode_image(&path, limit)))
                }
            };
        }
        if now && matches!(self.picture, Picture::Reading(_)) {
            let Picture::Reading(reading) = std::mem::replace(&mut self.picture, Picture::Still)
            else {
                unreachable!("it was just looked at");
            };
            let image = reading
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("its picture broke the decoder")));
            match image {
                Ok(image) => {
                    let (width, height) = image.dimensions();
                    let format = wgpu::TextureFormat::Rgba8Unorm;
                    self.state.set_texture_size(width, height, format);
                    self.state.texture_mipped.set(false);
                    write_texture(&self.state.queue, &self.state.texture, &image, width * 4);
                }
                Err(error) => return Err(self.fail(error)),
            }
        }
        Ok(())
    }

    fn fail(&mut self, error: anyhow::Error) -> anyhow::Error {
        self.unload();
        self.picture = Picture::Failed;
        error.context(format!("{} cannot be read", self.path.display()))
    }

    /// Lets go of what takes memory.
    fn unload(&mut self) {
        if matches!(self.picture, Picture::Away) {
            return;
        }
        self.picture = Picture::Away;
        self.state.targets = None;
        self.state.incoming.borrow_mut().take();
        self.state.in_flight.borrow_mut().clear();
        self.state
            .set_texture_size(1, 1, wgpu::TextureFormat::Rgba8Unorm);
        if let Some(Transition { state, .. }) = &mut self.change {
            state.targets = None;
        }
    }

    /// Draws the clip through its look as it is at a frame of the sequence, laid over the
    /// whole of `output`.
    fn draw(&mut self, frame: u32, rate: f64, output: &wgpu::Texture, size: (u32, u32)) {
        let number = frame - self.start;
        let from = self.state.part.map_or(0.0, |(from, _)| from);
        if let Picture::Video(clip) = &mut self.picture
            && let Some(shown) = clip.go_to_or_end(from + f64::from(number) / rate)
        {
            self.state.upload(&shown);
        }
        draw(&mut self.state, number, rate, from, output, size, self.fit);
    }
}

/// Draws a state's asset through its chain as it is at frame `number` of its time on screen,
/// `from` seconds after which its own clock was at zero, and lays the picture over the whole
/// of `output`.
fn draw(
    state: &mut State,
    number: u32,
    rate: f64,
    from: f64,
    output: &wgpu::Texture,
    size: (u32, u32),
    fit: shader::Fit,
) {
    let time = f64::from(number) / rate;
    state.follow(from + time);
    // The sound is waited for, so that the preview is as the export.
    state.listen(true);
    state.level = state.level_at(from + time);
    if number == 0 && state.feeds_back() {
        state.targets = None;
    }
    let own = (state.texture.width(), state.texture.height());
    let mut targets = match state.targets.take() {
        Some(targets) if targets.size == own => targets,
        _ => state.create_targets(own.0, own.1),
    };
    let mut encoder = state.device.create_command_encoder(&Default::default());
    let shown = base_view(&targets.shown);
    let delta = if number == 0 { 0.0 } else { 1.0 / rate };
    state.draw_chain(
        &mut encoder,
        &mut targets,
        &shown,
        None,
        wgpu::Color::BLACK,
        time as f32,
        delta as f32,
        number,
    );
    targets.mipped = 0;

    let frame = [size.0 as f32, size.1 as f32];
    let spread = fit.spread(frame, [own.0 as f32, own.1 as f32]);
    // Whole pixels, so that a clip of the frame's size keeps its own.
    let [width, height] = [0, 1].map(|axis| (frame[axis] / spread[axis]).round().max(1.0));
    let rect = [
        ((frame[0] - width) / 2.0).round(),
        ((frame[1] - height) / 2.0).round(),
        width,
        height,
    ];
    state.show_picture(
        &mut encoder,
        &mut targets,
        &base_view(output),
        wgpu::Color::BLACK,
        rect,
        size,
        false,
        None,
    );
    state.queue.submit([encoder.finish()]);
    state.targets = Some(targets);
}

/// Opens a transition that goes from the first of `sides` to the second, and returns it with
/// how many seconds its shader has it take.
fn open_change(
    host: &State,
    change: &Change,
    sides: &[wgpu::Texture; 2],
) -> Result<(State, f64), String> {
    let mut state = host.sibling();
    state.texture = sides[0].clone();
    state.texture_mips = state.create_mips(&state.texture);
    state.stand_in = Some(sides[1].clone());
    let results = state.set_chain(vec![pass_of(change)], true);
    if let Some(Err(error)) = results.first() {
        return Err(format!(
            "“{}” has an error: {}",
            change.shader,
            first(error)
        ));
    }
    let pass = &state.passes[0];
    let (Some(times), Some(_)) = (&pass.change, &pass.second) else {
        return Err(format!(
            "“{}” is not a transition: those have a @change and a @texture line",
            change.shader
        ));
    };
    let own = shader::number(&pass.set, &times.seconds).map_or(1.0, f64::from);
    Ok((state, own))
}

/// The shader of a transition with its values.
fn pass_of(change: &Change) -> PassSource {
    PassSource {
        source: change.source.clone(),
        values: change.values.clone(),
        off: false,
    }
}

/// Has a transition start at once and take all of its time on screen, `seconds`.
fn set_length(state: &mut State, seconds: f64) {
    state.part = Some((0.0, seconds));
    let pass = &mut state.passes[0];
    let Some(change) = pass.change.clone() else {
        return;
    };
    for param in &mut pass.set {
        if let ParamKind::Number { value, .. } = &mut param.kind {
            if param.name == change.moment {
                *value = 0.0;
            } else if param.name == change.seconds {
                *value = seconds as f32;
            }
        }
    }
    let bytes = shader::pack_params(&pass.set, 0.0);
    state.queue.write_buffer(&pass.params_buffer, 0, &bytes);
}

/// The size of a clip, and for a video how long it is.
fn measure(path: &Path) -> Result<Facts> {
    use image::ImageDecoder as _;

    if is_video(path) {
        return objc2::rc::autoreleasepool(|_| video::measure(path));
    }
    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let (width, height) = decoder.dimensions();
    let turned = matches!(
        decoder.orientation()?,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    );
    Ok(Facts {
        size: if turned {
            (height, width)
        } else {
            (width, height)
        },
        frame_rate: STILL_FRAME_RATE,
        seconds: 0.0,
    })
}

/// What an error comes down to.
fn first(error: &CompileError) -> String {
    let message = error.message.lines().next().unwrap_or_default();
    let message = message.trim_start_matches("error: ");
    match error.line {
        Some(line) => format!("{message} (line {line} of the shader)"),
        None => message.to_string(),
    }
}
