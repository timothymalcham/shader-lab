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
//! may appear more than once.

use crate::presets::{self, Preset};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub name: String,
    /// Each pass's shader, as the name of the set, and the values of its parameters.
    pub passes: Vec<Preset>,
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
                passes: presets::sections(&std::fs::read_to_string(&path).ok()?),
            })
        })
        .collect::<Vec<_>>();
    looks.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    looks
}

pub fn save(dir: &Path, look: &Look) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(path(dir, &look.name), presets::format(&look.passes))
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
        let pass = |shader: &str, value: &str| Preset {
            name: shader.to_string(),
            values: vec![("amount".to_string(), value.to_string())],
        };
        let look = Look {
            name: "double echo".to_string(),
            // The same shader twice, each with its own value.
            passes: vec![pass("echo", "0.5"), pass("crt", "1"), pass("echo", "0.9")],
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
