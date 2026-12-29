//! Sequences: clips and stills played one after another as one video, each with its own trim
//! and look, kept as a text file in `sequences/`. `sequences/trip.sequence` is the sequence
//! named "trip":
//!
//! ```text
//! size = 1920x1080
//! rate = 30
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
    /// What leads from it to the clip after it. `None` is a cut.
    pub change: Option<Change>,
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
            _ => tell(
                line,
                format!("there is no “{name}” for a whole sequence: it has size and rate"),
            ),
        }
    }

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
        Ok(Plan { size, rate, clips })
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
        change: None,
        path,
    };
    if !clip.path.is_file() {
        tell(section.line, format!("assets/ has no “{}”", section.name));
    }
    let mut to = None;
    let mut seconds = None;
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
            "look" => match read_look(value, library) {
                Ok(passes) => clip.passes = passes,
                Err(message) => tell(line, message),
            },
            "fit" => match Fit::parse(value) {
                Some(fit) => clip.fit = fit,
                None => tell(line, "fit is fill, fit or stretch".to_string()),
            },
            _ => tell(
                line,
                match video {
                    true => {
                        format!("there is no “{name}” for a clip: it has from, to, look and fit")
                    }
                    false => {
                        format!("there is no “{name}” for a still: it has seconds, look and fit")
                    }
                },
            ),
        }
    }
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

/// The passes of the look of a name, or of the shader of that name on its own.
fn read_look(name: &str, library: &Library) -> Result<Vec<PassSource>, String> {
    let saved = std::fs::read_to_string(looks::path(&library.looks_dir, name)).ok();
    let passes = match saved {
        Some(text) => looks::parse(&text),
        None if library.shader_path(name).is_some() => vec![looks::Pass {
            shader: name.to_string(),
            off: false,
            values: None,
        }],
        None => return Err(format!("there is no look and no shader named “{name}”")),
    };
    passes
        .into_iter()
        .filter(|pass| !pass.off)
        .map(|pass| {
            let source = library
                .shader_path(&pass.shader)
                .and_then(|path| std::fs::read_to_string(path).ok())
                .ok_or_else(|| {
                    format!(
                        "the look “{name}” needs “{}”, which is not in shaders/",
                        pass.shader
                    )
                })?;
            Ok(PassSource {
                source,
                values: pass.values.unwrap_or_default(),
                off: false,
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
            Some(_) => change.values.push((name.to_string(), value.to_string())),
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
        assert_eq!(second.passes.len(), 1);
        assert!(second.change.is_none());
        assert_eq!((third.from, third.seconds), (0.0, Some(2.0)));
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
