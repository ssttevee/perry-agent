//! The right panel. The tab model is in `model::panel`. The panel has one render entry for each
//! tab kind, each in its own file:
//!
//! - `files.rs`: `PanelTab::Files` (WI-038)
//! - `file.rs`: `PanelTab::File(path)` (WI-038)
//! - `delegate.rs`: `PanelTab::Delegate(session)` (WI-036)
//! - `terminal.rs`: `PanelTab::Terminal(id)` (WI-041)
//!
//! The entries are empty now. WI-042 adds the frame (tab bar, "+" menu, resize handle and
//! sheets) and calls `render_tab` for the active tab. The item of a tab kind fills in its own
//! file and does not edit the others. `PerryApp` owns the `PanelModel`; the shell does not
//! render the panel yet, so there is no visible change.

mod delegate;
mod file;
mod files;
mod terminal;

use crate::model::panel::PanelTab;
use crate::views::shell::PerryApp;
use gpui::{AnyElement, Context};

/// Render the content of one tab. This is the one place that maps a tab kind to its view.
pub fn render_tab(tab: &PanelTab, cx: &mut Context<PerryApp>) -> AnyElement {
    match tab {
        PanelTab::Files => files::render(cx),
        PanelTab::File(path) => file::render(path, cx),
        PanelTab::Delegate(session) => delegate::render(*session, cx),
        PanelTab::Terminal(id) => terminal::render(id, cx),
    }
}
