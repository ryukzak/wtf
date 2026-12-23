//! Files marked viewed in review: a box on each file's header in the diff,
//! and the same in the file panel. A mark holds for the file's change
//! whatever commits are selected, until the file changes again.

use super::*;

impl RepoView {
    /// Whether the listed file `index` is marked viewed as it changes now.
    pub(super) fn is_viewed(&self, index: usize) -> bool {
        // Keys made for another list of files say nothing of this one.
        let listed = self.files.get(index).map(ChangedFile::path);
        self.viewed_keys
            .get(index)
            .filter(|(path, _, _)| listed == Some(path.as_str()))
            .is_some_and(|(path, old, new)| self.viewed.is_viewed(path, old, new))
    }

    /// Marks file `index` viewed and folds it, or takes the mark away and
    /// opens it; then saves the marks.
    pub(super) fn toggle_viewed(&mut self, index: usize, cx: &mut Context<Self>) {
        let listed = self.files.get(index).map(ChangedFile::path);
        let Some((path, old, new)) = self
            .viewed_keys
            .get(index)
            .filter(|(path, _, _)| listed == Some(path.as_str()))
            .cloned()
        else {
            return;
        };
        // Viewed, it folds away; unmarked, it opens again.
        let viewed = !self.viewed.is_viewed(&path, &old, &new);
        match viewed {
            true => self.viewed.mark(&path, &old, &new),
            false => self.viewed.unmark(&path, &old, &new),
        }
        self.set_folded(path.clone(), viewed);
        self.after_fold(cx);
        if let Some(repo) = &self.repo_path
            && let Err(error) = self.viewed.save(repo)
        {
            self.error_message = Some(message(error));
        }
        cx.notify();
    }

    /// How many of the listed files are marked viewed.
    pub(super) fn viewed_count(&self) -> usize {
        (0..self.files.len()).filter(|&k| self.is_viewed(k)).count()
    }

    /// The box that marks file `index` viewed, `size` across, with "Viewed"
    /// after it when `label`. A click toggles it and goes no further.
    pub(super) fn viewed_box(
        &self,
        id: impl Into<gpui::ElementId>,
        index: usize,
        size: f32,
        label: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let viewed = self.is_viewed(index);
        let check = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(px(3.))
            .border_1()
            .border_color(theme.secondary)
            .text_size(px(size * 0.85))
            .when(viewed, |check| {
                check
                    .bg(theme.accent)
                    .border_color(theme.accent)
                    .text_color(theme.tag_head_text)
                    .child("✓")
            });
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_viewed(index, cx);
            }))
            .child(check)
            .when(label, |row| {
                row.child(
                    div()
                        .text_color(match viewed {
                            true => theme.foreground,
                            false => theme.secondary,
                        })
                        .child("Viewed"),
                )
            })
    }
}
