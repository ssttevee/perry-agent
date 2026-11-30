//! The tab model of the right panel. It does not use GPUI.
//!
//! The tabs belong to the open session. [`PanelModel`] keeps the [`SessionTabs`] of each session
//! in memory (not on disk). A switch to another session shows the tabs of that session. The
//! width of the panel and the "panel is open" flag are local settings, not part of this model.
//!
//! The views of the panel are in `views/panel/`. Each [`PanelTab`] kind has one render entry in
//! its own file there.

use crate::model::local_settings::{LocalSettings, SettingKey};
use perry_client_core::SessionKey;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The most sessions whose open tabs the app keeps on this device (local setting `panel.tabs`).
pub const MAX_KEPT_SESSIONS: usize = 20;

/// The width of the panel when the user has not changed it.
pub const DEFAULT_WIDTH: f32 = 540.;
/// The smallest width of the docked panel.
pub const MIN_WIDTH: f32 = 360.;
/// The largest width of the docked panel, as a part of the window width.
pub const MAX_WIDTH_FRACTION: f32 = 0.7;
/// Below this window width the panel is a sheet over the main column.
pub const OVERLAY_BELOW: f32 = 980.;
/// Below this window width the panel is a full-screen sheet.
pub const FULL_SCREEN_BELOW: f32 = 700.;

/// The local setting for the width of the panel in logical pixels.
pub struct PanelWidthSetting;

impl SettingKey for PanelWidthSetting {
    type Value = f32;
    const KEY: &'static str = "panel.width";
    fn default_value() -> f32 {
        DEFAULT_WIDTH
    }
}

/// The local setting for the "panel is open" flag.
pub struct PanelOpenSetting;

impl SettingKey for PanelOpenSetting {
    type Value = bool;
    const KEY: &'static str = "panel.open";
    fn default_value() -> bool {
        false
    }
}

/// The local setting that keeps the open tabs of the latest sessions (WI-068). The newest
/// session is last.
pub struct PanelTabsSetting;

impl SettingKey for PanelTabsSetting {
    type Value = Vec<StoredSession>;
    const KEY: &'static str = "panel.tabs";
    fn default_value() -> Vec<StoredSession> {
        Vec::new()
    }
}

/// A tab as it is stored. Terminal tabs are not kept: the server owns the terminals, and the
/// panel must not show a terminal that it cannot confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum StoredTab {
    Files,
    File(String),
    Delegate(SessionKey),
    Chat(SessionKey),
    /// The old children tab. The details popover replaced it (WI-073). A stored value is read
    /// and dropped.
    Children,
}

impl StoredTab {
    fn from_tab(tab: &PanelTab) -> Option<Self> {
        Some(match tab {
            PanelTab::Files => Self::Files,
            PanelTab::File(p) => Self::File(p.clone()),
            PanelTab::Delegate(k) => Self::Delegate(*k),
            PanelTab::Chat(k) => Self::Chat(*k),
            PanelTab::Terminal(_) => return None,
        })
    }

    fn to_tab(&self) -> Option<PanelTab> {
        Some(match self {
            Self::Files => PanelTab::Files,
            Self::File(p) => PanelTab::File(p.clone()),
            Self::Delegate(k) => PanelTab::Delegate(*k),
            Self::Chat(k) => PanelTab::Chat(*k),
            Self::Children => return None,
        })
    }
}

/// The stored tabs of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSession {
    pub session: SessionKey,
    pub tabs: Vec<StoredTab>,
    /// The active tab, if it is one of `tabs`.
    pub active: Option<StoredTab>,
}

/// How the panel shows in a window of a given width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelLayout {
    /// A column next to the main column.
    Docked,
    /// A sheet over the right part of the main column.
    Overlay,
    /// A sheet over the whole window, with a close button.
    FullScreen,
}

impl PanelLayout {
    pub fn for_window(width: f32) -> Self {
        if width < FULL_SCREEN_BELOW {
            PanelLayout::FullScreen
        } else if width < OVERLAY_BELOW {
            PanelLayout::Overlay
        } else {
            PanelLayout::Docked
        }
    }
}

