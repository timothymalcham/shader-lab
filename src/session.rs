//! What was open when the app last ran, kept in `.session` beside `shaders/` so that the app
//! opens where it was left. Git ignores the file.
//!
//! ```text
//! asset = mandelbrot.png
//! look = printed tv
//! editing = 2
//! still seconds = 5
//! export size = 720
//! sound = off
//!
//! [halftone]
//! cell = 10.1
//!
//! [crt]
//! off
//! defaults
//! ```
//!
//! The lines at the top say what was selected, and the sections are the chain, written as a
//! look's are.

use crate::looks::{self, Pass};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    /// The asset's path in `assets/`, or its whole path elsewhere. `None` is the test card.
    pub asset: Option<String>,
    /// The sequence that was in the preview, as `sequences/` lists it, instead of an asset.
    pub sequence: Option<String>,
    /// The look that was open.
    pub look: Option<String>,
    /// The pass whose shader was in the editor, counted from zero.
    pub editing: usize,
    /// How long the video of an image was set to be.
    pub still_seconds: Option<u32>,
    /// The longest the shorter side of an export was set to be. `None` is the asset's size.
    pub export_size: Option<u32>,
    /// Whether the sound of videos was switched off.
    pub muted: bool,
    pub passes: Vec<Pass>,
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

/// Reads what it can, as the other files of the library are read.
pub fn parse(text: &str) -> Session {
    let chain = text
        .lines()
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len() + 1;
            Some((start, line))
        })
        .find(|(_, line)| line.trim_start().starts_with('['))
        .map_or(text.len(), |(start, _)| start);
    let mut session = Session {
        passes: looks::parse(&text[chain.min(text.len())..]),
        ..Session::default()
    };
    for (name, value) in text[..chain.min(text.len())]
        .lines()
        .filter_map(|line| line.split_once('='))
    {
        let value = value.trim();
        match name.trim() {
            "asset" => session.asset = Some(value.to_string()),
            "sequence" => session.sequence = Some(value.to_string()),
            "look" => session.look = Some(value.to_string()),
            // The file counts passes as the window numbers them.
            "editing" => session.editing = value.parse::<usize>().unwrap_or(1).saturating_sub(1),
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
    if let Some(sequence) = &session.sequence {
        text.push_str(&format!("sequence = {sequence}\n"));
    }
    if let Some(look) = &session.look {
        text.push_str(&format!("look = {look}\n"));
    }
    text.push_str(&format!("editing = {}\n", session.editing + 1));
    if let Some(seconds) = session.still_seconds {
        text.push_str(&format!("still seconds = {seconds}\n"));
    }
    if let Some(size) = session.export_size {
        text.push_str(&format!("export size = {size}\n"));
    }
    if session.muted {
        text.push_str("sound = off\n");
    }
    if !session.passes.is_empty() {
        text.push('\n');
        text.push_str(&looks::format(&session.passes));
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
            sequence: Some("trip".to_string()),
            look: Some("printed tv".to_string()),
            editing: 1,
            still_seconds: Some(10),
            export_size: Some(720),
            muted: true,
            passes: vec![
                Pass {
                    shader: "halftone".to_string(),
                    off: false,
                    values: Some(vec![("cell".to_string(), "10.1".to_string())]),
                },
                Pass {
                    shader: "crt".to_string(),
                    off: true,
                    values: None,
                },
            ],
        };
        assert_eq!(parse(&format(&session)), session);
        // The test card with nothing in the chain.
        let empty = Session::default();
        assert_eq!(parse(&format(&empty)), empty);
    }
}
