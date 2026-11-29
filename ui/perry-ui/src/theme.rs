//! Colors and fonts. The theme is a GPUI global with the tokens of `docs/design-v2.md` 9.5.
//!
//! There is a light and a dark token set. The user choice (`ThemeChoice`) is a local setting.
//! `System` follows the appearance of the window: GPUI reports it on the desktop and on the web
//! (`prefers-color-scheme`). `views::install` and `PerryApp` call [`apply`] when the choice or
//! the appearance changes.
//!
//! | Field | Token |
//! |---|---|
//! | `bg` | background |
//! | `sidebar` | sidebar background |
//! | `card` | card (raised surfaces, dialogs, inputs) |
//! | `border`, `input_border` | border, input border |
//! | `text`, `muted`, `secondary` | text, muted text, secondary label |
//! | `hover`, `active`, `selected` | accent (row hover), row active, row selected |
//! | `primary`, `on_primary` | primary and the text on it |
//! | `ok`, `warn`, `info`, `error` | status colors |

use crate::model::local_settings::SettingKey;
use gpui::{App, Global, Hsla, Rgba, WindowAppearance, rgb, rgba};
use serde::{Deserialize, Serialize};

pub const UI_FONT: &str = "IBM Plex Sans";
pub const CODE_FONT: &str = "Lilex";

/// Text sizes in logical pixels (section 3.1).
pub mod size {
    pub const TEXT: f32 = 14.;
    pub const SMALL: f32 = 12.;
    pub const XSMALL: f32 = 11.;
    pub const CODE: f32 = 13.;
}

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    Light,
    Dark,
    /// Follow the OS (or the browser).
    #[default]
    System,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
            ThemeChoice::System => "System",
        }
    }

    /// `true` if the choice gives the dark tokens for this appearance.
    pub fn is_dark(self, appearance: WindowAppearance) -> bool {
        match self {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => {
                matches!(
                    appearance,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                )
            }
        }
    }
}

/// The local setting that stores the choice.
pub struct ThemeSetting;

impl SettingKey for ThemeSetting {
    type Value = ThemeChoice;
    const KEY: &'static str = "theme.choice";
    fn default_value() -> ThemeChoice {
        ThemeChoice::System
    }
}

#[derive(Clone)]
pub struct Theme {
    /// `true` for the dark token set.
    pub dark: bool,
    pub bg: Rgba,
    pub sidebar: Rgba,
    pub card: Rgba,
    pub border: Rgba,
    pub input_border: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub secondary: Rgba,
    /// Hover background of a row.
    pub hover: Rgba,
    /// Active background of a row, and the background of a selected tab.
    pub active: Rgba,
    /// Background of a selected row.
    pub selected: Rgba,
    pub primary: Rgba,
    pub on_primary: Rgba,
    pub selection: Rgba,
    pub code_bg: Rgba,
    pub code_text: Rgba,
    pub inline_code_bg: Rgba,
    pub user_bg: Rgba,
    pub ok: Rgba,
    pub warn: Rgba,
    pub info: Rgba,
    pub error: Rgba,
    /// The dim layer behind a dialog.
    pub overlay: Rgba,
    /// The dim layer behind a drawer or a sheet.
    pub scrim: Rgba,
}

impl Theme {
    pub fn light() -> Self {
        Self {
            dark: false,
            bg: rgb(0xfcfcfc),
            sidebar: rgb(0xfafafa),
            card: rgb(0xffffff),
            border: rgb(0xe4e4e7),
            input_border: rgb(0xd4d4d8),
            text: rgb(0x18181b),
            muted: rgb(0x71717a),
            secondary: rgb(0x52525b),
            hover: rgb(0xf4f4f5),
            active: rgba(0x18181b14),
            selected: rgba(0x18181b0f),
            primary: rgb(0x3b4fd9),
            on_primary: rgb(0xffffff),
            selection: rgba(0x3b4fd940),
            code_bg: rgb(0xf4f4f5),
            code_text: rgb(0x18181b),
            inline_code_bg: rgba(0x18181b14),
            user_bg: rgb(0xf4f4f5),
            ok: rgb(0x059669),
            warn: rgb(0xd97706),
            info: rgb(0x0284c7),
            error: rgb(0xdc2626),
            overlay: rgba(0x18181b66),
            scrim: rgba(0x00000040),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(0x000000),
            sidebar: rgb(0x000000),
            card: rgb(0x0f0f0f),
            border: rgba(0xffffff14),
            input_border: rgba(0xffffff1c),
            text: rgb(0xfafafa),
            muted: rgb(0xa3a3a3),
            secondary: rgb(0x8f8f8f),
            hover: rgba(0xffffff0a),
            active: rgba(0xfafafa1c),
            selected: rgba(0xfafafa12),
            primary: rgb(0x5468f0),
            on_primary: rgb(0xffffff),
            selection: rgba(0x5468f05c),
            code_bg: rgb(0x161616),
            code_text: rgb(0xfafafa),
            inline_code_bg: rgba(0xffffff1a),
            user_bg: rgba(0xffffff14),
            ok: rgb(0x34d399),
            warn: rgb(0xfbbf24),
            info: rgb(0x38bdf8),
            error: rgb(0xf87171),
            overlay: rgba(0x000000b3),
            scrim: rgba(0x00000099),
        }
    }