/// Limit a panel width to 360 px up to 70 % of the window. A width that is not a finite number
/// gives the default. In a window so narrow that 70 % is less than 360 px, the minimum wins.
pub fn clamp_width(width: f32, window_width: f32) -> f32 {
    let width = if width.is_finite() {
        width
    } else {
        DEFAULT_WIDTH
    };
    let max = (window_width * MAX_WIDTH_FRACTION).max(MIN_WIDTH);
    width.clamp(MIN_WIDTH, max)
}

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
    /// A side chat: its transcript and a prompt box (`chat:<id>`, WI-051).
    Chat(SessionKey),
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

    /// Remove all tabs except one. That tab becomes active. Nothing changes if it is not open.
    pub fn close_others(&mut self, keep: &PanelTab) {
        if self.tabs.contains(keep) {
            self.tabs = vec![keep.clone()];
            self.active = Some(keep.clone());
        }
    }

    /// Remove all tabs after one. If the active tab was removed, the tab that stays at the end
    /// becomes active.
    pub fn close_to_the_right(&mut self, of: &PanelTab) {
        let Some(ix) = self.tabs.iter().position(|t| t == of) else {
            return;
        };
        self.tabs.truncate(ix + 1);
        if self.active.as_ref().is_some_and(|a| !self.tabs.contains(a)) {
            self.active = Some(of.clone());
        }
    }

    /// The tabs that a "Close" command removes: all tabs, `others` or `to_the_right` of one.
    pub fn tabs_closed_by(&self, scope: CloseScope, tab: &PanelTab) -> Vec<PanelTab> {
        let Some(ix) = self.tabs.iter().position(|t| t == tab) else {
            return Vec::new();
        };
        match scope {
            CloseScope::This => vec![tab.clone()],
            CloseScope::Others => self.tabs.iter().filter(|t| *t != tab).cloned().collect(),
            CloseScope::ToTheRight => self.tabs[ix + 1..].to_vec(),
            CloseScope::All => self.tabs.clone(),
        }
    }
}

/// Which tabs a "Close" command of the tab menu removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseScope {
    This,
    Others,
    ToTheRight,
    All,
}

/// The tab lists of all sessions and the "panel is open" state.
#[derive(Debug, Default)]
pub struct PanelModel {
    sessions: HashMap<SessionKey, SessionTabs>,
    open: bool,
    /// The sessions with kept tabs, the newest last. At most [`MAX_KEPT_SESSIONS`].
    order: Vec<SessionKey>,
    settings: Option<LocalSettings>,
}

impl PanelModel {
    /// A model that keeps the tabs of the latest sessions in the local settings. It loads the
    /// stored tabs now. A bad or too long stored list is cleaned (duplicates and the oldest
    /// sessions beyond the limit are dropped; an active tab that is not open is dropped).
    pub fn with_settings(settings: LocalSettings) -> Self {
        let mut model = Self::default();
        for stored in settings.get::<PanelTabsSetting>() {
            if model.sessions.contains_key(&stored.session) {
                continue;
            }
            let mut tabs = SessionTabs::default();
            for tab in &stored.tabs {
                let Some(tab) = tab.to_tab() else { continue };
                if !tabs.tabs.contains(&tab) {
                    tabs.tabs.push(tab);
                }
            }
            tabs.active = stored
                .active
                .and_then(|t| t.to_tab())
                .filter(|t| tabs.tabs.contains(t));
            model.order.push(stored.session);
            model.sessions.insert(stored.session, tabs);
        }
        let extra = model.order.len().saturating_sub(MAX_KEPT_SESSIONS);
        for key in model.order.drain(..extra) {
            model.sessions.remove(&key);
        }
        model.settings = Some(settings);
        model
    }

    /// Write the kept tabs. A session with no storable tab is not kept.
    fn save(&mut self, key: SessionKey) {
        if self.settings.is_none() {
            return;
        }
        self.order.retain(|k| *k != key);
        self.order.push(key);
        self.write();
    }

