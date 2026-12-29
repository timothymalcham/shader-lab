//! How the app looks: one typeface in one size on black, without a color. Text is the brightest there is.
//! What is pressed is quieter until it is pointed at, and lines are quieter still.

use gpui::{
    AnyElement, App, Background, ClickEvent, ElementId, Entity, Hsla, PathBuilder, Role,
    SharedString, Toggled, Window, canvas, div, point, prelude::*, px, relative,
};
use gpui_base::{Slider, SliderIndicator, SliderThumb, SliderTrack};
use gpui_component::{Theme, ThemeSet, slider::SliderState, tooltip::Tooltip};
use std::{borrow::Cow, rc::Rc};

/// What everything is drawn on.
pub const BLACK: Hsla = Hsla {
    h: 0.0,
    s: 0.0,
    l: 0.0,
    a: 1.0,
};
pub const TEXT: Hsla = Hsla { l: 0.87, ..BLACK };
/// Words that can be pressed, and the marks of a slider.
pub const QUIET: Hsla = Hsla { l: 0.55, ..BLACK };
/// What parts one thing from another, and the ground under what is selected.
pub const LINE: Hsla = Hsla { l: 0.2, ..BLACK };
/// How large all text is, in points, and the line it is on.
pub const TEXT_SIZE: f32 = 15.0;
pub const LINE_HEIGHT: f32 = 26.0;

/// Diagonal lines, for what is filled but is not to shout.
pub fn hatch() -> Background {
    gpui::pattern_slash(QUIET, 1.5, 4.5)
}

/// Loads the typeface and has the library's own parts, such as the editor, follow suit.
pub fn init(cx: &mut App) {
    cx.text_system()
        .add_fonts(vec![
            Cow::Borrowed(include_bytes!("../fonts/XanhMono-Regular.ttf")),
            Cow::Borrowed(include_bytes!("../fonts/XanhMono-Italic.ttf")),
        ])
        .expect("the fonts are valid");
    let themes: ThemeSet =
        serde_json::from_str(include_str!("theme.json")).expect("the theme is valid");
    let config = Rc::new(themes.themes.into_iter().next().expect("there is a theme"));
    Theme::update(cx, |theme| {
        theme.apply_config(&config);
        // Menus and tooltips are set at seven eighths of the library's size.
        theme.font_size = px(TEXT_SIZE / 0.875);
        theme.mono_font_size = px(TEXT_SIZE);
        theme.shadow = false;
        theme.focus_ring = false;
        // A tint, as what is selected has to be read through it.
        let tint = TEXT.opacity(0.3);
        let clear = BLACK.opacity(0.0);
        let colors = &mut theme.colors;
        for white in [
            &mut colors.foreground,
            &mut colors.accent_foreground,
            &mut colors.popover_foreground,
            &mut colors.secondary_foreground,
            &mut colors.primary,
            &mut colors.primary_hover,
            &mut colors.primary_active,
            &mut colors.caret,
            &mut colors.danger,
            &mut colors.warning,
            &mut colors.success,
            &mut colors.info,
        ] {
            *white = TEXT;
        }
        for line in [
            &mut colors.border,
            &mut colors.input,
            &mut colors.ring,
            &mut colors.accent,
            &mut colors.scrollbar_thumb,
            &mut colors.scrollbar_thumb_hover,
            &mut colors.drag_border,
            &mut colors.window_border,
        ] {
            *line = LINE;
        }
        colors.muted_foreground = QUIET;
        for black in [
            &mut colors.background,
            &mut colors.popover,
            &mut colors.primary_foreground,
            &mut colors.secondary,
            &mut colors.muted,
            &mut colors.list,
            &mut colors.list_hover,
        ] {
            *black = BLACK;
        }
        colors.scrollbar = clear;
        colors.selection = tint;
    });
}

/// A triangle that points down, or up, as tall as it is told. The typeface has none.
pub fn triangle(up: bool, size: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (left, right) = (bounds.left(), bounds.right());
            let (base, tip) = match up {
                true => (bounds.bottom(), bounds.top()),
                false => (bounds.top(), bounds.bottom()),
            };
            let mut path = PathBuilder::fill();
            path.move_to(point(left, base));
            path.line_to(point(right, base));
            path.line_to(point((left + right) / 2.0, tip));
            path.close();
            let color = window.text_style().color;
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .w(px(size * 1.2))
    .h(px(size))
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A button that is only its word. It brightens under the pointer, has a ground while what
/// it stands for is on, and is struck through when it cannot be pressed.
#[derive(IntoElement)]
pub struct Word {
    id: ElementId,
    label: SharedString,
    selected: Option<bool>,
    disabled: bool,
    tooltip: Option<SharedString>,
    on_click: Option<OnClick>,
}

impl Word {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: None,
            disabled: false,
            tooltip: None,
            on_click: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn on_click(
        mut self,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(on_click));
        self
    }
}

impl RenderOnce for Word {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let on = self.selected == Some(true);
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.label.clone())
            .when_some(self.selected, |this, on| {
                this.aria_toggled(if on { Toggled::True } else { Toggled::False })
            })
            .flex_none()
            .px(px(6.))
            .whitespace_nowrap()
            .text_color(if on { TEXT } else { QUIET })
            .when(on, |this| this.bg(LINE))
            .when(self.disabled, |this| this.line_through())
            .when(!self.disabled, |this| {
                this.cursor_pointer()
                    .hover(|style| style.text_color(TEXT))
                    .when_some(self.on_click, |this, on_click| this.on_click(on_click))
            })
            .when_some(self.tooltip, |this, tooltip| {
                this.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .child(self.label)
    }
}

/// A slider: a box that is hatched up to a block at its value.
#[derive(IntoElement)]
pub struct Fader {
    state: Entity<SliderState>,
}

impl Fader {
    pub fn new(state: &Entity<SliderState>) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

impl RenderOnce for Fader {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const BLOCK: f32 = 7.0;
        let at = self.state.read(cx).percentage().end;
        let focus = window
            .use_keyed_state(("fader-focus", self.state.entity_id()), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        // The one the arrow keys move is solid.
        let filled: Background = match focus.is_focused(window) {
            true => QUIET.into(),
            false => hatch(),
        };
        Slider::new(&self.state)
            .track_focus(&focus.tab_index(0).tab_stop(true))
            .flex()
            .flex_1()
            .items_center()
            .child(
                SliderTrack::new(&self.state)
                    .flex()
                    .items_center()
                    .w_full()
                    .h(px(20.))
                    .cursor_pointer()
                    .child(
                        SliderIndicator::new(&self.state)
                            .relative()
                            .w_full()
                            .h(px(12.))
                            .border_1()
                            .border_color(LINE)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .h_full()
                                    .w(relative(at))
                                    .bg(filled),
                            )
                            .child(
                                SliderThumb::new(&self.state)
                                    .absolute()
                                    .top(px(-4.))
                                    .left(relative(at))
                                    // It is within the box at either end.
                                    .ml(px(-BLOCK * at))
                                    .w(px(BLOCK))
                                    .h(px(18.))
                                    .bg(TEXT),
                            ),
                    ),
            )
    }
}

/// Words of which one is on.
pub fn words(words: impl IntoIterator<Item = Word>) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .gap_1()
        .children(words)
        .into_any_element()
}
