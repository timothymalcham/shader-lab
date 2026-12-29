//! The name of what is open, which turns into a search over everything there is to
//! open: a name is typed where the name was.

use crate::ink::{self, BLACK, LINE, LINE_HEIGHT, QUIET, TEXT, TEXT_SIZE};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable as _, MouseButton, MouseMoveEvent,
    Role, ScrollHandle, SharedString, Subscription, Window, actions, deferred, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use std::path::PathBuf;

actions!(picker, [CursorUp, CursorDown, Cancel]);

/// A file as the list has it.
#[derive(Clone, PartialEq)]
pub struct Choice {
    pub name: SharedString,
    /// `None` is the test card.
    pub path: Option<PathBuf>,
}

/// Another file was picked.
pub struct Picked(pub Option<PathBuf>);

pub struct Picker {
    /// What it is a list of, for those who have the window read to them.
    label: &'static str,
    choices: Vec<Choice>,
    /// The one that is open.
    current: Option<PathBuf>,
    open: bool,
    query: Entity<InputState>,
    /// Which of those found the arrow keys are at.
    cursor: usize,
    scroll: ScrollHandle,
    /// Where the keys go once a file is picked, or none is.
    after: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<Picked> for Picker {}

impl Picker {
    pub fn new(
        label: &'static str,
        choices: Vec<Choice>,
        after: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(
            &query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.cursor = 0;
                    this.scroll.scroll_to_item(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.pick(this.cursor, window, cx),
                // This is told too when another app is gone to, which leaves the keys here.
                InputEvent::Blur => {
                    if !this.query.read(cx).focus_handle(cx).is_focused(window) {
                        this.close(cx);
                    }
                }
                InputEvent::Focus => {}
            },
        );
        Self {
            label,
            choices,
            current: None,
            open: false,
            query,
            cursor: 0,
            scroll: ScrollHandle::new(),
            after,
            _subscription: subscription,
        }
    }

    pub fn set_choices(&mut self, choices: Vec<Choice>, cx: &mut Context<Self>) {
        self.choices = choices;
        self.cursor = 0;
        cx.notify();
    }

    pub fn set_current(&mut self, current: Option<PathBuf>, cx: &mut Context<Self>) {
        self.current = current;
        cx.notify();
    }

    fn found(&self, cx: &App) -> Vec<&Choice> {
        let query = self.query.read(cx).value().to_lowercase();
        // The words of it can be anywhere in a name.
        let words = query.split_whitespace().collect::<Vec<_>>();
        let matches = |choice: &&Choice| {
            let name = choice.name.to_lowercase();
            words.iter().all(|word| name.contains(word))
        };
        self.choices.iter().filter(matches).collect()
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query
            .update(cx, |query, cx| query.set_value("", window, cx));
        let mut choices = self.choices.iter();
        self.cursor = choices
            .position(|choice| choice.path == self.current)
            .unwrap_or(0);
        self.scroll.scroll_to_item(self.cursor);
        self.open = true;
        self.query.update(cx, |query, cx| query.focus(window, cx));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
        self.after.focus(window, cx);
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.found(cx).get(index).map(|choice| choice.path.clone()) else {
            return;
        };
        self.leave(window, cx);
        if path != self.current {
            cx.emit(Picked(path));
        }
    }

    fn step(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.found(cx).len();
        if count > 0 {
            self.cursor = (self.cursor as isize + step).rem_euclid(count as isize) as usize;
            self.scroll.scroll_to_item(self.cursor);
            cx.notify();
        }
    }

    /// The name, or in its place what is being searched for.
    pub fn render_name(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut choices = self.choices.iter();
        let current = choices.find(|choice| choice.path == self.current);
        let name = current.map_or("nothing".into(), |choice| choice.name.clone());
        let row = div()
            .id(self.label)
            .flex_1()
            .min_w_0()
            .h(px(LINE_HEIGHT))
            .flex()
            .items_center()
            .gap_2();
        if self.open {
            let query = self.query.read(cx).value();
            // All letters are as wide as each other.
            let widest = [name, query.clone(), "search".into()]
                .into_iter()
                .max_by_key(|text| text.chars().count());
            let widest = widest.unwrap_or_default();
            return row
                .key_context("Picker")
                .on_action(cx.listener(|this, _: &CursorUp, _, cx| this.step(-1, cx)))
                .on_action(cx.listener(|this, _: &CursorDown, _, cx| this.step(1, cx)))
                .on_action(cx.listener(|this, _: &Cancel, window, cx| this.leave(window, cx)))
                .child(
                    div()
                        .relative()
                        .h(px(LINE_HEIGHT))
                        .min_w_0()
                        // It is as wide as the name was, so that the cross is where the
                        // triangle was, until more than that is typed.
                        .child(div().invisible().truncate().child(widest))
                        .when(query.is_empty(), |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_1()
                                    .text_color(QUIET)
                                    .child("search"),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                // The caret needs some room after the last letter.
                                .right(px(-4.))
                                .h(px(LINE_HEIGHT))
                                .flex()
                                .items_center()
                                .child(
                                    Input::new(&self.query)
                                        .appearance(false)
                                        .p_0()
                                        .h(px(LINE_HEIGHT))
                                        .text_size(px(TEXT_SIZE))
                                        .line_height(px(LINE_HEIGHT)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("close")
                        .role(Role::Button)
                        .aria_label("Close the list")
                        .flex_none()
                        // Easier to hit than it is large, without taking more room.
                        .p(px(8.))
                        .m(px(-8.))
                        .cursor_pointer()
                        .text_color(QUIET)
                        .hover(|style| style.text_color(TEXT))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                                this.leave(window, cx);
                            }),
                        )
                        .child(ink::cross()),
                );
        }
        row.role(Role::Button)
            .aria_label(format!("{}: {name}", self.label))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx)))
            .child(div().min_w_0().truncate().child(name))
            .child(ink::triangle())
    }

    /// What was found, to be laid under the bar as wide as it is. `None` while closed.
    pub fn render_list(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.open {
            return None;
        }
        let found = self.found(cx);
        let nothing = found.is_empty();
        let rows = found.into_iter().enumerate().map(|(index, choice)| {
            let is_current = choice.path == self.current;
            div()
                .id(index)
                .role(Role::ListBoxOption)
                .aria_label(choice.name.clone())
                .flex_none()
                .h(px(LINE_HEIGHT))
                .px_5()
                .flex()
                .items_center()
                .relative()
                .cursor_pointer()
                .when(index == self.cursor, |this| this.bg(LINE))
                // It hangs outside the names, which line up with the one above.
                .when(is_current, |this| {
                    this.child(div().absolute().left(px(5.)).child("•"))
                })
                .child(div().min_w_0().truncate().child(choice.name.clone()))
                .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                    if this.cursor != index {
                        this.cursor = index;
                        cx.notify();
                    }
                }))
                // A click would come after the search has lost the keys and closed.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.pick(index, window, cx);
                    }),
                )
        });
        let list = div()
            .id("found")
            .role(Role::ListBox)
            .occlude()
            .w_full()
            .max_h(px(420.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .pb_3()
            .border_b_1()
            .border_color(LINE)
            .bg(BLACK)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(rows)
            .when(nothing, |this| {
                this.child(div().px_5().text_color(QUIET).child("nothing by that name"))
            });
        Some(
            div()
                .absolute()
                .top_full()
                .left_0()
                .w_full()
                .child(deferred(list).with_priority(1)),
        )
    }
}
