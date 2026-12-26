//! Looks: a chain of shaders with each pass's own parameter values, kept as a text file in
//! `looks/`. `looks/printed tv.look` is the look named "printed tv":
//!
//! ```text
//! [halftone]
//! cell = 10.1
//! paper = #fde047
//!
//! [crt]
//! curvature = 0.12
//! ```
//!
//! The sections are the passes in order, each named after its shader in `shaders/`. A shader
//! may appear more than once. A line that says `off` under a section switches the pass off,
//! and one that says `defaults` makes it follow the shader's own values.

use crate::presets;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub name: String,
    pub passes: Vec<Pass>,
}

/// One pass of a look.
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    /// The shader, as `shaders/` lists it.
    pub shader: String,
    /// Whether the pass is switched off: kept in the chain, but not drawn.
    pub off: bool,
    /// The values of the shader's parameters, each spelled as the shader's file would spell
    /// it. `None` is a pass that follows the shader's own values, whatever they become.
    pub values: Option<Vec<(String, String)>>,
}

/// Reads what it can: lines that are not a `[shader]`, a `name = value`, `off` or `defaults`
/// are skipped.
pub fn parse(text: &str) -> Vec<Pass> {
    let mut passes: Vec<Pass> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(shader) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            passes.push(Pass {
                shader: shader.trim().to_string(),
                off: false,
                values: Some(Vec::new()),
            });
        } else if let Some(pass) = passes.last_mut() {
            match line {
                "off" => pass.off = true,
                "defaults" => pass.values = None,
                _ => {
                    if let Some((name, value)) = line.split_once('=')
                        && let Some(values) = &mut pass.values
                    {
                        values.push((name.trim().to_string(), value.trim().to_string()));
                    }
                }
            }
        }
    }
    passes
}

pub fn format(passes: &[Pass]) -> String {
    let mut text = String::new();
    for (index, pass) in passes.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&format!("[{}]\n", pass.shader));
        if pass.off {
            text.push_str("off\n");
        }
        match &pass.values {
            None => text.push_str("defaults\n"),
            Some(values) => {
                for (name, value) in values {
                    text.push_str(&format!("{name} = {value}\n"));
                }
            }
        }
    }
    text
}

/// The file that holds the look of a name.
pub fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.look"))
}

/// Every look in the folder, sorted by name.
pub fn load_all(dir: &Path) -> Vec<Look> {
    let mut looks = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "look")
        })
        .filter_map(|path| {
            Some(Look {
                name: path.file_stem()?.to_str()?.to_string(),
                passes: parse(&std::fs::read_to_string(&path).ok()?),
            })
        })
        .collect::<Vec<_>>();
    looks.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    looks
}

pub fn save(dir: &Path, look: &Look) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(path(dir, &look.name), format(&look.passes))
}

pub fn delete(dir: &Path, name: &str) -> std::io::Result<()> {
    std::fs::remove_file(path(dir, name))
}

/// A name as it can be a file's: without the characters a path gives meaning to.
pub fn clean_name(name: &str) -> String {
    presets::clean_name(name)
        .replace(['/', '\\', ':'], "-")
        .trim_start_matches('.')
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_survive_being_written_and_read() {
        let dir = std::env::temp_dir().join(format!("shader-lab-looks-{}", std::process::id()));
        let pass = |shader: &str, value: &str| Pass {
            shader: shader.to_string(),
            off: false,
            values: Some(vec![("amount".to_string(), value.to_string())]),
        };
        let look = Look {
            name: "double echo".to_string(),
            // The same shader twice, each with its own value.
            passes: vec![
                pass("echo", "0.5"),
                // Switched off, and following the shader's own values.
                Pass {
                    shader: "crt".to_string(),
                    off: true,
                    values: None,
                },
                pass("echo", "0.9"),
            ],
        };
        save(&dir, &look).unwrap();
        assert_eq!(load_all(&dir), vec![look]);
        delete(&dir, "double echo").unwrap();
        assert!(load_all(&dir).is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn names_cannot_leave_the_folder() {
        assert_eq!(clean_name(" ../a/b "), "-a-b");
    }
}
