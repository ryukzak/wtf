//! Pull, Push and Submodules in the upper right corner, by the button of
//! the worktree they act on; their menus drop from them, and what each,
//! or a removal or prune, has under way shows in cards stacked under
//! them.

use super::overlays::Anchor;
use super::*;

impl RepoView {
    /// Submodules, dimmed where there are none, Pull and Push: each a
    /// button that runs what it is set to, with how many commits or
    /// submodules wait, and a chevron that opens its options.
    pub fn sync_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (ahead, behind) = self.sync_counts();
        let cards: Vec<AnyElement> = [
            Anchor::Submodules,
            Anchor::Pull,
            Anchor::Push,
            Anchor::Removal,
        ]
        .into_iter()
        .filter_map(|anchor| self.activity_card(anchor, theme, cx))
        .collect();
        // Under the buttons, their right edges level, kept inside the
        // window.
        let cards = (!cards.is_empty()).then(|| {
            div().absolute().right_0().bottom_0().child(
                deferred(
                    anchored()
                        .anchor(gpui::Corner::TopRight)
                        .offset(point(px(0.), px(4.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_end()
                                .gap(px(6.))
                                .children(cards),
                        ),
                )
                .with_priority(1),
            )
        });
        div()
            .relative()
            .flex()
            .items_center()
            .child(self.submodule_button(theme, cx))
            .child(self.sync_button(false, behind, theme, cx))
            .child(self.sync_button(true, ahead, theme, cx))
            .children(cards)
            .into_any_element()
    }

    /// Two buttons in one, as the shared style draws a button: the action,
    /// a line, then the chevron; `menu` drops from under it.
    fn split_button(
        &self,
        action: Stateful<gpui::Div>,
        chevron: Stateful<gpui::Div>,
        open: bool,
        menu: Option<AnyElement>,
        theme: &Theme,
    ) -> impl IntoElement {
        let part = |part: Stateful<gpui::Div>| {
            part.flex()
                .items_center()
                .h_full()
                .cursor_pointer()
                .hover(|part| part.bg(theme.foreground.opacity(0.08)))
        };
        div()
            .relative()
            .ml(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(crate::button::HEIGHT))
                    .rounded(px(4.))
                    .bg(theme.foreground.opacity(0.1))
                    .overflow_hidden()
                    .child(part(action).gap(px(4.)).px(px(8.)))
                    .child(div().w(px(1.)).h_full().bg(theme.separator))
                    .child(
                        part(chevron)
                            .px(px(5.))
                            .when(open, |part| part.bg(theme.foreground.opacity(0.08)))
                            .child(chevron_mark(theme)),
                    ),
            )
            .children(menu)
    }

