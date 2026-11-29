//! Images in the prompt box and in the transcript (WI-062, design-v4 section 7.3).
//!
//! - Sources: paste (`PastedImages` of the input; on the web a drop gives the same event, see
//!   `ui/vendor/gpui_web/PERRY.md`), a drop of files (desktop) and the attach button.
//! - All sources go through `Attachments::add`, which checks the type, the count and the size.
//! - The chips show a small preview with an "x". The send is in `mod.rs` (`send_prompt`).
//! - The transcript shows the images of a user message as small previews. A click opens a
//!   larger view over the pane.

use super::SessionPane;
use crate::host;
use crate::model::attachments::{self, Attachments, MAX_IMAGES};
use crate::theme::theme;
use crate::widgets::{icon, tip};
use gpui::{
    AnyElement, App, Context, ImageFormat, InteractiveElement as _, IntoElement, MouseButton,
    ObjectFit, ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    div, img, prelude::*, px,
};
use perry_client_core::session::UserImage;
use std::collections::HashMap;
use std::sync::Arc;

/// The size of the preview in a chip.
const CHIP_PREVIEW: f32 = 44.;
/// The height of a preview in the transcript.
const ROW_PREVIEW: f32 = 96.;

/// The most decoded transcript images that a pane keeps.
const DECODED_LIMIT: usize = 32;

pub(super) const BLOCKED: &str = "Images are blocked in the pi settings (images.blockImages).";

/// The state of the images of one pane.
#[derive(Default)]
pub(super) struct AttachUi {
    pub items: Attachments,
    /// The decoded preview of each attachment, by id.
    previews: HashMap<u64, Arc<gpui::Image>>,
    /// `images.blockImages` as the pane last read it from the merged settings.
    pub block: bool,
    /// The image in the large view.
    pub zoom: Option<Arc<gpui::Image>>,
    /// The images of the transcript, by the address of their data. The value keeps the data
    /// alive, so that the address is not used by another image.
    decoded: HashMap<usize, (Arc<str>, Arc<gpui::Image>)>,
    pasted: u32,
}

fn format_of(mime: &str) -> ImageFormat {
    ImageFormat::from_mime_type(mime).unwrap_or(ImageFormat::Png)
}

fn extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Gif => "gif",
        ImageFormat::Webp => "webp",
        _ => "png",
    }
}

/// Read image files. A file that is too large is not read. Returns the files and the first
/// error.
#[cfg(not(target_family = "wasm"))]
fn read_paths(paths: Vec<std::path::PathBuf>) -> (Vec<host::PickedFile>, Option<String>) {
    let mut files = Vec::new();
    let mut error = None;
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".to_owned());
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > attachments::MAX_IMAGE_BYTES as u64 {
            error.get_or_insert(format!(
                "{name} is {}. An image can have {} at most.",
                attachments::size_label(size as usize),
                attachments::size_label(attachments::MAX_IMAGE_BYTES)
            ));
            continue;
        }
        match std::fs::read(&path) {
            Ok(bytes) => files.push((name, bytes)),
            Err(e) => {
                error.get_or_insert(format!("Cannot read {name}: {e}"));
            }
        }
    }
    (files, error)
}

impl SessionPane {
    /// `true` when `images.blockImages` is set. The cached merged settings win over the value
    /// that the pane read at the start.
    pub(super) fn images_blocked(&self, cx: &App) -> bool {
        let store = &self.model.read(cx).store;
        match self.workspace_id(cx) {
            Some(ws) => store
                .cached_pi_settings(self.key.server, ws)
                .map_or(self.attach.block, |s| attachments::block_images(&s)),
            None => self.attach.block,
        }
    }

    fn workspace_id(&self, cx: &App) -> Option<perry_protocol::WorkspaceId> {
        self.model
            .read(cx)
            .snapshot
            .any_session(self.key)
            .map(|s| s.workspace_id)
    }

    /// Read `images.blockImages` from the server. A failure (for example a viewer has no right
    /// to the settings) leaves images allowed: pi then decides.
    pub(super) fn load_block_images(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace_id(cx) else {
            return;
        };
        let store = self.model.read(cx).store.clone();
        let server = self.key.server;
        cx.spawn(async move |this, cx| {
            let block = match store.pi_settings(server, ws).await {
                Ok(s) => attachments::block_images(&s),
                Err(e) => {
                    tracing::debug!("cannot read images.blockImages: {e}");
                    false
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.attach.block = block;
                cx.notify();
            });
        })
        .detach();
    }

