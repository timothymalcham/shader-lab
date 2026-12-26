//! Named sets of parameter values, kept in a text file beside the shader they belong to:
//! `crt.presets` for `crt.wgsl`.
//!
//! ```text
//! [soft glow]
//! curvature = 0.12
//! tint = #ffcc88
//! roll = on
//! ```

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    /// Each parameter's name and its value as the shader's file would spell it.
    pub values: Vec<(String, String)>,
}

impl Preset {
    pub fn value(&self, param: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(name, _)| name == param)
            .map(|(_, value)| value.as_str())
    }
}

/// The file that holds the presets of the shader at `shader`.
pub fn path(shader: &Path) -> PathBuf {
    shader.with_extension("presets")
}

/// A shader's presets. A shader without a file has none.
pub fn load(shader: &Path) -> Vec<Preset> {
    std::fs::read_to_string(path(shader))
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// Writes a shader's presets, or removes the file when there are none left.
pub fn save(shader: &Path, presets: &[Preset]) -> std::io::Result<()> {
    let path = path(shader);
    if presets.is_empty() {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    std::fs::write(path, format(presets))
}

/// Reads what it can: lines that are neither a `[name]` nor a `name = value` are skipped.
pub fn parse(text: &str) -> Vec<Preset> {
    let mut presets: Vec<Preset> = Vec::new();
    for preset in sections(text) {
        // A name that appears twice keeps its first set of values.
        if !preset.name.is_empty() && presets.iter().all(|kept| kept.name != preset.name) {
            presets.push(preset);
        }
    }
    presets
}

/// Every `[name]` of the text with the values under it, in order.
pub fn sections(text: &str) -> Vec<Preset> {
    let mut sections: Vec<Preset> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            sections.push(Preset {
                name: name.trim().to_string(),
                values: Vec::new(),
            });
        } else if let Some((name, value)) = line.split_once('=')
            && let Some(section) = sections.last_mut()
        {
            section
                .values
                .push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    sections
}

pub fn format(presets: &[Preset]) -> String {
    let mut text = String::new();
    for (index, preset) in presets.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&format!("[{}]\n", preset.name));
        for (name, value) in &preset.values {
            text.push_str(&format!("{name} = {value}\n"));
        }
    }
    text
}

/// A name as it can be stored: on one line, without the brackets that would end it early.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '[' | ']') && !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_survive_being_written_and_read() {
        let presets = vec![
            Preset {
                name: "soft glow".into(),
                values: vec![
                    ("curvature".into(), "0.12".into()),
                    ("tint".into(), "#ffcc88".into()),
                ],
            },
            Preset {
                name: "harsh".into(),
                values: vec![("roll".into(), "on".into())],
            },
        ];
        assert_eq!(parse(&format(&presets)), presets);
        assert_eq!(presets[0].value("tint"), Some("#ffcc88"));
        assert_eq!(presets[0].value("roll"), None);
    }

    #[test]
    fn stray_lines_and_repeated_names_are_skipped() {
        let presets = parse("a = 1\n\n[one]\nnonsense\n a = 2 \n[one]\na = 3\n[]\na = 4\n");
        assert_eq!(
            presets,
            vec![Preset {
                name: "one".into(),
                values: vec![("a".into(), "2".into())],
            }]
        );
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  [my]\npreset "), "mypreset");
    }
}
