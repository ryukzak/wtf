//! Submodules, Push and Pull at the foot of the side strip, above the
//! terminal's button; what each has under way shows in a card beside it.

use super::overlays::Anchor;
use super::*;

/// How tall the arrow of Push or Pull, or the mark of Submodules, is; and
/// with a count under it.
const BUTTON: f32 = 22.;
const COUNTED: f32 = 34.;

/// How tall a button is with `count` under its mark, none when 0.
fn button_height(count: usize) -> f32 {
    if count > 0 { COUNTED } else { BUTTON }
}

/// How tall the chevron under Push and Pull that opens their options is.
const CHEVRON: f32 = 18.;

/// How tall the submodule box and the Push and Pull box are at most, with
/// counts on every button, with the gaps after them, as [`strip_group`]
/// lays them out: a border, two of padding, and two between its buttons.
pub(super) const SYNC_STRIP_HEIGHT: f32 =
    (COUNTED + 6.) + STRIP_GAP + (2. * COUNTED + 2. * CHEVRON + 1. + 4. * 2. + 6.) + STRIP_GAP;

impl RepoView {
    /// The submodules' button: ⧉ with how many are not checked out as
    /// recorded. Shown in every repository; without submodules it is dim
    /// and does nothing.
    pub(super) fn submodule_group(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use wtf_core::SubmoduleSync;
        let states = &self.remotes.submodule_states;
        let behind: Vec<String> = states
            .iter()
            .filter(|(_, state)| *state != SubmoduleSync::Current)
            .map(|(path, state)| match state {
                SubmoduleSync::Missing => format!("{path}: not checked out"),
                SubmoduleSync::Moved => format!("{path}: at another commit"),
                SubmoduleSync::Conflict => format!("{path}: in conflict"),
                SubmoduleSync::Current => String::new(),
            })
            .collect();
        let count = behind.len();
        let total = states.len();
        let any = total > 0;
        let tip = match (total, count) {
            (0, _) => "No submodules".to_string(),
            (_, 0) => format!(
                "git submodule update --init --recursive\n{} checked out as recorded",
                match total {
                    1 => "The submodule is".to_string(),
                    n => format!("All {n} submodules are"),
                }
            ),
            _ => format!(
                "git submodule update --init --recursive\n{}",
                behind.join("\n")
            ),
        };
        strip_group(theme)
            .relative()
            .child(
                div()
                    .id("strip-submodules")
                    .relative()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .w(px(22.))
                    .h(px(button_height(count)))
                    .rounded(px(4.))
                    .when(any, |button| {
                        button
                            .cursor_pointer()
                            .hover(|button| button.bg(theme.selection.opacity(0.5)))
                            .on_click(cx.listener(|this, _, _, cx| this.update_submodules(cx)))
                    })
                    .text_color(match any {
                        true => theme.foreground,
                        false => theme.secondary.opacity(0.5),
                    })
                    .child("⧉")
                    .when(count > 0, |button| {
                        button.child(
                            div()
                                .text_xs()
                                .text_color(theme.secondary)
                                .child(count.to_string()),
                        )
                    })
                    // Its card, when shown, already says what it does.
                    .when(!self.card_shown(Anchor::Submodules), |button| {
                        button.tooltip(move |_, cx| {
                            cx.new(|_| crate::workspace::TabPreview(tip.clone())).into()
                        })
                    })
                    .children(self.activity_card(Anchor::Submodules, theme, cx)),
            )
            .into_any_element()
    }

    /// Push above Pull, in one box: each arrow runs the option chosen for
    /// it, with how many commits wait under it; the chevron under it opens
    /// its options to the left.
    pub(super) fn sync_group(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (ahead, behind) = self.sync_counts();
        strip_group(theme)
            .relative()
            .child(self.sync_arrow(true, ahead, theme, cx))
            .child(self.sync_chevron(true, theme, cx))
            .child(div().w(px(16.)).h(px(1.)).bg(theme.separator))
            .child(self.sync_arrow(false, behind, theme, cx))
            .child(self.sync_chevron(false, theme, cx))
            .into_any_element()
    }

