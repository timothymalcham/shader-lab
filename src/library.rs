//! The shaders and assets on disk. The folders are the whole store: there is no database.

use crate::render;
use anyhow::{Context as _, Result};
use notify::Watcher as _;
use std::{
    io::Read as _,
    path::{Path, PathBuf},
};

pub struct Library {
    pub shaders_dir: PathBuf,
    pub assets_dir: PathBuf,
    /// Every `.wgsl` file under `shaders/`, sorted by path.
    pub shaders: Vec<PathBuf>,
    /// Every image and video under `assets/`, sorted by path.
    pub assets: Vec<PathBuf>,
}

impl Library {
    pub fn open(root: &Path) -> Self {
        let mut library = Self {
            shaders_dir: root.join("shaders"),
            assets_dir: root.join("assets"),
            shaders: Vec::new(),
            assets: Vec::new(),
        };
        std::fs::create_dir_all(&library.shaders_dir).ok();
        std::fs::create_dir_all(&library.assets_dir).ok();
        library.rescan();
        library
    }

    pub fn rescan(&mut self) {
        self.shaders = files_in(&self.shaders_dir, &|path| {
            path.extension()
                .is_some_and(|extension| extension == "wgsl")
        });
        self.assets = files_in(&self.assets_dir, &render::is_asset);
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
        Ok(watcher)
    }

    /// A path for a new shader that no file has yet.
    pub fn unused_shader_path(&self) -> PathBuf {
        (1..)
            .map(|number| self.shaders_dir.join(format!("untitled-{number}.wgsl")))
            .find(|path| !path.exists())
            .expect("the range is unbounded")
    }

    /// The name a shader is listed under: its path in `shaders/` without the extension.
    pub fn shader_name(&self, path: &Path) -> String {
        path.strip_prefix(&self.shaders_dir)
            .unwrap_or(path)
            .with_extension("")
            .to_string_lossy()
            .into_owned()
    }

    /// The name an asset is listed under: its path in `assets/`.
    pub fn asset_name(&self, path: &Path) -> String {
        path.strip_prefix(&self.assets_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }
}

/// Copies a file into `dir` and returns where it is there. A file that is there already is
/// left as it is: the copy gets another name if one of its own is taken, and is not made if
/// that one is the same file.
pub fn import(file: &Path, dir: &Path) -> Result<PathBuf> {
    if file.starts_with(dir) {
        return Ok(file.to_path_buf());
    }
    let name = file.file_name().context("the file has no name")?;
    let stem = file.file_stem().unwrap_or(name).to_string_lossy();
    let extension = file.extension().unwrap_or_default().to_string_lossy();
    for number in 1.. {
        let path = match number {
            1 => dir.join(name),
            _ => dir.join(format!("{stem}-{number}.{extension}")),
        };
        if !path.exists() {
            // The folder is watched, and hidden files are passed over: nothing is listed
            // before all of it is there.
            let partial = dir.join(format!(".{}.part", name.to_string_lossy()));
            let copied = std::fs::copy(file, &partial)
                .and_then(|_| std::fs::rename(&partial, &path))
                .with_context(|| format!("{} could not be copied", name.to_string_lossy()));
            if copied.is_err() {
                std::fs::remove_file(&partial).ok();
            }
            return copied.map(|()| path);
        }
        if is_same(file, &path).unwrap_or(false) {
            return Ok(path);
        }
    }
    unreachable!("the range is unbounded")
}

/// Whether two files have the same contents.
fn is_same(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let length = a.metadata()?.len();
    if length != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    let mut rest = length;
    while rest > 0 {
        let part = rest.min(left.len() as u64) as usize;
        a.read_exact(&mut left[..part])?;
        b.read_exact(&mut right[..part])?;
        if left[..part] != right[..part] {
            return Ok(false);
        }
        rest -= part as u64;
    }
    Ok(true)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_imported_file_replaces_none() {
        let root = std::env::temp_dir().join(format!("shader-lab-{}-import", std::process::id()));
        let (from, assets) = (root.join("from"), root.join("assets"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&assets).unwrap();
        let file = from.join("a.b.png");
        let bring = |contents: &str| {
            std::fs::write(&file, contents).unwrap();
            let path = import(&file, &assets).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
            path.file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(bring("one"), "a.b.png");
        assert_eq!(bring("two"), "a.b-2.png");
        // The same file again is the one that is there.
        assert_eq!(bring("one"), "a.b.png");
        assert_eq!(bring("two"), "a.b-2.png");
        assert_eq!(files_in(&assets, &|_| true).len(), 2);
        let there = assets.join("a.b.png");
        assert_eq!(import(&there, &assets).unwrap(), there);
        assert!(import(&from.join("gone.png"), &assets).is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