    /// Add image files from any source. The error of the first bad file shows in the pane.
    pub(super) fn add_images(&mut self, files: Vec<host::PickedFile>, cx: &mut Context<Self>) {
        if files.is_empty() {
            return;
        }
        if self.images_blocked(cx) {
            self.error = Some(BLOCKED.to_owned());
            cx.notify();
            return;
        }
        if let Some(e) = self.attach.items.add_all(files) {
            self.error = Some(e);
        } else {
            self.error = None;
        }
        self.sync_previews();
        cx.notify();
    }

    /// Make the previews of the new attachments and drop the ones of removed attachments.
    pub(super) fn sync_previews(&mut self) {
        let ids = self.attach.items.ids();
        self.attach.previews.retain(|id, _| ids.contains(id));
        for a in self.attach.items.items() {
            self.attach.previews.entry(a.id).or_insert_with(|| {
                Arc::new(gpui::Image::from_bytes(
                    format_of(a.mime_type),
                    a.bytes.to_vec(),
                ))
            });
        }
    }

    /// Images from the clipboard (or a drop on the web).
    pub(super) fn on_pasted_images(&mut self, images: &[Arc<gpui::Image>], cx: &mut Context<Self>) {
        let files = images
            .iter()
            .map(|image| {
                self.attach.pasted += 1;
                (
                    format!(
                        "pasted-{}.{}",
                        self.attach.pasted,
                        extension(image.format())
                    ),
                    image.bytes().to_vec(),
                )
            })
            .collect();
        self.add_images(files, cx);
    }

