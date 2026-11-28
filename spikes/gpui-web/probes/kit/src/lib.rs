use gpui_kit::assets::Assets;
use gpui_kit::component::{
    input::{Input, InputState},
    *,
};
use gpui_kit::*;

struct Example {
    input_state: Entity<InputState>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .p_5()
            .size_full()
            .child(Input::new(&self.input_state))
    }
}

pub fn run() {
    let app = gpui_kit::application().with_assets(Assets::default());
    app.run(move |cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Example {
                input_state: cx.new(|cx| InputState::new(window, cx)),
            })
        })
        .expect("open window");
    });
}

#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    gpui_kit::platform::web_init();
    run();
}
