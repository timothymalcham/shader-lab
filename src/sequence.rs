//! Sequences: clips and stills played one after another as one video, each with its own trim
//! and look, kept as a text file in `sequences/`. `sequences/trip.sequence` is the sequence
//! named "trip":
//!
//! ```text
//! size = 1920x1080
//! rate = 30
//! look = grain
//! grain.amount = 0.1
//!
//! [ocean.mp4]
//! from = 1.5
//! to = 4
//! look = printed tv
//!
//! [push]
//! seconds = 0.5
//! smear = 0.8
//!
//! [ocean.mp4]
//! from = 4
//! look = printed tv
//! crt.curvature = 0.3
//!
//! [beach.jpg]
//! seconds = 3
//! look = slow-zoom
//! fit = fill
//! ```
//!
//! The sections are in the order they play. One named after a file in `assets/` is a clip, and
//! one named after a shader is the transition from the clip before it to the clip after it,
//! which are both on screen while it lasts. Clips without one between them follow with a cut.
//!
//! A line like `crt.curvature` sets a parameter of one shader of a clip's look, for that clip
//! alone. The second time a shader is in a look, it goes by `crt 2`. A look above the first
//! section is of the whole sequence: the finished frame is drawn through it, transitions and
//! all.
//!
//! Unlike the other files of the library, this one is written by hand, so that whatever
//! cannot be read in it is told with its line.

pub mod edit;

use crate::{
    library::Library,
    looks,
    render::{self, PassSource},
    shader::{self, Fit},
};
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

pub const EXTENSION: &str = "sequence";

/// How many seconds a still is on screen when its section does not say.
const STILL_SECONDS: f64 = 5.0;
/// The longest a side of the frame may be.
const MAX_SIDE: u32 = 8192;

pub fn is_sequence(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == EXTENSION)
}

/// Something in the file that keeps it from being played.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// Counted from one.
    pub line: usize,
    pub message: String,
}

/// A sequence with everything its file names looked up, ready to be opened.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The size of the frame. `None` is that of the first clip.
    pub size: Option<(u32, u32)>,
    /// Frames per second. `None` is what the first video in it has.
    pub rate: Option<f32>,
    /// The shaders the finished frame is drawn through, clips and transitions alike.
    pub passes: Vec<PassSource>,
    /// Where they are from.
    pub look: Option<Look>,
    /// There is always at least one.
    pub clips: Vec<Clip>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// The line its section starts on.
    pub line: usize,
    pub path: PathBuf,
    /// When the file was last written, to tell when it has to be read again.
    pub modified: Option<SystemTime>,
    /// Where in the video it starts, in seconds. Zero for a still.
    pub from: f64,
    /// How many seconds it is on screen. `None` is to the end of the video.
    pub seconds: Option<f64>,
    pub fit: Fit,
    /// The shaders it is drawn through, at its own size.
    pub passes: Vec<PassSource>,
    /// Where they are from.
    pub look: Option<Look>,
    /// What leads from it to the clip after it. `None` is a cut.
    pub change: Option<Change>,
}

/// The look of a clip or of the whole sequence, or the shader it has instead.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The line that names it.
    pub line: usize,
    /// As it is in the file.
    pub name: String,
    /// One for each of the passes.
    pub passes: Vec<LookPass>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LookPass {
    /// What the pass goes by in lines that set it, before the dot.
    pub key: String,
    /// What the look sets it to, without the sequence's own lines.
    pub saved: Vec<(String, String)>,
}

/// A look that a line names, with its passes as they are put together.
struct Named<'a> {
    line: usize,
    name: &'a str,
    /// There are none if it cannot be read.
    passes: Vec<Dressed>,
}

struct Dressed {
    key: String,
    source: String,
    off: bool,
    saved: Vec<(String, String)>,
    own: Vec<(String, String)>,
}

/// What a line that sets a shader of a look starts with, and what of it it sets.
pub fn of_look(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once('.')
}

/// A transition from one clip to the next.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub line: usize,
    /// The shader's name, for telling what is wrong with it.
    pub shader: String,
    pub source: String,
    pub values: Vec<(String, String)>,
    /// `None` is as long as the shader's file has it.
    pub seconds: Option<f64>,
}

/// A `name = value` line.
struct Setting<'a> {
    line: usize,
    name: &'a str,
    value: &'a str,
}

