//! The command menu that opens when the prompt box starts with "/" (design-v4 section 7.2).
//!
//! The menu lists the Perry actions and the slash commands of pi. A Perry action runs in the
//! client. A pi command fills the prompt box (pi expands it when the user sends the prompt).
//! The code has no GPUI types.

use perry_protocol::{CommandSource, SlashCommand};

/// An action that Perry runs itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerryAction {
    Compact,
    Export,
    Reload,
    Side,
    Stats,
}

impl PerryAction {
    pub const ALL: [PerryAction; 5] = [
        PerryAction::Compact,
        PerryAction::Export,
        PerryAction::Reload,
        PerryAction::Side,
        PerryAction::Stats,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PerryAction::Compact => "compact",
            PerryAction::Export => "export",
            PerryAction::Reload => "reload",
            PerryAction::Side => "side",
            PerryAction::Stats => "stats",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PerryAction::Compact => "Compact the context of the session",
            PerryAction::Export => "Export the session as an HTML file",
            PerryAction::Reload => "Restart pi to read new settings, skills and extensions",
            PerryAction::Side => "Start a side chat",
            PerryAction::Stats => "Show the tokens, the cost and the context use",
        }
    }
}

/// What the menu does when the user picks an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Action(PerryAction),
    /// Put `/name ` in the prompt box.
    Fill(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub name: String,
    pub description: String,
    /// A short label for the origin: "Perry", "prompt", "skill", "extension" or "built-in".
    pub origin: &'static str,
    pub pick: Pick,
}

impl MenuItem {
    fn action(a: PerryAction) -> Self {
        Self {
            name: a.name().to_owned(),
            description: a.description().to_owned(),
            origin: "Perry",
            pick: Pick::Action(a),
        }
    }

    fn command(c: &SlashCommand) -> Self {
        Self {
            name: c.name.clone(),
            description: c.description.clone().unwrap_or_default(),
            origin: match c.source {
                CommandSource::Extension => "extension",
                CommandSource::Prompt => "prompt",
                CommandSource::Skill => "skill",
                CommandSource::Builtin => "built-in",
            },
            pick: Pick::Fill(format!("/{} ", c.name)),
        }
    }
}

/// All items: the Perry actions first, then the commands of pi. A pi command with the name of a
/// Perry action is left out, because the action wins.
pub fn all_items(commands: &[SlashCommand]) -> Vec<MenuItem> {
    let mut items: Vec<MenuItem> = PerryAction::ALL
        .iter()
        .map(|a| MenuItem::action(*a))
        .collect();
    items.extend(
        commands
            .iter()
            .filter(|c| !PerryAction::ALL.iter().any(|a| a.name() == c.name))
            .map(MenuItem::command),
    );
    items
}

/// The items that match `query` (the text after "/"). A name that starts with the query comes
/// first, then a name that contains it, then a description that contains it. The match ignores
/// the case.
pub fn filter(items: &[MenuItem], query: &str) -> Vec<MenuItem> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return items.to_vec();
    }
    let mut ranked: Vec<(u8, &MenuItem)> = items
        .iter()
        .filter_map(|i| {
            let name = i.name.to_lowercase();
            if name.starts_with(&q) {
                Some((0, i))
            } else if name.contains(&q) {
                Some((1, i))
            } else if i.description.to_lowercase().contains(&q) {
                Some((2, i))
            } else {
                None
            }
        })
        .collect();
    // The sort is stable, so the order inside a rank stays.
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, i)| i.clone()).collect()
}

/// Where the commands came from: not asked, being asked, or answered.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Load {
    #[default]
    NotLoaded,
    Loading,
    Loaded,
    Failed(String),
}

/// The state of the menu.
#[derive(Debug, Clone, Default)]
pub struct CommandMenu {
    /// The menu is open (the text starts with "/").
    pub open: bool,
    pub query: String,
    /// The index in the filtered list.
    pub selected: usize,
    pub load: Load,
    pub commands: Vec<SlashCommand>,
    /// The user pressed Escape. The menu stays closed until the text changes to something that
    /// is not the same query.
    dismissed_for: Option<String>,
}

impl CommandMenu {
    /// The items that show now.
    pub fn items(&self) -> Vec<MenuItem> {
        filter(&all_items(&self.commands), &self.query)
    }