    /// The arrow of Push (`true`) or Pull: a click runs the chosen option.
    fn sync_arrow(
        &self,
        push: bool,
        count: u32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let repo = self.repo_path.as_deref().unwrap_or_default();
        let option = preferences::sync_option(push, repo);
        let label = crate::sync::options(push)
            .get(option)
            .map(|option| crate::sync::label(push, option))
            .unwrap_or_default();
        let anchor = match push {
            true => Anchor::Push,
            false => Anchor::Pull,
        };
        div()
            .id(if push { "strip-push" } else { "strip-pull" })
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(22.))
            .h(px(button_height(count as usize)))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|button| button.bg(theme.selection.opacity(0.5)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.sync_menu = None;
                this.sync(push, option, window, cx);
            }))
            .child(if push { "↑" } else { "↓" })
            .when(count > 0, |button| {
                button.child(
                    div()
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(count.to_string()),
                )
            })
            .when(!self.card_shown(anchor), |button| {
                button.tooltip(move |_, cx| {
                    cx.new(|_| crate::workspace::TabPreview(format!("git {label}")))
                        .into()
                })
            })
            .children(self.activity_card(anchor, theme, cx))
    }

    /// The chevron under Push (`true`) or Pull that opens its options, the
    /// menu standing to its left.
    fn sync_chevron(&self, push: bool, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.sync_menu == Some(push);
        div()
            .id(if push {
                "strip-push-options"
            } else {
                "strip-pull-options"
            })
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(22.))
            .h(px(CHEVRON))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|chevron| chevron.bg(theme.selection.opacity(0.5)))
            .when(open, |chevron| chevron.bg(theme.selection))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let just_closed = this.sync_menu_closed.take().is_some_and(|(menu, at)| {
                    menu == push && at.elapsed() < std::time::Duration::from_millis(500)
                });
                this.sync_menu = match (this.sync_menu, just_closed) {
                    (Some(shown), _) if shown == push => None,
                    (_, true) => None,
                    _ => Some(push),
                };
                cx.notify();
            }))
            .child(stroke_icon("M10 3.5 L5.5 8 L10 12.5", theme.secondary, 9.))
            .children(open.then(|| self.sync_menu_view(push, theme, cx)))
    }

    /// The options of the open Pull or Push menu: each runs at once; the one
    /// marked is what the arrow runs, as the project's settings choose.
    /// With more than one remote, the Push menu also picks where it goes.
    fn sync_menu_view(&self, push: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let options = crate::sync::options(push);
        let repo = self.repo_path.as_deref().unwrap_or_default();
        let chosen = preferences::sync_option(push, repo);
        let rows = options.iter().enumerate().map(|(k, option)| {
            div()
                .id(("sync-option", k))
                .flex()
                .items_center()
                .gap(px(24.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|row| row.bg(theme.selection))
                .when(k == chosen, |row| row.bg(theme.selection.opacity(0.5)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.sync_menu = None;
                    this.sync(push, k, window, cx);
                }))
                .child(div().flex_none().child(crate::sync::label(push, option)))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .italic()
                        .text_color(theme.secondary)
                        .child(option.about),
                )
        });
        let remotes: Vec<String> = match push {
            true => self
                .remotes()
                .iter()
                .map(|remote| remote.name.clone())
                .collect(),
            false => Vec::new(),
        };
        let target = self.push_remote();
        let to = (remotes.len() > 1).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .pt(px(4.))
                .pb(px(6.))
                .mb(px(2.))
                .border_b_1()
                .border_color(theme.separator)
                .child(div().text_color(theme.secondary).child("Push to"))
                .children(remotes.into_iter().map(|remote| {
                    let picked = remote == target;
                    div()
                        .id(SharedString::from(format!("push-to-{remote}")))
                        .px(px(8.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(match picked {
                            true => theme.accent,
                            false => theme.separator,
                        })
                        .when(picked, |chip| chip.bg(theme.selection))
                        .cursor_pointer()
                        .hover(|chip| chip.bg(theme.selection))
                        .child(remote.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_push_remote(remote.clone(), cx);
                        }))
                }))
        });
        let panel = div()
            .id("sync-menu")
            .occlude()
            .flex()
            .flex_col()
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                this.sync_menu = None;
                this.sync_menu_closed = Some((push, std::time::Instant::now()));
                cx.notify();
            }))
            .children(to)
            .children(rows);
        // Its foot level with the chevron's, rising to the left of the strip.
        div()
            .absolute()
            .left_0()
            .bottom_0()
            .child(
                deferred(
                    anchored()
                        .anchor(gpui::Corner::BottomRight)
                        .offset(point(px(-8.), px(0.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(panel),
                )
                .with_priority(3),
            )
            .into_any_element()
    }
}