struct Section<'a> {
    line: usize,
    name: &'a str,
    settings: Vec<Setting<'a>>,
}

/// Reads a sequence and looks up what it names in the library.
pub fn read(text: &str, library: &Library) -> Result<Plan, Vec<Problem>> {
    let mut problems = Vec::new();
    let (head, sections) = split(text, &mut problems);
    let mut tell = |line: usize, message: String| problems.push(Problem { line, message });

    let (mut size, mut rate) = (None, None);
    let mut look = None;
    let mut own = Vec::new();
    for Setting { line, name, value } in head {
        match name {
            "size" => match parse_size(value) {
                Some(parsed) => size = Some(parsed),
                None => tell(
                    line,
                    format!("a size is written as 1920x1080, with sides up to {MAX_SIDE}"),
                ),
            },
            "rate" => match value.parse::<f32>() {
                Ok(parsed) if (1.0..=120.0).contains(&parsed) => rate = Some(parsed),
                _ => tell(
                    line,
                    "the rate is a number of frames a second, from 1 to 120".to_string(),
                ),
            },
            "look" => look = Some(name_look(line, value, library, &mut tell)),
            _ => own.push(Setting { line, name, value }),
        }
    }
    let what = "a whole sequence: it has size, rate and look";
    let (passes, look) = wear(look, own, what, &mut tell);

    let mut clips: Vec<Clip> = Vec::new();
    // The transition that waits for the clip after it.
    let mut waiting: Option<Change> = None;
    for section in sections {
        if render::is_asset(Path::new(section.name)) {
            if let (Some(change), Some(before)) = (waiting.take(), clips.last_mut()) {
                before.change = Some(change);
            }
            clips.push(read_clip(section, library, &mut tell));
            continue;
        }
        let line = section.line;
        let Some(change) = read_change(section, library, &mut tell) else {
            continue;
        };
        if clips.is_empty() {
            tell(
                line,
                "a transition comes between two clips, and there is none before it".to_string(),
            );
        } else if let Some(earlier) = waiting.replace(change) {
            tell(
                line,
                format!("“{}” already leads to the next clip", earlier.shader),
            );
        }
    }
    if let Some(change) = waiting {
        tell(
            change.line,
            "a transition comes between two clips, and there is none after it".to_string(),
        );
    }
    if clips.is_empty() && problems.is_empty() {
        problems.push(Problem {
            line: 1,
            message: "there are no clips yet: [name.mp4] starts one from assets/".to_string(),
        });
    }
    if problems.is_empty() {
        Ok(Plan {
            size,
            rate,
            passes,
            look,
            clips,
        })
    } else {
        problems.sort_by_key(|problem| problem.line);
        Err(problems)
    }
}

/// The lines before the first section, and the sections.
fn split<'a>(text: &'a str, problems: &mut Vec<Problem>) -> (Vec<Setting<'a>>, Vec<Section<'a>>) {
    let mut head = Vec::new();
    let mut sections: Vec<Section> = Vec::new();
    for (index, content) in text.lines().enumerate() {
        let line = index + 1;
        let content = content.trim();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        if let Some(name) = content
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            sections.push(Section {
                line,
                name: name.trim(),
                settings: Vec::new(),
            });
        } else if let Some((name, value)) = content.split_once('=') {
            let setting = Setting {
                line,
                name: name.trim(),
                value: value.trim(),
            };
            match sections.last_mut() {
                Some(section) => section.settings.push(setting),
                None => head.push(setting),
            }
        } else {
            problems.push(Problem {
                line,
                message: "a line is a [section], a name = value, or a # note".to_string(),
            });
        }
    }
    (head, sections)
}

