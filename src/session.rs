//! What was open when the app last ran, kept in `.session` beside `shaders/` so that the app
//! opens where it was left. Git ignores the file.
//!
//! ```text
//! asset = mandelbrot.png
//! shader = my-shader
//! still seconds = 5
//! export size = 720
//! sound = off
//! ```

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    /// The asset, as `assets/` lists it. `None` is the test card.
    pub asset: Option<String>,
    /// The shader, as `shaders/` lists it.
    pub shader: Option<String>,
    /// How long the video of an image was set to be.
    pub still_seconds: Option<u32>,
    /// The longest the shorter side of an export was set to be. `None` is the asset's size.
    pub export_size: Option<u32>,
    /// Whether the sound of videos was switched off.
    pub muted: bool,
}

pub fn path(root: &Path) -> PathBuf {
    root.join(".session")
}

/// The last session, if the app has run in this folder before.
pub fn load(root: &Path) -> Option<Session> {
    std::fs::read_to_string(path(root))
        .ok()
        .map(|text| parse(&text))
}

/// Reads what it can: lines it does not know are skipped.
pub fn parse(text: &str) -> Session {
    let mut session = Session::default();
    for (name, value) in text.lines().filter_map(|line| line.split_once('=')) {
        let value = value.trim();
        match name.trim() {
            "asset" => session.asset = Some(value.to_string()),
            "shader" => session.shader = Some(value.to_string()),
            "still seconds" => session.still_seconds = value.parse().ok(),
            "export size" => session.export_size = value.parse().ok(),
            "sound" => session.muted = value == "off",
            _ => {}
        }
    }
    session
}

pub fn format(session: &Session) -> String {
    let mut text = String::new();
    if let Some(asset) = &session.asset {
        text.push_str(&format!("asset = {asset}\n"));
    }
    if let Some(shader) = &session.shader {
        text.push_str(&format!("shader = {shader}\n"));
    }
    if let Some(seconds) = session.still_seconds {
        text.push_str(&format!("still seconds = {seconds}\n"));
    }
    if let Some(size) = session.export_size {
        text.push_str(&format!("export size = {size}\n"));
    }
    if session.muted {
        text.push_str("sound = off\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_survive_being_written_and_read() {
        let session = Session {
            asset: Some("clips/a = b.mp4".to_string()),
            shader: Some("glows/soft".to_string()),
            still_seconds: Some(10),
            export_size: Some(720),
            muted: true,
        };
        assert_eq!(parse(&format(&session)), session);
        // The test card without a shader.
        let empty = Session::default();
        assert_eq!(parse(&format(&empty)), empty);
        // What an earlier version of the app wrote.
        let old = parse("asset = a.png\nediting = 1\n\n[blend]\ndefaults\n");
        assert_eq!(old.asset.as_deref(), Some("a.png"));
        assert_eq!(old.shader, None);
    }
}
