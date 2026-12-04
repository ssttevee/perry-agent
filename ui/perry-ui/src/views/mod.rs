//! The views. They use GPUI and the pure modules in `model`. They have no native-only code.

pub mod dialogs;
pub mod draft;
pub mod fork;
pub mod modal;
pub mod model_picker;
pub mod panel;
pub mod router;
pub mod session;
pub mod settings;
pub mod shell;
pub mod sidebar;
pub mod store_model;
pub mod thread_picker;
pub mod workspace_switcher;
pub mod worktree_status;

use crate::host::{Host, HostGlobal, LocalSettingsGlobal};
use crate::model::local_settings::LocalSettings;
use crate::theme::{self, ThemeChoice, ThemeSetting};
use gpui::{
    App, AppContext as _, Bounds, KeyBinding, KeyBindingContextPredicate, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, px, size,
};
use perry_client_core::ClientStore;
use shell::PerryApp;
use std::borrow::Cow;
use std::rc::Rc;
use store_model::StoreModel;

pub use crate::host::local_settings;

actions!(
    perry,
    [
        Quit,
        ToggleRightPanel,
        OpenSettings,
        CloseSettings,
        CloseOverlay,
        FocusNext,
        FocusPrev,
        NewSession,
        SettleSession,
        ShowTerminal
    ]
);

fn load_fonts(cx: &App) -> bool {
    let fonts = [
        Cow::Borrowed(include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf").as_slice()),
        // The terminal needs all four faces (bold and italic are separate files).
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lilex-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lilex-Bold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lilex-Italic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lilex-BoldItalic.ttf").as_slice()),
    ];
    match cx.text_system().add_fonts(fonts.into()) {
        Ok(()) => true,
        Err(error) => {
            tracing::error!("failed to load fonts: {error:#}");
            false
        }
    }
}

/// Load the fonts, set the theme and the host, and bind the keys. Call it once, first.
/// It returns `false` if the fonts do not load.
pub fn install(host: Rc<dyn Host>, cx: &mut App) -> bool {
    if !load_fonts(cx) {
        return false;
    }
    let settings = LocalSettings::new(host.local_settings());
    theme::apply(settings.get::<ThemeSetting>(), cx.window_appearance(), cx);
    cx.set_global(LocalSettingsGlobal(settings));
    cx.set_global(HostGlobal(host));
    bind_keys(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    true
}

/// Make a theme choice the current one and store it in the local settings.
pub fn set_theme_choice(choice: ThemeChoice, window: &Window, cx: &mut App) {
    local_settings(cx).set::<ThemeSetting>(&choice);
    theme::apply(choice, window.appearance(), cx);
}

/// Bind the keys of the session pane and the app.
pub(crate) fn bind_keys(cx: &mut App) {
    crate::widgets::input::bind_keys(cx);
    perry_terminal::bind_keys(cx);
    // `load` resolves `secondary-` with the host OS: Cmd on macOS, Ctrl elsewhere.
    let pane = Rc::new(KeyBindingContextPredicate::parse("SessionPane").unwrap());
    let root = Rc::new(KeyBindingContextPredicate::parse("SessionRoot").unwrap());
    let app = Rc::new(KeyBindingContextPredicate::parse("PerryApp").unwrap());
    let modal = Rc::new(KeyBindingContextPredicate::parse("Modal").unwrap());
    let bindings = [
        KeyBinding::load(
            "secondary-c",
            Box::new(session::CopySelection),
            Some(pane),
            false,
            None,
            cx,
        ),
        KeyBinding::load(
            "secondary-f",
            Box::new(session::OpenFind),
            Some(root),
            false,
            None,
            cx,
        ),
        // The user asked for Ctrl-F on macOS too. Cmd-F is `secondary-f` there. No `cfg`
        // here: the web build runs in a macOS browser too, and a wasm target is never
        // `macos`. On other systems this binding is the same as `secondary-f`.
        KeyBinding::load(
            "ctrl-f",
            Box::new(session::OpenFind),
            Some(Rc::new(
                KeyBindingContextPredicate::parse("SessionRoot").unwrap(),
            )),
            false,
            None,
            cx,
        ),
        KeyBinding::load("secondary-q", Box::new(Quit), None, false, None, cx),
        KeyBinding::load(
            "secondary-alt-b",
            Box::new(ToggleRightPanel),
            None,
            false,
            None,
            cx,
        ),
        KeyBinding::load("secondary-,", Box::new(OpenSettings), None, false, None, cx),
        KeyBinding::load("secondary-n", Box::new(NewSession), None, false, None, cx),
        KeyBinding::load(
            "secondary-shift-s",
            Box::new(SettleSession),
            None,
            false,
            None,
            cx,
        ),
        KeyBinding::load("secondary-j", Box::new(ShowTerminal), None, false, None, cx),
        // Escape closes the topmost dialog or popover. With none open, it closes the settings.
        // With nothing to close, the key goes on to the focused view (the terminal sends it to
        // the shell).
        KeyBinding::load("escape", Box::new(CloseOverlay), Some(app), false, None, cx),
        // Tab and Shift+Tab move the focus in a dialog.
        KeyBinding::load(
            "tab",
            Box::new(FocusNext),
            Some(modal.clone()),
            false,
            None,
            cx,
        ),
        KeyBinding::load(
            "shift-tab",
            Box::new(FocusPrev),
            Some(modal),
            false,
            None,
            cx,
        ),
    ]
    .into_iter()
    .collect::<Result<Vec<_>, _>>();
    match bindings {
        Ok(b) => cx.bind_keys(b),
        Err(e) => tracing::error!("bad key binding: {e}"),
    }
}

/// Open the main window.
pub fn open_main_window(store: ClientStore, cx: &mut App) -> gpui::Result<()> {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(SharedString::from("Perry")),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            let model = cx.new(|cx| StoreModel::new(store, cx));
            cx.new(|cx| PerryApp::new(model, window, cx))
        },
    )?;
    cx.activate(true);
    Ok(())
}

#[cfg(test)]
mod cross_link_tests;
#[cfg(test)]
mod delegate_tests;
#[cfg(test)]
mod details_tests;
#[cfg(test)]
mod draft_tests;
#[cfg(test)]
mod find_tests;
#[cfg(test)]
mod first_commit_tests;
#[cfg(test)]
mod fork_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod images_tests;
#[cfg(test)]
mod new_session_tests;
#[cfg(test)]
mod parity_tests;
#[cfg(test)]
mod phone_tests;
#[cfg(test)]
mod private_tests;
#[cfg(test)]
mod prompt_popover_tests;
#[cfg(test)]
mod restart_tests;
#[cfg(test)]
mod run_on_tests;
#[cfg(test)]
mod side_chat_tests;
#[cfg(test)]
mod side_chat_v2_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod workspace_message_tests;
