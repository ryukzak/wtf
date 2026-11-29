use wtf_core::{CommandKind, LogEntry};

/// Which of the app's commands the terminal prints: by kind, less those a
/// pattern hides; failures always, and with `all`, everything.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    pub changes: bool,
    pub reads: bool,
    pub refresh: bool,
    /// Globs over the command line, such as `git rev-parse*`.
    pub hidden: Vec<String>,
    pub all: bool,
}

impl Shown {
    fn shows(&self, entry: &LogEntry) -> bool {
        if self.all || !entry.ok {
            return true;
        }
        let kind = match entry.kind() {
            CommandKind::Change => self.changes,
            CommandKind::Read => self.reads,
            CommandKind::Refresh => self.refresh,
        };
        kind && !self
            .hidden
            .iter()
            .any(|pattern| wtf_core::glob(pattern, &entry.command))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    Plain,
    Error,
}

/// A line the terminal prints for the app's git commands.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub tone: Tone,
}

/// A shell transcript of the log, as if typed in the shell's folder `cwd`:
/// a command run elsewhere names its folder, as `git -C` does.
pub fn lines(entries: &[LogEntry], shown: &Shown, cwd: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let line = |text: String, tone| Line { text, tone };
    for entry in entries.iter().filter(|entry| shown.shows(entry)) {
        let command = match entry.dir.trim_end_matches('/') == cwd.trim_end_matches('/') {
            true => entry.command.clone(),
            false => elsewhere(&entry.command, &entry.dir),
        };
        let tone = if entry.ok { Tone::Plain } else { Tone::Error };
        lines.push(line(format!("$ {command}"), tone));
        lines.extend(
            entry
                .output
                .lines()
                .map(|text| line(text.to_string(), Tone::Error)),
        );
    }
    lines
}

/// A command as typed to run it in `dir` from anywhere.
fn elsewhere(command: &str, dir: &str) -> String {
    let dir = crate::popups::quote(dir);
    match command.strip_prefix("git ") {
        Some(rest) => format!("git -C {dir} {rest}"),
        None => format!("(cd {dir} && {command})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(dir: &str, command: &str, refresh: bool) -> LogEntry {
        LogEntry {
            seq: 0,
            dir: dir.to_string(),
            command: command.to_string(),
            ok: true,
            millis: 1,
            output: String::new(),
            refresh,
        }
    }

    fn everything() -> Shown {
        Shown {
            all: true,
            ..Default::default()
        }
    }

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn names_the_folder_of_commands_run_outside_the_shells() {
        let entries = [
            entry("/repo", "git log", false),
            entry("/repo/wt", "git status", false),
            entry("/my repo", "difft a b", false),
        ];
        assert_eq!(
            texts(&lines(&entries, &everything(), "/repo/")),
            [
                "$ git log",
                "$ git -C /repo/wt status",
                "$ (cd '/my repo' && difft a b)"
            ]
        );
    }

    #[test]
    fn hides_refresh_commands_and_marks_failures() {
        let mut failed = entry("/repo", "git show nope", false);
        failed.ok = false;
        failed.output = "fatal: bad revision".to_string();
        let entries = [entry("/repo", "git for-each-ref", true), failed];

        let quiet = Shown {
            changes: true,
            ..Default::default()
        };
        let shown = lines(&entries, &quiet, "/repo");
        assert_eq!(texts(&shown), ["$ git show nope", "fatal: bad revision"]);
        assert_eq!(shown[0].tone, Tone::Error);
        assert_eq!(lines(&entries, &everything(), "/repo").len(), 3);
    }

    #[test]
    fn shows_commands_by_kind_less_hidden_ones() {
        let entries = [
            entry("/repo", "git add -- a", false),
            entry("/repo", "git rev-parse HEAD", false),
            entry("/repo", "git diff", false),
        ];
        let shown = Shown {
            changes: true,
            reads: true,
            hidden: vec!["git rev-parse*".to_string()],
            ..Default::default()
        };
        assert_eq!(
            texts(&lines(&entries, &shown, "/repo")),
            ["$ git add -- a", "$ git diff"]
        );
    }
}
