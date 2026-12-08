use std::env;
use std::fs;
use std::path::PathBuf;

/// How many repositories File › Open Recent lists.
const MAX_RECENT: usize = 10;

/// A file of the app's own, such as its settings, in Application Support.
pub fn support_file(name: &str) -> PathBuf {
    let home = env::var("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join("Library/Application Support/wtf")
        .join(name)
}

/// The lines saved in the file `name`, newest first.
pub fn load_list(name: &str) -> Vec<String> {
    fs::read_to_string(support_file(name))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Saves lines to the file `name`. A list that cannot be saved is only a
/// missing convenience, so errors are ignored.
pub fn save_list(name: &str, lines: &[String]) {
    let file = support_file(name);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).ok();
    }
    fs::write(file, lines.join("\n")).ok();
}

/// How many repositories a file of [`repo_fields`] keeps lines for.
const MAX_REPOS: usize = 50;

/// The fields saved for `repo` in the file `name`, which keeps a line for
/// each of some repositories: its path, then its fields, tab-separated.
pub fn repo_fields(name: &str, repo: &str) -> Vec<String> {
    load_list(name)
        .iter()
        .find_map(|line| {
            let mut fields = line.split('\t');
            (fields.next() == Some(repo)).then(|| fields.map(str::to_string).collect())
        })
        .unwrap_or_default()
}

/// Saves `repo`'s fields in the file `name` as its newest line, or with
/// none drops its line; the oldest go past [`MAX_REPOS`].
pub fn save_repo_fields(name: &str, repo: &str, fields: &[String]) {
    let mut lines = load_list(name);
    lines.retain(|line| line.split('\t').next() != Some(repo));
    if !fields.is_empty() {
        lines.insert(0, format!("{repo}\t{}", fields.join("\t")));
    }
    lines.truncate(MAX_REPOS);
    save_list(name, &lines);
}

/// Puts `item` first in `list`, without repeats, keeping at most `max`.
pub fn put_first(list: &mut Vec<String>, item: &str, max: usize) {
    list.retain(|known| known != item);
    list.insert(0, item.to_string());
    list.truncate(max);
}

/// Recently opened repositories, newest first.
pub fn load() -> Vec<String> {
    load_list("recent")
}

/// Puts a repository first in the list.
pub fn remember(path: &str) {
    let mut paths = load();
    put_first(&mut paths, path, MAX_RECENT);
    save_list("recent", &paths);
}

pub fn clear() {
    save_list("recent", &[]);
}
