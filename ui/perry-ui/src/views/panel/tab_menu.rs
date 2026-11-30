//! The tab menu of the right panel (WI-068): Close, Close others, Close to the right and Close
//! all. A right-click or a long press on a tab opens it. The model logic is in
//! `model::panel::CloseScope`.

use super::PerryApp;
use crate::model::panel::{CloseScope, PanelTab};
use crate::widgets::context_menu::{ContextMenu, MenuEntry, MenuItem};
use gpui::{Context, Pixels, Point};

impl PerryApp {
    /// Open the tab menu for `tab` at `position` (window coordinates).
    pub(crate) fn open_tab_menu(
        &mut self,
        tab: PanelTab,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.panel_session(cx) else {
            return;
        };
        let Some(tabs) = self.panel().session(key).cloned() else {
            return;
        };
        let app = cx.entity();
        let item = |label: &'static str, scope: CloseScope| {
            let app = app.clone();
            let target = tab.clone();
            MenuItem::new(label, move |_, cx| {
                let target = target.clone();
                app.update(cx, |this, cx| this.close_tabs(scope, target, cx));
            })
            .enabled(!tabs.tabs_closed_by(scope, &tab).is_empty())
        };
        // "Close" is always on: the menu tab is open.
        let entries = vec![
            MenuEntry::Item(item("Close", CloseScope::This)),
            MenuEntry::Item(item("Close others", CloseScope::Others)),
            MenuEntry::Item(item("Close to the right", CloseScope::ToTheRight)),
            MenuEntry::Separator,
            MenuEntry::Item(item("Close all", CloseScope::All)),
        ];
        self.panel_ui.menu_open = false;
        self.open_context_menu(ContextMenu::new(position, entries), cx);
    }

    /// Close the tabs of a session that `scope` selects for `tab`. A running terminal asks
    /// first, as a close with the "x" does.
    pub(crate) fn close_tabs(&mut self, scope: CloseScope, tab: PanelTab, cx: &mut Context<Self>) {
        let Some(key) = self.panel_session(cx) else {
            return;
        };
        let Some(tabs) = self.panel().session(key) else {
            return;
        };
        let closing = tabs.tabs_closed_by(scope, &tab);
        let several = closing.len() > 1;
        for tab in closing {
            // A close of one tab asks before it ends a running terminal. A close of several
            // tabs does not ask: it only removes the terminal tabs, and the server keeps the
            // terminals (the "+" menu opens them again). One question for many terminals
            // would not be clear.
            if several
                && let PanelTab::Terminal(id) = &tab
                && let Some(terminal) = self.panel_ui.terminals.find(id)
            {
                self.drop_terminal_tab(terminal, cx);
                continue;
            }
            self.close_tab_request(tab, cx);
        }
        // A tab that the scope keeps and that is not active becomes active when it is the
        // target of the command.
        if scope != CloseScope::This {
            self.panel_mut().activate(key, &tab);
        }
        cx.notify();
    }
}

#[cfg(test)]
impl PerryApp {
    /// The icon of each item of the open context menu.
    pub(crate) fn test_context_menu_icons(&self) -> Vec<Option<&'static str>> {
        self.context_menu
            .iter()
            .flat_map(|m| &m.entries)
            .filter_map(|e| match e {
                MenuEntry::Item(i) => Some(i.icon),
                MenuEntry::Separator => None,
            })
            .collect()
    }
}