    /// Pull (`false`) or Push, with how many commits wait: a click runs the
    /// option chosen for it, the chevron opens the others.
    fn sync_button(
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
        let running = matches!(&self.remotes.sync_task, Some((p, ..)) if *p == push);
        let open = self.sync_menu == Some(push);
        let action = div()
            .id(if push { "push-run" } else { "pull-run" })
            .when(running, |part| part.text_color(theme.secondary))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.sync_menu = None;
                this.sync(push, option, window, cx);
            }))
            .child(if push { "↑" } else { "↓" })
            .when(count > 0, |part| part.child(count.to_string()))
            // Its card, when shown, already says what it does.
            .when(!self.card_shown(anchor), |part| {
                part.tooltip(move |_, cx| {
                    cx.new(|_| crate::workspace::TabPreview(format!("git {label}")))
                        .into()
                })
            });
        let chevron = div()
            .id(if push { "push-options" } else { "pull-options" })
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
            }));
        self.split_button(
            action,
            chevron,
            open,
            open.then(|| self.sync_menu_view(push, theme, cx)),
            theme,
        )
    }

    /// Submodules: ⧉ with how many are not checked out as recorded, red
    /// while the last job failed; a click updates them all, the chevron
    /// opens the Submodules menu.
    fn submodule_button(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use wtf_core::SubmoduleSync;
        let states = &self.remotes.submodule_states;
        let count = states
            .iter()
            .filter(|submodule| submodule.state != SubmoduleSync::Current)
            .count();
        let total = states.len();
        let any = total > 0;
        let failed = self.submodule_failure.is_some();
        let tip = match (total, count) {
            (0, _) => "No submodules".to_string(),
            (1, 0) => {
                "git submodule update --init --recursive\nThe submodule is checked out as recorded"
                    .to_string()
            }
            (n, 0) => format!(
                "git submodule update --init --recursive\nAll {n} submodules are checked out as recorded"
            ),
            (_, n) => {
                format!("git submodule update --init --recursive\n{n} not checked out as recorded")
            }
        };
        let open = any && self.submodule_menu;
        let action = div()
            .id("submodules-run")
            .when(failed, |part| part.text_color(theme.error))
            .when(!any, |part| part.text_color(theme.secondary.opacity(0.5)))
            .when(any, |part| {
                part.on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.update_submodules(cx);
                }))
            })
            .child("⧉")
            .when(count > 0, |part| part.child(count.to_string()))
            .when(!self.card_shown(Anchor::Submodules), |part| {
                part.tooltip(move |_, cx| {
                    cx.new(|_| crate::workspace::TabPreview(tip.clone())).into()
                })
            });
        let chevron = div()
            .id("submodule-options")
            .when(!any, |part| part.opacity(0.5))
            .when(any, |part| {
                part.on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    let just_closed = this
                        .submodule_menu_closed
                        .take()
                        .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500));
                    this.submodule_menu = !this.submodule_menu && !just_closed;
                    cx.notify();
                }))
            });
        self.split_button(
            action,
            chevron,
            open,
            open.then(|| self.submodule_menu_view(theme, cx)),
            theme,
        )
    }

    /// The Submodules menu: the ways to update them all, then every
    /// submodule with its state; a click updates one, a double click opens
    /// it as a tab. After a failure, the one it happened in opens up with
    /// why and the ways out, and those in step fold away.
    fn submodule_menu_view(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        use super::SubmoduleJob;
        use wtf_core::SubmoduleSync;
        let short = |commit: &str| commit.chars().take(7).collect::<String>();
        let amber = gpui::hsla(40. / 360., 0.8, 0.55, 1.);
        let green = super::header::ADDED;
        let failure = self.submodule_failure.clone();
        let states = &self.remotes.submodule_states;
        let behind = states
            .iter()
            .filter(|submodule| submodule.state != SubmoduleSync::Current)
            .count();
        let summary = match (&failure, behind) {
            (Some(_), _) => format!("{} · 1 failed", states.len()),
            (None, 0) => format!("{} · all in step", states.len()),
            (None, n) => format!("{} · {n} out of step", states.len()),
        };
        let head = div()
            .flex()
            .items_baseline()
            .gap(px(8.))
            .px(px(10.))
            .pt(px(4.))
            .pb(px(6.))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Submodules"),
            )
            .child(div().text_color(theme.secondary).child(summary));
        let options: [(&str, &str, SubmoduleJob); 3] = [
            (
                "Update",
                "check out what each commit records",
                SubmoduleJob::Update(None),
            ),
            (
                "Update to branch tips",
                "--remote, then stage the moves",
                SubmoduleJob::Tips,
            ),
            (
                "Sync URLs",
                "after .gitmodules changes a url",
                SubmoduleJob::Sync,
            ),
        ];
        let options = options
            .into_iter()
            .enumerate()
            .map(|(k, (label, about, job))| {
                div()
                    .id(("submodule-option", k))
                    .flex()
                    .items_center()
                    .gap(px(24.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.selection))
                    .when(k == 0, |row| row.bg(theme.selection.opacity(0.5)))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.submodule_job(job.clone(), cx)),
                    )
                    .child(div().flex_none().child(label))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .italic()
                            .text_color(theme.secondary)
                            .child(about),
                    )
            })
            .collect::<Vec<_>>();
        let failed_path = failure.as_ref().and_then(|failure| failure.path.clone());
        // After a failure the ones in step fold, but the first two.
        let mut in_step_shown = 0;
        let mut folded = 0;
        let mut rows: Vec<AnyElement> = Vec::new();
        for (k, submodule) in states.iter().enumerate() {
            let failed_here = failed_path.as_deref() == Some(submodule.path.as_str());
            if failure.is_some() && submodule.state == SubmoduleSync::Current && !failed_here {
                if in_step_shown >= 2 {
                    folded += 1;
                    continue;
                }
                in_step_shown += 1;
            }
            let (dot, commit, state, state_color) = match (failed_here, submodule.state) {
                (true, _) => (
                    theme.error,
                    moved_commits(submodule, short),
                    match failure.as_ref().is_some_and(|failure| failure.missing) {
                        true => "not on its remote".to_string(),
                        false => "failed".to_string(),
                    },
                    theme.error,
                ),
                (false, SubmoduleSync::Current) => (
                    green,
                    short(&submodule.commit),
                    submodule
                        .name
                        .as_deref()
                        .map(describe_name)
                        .unwrap_or_default(),
                    theme.secondary,
                ),
                (false, SubmoduleSync::Moved) => (
                    amber,
                    moved_commits(submodule, short),
                    "at another commit".to_string(),
                    amber,
                ),
                (false, SubmoduleSync::Missing) => (
                    amber,
                    short(submodule.recorded.as_deref().unwrap_or(&submodule.commit)),
                    "not checked out".to_string(),
                    amber,
                ),
                (false, SubmoduleSync::Conflict) => (
                    theme.error,
                    short(&submodule.commit),
                    "in conflict".to_string(),
                    theme.error,
                ),
            };
            let path = submodule.path.clone();
            let row = div()
                .id(("submodule-row", k))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(4.))
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|row| row.bg(theme.selection))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    match event.click_count() {
                        2 => {
                            this.submodule_menu = false;
                            this.open_submodule(&path, cx);
                        }
                        _ => this.update_submodule(Some(path.clone()), cx),
                    }
                }))
                .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(submodule.path.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.secondary)
                        .child(commit),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(state_color)
                        .child(state),
                );
            if !failed_here {
                rows.push(row.into_any_element());
                continue;
            }
            let failure = failure.clone().unwrap_or_else(|| super::SubmoduleFailure {
                path: None,
                missing: false,
                git: String::new(),
            });
            rows.push(self.failure_block(row.into_any_element(), submodule, &failure, theme, cx));
        }
        if folded > 0 {
            rows.insert(
                in_step_shown,
                div()
                    .px(px(26.))
                    .py(px(4.))
                    .text_color(theme.secondary)
                    .child(format!("… {folded} more in step"))
                    .into_any_element(),
            );
        }
        // A failure git named no submodule for shows above them all.
        let loose = failure
            .filter(|failure| failure.path.is_none())
            .map(|failure| {
                div()
                    .mx(px(2.))
                    .my(px(2.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .bg(theme.error.opacity(0.1))
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(failure.git)
            });
        let panel = div()
            .id("submodule-menu")
            .occlude()
            .flex()
            .flex_col()
            .w(px(480.))
            .max_h(px(560.))
            .overflow_y_scroll()
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.separator)
            .bg(theme.background)
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.submodule_menu = false;
                this.submodule_menu_closed = Some(std::time::Instant::now());
                cx.notify();
            }))
            .child(head)
            .children(options)
            .child(div().h(px(1.)).mx(px(2.)).my(px(4.)).bg(theme.separator))
            .children(loose)
            .children(rows);
        drop_under(panel)
    }

    /// The submodule a job failed in, opened up: its row, why in words with
    /// git's own line under it, and the ways out.
    fn failure_block(
        &self,
        row: AnyElement,
        submodule: &wtf_core::Submodule,
        failure: &super::SubmoduleFailure,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use super::SubmoduleJob;
        let short = |commit: &str| commit.chars().take(7).collect::<String>();
        let recorded = submodule.recorded.as_deref().map(short).unwrap_or_default();
        let why = match failure.missing {
            true => format!(
                "The commit records {recorded}, which the submodule's remote doesn't have. \
                 It was probably never pushed."
            ),
            false => "Git could not update it.".to_string(),
        };
        let line = failure
            .git
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .to_string();
        let checked_out =
            (submodule.state == wtf_core::SubmoduleSync::Moved).then(|| short(&submodule.commit));
        let chip = |id: &'static str, label: String, main: bool| {
            div()
                .id(id)
                .px(px(8.))
                .py(px(1.))
                .rounded(px(4.))
                .border_1()
                .border_color(match main {
                    true => theme.accent,
                    false => theme.separator,
                })
                .when(main, |chip| chip.bg(theme.selection))
                .cursor_pointer()
                .hover(|chip| chip.bg(theme.selection))
                .child(label)
        };
        let path = submodule.path.clone();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .pl(px(26.))
            .pr(px(10.))
            .pt(px(7.))
            .text_xs()
            .children(checked_out.map(|commit| {
                let path = path.clone();
                chip("submodule-record", format!("Record {commit} instead"), true).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.submodule_job(SubmoduleJob::Record(path.clone()), cx)
                    }),
                )
            }))
            .child({
                let path = path.clone();
                chip("submodule-fetch", "Fetch all and retry".into(), false).on_click(cx.listener(
                    move |this, _, _, cx| this.submodule_job(SubmoduleJob::Fetch(path.clone()), cx),
                ))
            })
            .child(
                chip("submodule-open", "Open as tab".into(), false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.submodule_menu = false;
                        this.open_submodule(&path, cx);
                    },
                )),
            );
        div()
            .flex()
            .flex_col()
            .my(px(2.))
            .pb(px(8.))
            .rounded(px(4.))
            .bg(theme.error.opacity(0.1))
            .child(row)
            .child(
                div()
                    .pl(px(26.))
                    .pr(px(10.))
                    .pt(px(2.))
                    .text_xs()
                    .child(why)
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_color(theme.secondary)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(line),
                    ),
            )
            .child(actions)
            .into_any_element()
    }

    /// The options of the open Pull or Push menu: each runs at once; the one
    /// marked is what the arrow runs, as the project's settings choose.
    /// With more than one remote, the Push menu also picks where it goes.
    fn sync_menu_view(&self, push: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let options = crate::sync::options(push);
        let repo = self.repo_path.as_deref().unwrap_or_default();
        let chosen = preferences::sync_option(push, repo);
        // A force-push says what it would lose, when the branch has diverged.
        let loss = self
            .sync_branch()
            .filter(|_| push)
            .and_then(crate::graph_view::force_push_loss);
        let rows = options.iter().enumerate().map(|(k, option)| {
            let about: SharedString = match (option.args, &loss) {
                (["--force-with-lease"], Some(loss)) => {
                    format!("Replaces the remote branch: {loss}").into()
                }
                _ => option.about.into(),
            };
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
                        .child(about),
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
        drop_under(panel)
    }
}

/// A menu dropping from under its button, their right edges level.
fn drop_under(panel: impl IntoElement) -> AnyElement {
    div()
        .absolute()
        .right_0()
        .bottom_0()
        .child(
            deferred(
                anchored()
                    .anchor(gpui::Corner::TopRight)
                    .offset(point(px(0.), px(4.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(3),
        )
        .into_any_element()
}

/// The chevron of a split button, pointing down to its menu.
fn chevron_mark(theme: &Theme) -> impl IntoElement {
    chevron(
        true,
        theme.secondary,
        (preferences::ui_size() * 0.75).round(),
    )
}

/// A moved submodule's commits: checked out → recorded.
fn moved_commits(submodule: &wtf_core::Submodule, short: impl Fn(&str) -> String) -> String {
    match submodule.recorded.as_deref() {
        Some(recorded) if recorded != submodule.commit => {
            format!("{} → {}", short(&submodule.commit), short(recorded))
        }
        _ => short(&submodule.commit),
    }
}

/// What `git describe` calls a commit, short: `heads/main` as `main`, a
/// count and hash after a tag dropped to the tag and count.
fn describe_name(name: &str) -> String {
    let name = name
        .strip_prefix("heads/")
        .or_else(|| name.strip_prefix("remotes/"))
        .unwrap_or(name);
    // `v1.2-14-g1a2b3c4`: the hash repeats the commit beside it.
    match name.rsplit_once("-g") {
        Some((rest, hash)) if hash.chars().all(|c| c.is_ascii_hexdigit()) => rest.to_string(),
        _ => name.to_string(),
    }
}