    /// The attach button: the host chooser (web) or the GPUI path prompt (desktop).
    pub(super) fn attach_clicked(&mut self, cx: &mut Context<Self>) {
        if self.images_blocked(cx) {
            self.error = Some(BLOCKED.to_owned());
            cx.notify();
            return;
        }
        self.load_block_images(cx);
        if let Some(pick) = host::host(cx).pick_images() {
            cx.spawn(async move |this, cx| {
                let result = pick.await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(files) => this.add_images(files, cx),
                    Err(e) => {
                        this.error = Some(e);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Attach images".into()),
            });
            cx.spawn(async move |this, cx| {
                let paths = match rx.await {
                    Ok(Ok(Some(paths))) => paths,
                    Ok(Ok(None)) | Err(_) => return,
                    Ok(Err(e)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.error = Some(format!("Cannot open the file chooser: {e}"));
                            cx.notify();
                        });
                        return;
                    }
                };
                this.update(cx, |this, cx| this.add_paths(paths, cx)).ok();
            })
            .detach();
        }
        #[cfg(target_family = "wasm")]
        {
            self.error = Some("This app cannot open a file chooser.".to_owned());
            cx.notify();
        }
    }

    /// Add the files at these paths (a drop on the desktop, or the path prompt).
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn add_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        if self.images_blocked(cx) {
            self.error = Some(BLOCKED.to_owned());
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            let (files, error) = cx.background_spawn(async move { read_paths(paths) }).await;
            let _ = this.update(cx, |this, cx| {
                this.add_images(files, cx);
                if let Some(e) = error {
                    this.error = Some(e);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn remove_attachment(&mut self, id: u64, cx: &mut Context<Self>) {
        self.attach.items.remove(id);
        self.sync_previews();
        cx.notify();
    }

    /// Show a preview of the transcript, or of a chip, in the large view.
    fn open_zoom(&mut self, image: Arc<gpui::Image>, cx: &mut Context<Self>) {
        self.attach.zoom = Some(image);
        cx.notify();
    }

    /// The chips above the prompt card.
    pub(super) fn attachment_slot(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.attach.items.is_empty() {
            return None;
        }
        let t = theme(cx).clone();
        let chips = self.attach.items.items().iter().filter_map(|a| {
            let preview = self.attach.previews.get(&a.id)?.clone();
            let id = a.id;
            let zoom_image = preview.clone();
            Some(
                div()
                    .id(("attachment", id))
                    .debug_selector(move || format!("attachment-{id}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .p_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.card)
                    .child(
                        div()
                            .id(("attachment-preview", id))
                            .debug_selector(move || format!("attachment-preview-{id}"))
                            .flex_none()
                            .size(px(CHIP_PREVIEW))
                            .rounded_md()
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_zoom(zoom_image.clone(), cx)
                            }))
                            .child(img(preview).size_full().object_fit(ObjectFit::Cover)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .max_w(px(140.))
                            .text_size(px(11.))
                            .child(
                                div()
                                    .text_color(t.text)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(a.name.clone()),
                            )
                            .child(
                                div()
                                    .text_color(t.muted)
                                    .child(attachments::size_label(a.bytes.len())),
                            ),
                    )
                    .child(
                        div()
                            .id(("attachment-remove", id))
                            .debug_selector(move || format!("attachment-remove-{id}"))
                            .flex_none()
                            .p_1()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|d| d.bg(t.hover))
                            .child(icon("x", t.muted).size(px(12.)))
                            .tooltip(tip("Remove the image"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_attachment(id, cx)),
                            ),
                    )
                    .into_any_element(),
            )
        });
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .pb_2()
                .children(chips)
                .into_any_element(),
        )
    }

    /// The attach button for the footer of the prompt card.
    pub(super) fn attach_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let blocked = self.images_blocked(cx);
        let full = self.attach.items.len() >= MAX_IMAGES;
        let off = blocked || full;
        let tip_text = if blocked {
            BLOCKED.to_owned()
        } else if full {
            format!("A prompt can have {MAX_IMAGES} images at most.")
        } else {
            "Attach images".to_owned()
        };
        div()
            .id("attach")
            .debug_selector(|| "attach".to_owned())
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded_lg()
            .when(!off, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(t.hover))
                    .on_click(cx.listener(|this, _, _, cx| this.attach_clicked(cx)))
            })
            .child(icon("paperclip", if off { t.border } else { t.muted }).size(px(16.)))
            .tooltip(tip(tip_text))
            .into_any_element()
    }

    /// The images of a user message in the transcript.
    pub(super) fn user_images(
        &mut self,
        images: &[UserImage],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if images.is_empty() {
            return None;
        }
        let t = theme(cx).clone();
        let tiles: Vec<AnyElement> = images
            .iter()
            .enumerate()
            .map(|(n, image)| {
                let decoded = self.decode_user_image(image);
                let zoom = decoded.clone();
                div()
                    .id(("user-image", ix * 100 + n))
                    .debug_selector(move || format!("user-image-{ix}-{n}"))
                    .size(px(ROW_PREVIEW))
                    .flex_none()
                    .rounded_lg()
                    .border_1()
                    .border_color(t.border)
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_zoom(zoom.clone(), cx)))
                    .child(img(decoded).size_full().object_fit(ObjectFit::Contain))
                    .into_any_element()
            })
            .collect();
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap_2()
                .mb_1()
                .children(tiles)
                .into_any_element(),
        )
    }

    /// Decode once for each image of the transcript. A bad image gives an image that does not
    /// draw: the previews show nothing for it.
    fn decode_user_image(&mut self, image: &UserImage) -> Arc<gpui::Image> {
        use base64::Engine as _;
        let key = Arc::as_ptr(&image.data) as *const u8 as usize;
        // A resync of the transcript can make new `Arc` values for the same images. Keep the
        // cache small: the next render decodes again what it needs.
        if self.attach.decoded.len() >= DECODED_LIMIT {
            self.attach.decoded.clear();
        }
        if let Some((_, decoded)) = self.attach.decoded.get(&key) {
            return decoded.clone();
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.data.as_bytes())
            .unwrap_or_default();
        let decoded = Arc::new(gpui::Image::from_bytes(format_of(&image.mime_type), bytes));
        self.attach
            .decoded
            .insert(key, (image.data.clone(), decoded.clone()));
        decoded
    }

    /// The large view: the image over the pane. A click or the "x" closes it.
    pub(super) fn render_zoom(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let image = self.attach.zoom.clone()?;
        let t = theme(cx).clone();
        Some(
            div()
                .id("image-zoom")
                .debug_selector(|| "image-zoom".to_owned())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.85))
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.attach.zoom = None;
                        cx.notify();
                    }),
                )
                .child(
                    img(image)
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    div()
                        .absolute()
                        .top_2()
                        .right_2()
                        .p_2()
                        .rounded_lg()
                        .bg(t.card)
                        .child(icon("x", t.text)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
impl SessionPane {
    pub(crate) fn test_attachment_names(&self) -> Vec<String> {
        self.attach
            .items
            .items()
            .iter()
            .map(|a| a.name.clone())
            .collect()
    }

    pub(crate) fn test_paste(
        &mut self,
        item: gpui::ClipboardItem,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |i, cx| i.paste_item(item, window, cx));
    }

    pub(crate) fn test_add_images(&mut self, files: Vec<host::PickedFile>, cx: &mut Context<Self>) {
        self.add_images(files, cx);
    }

    pub(crate) fn test_images_blocked(&self, cx: &App) -> bool {
        self.images_blocked(cx)
    }
}
