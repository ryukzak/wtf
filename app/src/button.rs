//! The app's one button style, in three kinds, so every button looks alike.

use gpui::{Div, ElementId, Stateful, div, prelude::*, px};

use crate::theme::Theme;

/// What a button is for, which sets how it looks.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Filled, no frame, as Sublime Merge's.
    Normal,
    /// The action a panel is for: solid accent.
    Main,
    /// What deletes, as a dialog's last word: solid red.
    Danger,
    /// Text alone, for small controls in place; filled on hover.
    Plain,
}

/// Height of a compact button, for toolbars, panels and dialogs.
pub const HEIGHT: f32 = 24.;

/// A compact button of `kind`; callers add its label and action, and may
/// make it taller or wider.
pub fn button(id: impl Into<ElementId>, kind: Kind, theme: &Theme) -> Stateful<Div> {
    let button = div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(HEIGHT))
        .px(px(10.))
        .rounded(px(4.))
        .cursor_pointer();
    match kind {
        Kind::Normal => button
            .bg(theme.foreground.opacity(0.1))
            .hover(|button| button.bg(theme.foreground.opacity(0.18))),
        Kind::Main | Kind::Danger => {
            let fill = match kind {
                Kind::Main => theme.accent,
                _ => theme.error,
            };
            let hover = fill.blend(gpui::white().opacity(0.12));
            button
                .bg(fill)
                .text_color(gpui::white())
                .hover(move |button| button.bg(hover))
        }
        Kind::Plain => button
            .px(px(6.))
            .hover(|button| button.bg(theme.foreground.opacity(0.1))),
    }
}