    /// Follow the text of the prompt box. Returns `true` when the commands must load now.
    pub fn sync(&mut self, text: &str) -> bool {
        match crate::model::prompt::slash_query(text) {
            Some(q) if self.dismissed_for.as_deref() != Some(q) => {
                if !self.open || self.query != q {
                    self.selected = 0;
                }
                // A failed request is tried again when the menu opens again.
                if !self.open && matches!(self.load, Load::Failed(_)) {
                    self.load = Load::NotLoaded;
                }
                self.open = true;
                self.query = q.to_owned();
                if self.load == Load::NotLoaded {
                    self.load = Load::Loading;
                    return true;
                }
                false
            }
            Some(_) => {
                self.open = false;
                false
            }
            None => {
                self.open = false;
                self.dismissed_for = None;
                self.query.clear();
                false
            }
        }
    }

    pub fn dismiss(&mut self) {
        self.dismissed_for = Some(self.query.clone());
        self.open = false;
    }

    pub fn loaded(&mut self, result: Result<Vec<SlashCommand>, String>) {
        match result {
            Ok(commands) => {
                self.commands = commands;
                self.load = Load::Loaded;
            }
            Err(e) => self.load = Load::Failed(e),
        }
        self.selected = 0;
    }

    /// Load the commands again at the next "/" (a reload or a layer change can change them).
    pub fn forget(&mut self) {
        if self.load != Load::Loading {
            self.load = Load::NotLoaded;
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let n = self.items().len();
        if n == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
    }

    /// The item under the selection.
    pub fn current(&self) -> Option<MenuItem> {
        self.items().into_iter().nth(self.selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(name: &str, desc: &str, source: CommandSource) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: Some(desc.into()),
            source,
        }
    }

    fn sample() -> Vec<SlashCommand> {
        vec![
            cmd("review", "Review the changes", CommandSource::Prompt),
            cmd("skill:docs", "Write docs", CommandSource::Skill),
            cmd("compact", "pi version", CommandSource::Extension),
        ]
    }

    #[test]
    fn perry_actions_come_first_and_win_a_name() {
        let items = all_items(&sample());
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "compact",
                "export",
                "reload",
                "side",
                "stats",
                "review",
                "skill:docs"
            ]
        );
        assert_eq!(items[0].pick, Pick::Action(PerryAction::Compact));
        assert_eq!(items[5].pick, Pick::Fill("/review ".into()));
    }

    #[test]
    fn the_filter_ranks_prefix_then_name_then_description() {
        let items = all_items(&sample());
        let names =
            |q: &str| -> Vec<String> { filter(&items, q).into_iter().map(|i| i.name).collect() };
        assert_eq!(names("re"), ["reload", "review"]);
        assert_eq!(names("DOCS"), ["skill:docs"]);
        // "write" is in a description only.
        assert_eq!(names("write"), ["skill:docs"]);
        assert!(names("zzz").is_empty());
        assert_eq!(names("").len(), 7);
    }

    #[test]
    fn the_menu_follows_the_text_and_escape() {
        let mut m = CommandMenu::default();
        assert!(m.sync("/"), "the first open asks for the commands");
        assert!(m.open && m.load == Load::Loading);
        assert!(!m.sync("/c"), "no second request while one runs");
        m.loaded(Ok(sample()));
        m.move_selection(1);
        assert_eq!(m.selected, 1);
        m.sync("/co");
        assert_eq!(m.selected, 0, "a new query resets the selection");
        m.dismiss();
        assert!(!m.open);
        m.sync("/co");
        assert!(!m.open, "the same query stays closed");
        m.sync("/com");
        assert!(m.open, "another query opens it again");
        m.sync("hello");
        assert!(!m.open);
        m.sync("/co");
        assert!(m.open, "after other text the menu opens again");
    }

    #[test]
    fn the_selection_wraps() {
        let mut m = CommandMenu::default();
        m.sync("/");
        m.loaded(Ok(vec![]));
        let n = m.items().len();
        m.move_selection(-1);
        assert_eq!(m.selected, n - 1);
        m.move_selection(1);
        assert_eq!(m.selected, 0);
    }

    #[test]
    fn a_failed_load_is_kept_and_forgotten_on_request() {
        let mut m = CommandMenu::default();
        m.sync("/");
        m.loaded(Err("no server".into()));
        assert_eq!(m.load, Load::Failed("no server".into()));
        // The menu is open, so a new letter does not ask again and again.
        assert!(!m.sync("/ab"));
        // Closed and open again: it asks again.
        m.sync("x");
        assert!(m.sync("/a"), "it asks again");
        m.loaded(Err("again".into()));
        m.forget();
        assert_eq!(m.load, Load::NotLoaded);
    }
}
