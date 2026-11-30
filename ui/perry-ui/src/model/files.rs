//! The state of the Files tab and of the `file:` tabs. It does not use GPUI.
//!
//! - [`Loadable`]: a value that a request fills in. A newer request makes older answers stale.
//! - [`FileTree`]: the lazy tree of the session `cwd`, with the expanded folders and the filter.
//! - [`FileBody`]: what a `file:` tab shows for a file.
//! - [`ToolWatch`]: finds the tool calls that ended, so that the changes list can load again.
//!
//! The views are in `views/panel/files.rs` and `views/panel/file.rs`. The diff parser is in
//! `model::file_diff`.

use perry_protocol::rest::{ChangeStatus, FileContent, FileEntry, FileKind};
use std::collections::{HashMap, HashSet};

/// Which list the Files tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListMode {
    #[default]
    Changes,
    AllFiles,
}

/// What a `file:` tab shows. `File` is the source text. `Preview` is the rendered markdown of
/// a markdown file (WI-077).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileMode {
    #[default]
    Diff,
    File,
    Preview,
}

/// A value from a request. A new request (`begin`) makes the answers of older requests stale,
/// so a slow answer never replaces a newer one. The old value stays while a new one loads.
#[derive(Debug, Clone)]
pub struct Loadable<T> {
    pub value: Option<T>,
    pub error: Option<String>,
    pub loading: bool,
    generation: u64,
}

impl<T> Default for Loadable<T> {
    fn default() -> Self {
        Self {
            value: None,
            error: None,
            loading: false,
            generation: 0,
        }
    }
}

impl<T> Loadable<T> {
    /// The number of requests that started.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Nothing was requested yet.
    pub fn is_idle(&self) -> bool {
        self.value.is_none() && self.error.is_none() && !self.loading
    }

    /// Start a request. The result is the number that `finish` needs.
    pub fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.loading = true;
        self.generation
    }

    /// Store the answer of the request `generation`. It returns `false` and changes nothing when
    /// a newer request exists.
    pub fn finish(&mut self, generation: u64, result: Result<T, String>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        true
    }
}

/// The directory and the name of a path with `/` separators.
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir, name),
        None => ("", path),
    }
}

/// The path of an entry in a directory. The root is the empty string.
pub fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// One letter for the status of a change.
pub fn status_letter(status: ChangeStatus) -> &'static str {
    match status {
        ChangeStatus::Added => "A",
        ChangeStatus::Modified => "M",
        ChangeStatus::Deleted => "D",
        ChangeStatus::Renamed => "R",
        ChangeStatus::Untracked => "U",
    }
}

/// A size in bytes for people: `512 B`, `2.0 KiB`, `1.5 MiB`.
pub fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < KIB * KIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < KIB * KIB * KIB {
        format!("{:.1} MiB", b / (KIB * KIB))
    } else {
        format!("{:.1} GiB", b / (KIB * KIB * KIB))
    }
}

/// What a `file:` tab shows for the content of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileBody {
    /// The file is over the limit of 1 MiB. The size is in bytes.
    TooLarge(u64),
    Binary,
    Text(Vec<String>),
}

pub fn file_body(content: &FileContent) -> FileBody {
    if content.binary {
        FileBody::Binary
    } else if content.too_large {
        FileBody::TooLarge(content.size)
    } else {
        FileBody::Text(crate::model::file_diff::text_lines(
            content.text.as_deref().unwrap_or(""),
        ))
    }
}

/// One row of the visible tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow {
    Entry {
        path: String,
        name: String,
        depth: usize,
        kind: FileKind,
        /// A folder that shows its children.
        expanded: bool,
        /// A folder whose list is on the way.
        loading: bool,
    },
    /// A line of text in place of children: "Loading…", "Empty", an error or the truncation.
    Note {
        depth: usize,
        text: String,
        error: bool,
    },
}

#[derive(Debug, Clone, Default)]
struct Dir {
    entries: Vec<FileEntry>,
    truncated: bool,
}

