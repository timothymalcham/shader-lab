//! Shader Lab: try the shaders in `shaders/` on the images and videos in `assets/`.

mod gif;
mod lab;
mod library;
mod looks;
mod presets;
mod render;
mod sequence;
mod session;
mod shader;
mod sound;
mod strip;
mod video;

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions,
    prelude::*, px, size,
};
use gpui_component::{
    Root, Theme, ThemeMode,
    highlighter::{LanguageConfig, LanguageRegistry},
};
use lab::Lab;
use std::path::PathBuf;

/// The folder that holds `shaders/` and `assets/`: the first argument, else the current
/// folder if it has shaders, else the repository this binary was built from.
fn library_root() -> PathBuf {
    if let Some(root) = std::env::args_os().nth(1) {
        return root.into();
    }
    match std::env::current_dir() {
        Ok(dir) if dir.join("shaders").is_dir() => dir,
        _ => env!("CARGO_MANIFEST_DIR").into(),
    }
}

fn main() {
    let root = library_root();
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        // The editor underlines errors only in a language with a grammar. The text of a sequence
        // borrows one, and colors nothing by it.
        LanguageRegistry::singleton().register(
            "sequence",
            &LanguageConfig::new(
                "sequence",
                tree_sitter_wesl::LANGUAGE.into(),
                vec![],
                "",
                "",
                "",
            ),
        );
        LanguageRegistry::singleton().register(
            "wgsl",
            &LanguageConfig::new(
                "wgsl",
                tree_sitter_wesl::LANGUAGE.into(),
                vec![],
                tree_sitter_wesl::HIGHLIGHTS_QUERY,
                "",
                "",
            ),
        );

        // The editor keeps cmd-[ and cmd-] for indenting, so stepping uses other keys.
        cx.bind_keys([
            KeyBinding::new("cmd-j", lab::NextShader, Some("Lab")),
            KeyBinding::new("cmd-k", lab::PreviousShader, Some("Lab")),
            KeyBinding::new("cmd-shift-j", lab::NextAsset, Some("Lab")),
            KeyBinding::new("cmd-shift-k", lab::PreviousAsset, Some("Lab")),
            KeyBinding::new("cmd-o", lab::OpenAsset, Some("Lab")),
            KeyBinding::new("cmd-n", lab::NewShader, Some("Lab")),
            KeyBinding::new("cmd-p", lab::TogglePause, Some("Lab")),
            // These go to the preview only once it has been clicked: the editor needs them.
            KeyBinding::new("space", lab::TogglePause, Some("Preview")),
            KeyBinding::new("right", lab::StepForward, Some("Preview")),
            KeyBinding::new("left", lab::StepBack, Some("Preview")),
            KeyBinding::new("c", lab::CutClip, Some("Preview")),
            // And these to the strip of clips.
            KeyBinding::new("space", lab::TogglePause, Some("Strip")),
            KeyBinding::new("right", lab::StepForward, Some("Strip")),
            KeyBinding::new("left", lab::StepBack, Some("Strip")),
            KeyBinding::new("c", lab::CutClip, Some("Strip")),
            KeyBinding::new("backspace", lab::RemoveClip, Some("Strip")),
            KeyBinding::new("delete", lab::RemoveClip, Some("Strip")),
            KeyBinding::new("cmd-z", lab::UndoClip, Some("Strip")),
            KeyBinding::new("cmd-shift-z", lab::RedoClip, Some("Strip")),
            KeyBinding::new("cmd-r", lab::Restart, Some("Lab")),
            KeyBinding::new("cmd-b", lab::ToggleOriginal, Some("Lab")),
            KeyBinding::new("cmd-shift-b", lab::ToggleSplit, Some("Lab")),
            KeyBinding::new("cmd-shift-m", lab::ToggleSound, Some("Lab")),
            KeyBinding::new("cmd-0", lab::ZoomToFit, Some("Lab")),
            KeyBinding::new("cmd-1", lab::ZoomToActualSize, Some("Lab")),
            KeyBinding::new("cmd-e", lab::ExportFrame, Some("Lab")),
            KeyBinding::new("cmd-shift-e", lab::ExportVideo, Some("Lab")),
            KeyBinding::new("cmd-shift-g", lab::ExportGif, Some("Lab")),
            KeyBinding::new("cmd-q", lab::Quit, None),
        ]);
        cx.set_menus(vec![
            Menu::new("Shader Lab").items([MenuItem::action("Quit Shader Lab", lab::Quit)]),
            Menu::new("Asset").items([
                MenuItem::action("Open…", lab::OpenAsset),
                MenuItem::action("New Sequence", lab::NewSequence),
                MenuItem::separator(),
                MenuItem::action("Next Asset", lab::NextAsset),
                MenuItem::action("Previous Asset", lab::PreviousAsset),
                MenuItem::separator(),
                MenuItem::action("Pause or Play", lab::TogglePause),
                MenuItem::action("Restart", lab::Restart),
                MenuItem::action("Show Original", lab::ToggleOriginal),
                MenuItem::action("Split View", lab::ToggleSplit),
                MenuItem::action("Sound On or Off", lab::ToggleSound),
                MenuItem::action("Zoom to Fit", lab::ZoomToFit),
                MenuItem::action("Actual Size", lab::ZoomToActualSize),
                MenuItem::separator(),
                MenuItem::action("Export Frame as PNG", lab::ExportFrame),
                MenuItem::action("Export Video as MP4", lab::ExportVideo),
                MenuItem::action("Export Video as GIF", lab::ExportGif),
                MenuItem::separator(),
                MenuItem::action("Start Video at This Frame", lab::TrimStart),
                MenuItem::action("End Video at This Frame", lab::TrimEnd),
                MenuItem::action("Keep the Whole Video", lab::TrimClear),
                MenuItem::action("Cut Clip at This Frame", lab::CutClip),
            ]),
            Menu::new("Shader").items([
                MenuItem::action("New Shader", lab::NewShader),
                MenuItem::separator(),
                MenuItem::action("Next Shader", lab::NextShader),
                MenuItem::action("Previous Shader", lab::PreviousShader),
            ]),
        ]);
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        let bounds = Bounds::centered(None, size(px(1480.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Shader Lab".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let lab = cx.new(|cx| {
                    Lab::new(&root, window, cx).expect("the preview could not be created")
                });
                cx.new(|cx| Root::new(lab, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
