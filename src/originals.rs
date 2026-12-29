//! What a shader's parameters were before its controls changed them, so that they can be put
//! back. Kept in `.originals` beside `shaders/`, which git ignores, since a control writes its
//! value over the one in the shader's file.
//!
//! ```text
//! [my-shader]
//! radius = 12 | 35.9
//! ```
//!
//! The value behind the line is the one a control wrote last. A parameter that has another has
//! been given it by hand or by an agent, and that is its original then.

use crate::presets::{self, Preset};
use std::path::{Path, PathBuf};

struct Original {
    param: String,
    text: String,
    /// What controls have written since, the one in the shader's text last. There can be more
    /// than one because an undo in the editor goes back through them.
    written: Vec<String>,
}

impl Original {
    /// Notes what the shader's text has now. Returns whether that is known here.
    fn is_at(&mut self, text: &str) -> bool {
        if let Some(at) = self.written.iter().position(|written| written == text) {
            let written = self.written.remove(at);
            self.written.push(written);
            return true;
        }
        self.text == text
    }
}

pub struct Originals {
    path: PathBuf,
    /// The file as it was last read or written.
    on_disk: String,
    /// By the name of the shader.
    shaders: Vec<(String, Vec<Original>)>,
}

impl Originals {
    pub fn load(root: &Path) -> Self {
        let path = root.join(".originals");
        let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
        Self {
            shaders: parse(&on_disk),
            path,
            on_disk,
        }
    }

    /// A parameter's value from before controls changed it, if they have.
    pub fn get(&self, shader: &str, param: &str) -> Option<&str> {
        let (_, originals) = self.shaders.iter().find(|(name, _)| name == shader)?;
        let original = originals.iter().find(|original| original.param == param)?;
        Some(&original.text)
    }

    /// Notes that a control writes `new` over `old` in the shader's text.
    pub fn changed(&mut self, shader: &str, param: &str, old: &str, new: &str) {
        let at = match self.shaders.iter().position(|(name, _)| name == shader) {
            Some(at) => at,
            None => {
                self.shaders.push((shader.to_string(), Vec::new()));
                self.shaders.len() - 1
            }
        };
        let originals = &mut self.shaders[at].1;
        originals.retain_mut(|original| original.param != param || original.is_at(old));
        let original = match originals.iter_mut().find(|known| known.param == param) {
            Some(original) => original,
            None => {
                originals.push(Original {
                    param: param.to_string(),
                    text: old.to_string(),
                    written: Vec::new(),
                });
                originals.last_mut().expect("one was just added")
            }
        };
        if !original.is_at(new) {
            original.written.push(new.to_string());
        }
        self.save();
    }

    /// Forgets the originals of parameters that something else than a control has changed since.
    /// `values` are the names and values in the shader's text.
    pub fn compare<'a>(&mut self, shader: &str, values: impl Iterator<Item = (&'a str, &'a str)>) {
        let Some((_, originals)) = self.shaders.iter_mut().find(|(name, _)| name == shader) else {
            return;
        };
        for (param, text) in values {
            originals.retain_mut(|original| original.param != param || original.is_at(text));
        }
        self.save();
    }

    fn save(&mut self) {
        let text = format(&self.shaders);
        if text == self.on_disk {
            return;
        }
        if let Err(error) = std::fs::write(&self.path, &text) {
            eprintln!("the original values could not be saved: {error}");
        }
        self.on_disk = text;
    }
}

/// The file is laid out as one of presets is, with a shader for each preset.
fn parse(text: &str) -> Vec<(String, Vec<Original>)> {
    let shaders = presets::parse(text).into_iter().map(|shader| {
        let originals = shader.values.into_iter().filter_map(|(param, values)| {
            let (text, written) = values.split_once('|')?;
            Some(Original {
                param,
                text: text.trim().to_string(),
                written: vec![written.trim().to_string()],
            })
        });
        (shader.name, originals.collect())
    });
    shaders.collect()
}

fn format(shaders: &[(String, Vec<Original>)]) -> String {
    let shaders = shaders.iter().filter_map(|(name, originals)| {
        let values = originals.iter().filter_map(|original| {
            let written = original.written.last()?;
            let values = format!("{} | {written}", original.text);
            Some((original.param.clone(), values))
        });
        let values = values.collect::<Vec<_>>();
        (!values.is_empty()).then(|| Preset {
            name: name.clone(),
            values,
        })
    });
    presets::format(&shaders.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty(name: &str) -> Originals {
        let root = std::env::temp_dir().join(format!("originals-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::remove_file(root.join(".originals")).ok();
        Originals::load(&root)
    }

    #[test]
    fn the_first_value_is_kept_through_changes_and_restarts() {
        let mut originals = empty("kept");
        originals.changed("glow", "size", "2.60", "3");
        originals.changed("glow", "size", "3", "4->5");
        originals.changed("other", "size", "1", "2");
        assert_eq!(originals.get("glow", "size"), Some("2.60"));
        assert_eq!(originals.get("glow", "tint"), None);

        let mut again = Originals::load(originals.path.parent().unwrap());
        again.compare("glow", [("size", "4->5")].into_iter());
        assert_eq!(again.get("glow", "size"), Some("2.60"));
        assert_eq!(again.get("other", "size"), Some("1"));
        // Putting it back is a change like any other, and it can be changed again.
        again.changed("glow", "size", "4->5", "2.60");
        again.changed("glow", "size", "2.60", "7");
        assert_eq!(again.get("glow", "size"), Some("2.60"));
        std::fs::remove_dir_all(originals.path.parent().unwrap()).ok();
    }

    #[test]
    fn a_value_written_by_hand_is_the_original() {
        let mut originals = empty("by-hand");
        originals.changed("glow", "size", "1", "2");
        originals.changed("glow", "size", "2", "3");
        // An undo of the last change is not one by hand.
        originals.compare("glow", [("size", "2")].into_iter());
        assert_eq!(originals.get("glow", "size"), Some("1"));
        originals.compare("glow", [("size", "9")].into_iter());
        assert_eq!(originals.get("glow", "size"), None);
        // Even when a control changes it before it has been compared.
        originals.changed("glow", "size", "9", "10");
        originals.changed("glow", "size", "20", "21");
        assert_eq!(originals.get("glow", "size"), Some("20"));
        std::fs::remove_dir_all(originals.path.parent().unwrap()).ok();
    }
}
