//! The shaders and assets on disk. The folders are the whole store: there is no database.

use crate::{render, sequence, shader};
use anyhow::Result;
use notify::Watcher as _;
use std::path::{Path, PathBuf};

pub struct Library {
    pub shaders_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub looks_dir: PathBuf,
    pub sequences_dir: PathBuf,
    /// Every `.wgsl` file under `shaders/`, sorted by path.
    pub shaders: Vec<PathBuf>,
    /// Those of them that can be a transition, with how many seconds each takes.
    pub transitions: Vec<(PathBuf, f64)>,
    /// Every image and video under `assets/`, sorted by path.
    pub assets: Vec<PathBuf>,
    /// Every `.sequence` file under `sequences/`, sorted by path.
    pub sequences: Vec<PathBuf>,
}

impl Library {
    pub fn open(root: &Path) -> Self {
        let mut library = Self {
            shaders_dir: root.join("shaders"),
            assets_dir: root.join("assets"),
            looks_dir: root.join("looks"),
            sequences_dir: root.join("sequences"),
            shaders: Vec::new(),
            transitions: Vec::new(),
            assets: Vec::new(),
            sequences: Vec::new(),
        };
        std::fs::create_dir_all(&library.shaders_dir).ok();
        std::fs::create_dir_all(&library.assets_dir).ok();
        std::fs::create_dir_all(&library.looks_dir).ok();
        std::fs::create_dir_all(&library.sequences_dir).ok();
        library.rescan();
        library
    }

    pub fn rescan(&mut self) {
        self.shaders = files_in(&self.shaders_dir, &|path| {
            path.extension()
                .is_some_and(|extension| extension == "wgsl")
        });
        self.transitions = self
            .shaders
            .iter()
            .filter_map(|path| {
                let source = std::fs::read_to_string(path).ok()?;
                Some((path.clone(), shader::transition_seconds(&source)?))
            })
            .collect();
        self.assets = files_in(&self.assets_dir, &render::is_asset);
        self.sequences = files_in(&self.sequences_dir, &sequence::is_sequence);
    }

    /// Calls `changed` from another thread whenever a file in the library changes.
    pub fn watch(&self, changed: impl Fn() + Send + 'static) -> Result<notify::RecommendedWatcher> {
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if event.is_ok_and(|event| !event.kind.is_access()) {
                    changed();
                }
            })?;
        watcher.watch(&self.shaders_dir, notify::RecursiveMode::Recursive)?;
        watcher.watch(&self.assets_dir, notify::RecursiveMode::Recursive)?;
        watcher.watch(&self.looks_dir, notify::RecursiveMode::NonRecursive)?;
        watcher.watch(&self.sequences_dir, notify::RecursiveMode::Recursive)?;
        Ok(watcher)
    }

    /// A path for a new shader that no file has yet.
    pub fn unused_shader_path(&self) -> PathBuf {
        unused_path(&self.shaders_dir, "wgsl")
    }

    /// A path for a new sequence that no file has yet.
    pub fn unused_sequence_path(&self) -> PathBuf {
        unused_path(&self.sequences_dir, sequence::EXTENSION)
    }

    /// The file of the shader listed under a name.
    pub fn shader_path(&self, name: &str) -> Option<&PathBuf> {
        self.shaders
            .iter()
            .find(|path| self.shader_name(path) == name)
    }

    /// The name a sequence is listed under: its path in `sequences/` without the extension.
    pub fn sequence_name(&self, path: &Path) -> String {
        path.strip_prefix(&self.sequences_dir)
            .unwrap_or(path)
            .with_extension("")
            .to_string_lossy()
            .into_owned()
    }

    /// The name a shader is listed under: its path in `shaders/` without the extension.
    pub fn shader_name(&self, path: &Path) -> String {
        path.strip_prefix(&self.shaders_dir)
            .unwrap_or(path)
            .with_extension("")
            .to_string_lossy()
            .into_owned()
    }

    /// The name an asset is listed under: its path in `assets/`, or its file name elsewhere.
    pub fn asset_name(&self, path: &Path) -> String {
        match path.strip_prefix(&self.assets_dir) {
            Ok(relative) => relative.to_string_lossy().into_owned(),
            Err(_) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
        }
    }
}

fn unused_path(dir: &Path, extension: &str) -> PathBuf {
    (1..)
        .map(|number| dir.join(format!("untitled-{number}.{extension}")))
        .find(|path| !path.exists())
        .expect("the range is unbounded")
}

fn files_in(dir: &Path, wanted: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else if wanted(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}