    /// The tokens for a choice and an appearance.
    pub fn resolve(choice: ThemeChoice, appearance: WindowAppearance) -> Self {
        if choice.is_dark(appearance) {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// The colors of a terminal: the tokens give the text, the background, the cursor and the
    /// selection. The 16 ANSI colors are the light or the dark set of `perry-terminal`.
    pub fn terminal_palette(&self) -> perry_terminal::Palette {
        let rgb = |c: Rgba| perry_terminal::Rgb {
            r: (c.r * 255.).round() as u8,
            g: (c.g * 255.).round() as u8,
            b: (c.b * 255.).round() as u8,
        };
        let base = if self.dark {
            perry_terminal::Palette::dark()
        } else {
            perry_terminal::Palette::light()
        };
        perry_terminal::Palette {
            fg: rgb(self.text),
            bg: rgb(self.bg),
            cursor: rgb(self.text),
            selection: rgb(self.primary),
            ansi: base.ansi,
        }
    }

    pub fn text_hsla(&self) -> Hsla {
        self.text.into()
    }
}

impl Global for Theme {}

/// The choice that is active now.
#[derive(Clone, Copy)]
pub struct ThemeChoiceGlobal(pub ThemeChoice);

impl Global for ThemeChoiceGlobal {}

pub fn theme(cx: &App) -> &Theme {
    cx.global::<Theme>()
}

/// The choice that is active now. It is `System` before the first `apply`.
pub fn choice(cx: &App) -> ThemeChoice {
    cx.try_global::<ThemeChoiceGlobal>()
        .map(|g| g.0)
        .unwrap_or_default()
}

/// Make a choice and an appearance the current theme, and redraw all windows.
pub fn apply(choice: ThemeChoice, appearance: WindowAppearance, cx: &mut App) {
    cx.set_global(ThemeChoiceGlobal(choice));
    cx.set_global(Theme::resolve(choice, appearance));
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_follows_the_appearance() {
        assert!(!Theme::resolve(ThemeChoice::System, WindowAppearance::Light).dark);
        assert!(Theme::resolve(ThemeChoice::System, WindowAppearance::Dark).dark);
        assert!(Theme::resolve(ThemeChoice::System, WindowAppearance::VibrantDark).dark);
    }

    #[test]
    fn a_fixed_choice_ignores_the_appearance() {
        assert!(Theme::resolve(ThemeChoice::Dark, WindowAppearance::Light).dark);
        assert!(!Theme::resolve(ThemeChoice::Light, WindowAppearance::Dark).dark);
    }

    #[test]
    fn the_terminal_palette_follows_the_tokens() {
        for theme in [Theme::light(), Theme::dark()] {
            let p = theme.terminal_palette();
            let bg = (theme.bg.r * 255.).round() as u8;
            assert_eq!(p.bg.r, bg);
            assert_eq!(p.fg.g, (theme.text.g * 255.).round() as u8);
        }
        let (l, d) = (Theme::light(), Theme::dark());
        assert_ne!(l.terminal_palette().bg, d.terminal_palette().bg);
        assert_ne!(l.terminal_palette().ansi, d.terminal_palette().ansi);
    }

    #[test]
    fn the_choice_is_stored_as_text() {
        assert_eq!(
            serde_json::to_string(&ThemeChoice::Dark).unwrap(),
            "\"dark\""
        );
        assert_eq!(ThemeSetting::default_value(), ThemeChoice::System);
    }
}