fn read_clip(section: Section, library: &Library, tell: &mut impl FnMut(usize, String)) -> Clip {
    // A whole path is left as it is by joining.
    let path = library.assets_dir.join(section.name);
    let video = render::is_video(&path);
    let mut clip = Clip {
        line: section.line,
        modified: std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok(),
        from: 0.0,
        seconds: (!video).then_some(STILL_SECONDS),
        fit: Fit::Fit,
        passes: Vec::new(),
        look: None,
        change: None,
        path,
    };
    if !clip.path.is_file() {
        tell(section.line, format!("assets/ has no “{}”", section.name));
    }
    let mut to = None;
    let mut seconds = None;
    let mut look = None;
    // The look can be named under the lines that set it.
    let mut own = Vec::new();
    for Setting { line, name, value } in section.settings {
        match name {
            "from" | "to" if !video => tell(
                line,
                format!("a still has no “{name}”: seconds says how long it is on screen"),
            ),
            "from" | "to" | "seconds" => match value.parse::<f64>() {
                Ok(time) if time.is_finite() && time >= 0.0 => match name {
                    "from" => clip.from = time,
                    "to" => to = Some((line, time)),
                    _ if time > 0.0 => seconds = Some((line, time)),
                    _ => tell(line, "a clip has to last longer than 0 seconds".to_string()),
                },
                _ => tell(line, format!("“{value}” is not a number of seconds")),
            },
            "look" => look = Some(name_look(line, value, library, tell)),
            "fit" => match Fit::parse(value) {
                Some(fit) => clip.fit = fit,
                None => tell(line, "fit is fill, fit or stretch".to_string()),
            },
            _ => own.push(Setting { line, name, value }),
        }
    }
    let what = match video {
        true => "a clip: it has from, to, look and fit",
        false => "a still: it has seconds, look and fit",
    };
    (clip.passes, clip.look) = wear(look, own, what, tell);
    match (to, seconds) {
        (Some(_), Some((line, _))) => tell(
            line,
            "a clip ends at its “to” or after its “seconds”, not both".to_string(),
        ),
        (Some((line, to)), None) if to <= clip.from => {
            tell(line, "the clip ends before it starts".to_string());
        }
        (Some((_, to)), None) => clip.seconds = Some(to - clip.from),
        (None, Some((_, seconds))) => clip.seconds = Some(seconds),
        (None, None) => {}
    }
    clip
}

/// Reads the look that a line names.
fn name_look<'a>(
    line: usize,
    name: &'a str,
    library: &Library,
    tell: &mut impl FnMut(usize, String),
) -> Named<'a> {
    let passes = read_look(name, library).unwrap_or_else(|message| {
        tell(line, message);
        Vec::new()
    });
    Named { line, name, passes }
}

/// Sets a look to what the lines `own` have for it. They are of `what`, for telling what is
/// wrong with them.
fn wear(
    mut look: Option<Named>,
    own: Vec<Setting>,
    what: &str,
    tell: &mut impl FnMut(usize, String),
) -> (Vec<PassSource>, Option<Look>) {
    for Setting { line, name, value } in own {
        if let Err(message) = set_look(look.as_mut(), name, value, what) {
            tell(line, message);
        }
    }
    let Some(Named { line, name, passes }) = look else {
        return (Vec::new(), None);
    };
    let (mut sources, mut kept) = (Vec::new(), Vec::new());
    for pass in passes.into_iter().filter(|pass| !pass.off) {
        let mut values = pass.own;
        let set = |name: &String| values.iter().any(|(own, _)| own == name);
        let rest = pass.saved.iter().filter(|(name, _)| !set(name));
        let rest = rest.cloned().collect::<Vec<_>>();
        values.extend(rest);
        sources.push(PassSource {
            source: pass.source,
            values,
            off: false,
        });
        kept.push(LookPass {
            key: pass.key,
            saved: pass.saved,
        });
    }
    let look = Look {
        line,
        name: name.to_string(),
        passes: kept,
    };
    (sources, Some(look))
}

/// Sets what a line names of a look, or says why it cannot.
fn set_look(look: Option<&mut Named>, name: &str, value: &str, what: &str) -> Result<(), String> {
    let has = |pass: &Dressed, name: &str| {
        let params = shader::parse_params(&pass.source).unwrap_or_default();
        params.into_iter().find(|param| param.name == name)
    };
    let Some((key, param)) = of_look(name) else {
        // It may be meant for the look.
        let pass = look.and_then(|look| {
            let mut passes = look.passes.iter();
            passes.find(|pass| has(pass, name).is_some())
        });
        return Err(match pass {
            Some(pass) => format!("to set “{name}” of the look, write {}.{name}", pass.key),
            None => format!("there is no “{name}” for {what}"),
        });
    };
    let Some(Named {
        name: look, passes, ..
    }) = look
    else {
        return Err(format!("there is no look here for “{name}” to set"));
    };
    if passes.is_empty() {
        // The look itself is what is wrong.
        return Ok(());
    }
    let Some(pass) = passes.iter_mut().find(|pass| pass.key == key) else {
        return Err(format!("the look “{look}” has no “{key}”"));
    };
    let known = match param == shader::TEXTURE {
        true => shader::parse_texture(&pass.source).is_ok_and(|texture| texture.is_some()),
        false => match has(pass, param) {
            Some(param) if param.kind.with_text(value).is_none() => {
                return Err(format!("“{value}” is not a value for “{name}”"));
            }
            found => found.is_some(),
        },
    };
    // What is wrong with the shader itself is told when it is compiled.
    if !known && shader::parse_params(&pass.source).is_ok() {
        return Err(format!("“{key}” has no “{param}”"));
    }
    // The last line holds, which is the one that the app changes.
    pass.own.retain(|(own, _)| own != param);
    pass.own.push((param.to_string(), value.to_string()));
    Ok(())
}

