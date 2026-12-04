//! The assets of the app: the Lucide icons (ISC license, see `assets/icons/LICENSE`). The files
//! are in the binary, so the same source works on the desktop and on the web (wasm).
//!
//! Add an icon only when a view uses it. Copy the SVG from the `lucide-static` package into
//! `assets/icons/` and add one line to `ICONS`.

use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

/// Icon name and SVG bytes. The name is the file name without `.svg`.
const ICONS: &[(&str, &[u8])] = &[
    (
        "arrow-left",
        include_bytes!("../assets/icons/arrow-left.svg"),
    ),
    ("arrow-up", include_bytes!("../assets/icons/arrow-up.svg")),
    ("pencil", include_bytes!("../assets/icons/pencil.svg")),
    ("archive", include_bytes!("../assets/icons/archive.svg")),
    ("trash-2", include_bytes!("../assets/icons/trash-2.svg")),
    ("list-tree", include_bytes!("../assets/icons/list-tree.svg")),
    ("list", include_bytes!("../assets/icons/list.svg")),
    (
        "square-check",
        include_bytes!("../assets/icons/square-check.svg"),
    ),
    (
        "chevrons-up-down",
        include_bytes!("../assets/icons/chevrons-up-down.svg"),
    ),
    (
        "chevrons-down-up",
        include_bytes!("../assets/icons/chevrons-down-up.svg"),
    ),
    ("bot", include_bytes!("../assets/icons/bot.svg")),
    ("brain", include_bytes!("../assets/icons/brain.svg")),
    ("check", include_bytes!("../assets/icons/check.svg")),
    (
        "chevron-down",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        "chevron-right",
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (
        "chevron-up",
        include_bytes!("../assets/icons/chevron-up.svg"),
    ),
    (
        "circle-stop",
        include_bytes!("../assets/icons/circle-stop.svg"),
    ),
    ("clock", include_bytes!("../assets/icons/clock.svg")),
    ("copy", include_bytes!("../assets/icons/copy.svg")),
    ("eye", include_bytes!("../assets/icons/eye.svg")),
    ("eye-off", include_bytes!("../assets/icons/eye-off.svg")),
    ("file", include_bytes!("../assets/icons/file.svg")),
    ("file-diff", include_bytes!("../assets/icons/file-diff.svg")),
    ("folder", include_bytes!("../assets/icons/folder.svg")),
    ("funnel", include_bytes!("../assets/icons/funnel.svg")),
    (
        "git-branch",
        include_bytes!("../assets/icons/git-branch.svg"),
    ),
    ("git-fork", include_bytes!("../assets/icons/git-fork.svg")),
    ("link", include_bytes!("../assets/icons/link.svg")),
    ("lock", include_bytes!("../assets/icons/lock.svg")),
    ("paperclip", include_bytes!("../assets/icons/paperclip.svg")),
    (
        "panel-left",
        include_bytes!("../assets/icons/panel-left.svg"),
    ),
    (
        "panel-right",
        include_bytes!("../assets/icons/panel-right.svg"),
    ),
    (
        "message-circle",
        include_bytes!("../assets/icons/message-circle.svg"),
    ),
    (
        "messages-square",
        include_bytes!("../assets/icons/messages-square.svg"),
    ),
    ("plus", include_bytes!("../assets/icons/plus.svg")),
    (
        "refresh-cw",
        include_bytes!("../assets/icons/refresh-cw.svg"),
    ),
    ("search", include_bytes!("../assets/icons/search.svg")),
    ("settings", include_bytes!("../assets/icons/settings.svg")),
    ("terminal", include_bytes!("../assets/icons/terminal.svg")),
    ("undo-2", include_bytes!("../assets/icons/undo-2.svg")),
    ("info", include_bytes!("../assets/icons/info.svg")),
    ("ellipsis", include_bytes!("../assets/icons/ellipsis.svg")),
    ("x", include_bytes!("../assets/icons/x.svg")),
    ("server", include_bytes!("../assets/icons/server.svg")),
    ("laptop", include_bytes!("../assets/icons/laptop.svg")),
    ("monitor", include_bytes!("../assets/icons/monitor.svg")),
];

/// The asset path of an icon.
pub fn icon_path(name: &str) -> String {
    format!("icons/{name}.svg")
}

/// The names of all icons that the app has.
pub fn icon_names() -> impl Iterator<Item = &'static str> {
    ICONS.iter().map(|(name, _)| *name)
}

/// The `AssetSource` of the app. Give it to `Application::with_assets`.
#[derive(Clone, Copy, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let Some(name) = path
            .strip_prefix("icons/")
            .and_then(|p| p.strip_suffix(".svg"))
        else {
            return Ok(None);
        };
        Ok(ICONS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        if path.trim_end_matches('/') != "icons" {
            return Ok(Vec::new());
        }
        Ok(ICONS
            .iter()
            .map(|(n, _)| SharedString::from(icon_path(n)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads_and_is_svg() {
        for name in icon_names() {
            let bytes = Assets.load(&icon_path(name)).unwrap().unwrap();
            assert!(
                std::str::from_utf8(&bytes).unwrap().contains("<svg"),
                "{name}"
            );
        }
    }

    #[test]
    fn unknown_paths_give_none() {
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
        assert!(Assets.load("fonts/x.ttf").unwrap().is_none());
    }

    #[test]
    fn list_names_all_icons() {
        assert_eq!(Assets.list("icons").unwrap().len(), icon_names().count());
    }
}
