//! The main view router.
//!
//! The main column shows one [`MainView`]. `PerryApp` (in `shell`) owns the state and has the
//! three calls that change the view:
//!
//! - `open_session(key, window, cx)`
//! - `open_draft(project, window, cx)`: no UI reaches it before WI-034
//! - `open_settings(target, section, window, cx)`
//!
//! Each call goes through one guard. When the settings pane has unsaved text, the guard shows a
//! confirm dialog first and keeps the move in `pending_nav` until the user answers. `main_view`
//! gives the view that is open now. An item that adds a view adds a variant here and a case in
//! `PerryApp::go`.

use crate::views::settings::{Section, SettingsTarget};
use perry_client_core::{ServerId, SessionKey};
use perry_protocol::ProjectId;

/// What the main column shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainView {
    /// The transcript and the prompt box of one session.
    Session(SessionKey),
    /// A new session that is not made yet. The value is the project to start with.
    Draft(Option<(ServerId, ProjectId)>),
    /// The settings of a workspace, or the global config layer of a server. `section` is the
    /// page to show; `None` is the default page.
    Settings {
        target: SettingsTarget,
        section: Option<Section>,
    },
}

impl MainView {
    /// The server that the view needs, if it needs one.
    pub fn server(&self) -> Option<ServerId> {
        match self {
            MainView::Session(key) => Some(key.server),
            MainView::Draft(project) => project.map(|(server, _)| server),
            MainView::Settings { target, .. } => Some(target.server()),
        }
    }
}