    fn write(&self) {
        let Some(settings) = &self.settings else {
            return;
        };
        // The live model keeps all sessions. The store keeps the newest sessions that have a
        // tab that can be stored.
        let mut stored: Vec<StoredSession> = self
            .order
            .iter()
            .filter_map(|k| {
                let tabs = self.sessions.get(k)?;
                let list: Vec<StoredTab> =
                    tabs.tabs.iter().filter_map(StoredTab::from_tab).collect();
                if list.is_empty() {
                    return None;
                }
                Some(StoredSession {
                    session: *k,
                    // A terminal is not stored: the last stored tab is active then.
                    active: tabs
                        .active
                        .as_ref()
                        .and_then(StoredTab::from_tab)
                        .or_else(|| list.last().cloned()),
                    tabs: list,
                })
            })
            .collect();
        let extra = stored.len().saturating_sub(MAX_KEPT_SESSIONS);
        stored.drain(..extra);
        settings.set::<PanelTabsSetting>(&stored);
    }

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
        self.save(key);
    }

    /// Make an existing tab of a session active. It returns `false` if there is no such tab.
    pub fn activate(&mut self, key: SessionKey, tab: &PanelTab) -> bool {
        let found = self
            .sessions
            .get_mut(&key)
            .is_some_and(|tabs| tabs.activate(tab));
        if found {
            self.save(key);
        }
        found
    }

    /// Close a tab of a session.
    pub fn close_tab(&mut self, key: SessionKey, tab: &PanelTab) {
        if let Some(tabs) = self.sessions.get_mut(&key) {
            tabs.close(tab);
            self.save(key);
        }
    }

    /// Close the tabs that `scope` selects for `tab`. It returns the tabs that it removed.
    pub fn close_scope(
        &mut self,
        key: SessionKey,
        scope: CloseScope,
        tab: &PanelTab,
    ) -> Vec<PanelTab> {
        let Some(tabs) = self.sessions.get_mut(&key) else {
            return Vec::new();
        };
        if !tabs.tabs.contains(tab) {
            return Vec::new();
        }
        let closed = tabs.tabs_closed_by(scope, tab);
        match scope {
            CloseScope::This => tabs.close(tab),
            CloseScope::Others => tabs.close_others(tab),
            CloseScope::ToTheRight => tabs.close_to_the_right(tab),
            CloseScope::All => *tabs = SessionTabs::default(),
        }
        self.save(key);
        closed
    }

    /// Forget the tabs of a session (for example when the session is gone).
    pub fn forget(&mut self, key: SessionKey) {
        self.sessions.remove(&key);
        self.order.retain(|k| *k != key);
        self.write();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_width_stays_between_360_px_and_70_percent() {
        assert_eq!(clamp_width(540., 1280.), 540.);
        assert_eq!(clamp_width(100., 1280.), 360.);
        assert_eq!(clamp_width(2000., 1280.), 896.);
        // 70 % of 1000 px is 700 px.
        assert_eq!(clamp_width(800., 1000.), 700.);
        // The minimum wins when the window is narrow.
        assert_eq!(clamp_width(540., 400.), 360.);
    }

    #[test]
    fn a_bad_stored_width_gives_the_default() {
        assert_eq!(clamp_width(f32::NAN, 1280.), DEFAULT_WIDTH);
        assert_eq!(clamp_width(f32::INFINITY, 1280.), DEFAULT_WIDTH);
        assert_eq!(clamp_width(f32::NEG_INFINITY, 1280.), DEFAULT_WIDTH);
        assert_eq!(clamp_width(-5., 1280.), 360.);
    }

    #[test]
    fn the_layout_follows_the_window_width() {
        assert_eq!(PanelLayout::for_window(1280.), PanelLayout::Docked);
        assert_eq!(PanelLayout::for_window(980.), PanelLayout::Docked);
        assert_eq!(PanelLayout::for_window(979.9), PanelLayout::Overlay);
        assert_eq!(PanelLayout::for_window(700.), PanelLayout::Overlay);
        assert_eq!(PanelLayout::for_window(699.9), PanelLayout::FullScreen);
    }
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

    fn abc(m: &mut PanelModel, k: SessionKey) {
        for t in [file("a"), file("b"), file("c"), file("d")] {
            m.open_tab(k, t);
        }
    }

    #[test]
    fn close_others_keeps_one_tab_and_makes_it_active() {
        let (mut m, k) = (PanelModel::default(), key(1));
        abc(&mut m, k);
        let closed = m.close_scope(k, CloseScope::Others, &file("b"));
        assert_eq!(closed, vec![file("a"), file("c"), file("d")]);
        let s = m.session(k).unwrap();
        assert_eq!(s.tabs, vec![file("b")]);
        assert_eq!(s.active, Some(file("b")));
    }

    #[test]
    fn close_to_the_right_keeps_the_active_tab_when_it_stays() {
        let (mut m, k) = (PanelModel::default(), key(1));
        abc(&mut m, k);
        m.activate(k, &file("a"));
        let closed = m.close_scope(k, CloseScope::ToTheRight, &file("b"));
        assert_eq!(closed, vec![file("c"), file("d")]);
        let s = m.session(k).unwrap();
        assert_eq!(s.tabs, vec![file("a"), file("b")]);
        assert_eq!(s.active, Some(file("a")));
    }

    #[test]
    fn close_to_the_right_selects_the_menu_tab_when_the_active_tab_goes() {
        let (mut m, k) = (PanelModel::default(), key(1));
        abc(&mut m, k);
        // "d" is active.
        m.close_scope(k, CloseScope::ToTheRight, &file("b"));
        assert_eq!(m.session(k).unwrap().active, Some(file("b")));
        // The last tab has nothing on its right.
        assert!(
            m.close_scope(k, CloseScope::ToTheRight, &file("b"))
                .is_empty()
        );
    }

    #[test]
    fn close_all_and_close_of_an_unknown_tab() {
        let (mut m, k) = (PanelModel::default(), key(1));
        abc(&mut m, k);
        assert!(m.close_scope(k, CloseScope::All, &file("zzz")).is_empty());
        assert_eq!(m.session(k).unwrap().tabs.len(), 4);
        let closed = m.close_scope(k, CloseScope::All, &file("b"));
        assert_eq!(closed.len(), 4);
        let s = m.session(k).unwrap();
        assert!(s.tabs.is_empty());
        assert_eq!(s.active, None);
    }

    fn settings() -> LocalSettings {
        LocalSettings::in_memory()
    }

    #[test]
    fn the_tabs_stay_after_a_new_window() {
        let (store, a, b) = (settings(), key_n(1, 1), key_n(1, 2));
        let mut m = PanelModel::with_settings(store.clone());
        m.open_tab(a, PanelTab::Files);
        m.open_tab(a, file("src/a.rs"));
        m.open_tab(a, PanelTab::Chat(b));
        m.open_tab(a, PanelTab::Terminal("t1".into()));
        m.activate(a, &file("src/a.rs"));
        m.open_tab(b, PanelTab::Files);
        // A new window reads the same store.
        let m2 = PanelModel::with_settings(store.clone());
        let s = m2.session(a).unwrap();
        // A terminal is not kept.
        assert_eq!(
            s.tabs,
            vec![PanelTab::Files, file("src/a.rs"), PanelTab::Chat(b)]
        );
        assert_eq!(s.active, Some(file("src/a.rs")));
        assert_eq!(m2.session(b).unwrap().tabs, vec![PanelTab::Files]);
        // A close is kept too.
        m.close_tab(a, &PanelTab::Files);
        let m3 = PanelModel::with_settings(store);
        assert_eq!(m3.session(a).unwrap().tabs.len(), 2);
    }

    #[test]
    fn at_most_20_sessions_are_kept_and_the_oldest_go_first() {
        let store = settings();
        let mut m = PanelModel::with_settings(store.clone());
        for n in 1..=25 {
            m.open_tab(key_n(1, n), PanelTab::Files);
        }
        // The live model keeps all sessions.
        assert!(m.session(key_n(1, 1)).is_some());
        let m2 = PanelModel::with_settings(store);
        assert!(m2.session(key_n(1, 5)).is_none());
        assert!(m2.session(key_n(1, 6)).is_some());
        assert!(m2.session(key_n(1, 25)).is_some());
    }

    #[test]
    fn a_bad_or_odd_stored_list_is_cleaned() {
        let store = settings();
        let a = key_n(1, 1);
        // Duplicate tabs, an active tab that is not open, and a duplicate session.
        let entry = StoredSession {
            session: a,
            tabs: vec![StoredTab::Files, StoredTab::Files],
            active: Some(StoredTab::Chat(key_n(1, 9))),
        };
        store.set::<PanelTabsSetting>(&vec![entry.clone(), entry]);
        let m = PanelModel::with_settings(store.clone());
        let s = m.session(a).unwrap();
        assert_eq!(s.tabs, vec![PanelTab::Files]);
        assert_eq!(s.active, None);
        // A value of the wrong shape gives an empty model.
        store.set::<PanelTabsSetting>(&Vec::new());
        assert!(PanelModel::with_settings(store).session(a).is_none());
    }

    #[test]
    fn a_stored_children_tab_is_dropped() {
        let store = settings();
        let a = key_n(1, 1);
        store.set::<PanelTabsSetting>(&vec![StoredSession {
            session: a,
            tabs: vec![StoredTab::Children, StoredTab::Files],
            active: Some(StoredTab::Children),
        }]);
        let m = PanelModel::with_settings(store);
        let s = m.session(a).unwrap();
        assert_eq!(s.tabs, vec![PanelTab::Files]);
        assert_eq!(s.active, None);
    }

    #[test]
    fn a_session_that_is_forgotten_is_not_kept() {
        let (store, a) = (settings(), key_n(1, 1));
        let mut m = PanelModel::with_settings(store.clone());
        m.open_tab(a, PanelTab::Files);
        m.forget(a);
        assert!(PanelModel::with_settings(store).session(a).is_none());
    }

    #[test]
    fn a_terminal_is_not_kept_and_the_last_kept_tab_becomes_active() {
        let (store, a) = (settings(), key_n(1, 1));
        let mut m = PanelModel::with_settings(store.clone());
        m.open_tab(a, PanelTab::Files);
        m.open_tab(a, file("x"));
        m.open_tab(a, PanelTab::Terminal("t".into()));
        // A session with only a terminal takes no slot.
        m.open_tab(key_n(1, 2), PanelTab::Terminal("u".into()));
        let m2 = PanelModel::with_settings(store);
        assert_eq!(m2.session(a).unwrap().active, Some(file("x")));
        assert!(m2.session(key_n(1, 2)).is_none());
    }
}