/// The lazy tree of the session `cwd`. A folder loads when the user opens it for the first time.
/// The filter looks only at the names that are loaded.
#[derive(Debug, Default)]
pub struct FileTree {
    dirs: HashMap<String, Dir>,
    errors: HashMap<String, String>,
    expanded: HashSet<String>,
    loading: HashSet<String>,
    filter: String,
    generation: u64,
}

/// Folders first, then names without regard to case.
fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        let dir = |e: &FileEntry| e.kind != FileKind::Dir;
        dir(a)
            .cmp(&dir(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

impl FileTree {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: &str) {
        self.filter = filter.trim().to_owned();
    }

    pub fn is_loaded(&self, dir: &str) -> bool {
        self.dirs.contains_key(dir)
    }

    pub fn is_loading(&self, dir: &str) -> bool {
        self.loading.contains(dir)
    }

    pub fn is_expanded(&self, dir: &str) -> bool {
        self.expanded.contains(dir)
    }

    pub fn error(&self, dir: &str) -> Option<&str> {
        self.errors.get(dir).map(String::as_str)
    }

    /// The root has no list, no error and no request. The tab loads it when it opens.
    pub fn needs_root(&self) -> bool {
        !self.is_loaded("") && !self.is_loading("") && self.error("").is_none()
    }

    /// Mark the request of a folder as started. It returns the generation for `finish_load`,
    /// or `None` when a request of this folder runs already.
    pub fn start_load(&mut self, dir: &str) -> Option<u64> {
        if !self.loading.insert(dir.to_owned()) {
            return None;
        }
        self.errors.remove(dir);
        Some(self.generation)
    }

    /// Store the answer for a folder. An answer from before the last `refresh` is dropped and
    /// the result is `false`.
    pub fn finish_load(
        &mut self,
        dir: &str,
        generation: u64,
        result: Result<(Vec<FileEntry>, bool), String>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading.remove(dir);
        match result {
            Ok((mut entries, truncated)) => {
                sort_entries(&mut entries);
                self.dirs.insert(dir.to_owned(), Dir { entries, truncated });
                self.errors.remove(dir);
            }
            Err(error) => {
                self.errors.insert(dir.to_owned(), error);
            }
        }
        true
    }

    /// Open or close a folder. It returns `true` when the folder opens and needs a request.
    pub fn toggle(&mut self, dir: &str) -> bool {
        if self.expanded.remove(dir) {
            return false;
        }
        self.expanded.insert(dir.to_owned());
        !self.is_loaded(dir) && !self.is_loading(dir)
    }

    /// Load again. The lists on screen stay until the new ones arrive. It returns the folders
    /// to request: the root and the open folders that have a list or an error.
    pub fn refresh(&mut self) -> Vec<String> {
        self.generation += 1;
        let mut dirs: Vec<String> = self
            .expanded
            .iter()
            .filter(|d| {
                let d = d.as_str();
                self.dirs.contains_key(d) || self.loading.contains(d) || self.errors.contains_key(d)
            })
            .cloned()
            .collect();
        self.loading.clear();
        self.errors.clear();
        dirs.push(String::new());
        dirs.sort();
        dirs.dedup();
        dirs
    }

    fn matches(&self, name: &str) -> bool {
        name.to_lowercase().contains(&self.filter.to_lowercase())
    }

    /// Does a loaded name below `dir` match the filter?
    fn subtree_matches(&self, dir: &str) -> bool {
        let Some(d) = self.dirs.get(dir) else {
            return false;
        };
        d.entries.iter().any(|e| {
            self.matches(&e.name)
                || (e.kind == FileKind::Dir && self.subtree_matches(&join_path(dir, &e.name)))
        })
    }

    /// The rows to show. With a filter, a row shows if its name matches or if a loaded name
    /// below it matches. Such folders are open.
    pub fn rows(&self) -> Vec<TreeRow> {
        let mut out = Vec::new();
        self.push_dir("", 0, &mut out);
        if !self.filter.is_empty() && out.is_empty() {
            out.push(TreeRow::Note {
                depth: 0,
                text: "No loaded name matches.".to_owned(),
                error: false,
            });
        }
        out
    }

    fn push_dir(&self, dir: &str, depth: usize, out: &mut Vec<TreeRow>) {
        let filtering = !self.filter.is_empty();
        let note = |text: &str, error: bool| TreeRow::Note {
            depth,
            text: text.to_owned(),
            error,
        };
        let Some(d) = self.dirs.get(dir) else {
            if let Some(error) = self.errors.get(dir) {
                out.push(note(error, true));
            } else if self.loading.contains(dir) || dir.is_empty() {
                out.push(note("Loading…", false));
            }
            return;
        };
        let before = out.len();
        for entry in &d.entries {
            let path = join_path(dir, &entry.name);
            let is_dir = entry.kind == FileKind::Dir;
            let below = filtering && is_dir && self.subtree_matches(&path);
            if filtering && !self.matches(&entry.name) && !below {
                continue;
            }
            let expanded = is_dir && (self.expanded.contains(&path) || below);
            out.push(TreeRow::Entry {
                path: path.clone(),
                name: entry.name.clone(),
                depth,
                kind: entry.kind,
                expanded,
                loading: is_dir && self.loading.contains(&path),
            });
            if expanded {
                self.push_dir(&path, depth + 1, out);
            }
        }
        if !filtering {
            if d.entries.is_empty() && !dir.is_empty() {
                out.push(TreeRow::Note {
                    depth,
                    text: "Empty".to_owned(),
                    error: false,
                });
            } else if d.entries.is_empty() {
                out.push(TreeRow::Note {
                    depth,
                    text: "No files".to_owned(),
                    error: false,
                });
            }
            if d.truncated {
                out.push(TreeRow::Note {
                    depth,
                    text: "The list is cut. Only the first 5000 names show.".to_owned(),
                    error: false,
                });
            }
            if let Some(error) = self.errors.get(dir) {
                out.push(TreeRow::Note {
                    depth,
                    text: error.clone(),
                    error: true,
                });
            }
        }
        let _ = before;
    }
}

/// Finds tool calls that ended. The changes list loads again after a call of `edit`, `write` or
/// `bash`. The first look only stores the calls that are done, so old calls do not count. A
/// failed call counts too, because a failed `bash` can have changed files.
#[derive(Debug, Default)]
pub struct ToolWatch {
    seen: Option<HashSet<String>>,
}

/// The tools that can change files.
pub fn changes_files(tool: &str) -> bool {
    matches!(tool, "edit" | "write" | "bash")
}

impl ToolWatch {
    /// `calls` are the tool calls of the session view: ID, tool name and whether it ended.
    /// The result is `true` when a call of a file tool ended since the last look.
    pub fn observe<'a>(
        &mut self,
        calls: impl IntoIterator<Item = (&'a str, &'a str, bool)>,
    ) -> bool {
        let first = self.seen.is_none();
        let seen = self.seen.get_or_insert_with(HashSet::new);
        let mut changed = false;
        for (id, name, ended) in calls {
            if ended && seen.insert(id.to_owned()) && changes_files(name) {
                changed = true;
            }
        }
        changed && !first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: FileKind) -> FileEntry {
        FileEntry {
            name: name.to_owned(),
            kind,
            size: 1,
        }
    }

    fn root_tree() -> FileTree {
        let mut t = FileTree::default();
        let g = t.start_load("").unwrap();
        t.finish_load(
            "",
            g,
            Ok((
                vec![
                    entry("zeta.txt", FileKind::File),
                    entry("Cargo.toml", FileKind::File),
                    entry("src", FileKind::Dir),
                    entry("assets", FileKind::Dir),
                    entry("link", FileKind::Symlink),
                ],
                false,
            )),
        );
        t
    }

    fn names(t: &FileTree) -> Vec<String> {
        t.rows()
            .iter()
            .map(|r| match r {
                TreeRow::Entry { name, depth, .. } => format!("{}{name}", "-".repeat(*depth)),
                TreeRow::Note { text, depth, .. } => format!("{}#{text}", "-".repeat(*depth)),
            })
            .collect()
    }

    #[test]
    fn loadable_drops_a_stale_answer() {
        let mut l: Loadable<u32> = Loadable::default();
        assert!(l.is_idle());
        let first = l.begin();
        let second = l.begin();
        assert!(!l.finish(first, Ok(1)));
        assert!(l.loading && l.value.is_none());
        assert!(l.finish(second, Ok(2)));
        assert_eq!((l.value, l.loading), (Some(2), false));
        // An error keeps the old value.
        let third = l.begin();
        assert!(l.finish(third, Err("down".to_owned())));
        assert_eq!((l.value, l.error.as_deref()), (Some(2), Some("down")));
        // A good answer clears the error.
        let fourth = l.begin();
        l.finish(fourth, Ok(3));
        assert!(l.error.is_none());
    }

    #[test]
    fn the_root_lists_folders_first() {
        let t = root_tree();
        assert_eq!(
            names(&t),
            ["assets", "src", "Cargo.toml", "link", "zeta.txt"]
        );
        assert!(!t.needs_root());
    }

    #[test]
    fn a_folder_loads_when_it_opens_the_first_time() {
        let mut t = root_tree();
        assert!(t.toggle("src"));
        // The folder shows a loading note.
        let g = t.start_load("src").unwrap();
        assert!(t.start_load("src").is_none());
        assert_eq!(names(&t)[..3], ["assets", "src", "-#Loading…"]);
        t.finish_load(
            "src",
            g,
            Ok((vec![entry("main.rs", FileKind::File)], false)),
        );
        assert_eq!(names(&t)[2], "-main.rs");
        // Close and open again: no new request.
        assert!(!t.toggle("src"));
        assert!(!t.toggle("src"));
        assert_eq!(names(&t)[2], "-main.rs");
    }

    #[test]
    fn an_empty_folder_a_cut_list_and_an_error_show_as_notes() {
        let mut t = root_tree();
        t.toggle("assets");
        let g = t.start_load("assets").unwrap();
        t.finish_load("assets", g, Ok((vec![], false)));
        assert_eq!(names(&t)[1], "-#Empty");
        t.toggle("src");
        let g = t.start_load("src").unwrap();
        t.finish_load("src", g, Err("not found".to_owned()));
        assert!(
            t.rows().iter().any(
                |r| matches!(r, TreeRow::Note { text, error: true, .. } if text == "not found")
            )
        );
        assert_eq!(t.error("src"), Some("not found"));
        // A new request clears the error.
        t.start_load("src");
        assert!(t.error("src").is_none());
        let mut cut = FileTree::default();
        let g = cut.start_load("").unwrap();
        cut.finish_load("", g, Ok((vec![entry("a", FileKind::File)], true)));
        assert!(names(&cut)[1].starts_with("#The list is cut"));
    }

    #[test]
    fn a_failed_root_shows_the_error() {
        let mut t = FileTree::default();
        assert!(t.needs_root());
        let g = t.start_load("").unwrap();
        assert_eq!(names(&t), ["#Loading…"]);
        t.finish_load("", g, Err("runner down".to_owned()));
        assert_eq!(names(&t), ["#runner down"]);
        assert!(!t.needs_root());
    }

    #[test]
    fn refresh_keeps_the_rows_and_drops_stale_answers() {
        let mut t = root_tree();
        t.toggle("src");
        let g = t.start_load("src").unwrap();
        t.finish_load("src", g, Ok((vec![entry("a.rs", FileKind::File)], false)));
        let old = t.start_load("assets");
        assert!(old.is_some());
        let dirs = t.refresh();
        assert_eq!(dirs, ["", "src"]);
        // The old rows stay.
        assert_eq!(names(&t)[2], "-a.rs");
        // An answer of the old generation does nothing.
        assert!(!t.finish_load("assets", old.unwrap(), Ok((vec![], false))));
        assert!(!t.is_loaded("assets"));
        let g = t.generation();
        let root = t.start_load("").unwrap();
        assert_eq!(root, g);
        t.finish_load("", root, Ok((vec![entry("new", FileKind::File)], false)));
        assert_eq!(names(&t)[0], "new");
    }

    #[test]
    fn refresh_requests_open_folders_that_are_loading_or_failed() {
        let mut t = root_tree();
        t.toggle("src");
        t.toggle("assets");
        let old = t.start_load("src").unwrap();
        let g = t.start_load("assets").unwrap();
        t.finish_load("assets", g, Err("boom".to_owned()));
        let dirs = t.refresh();
        assert_eq!(dirs, ["", "assets", "src"]);
        assert!(!t.finish_load("src", old, Ok((vec![], false))));
        // The new request can start, because the old one was dropped.
        assert!(t.start_load("src").is_some());
    }

    #[test]
    fn the_filter_shows_matches_and_their_folders() {
        let mut t = root_tree();
        t.toggle("src");
        let g = t.start_load("src").unwrap();
        t.finish_load(
            "src",
            g,
            Ok((
                vec![
                    entry("main.rs", FileKind::File),
                    entry("lib.rs", FileKind::File),
                ],
                false,
            )),
        );
        t.toggle("src"); // close it again
        t.set_filter("MAIN");
        // The folder opens by itself because a loaded name below it matches.
        assert_eq!(names(&t), ["src", "-main.rs"]);
        t.set_filter("  toml ");
        assert_eq!(names(&t), ["Cargo.toml"]);
        t.set_filter("nothing");
        assert_eq!(names(&t), ["#No loaded name matches."]);
        t.set_filter("");
        assert_eq!(names(&t).len(), 5);
    }

    #[test]
    fn the_tool_watch_counts_new_file_tools_only() {
        let mut w = ToolWatch::default();
        // The first look is the seed, even with a finished `bash`.
        assert!(!w.observe([("1", "bash", true), ("2", "read", true)]));
        // The same calls again: nothing new.
        assert!(!w.observe([("1", "bash", true), ("2", "read", true)]));
        // A running call does not count; a finished read does not count.
        assert!(!w.observe([("3", "edit", false), ("4", "read", true)]));
        // The edit ends.
        assert!(w.observe([("3", "edit", true)]));
        assert!(!w.observe([("3", "edit", true)]));
        // A failed call is an ended call too. Two events in one look count once.
        assert!(w.observe([("5", "write", true), ("6", "bash", true)]));
        assert!(!w.observe([("7", "grep", true)]));
    }

    #[test]
    fn a_file_body_has_three_states() {
        let c = |binary, too_large, text: Option<&str>| FileContent {
            path: "a".to_owned(),
            size: 5_000_000,
            binary,
            too_large,
            text: text.map(str::to_owned),
        };
        assert_eq!(file_body(&c(true, false, None)), FileBody::Binary);
        assert_eq!(
            file_body(&c(false, true, None)),
            FileBody::TooLarge(5_000_000)
        );
        assert_eq!(
            file_body(&c(false, false, Some("a\nb\n"))),
            FileBody::Text(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(
            file_body(&c(false, false, Some(""))),
            FileBody::Text(vec![])
        );
    }

    #[test]
    fn paths_sizes_and_letters() {
        assert_eq!(split_path("a/b/c.rs"), ("a/b", "c.rs"));
        assert_eq!(split_path("c.rs"), ("", "c.rs"));
        assert_eq!(join_path("", "x"), "x");
        assert_eq!(join_path("a", "x"), "a/x");
        assert_eq!(format_size(12), "12 B");
        assert_eq!(format_size(2048), "2.0 KiB");
        assert_eq!(format_size(2_097_152), "2.0 MiB");
        assert_eq!(status_letter(ChangeStatus::Untracked), "U");
    }
}
