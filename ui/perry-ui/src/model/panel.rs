//! The tab model of the right panel. It does not use GPUI.
//!
//! The tabs belong to the open session. [`PanelModel`] keeps the [`SessionTabs`] of each session
//! in memory (not on disk). A switch to another session shows the tabs of that session. The
//! width of the panel and the "panel is open" flag are local settings, not part of this model.
//!
//! The views of the panel are in `views/panel/`. Each [`PanelTab`] kind has one render entry in
//! its own file there.

use perry_client_core::SessionKey;
use std::collections::HashMap;

/// One tab of the right panel.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PanelTab {
    /// The file browser (one for each session).
    Files,
    /// One open file, by path relative to the session `cwd`.
    File(String),
    /// The live transcript of a delegate session.
    Delegate(SessionKey),
    /// One terminal, by the terminal id of the server.
    Terminal(String),
}

/// The tabs of one session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTabs {
    /// The tabs in the order of the tab bar.
    pub tabs: Vec<PanelTab>,
    /// The tab that shows its content. It is always one of `tabs`, or `None` when there is none.
    pub active: Option<PanelTab>,
}

impl SessionTabs {
    /// Make a tab active. Add it at the end if it is not in the list.
    pub fn open(&mut self, tab: PanelTab) {
        if !self.tabs.contains(&tab) {
            self.tabs.push(tab.clone());
        }
        self.active = Some(tab);
    }

    /// Make an existing tab active. It returns `false` if the tab is not in the list.
    pub fn activate(&mut self, tab: &PanelTab) -> bool {
        if self.tabs.contains(tab) {
            self.active = Some(tab.clone());
            true
        } else {
            false
        }
    }

    /// Remove a tab. If it was active, the tab that takes its place becomes active (the next
    /// one, or the previous one if it was the last).
    pub fn close(&mut self, tab: &PanelTab) {
        let Some(ix) = self.tabs.iter().position(|t| t == tab) else {
            return;
        };
        self.tabs.remove(ix);
        if self.active.as_ref() == Some(tab) {
            self.active = self
                .tabs
                .get(ix)
                .or_else(|| ix.checked_sub(1).and_then(|p| self.tabs.get(p)))
                .cloned();
        }
    }
}

/// The tab lists of all sessions and the "panel is open" state.
#[derive(Debug, Default)]
pub struct PanelModel {
    sessions: HashMap<SessionKey, SessionTabs>,
    open: bool,
}

impl PanelModel {
    /// The panel is open (it shows the tabs of the open session).
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// The tabs of a session. `None` if the session has no tab list yet.
    pub fn session(&self, key: SessionKey) -> Option<&SessionTabs> {
        self.sessions.get(&key)
    }

    /// Open a tab of a session and make it active.
    pub fn open_tab(&mut self, key: SessionKey, tab: PanelTab) {
        self.sessions.entry(key).or_default().open(tab);
    }

    /// Make an existing tab of a session active. It returns `false` if there is no such tab.
    pub fn activate(&mut self, key: SessionKey, tab: &PanelTab) -> bool {
        self.sessions
            .get_mut(&key)
            .is_some_and(|tabs| tabs.activate(tab))
    }

    /// Close a tab of a session.
    pub fn close_tab(&mut self, key: SessionKey, tab: &PanelTab) {
        if let Some(tabs) = self.sessions.get_mut(&key) {
            tabs.close(tab);
        }
    }

    /// Forget the tabs of a session (for example when the session is gone).
    pub fn forget(&mut self, key: SessionKey) {
        self.sessions.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::id;
    use perry_client_core::ServerId;

    fn key_n(server: u64, n: u64) -> SessionKey {
        SessionKey::new(ServerId(server), id(n).parse().unwrap())
    }

    fn key(server: u64) -> SessionKey {
        key_n(server, 1)
    }

    fn file(p: &str) -> PanelTab {
        PanelTab::File(p.to_owned())
    }

    #[test]
    fn a_new_tab_is_added_and_active() {
        let (mut m, k) = (PanelModel::default(), key(1));
        assert!(m.session(k).is_none());
        m.open_tab(k, PanelTab::Files);
        m.open_tab(k, file("a.rs"));
        let s = m.session(k).unwrap();
        assert_eq!(s.tabs, vec![PanelTab::Files, file("a.rs")]);
        assert_eq!(s.active, Some(file("a.rs")));
    }

    #[test]
    fn an_open_tab_is_not_added_twice() {
        let (mut m, k) = (PanelModel::default(), key(1));
        m.open_tab(k, file("a.rs"));
        m.open_tab(k, file("b.rs"));
        m.open_tab(k, file("a.rs"));
        let s = m.session(k).unwrap();
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.active, Some(file("a.rs")));
    }

    #[test]
    fn activate_needs_an_existing_tab() {
        let (mut m, k) = (PanelModel::default(), key(1));
        assert!(!m.activate(k, &PanelTab::Files));
        m.open_tab(k, PanelTab::Files);
        m.open_tab(k, file("a.rs"));
        assert!(m.activate(k, &PanelTab::Files));
        assert_eq!(m.session(k).unwrap().active, Some(PanelTab::Files));
        assert!(!m.activate(k, &file("zzz")));
        assert_eq!(m.session(k).unwrap().active, Some(PanelTab::Files));
    }

    #[test]
    fn closing_the_active_tab_selects_a_neighbor() {
        let (mut m, k) = (PanelModel::default(), key(1));
        for t in [file("a"), file("b"), file("c")] {
            m.open_tab(k, t);
        }
        // Close the active last tab: the previous one becomes active.
        m.close_tab(k, &file("c"));
        assert_eq!(m.session(k).unwrap().active, Some(file("b")));
        // Close the first tab, which is not active: the active tab does not change.
        m.close_tab(k, &file("a"));
        assert_eq!(m.session(k).unwrap().active, Some(file("b")));
        // Close the last tab: no tab is active.
        m.close_tab(k, &file("b"));
        let s = m.session(k).unwrap();
        assert!(s.tabs.is_empty());
        assert_eq!(s.active, None);
        // A close of an unknown tab does nothing.
        m.close_tab(k, &file("b"));
    }

    #[test]
    fn closing_a_middle_tab_selects_the_next_one() {
        let (mut m, k) = (PanelModel::default(), key(1));
        for t in [file("a"), file("b"), file("c")] {
            m.open_tab(k, t);
        }
        m.activate(k, &file("b"));
        m.close_tab(k, &file("b"));
        assert_eq!(m.session(k).unwrap().active, Some(file("c")));
    }

    #[test]
    fn sessions_have_their_own_tabs_and_the_open_state_is_shared() {
        let (mut m, a, b) = (PanelModel::default(), key_n(1, 1), key_n(1, 2));
        m.open_tab(a, PanelTab::Terminal("t1".into()));
        m.open_tab(b, PanelTab::Delegate(a));
        assert_eq!(
            m.session(a).unwrap().tabs,
            vec![PanelTab::Terminal("t1".into())]
        );
        assert_eq!(m.session(b).unwrap().tabs, vec![PanelTab::Delegate(a)]);
        assert!(!m.is_open());
        m.set_open(true);
        assert!(m.is_open());
        m.forget(a);
        assert!(m.session(a).is_none());
        assert!(m.session(b).is_some());
    }
}
