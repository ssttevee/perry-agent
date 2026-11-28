//! Colors and fonts. One light theme. The theme is a GPUI global.

use gpui::{App, Global, Hsla, Rgba, rgb, rgba};

pub const UI_FONT: &str = "IBM Plex Sans";
pub const CODE_FONT: &str = "Lilex";

#[derive(Clone)]
pub struct Theme {
    pub bg: Rgba,
    pub panel: Rgba,
    pub raised: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_bg: Rgba,
    pub on_accent: Rgba,
    pub hover: Rgba,
    pub selection: Rgba,
    pub code_bg: Rgba,
    pub code_text: Rgba,
    pub user_bg: Rgba,
    pub error: Rgba,
    pub warn: Rgba,
    pub ok: Rgba,
    pub overlay: Rgba,
}

impl Theme {
    pub fn light() -> Self {
        Self {
            bg: rgb(0xffffff),
            panel: rgb(0xf3f4f9),
            raised: rgb(0xfafafd),
            border: rgb(0xd8d8e2),
            text: rgb(0x20202c),
            muted: rgb(0x6a6a80),
            accent: rgb(0x3b5bdb),
            accent_bg: rgb(0xdfe3f5),
            on_accent: rgb(0xffffff),
            hover: rgb(0xe9ebf5),
            selection: rgba(0x3b5bdb40),
            code_bg: rgb(0x20222c),
            code_text: rgb(0xe6e6ee),
            user_bg: rgb(0xeef1fb),
            error: rgb(0xc92a2a),
            warn: rgb(0xe67700),
            ok: rgb(0x2b8a3e),
            overlay: rgba(0x20202c66),
        }
    }

    pub fn text_hsla(&self) -> Hsla {
        self.text.into()
    }
}

impl Global for Theme {}

pub fn theme(cx: &App) -> &Theme {
    cx.global::<Theme>()
}