/// How a clip names a shader for its look: by its file if there is a look of the same name.
pub fn shader_look(name: &str, library: &Library) -> String {
    match looks::path(&library.looks_dir, name).exists() {
        true => format!("{name}{SHADER_EXTENSION}"),
        false => name.to_string(),
    }
}

/// What tells a shader from a look of the same name.
const SHADER_EXTENSION: &str = ".wgsl";

/// The passes of the look of a name, or of the shader of that name on its own.
fn read_look(name: &str, library: &Library) -> Result<Vec<Dressed>, String> {
    let saved = std::fs::read_to_string(looks::path(&library.looks_dir, name)).ok();
    let shader = name.strip_suffix(SHADER_EXTENSION).unwrap_or(name);
    let passes = match saved {
        Some(text) => looks::parse(&text),
        None if library.shader_path(shader).is_some() => vec![looks::Pass {
            shader: shader.to_string(),
            off: false,
            values: None,
        }],
        None => return Err(format!("there is no look and no shader named “{name}”")),
    };
    let mut before: Vec<String> = Vec::new();
    passes
        .into_iter()
        .map(|pass| {
            let earlier = before.iter().filter(|name| **name == pass.shader).count();
            let key = match earlier {
                0 => pass.shader.clone(),
                _ => format!("{} {}", pass.shader, earlier + 1),
            };
            before.push(pass.shader.clone());
            let source = library
                .shader_path(&pass.shader)
                .and_then(|path| std::fs::read_to_string(path).ok());
            let source = match source {
                Some(source) => source,
                // One that is switched off is not missed.
                None if pass.off => String::new(),
                None => {
                    return Err(format!(
                        "the look “{name}” needs “{}”, which is not in shaders/",
                        pass.shader
                    ));
                }
            };
            Ok(Dressed {
                key,
                source,
                off: pass.off,
                saved: pass.values.unwrap_or_default(),
                own: Vec::new(),
            })
        })
        .collect()
}

fn read_change(
    section: Section,
    library: &Library,
    tell: &mut impl FnMut(usize, String),
) -> Option<Change> {
    let Some(source) = library
        .shader_path(section.name)
        .and_then(|path| std::fs::read_to_string(path).ok())
    else {
        tell(
            section.line,
            format!(
                "“{}” is neither a file with its extension, for a clip, nor a shader, for a \
                 transition",
                section.name
            ),
        );
        return None;
    };
    // What is wrong with the shader itself is told when it is compiled.
    let params = shader::parse_params(&source).unwrap_or_default();
    let mut change = Change {
        line: section.line,
        shader: section.name.to_string(),
        source,
        values: Vec::new(),
        seconds: None,
    };
    for Setting { line, name, value } in section.settings {
        if name == "seconds" {
            match value.parse::<f64>() {
                Ok(seconds) if seconds.is_finite() && seconds > 0.0 => {
                    change.seconds = Some(seconds);
                }
                _ => tell(line, format!("“{value}” is not a number of seconds")),
            }
            continue;
        }
        if name == "moment" {
            tell(
                line,
                "a transition is where the two clips meet, so it has no moment".to_string(),
            );
            continue;
        }
        let param = params
            .iter()
            .find(|param| param.name == name && !param.is_for_second());
        match param {
            None => tell(line, format!("“{}” has no “{name}”", change.shader)),
            Some(param) if param.kind.with_text(value).is_none() => {
                tell(line, format!("“{value}” is not a value for “{name}”"));
            }
            Some(_) => {
                // The last line holds, which is the one that the app changes.
                change.values.retain(|(other, _)| other != name);
                change.values.push((name.to_string(), value.to_string()));
            }
        }
    }
    Some(change)
}

fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (width, height) = text.split_once(['x', '×'])?;
    let side = |text: &str| {
        let side = text.trim().parse::<u32>().ok()?;
        (2..=MAX_SIDE).contains(&side).then_some(side)
    };
    Some((side(width)?, side(height)?))
}

/// The name a clip of a file goes by: its path in `assets/`, or the whole path elsewhere.
pub fn clip_name(path: &Path, library: &Library) -> String {
    path.strip_prefix(&library.assets_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// What a new sequence starts as: the first few assets, one after another.
pub fn template(library: &Library) -> String {
    let mut text = "\
# The clips play in this order. Drag them in the strip under the preview, or move a section.
#
# A clip is a file in assets/. A video has from and to, in seconds, and a still has seconds.
# Both can have look (a look or a shader) and fit (fit, fill or stretch).
# A transition between two clips is the name of its shader, like [push], with seconds.
"
    .to_string();
    for path in library
        .assets
        .iter()
        // Tables and noise for shaders to read are not for looking at.
        .filter(|path| path.parent() == Some(&library.assets_dir))
        .take(3)
    {
        text.push_str(&format!("\n[{}]\n", library.asset_name(path)));
        if !render::is_video(path) {
            text.push_str("seconds = 3\n");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library in a folder of its own, with a look, a transition and empty files for assets.
    fn library(name: &str) -> (PathBuf, Library) {
        let root = std::env::temp_dir().join(format!("shader-lab-{name}-{}", std::process::id()));
        let library = Library::open(&root);
        let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
        write(library.assets_dir.join("a.mp4"), "");
        write(library.assets_dir.join("b.png"), "");
        write(library.shaders_dir.join("dim.wgsl"), "// @param by 0.5 0 1");
        write(
            library.shaders_dir.join("wipe.wgsl"),
            "// @param moment 0.5 0 1\n// @param seconds 1 0 5\n// @param soft 0 0 1\n",
        );
        write(
            library.looks_dir.join("dark.look"),
            "[dim]\nby = 0.2\n\n[wipe]\noff\n\n[dim]\n",
        );
        let library = Library::open(&root);
        (root, library)
    }

    #[test]
    fn a_sequence_is_read_with_what_it_names() {
        let (root, library) = library("sequence");
        let text = "\
# A note.
size = 640 x 480
rate = 24

[a.mp4]
from = 1.5
to = 4
look = dark

[wipe]
seconds = 0.5
soft = 0.2->0.8

[b.png]
look = dim
fit = fill

[a.mp4]
seconds = 2
";
        let plan = read(text, &library).unwrap();
        assert_eq!((plan.size, plan.rate), (Some((640, 480)), Some(24.0)));
        let [first, second, third] = &plan.clips[..] else {
            panic!("{} clips", plan.clips.len());
        };
        assert_eq!((first.from, first.seconds), (1.5, Some(2.5)));
        // The pass that is off is not drawn.
        assert_eq!(first.passes.len(), 2);
        assert_eq!(
            first.passes[0].values,
            [("by".to_string(), "0.2".to_string())]
        );
        let change = first.change.as_ref().unwrap();
        assert_eq!((change.line, change.seconds), (10, Some(0.5)));
        assert_eq!(
            change.values,
            [("soft".to_string(), "0.2->0.8".to_string())]
        );
        assert_eq!((second.seconds, second.fit), (Some(5.0), Fit::Fill));
        let look = second.look.as_ref().unwrap();
        assert_eq!((look.name.as_str(), look.passes.len()), ("dim", 1));
        assert_eq!(second.passes.len(), 1);
        assert!(second.change.is_none());
        assert_eq!((third.from, third.seconds), (0.0, Some(2.0)));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_clip_sets_the_look_for_itself() {
        let (root, library) = library("sequence-own");
        let text = "\
[a.mp4]
dim.by = 0.7
look = dark
wipe.soft = 0.4
dim 2.by = 0.1
dim 2.by = 0.3

[a.mp4]
look = dark
";
        let plan = read(text, &library).unwrap();
        let by = |clip: usize, pass: usize| {
            let pass = &plan.clips[clip].passes[pass];
            let mut params = shader::parse_params(&pass.source).unwrap();
            shader::set_values(&mut params, &pass.values);
            shader::number(&params, "by").unwrap()
        };
        assert_eq!((by(0, 0), by(0, 1)), (0.7, 0.3));
        assert_eq!(
            (by(1, 0), by(1, 1)),
            (0.2, 0.5),
            "the other keeps the look's"
        );
        let look = plan.clips[0].look.as_ref().unwrap();
        let keys = look.passes.iter().map(|pass| pass.key.as_str());
        assert_eq!(keys.collect::<Vec<_>>(), ["dim", "dim 2"]);
        let saved = [("by".to_string(), "0.2".to_string())];
        assert_eq!(look.passes[0].saved, saved);

        // A look can have the name of a shader, and the extension tells them apart.
        assert_eq!(shader_look("dim", &library), "dim");
        std::fs::write(library.looks_dir.join("dim.look"), "[wipe]\n").unwrap();
        assert_eq!(shader_look("dim", &library), "dim.wgsl");
        for (name, key) in [("dim", "wipe"), ("dim.wgsl", "dim")] {
            let plan = read(&format!("[b.png]\nlook = {name}"), &library).unwrap();
            assert_eq!(plan.clips[0].look.as_ref().unwrap().passes[0].key, key);
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_whole_sequence_has_a_look_too() {
        let (root, library) = library("sequence-whole");
        let text = "\
rate = 24
dim.by = 0.7
look = dark

[a.mp4]
look = dim
";
        let plan = read(text, &library).unwrap();
        let look = plan.look.as_ref().unwrap();
        assert_eq!((look.line, look.name.as_str()), (3, "dark"));
        assert_eq!((look.passes.len(), plan.passes.len()), (2, 2));
        let own = ("by".to_string(), "0.7".to_string());
        assert_eq!(plan.passes[0].values, [own]);
        assert_eq!(plan.clips[0].passes[0].values, [], "the clip's is its own");
        assert_eq!(read("[a.mp4]", &library).unwrap().look, None);

        let lines = |text: &str| {
            let problems = read(text, &library).unwrap_err();
            problems
                .iter()
                .map(|problem| problem.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines("look = none\nhue = 1\n[a.mp4]"), [1, 2]);
        assert_eq!(lines("dim.by = 1\n[a.mp4]\nlook = dim"), [1]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn what_is_wrong_is_told_with_its_line() {
        let (root, library) = library("sequence-problems");
        let lines = |text: &str| {
            read(text, &library)
                .unwrap_err()
                .into_iter()
                .map(|problem| problem.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(""), [1]);
        assert_eq!(lines("size = big\nrate = 0\nmood = 1\n[a.mp4]"), [1, 2, 3]);
        assert_eq!(lines("[a.mp4]\nfrom = 3\nto = 2"), [3]);
        assert_eq!(lines("[a.mp4]\nto = 2\nseconds = 2"), [3]);
        assert_eq!(
            lines("[b.png]\nfrom = 1\nlook = none\nfit = wide"),
            [2, 3, 4]
        );
        assert_eq!(lines("[c.mp4]\nwhat"), [1, 2]);
        // Transitions have a clip on either side.
        assert_eq!(lines("[wipe]\n[a.mp4]\n[wipe]"), [1, 3]);
        assert_eq!(lines("[a.mp4]\n[wipe]\n[wipe]\n[b.png]"), [3]);
        assert_eq!(
            lines("[a.mp4]\n[wipe]\nmoment = 1\nhard = 1\nsoft = red\n[b.png]"),
            [3, 4, 5]
        );
        assert_eq!(lines("[a.mp4]\n[nothing]\n[b.png]"), [2]);
        // What sets a look has to name something of it.
        assert_eq!(lines("[a.mp4]\ndim.by = 1"), [2]);
        assert_eq!(
            lines(
                "[a.mp4]\nlook = dim\nwipe.soft = 1\ndim.hue = 1\ndim.by = red\n\
                 dim.@texture = b.png\nby = 1"
            ),
            [3, 4, 5, 6, 7]
        );
        assert_eq!(lines("[a.mp4]\nlook = none\ndim.by = 1"), [2]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_new_sequence_can_be_played() {
        let (root, library) = library("sequence-template");
        let plan = read(&template(&library), &library).unwrap();
        assert_eq!(plan.clips.len(), 2);
        std::fs::remove_dir_all(root).ok();
    }
}
