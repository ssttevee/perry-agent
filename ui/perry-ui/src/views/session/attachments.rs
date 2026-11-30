//! Files in the prompt box and images in the transcript (WI-062, WI-075, design-v5 section 8).
//!
//! - Sources: paste (`PastedImages` and `PastedFiles` of the input; on the web a drop gives the
//!   same events, see `ui/vendor/gpui_web/PERRY.md`), a drop of files (desktop) and the attach
//!   button. Any file type is allowed.
//! - All sources go through `Attachments::intake` (`model::attachments`). An image goes to the
//!   model as an image. Any other file, and an image for a model with no image input (or when
//!   pi blocks images), goes as an uploaded file with a note on its chip.
//! - The chips show a small preview with an "x" for an image, and an icon with the name and the
//!   size for a file. The send is in `mod.rs` (`send_prompt`).
//! - The transcript shows the images of a user message as small previews. A click opens a
//!   larger view over the pane.

use super::SessionPane;
use crate::host;
use crate::model::attachments::{
    self, Attachments, BLOCKED_NOTE, FileState, ImageMode, Intake, NO_IMAGE_NOTE, UploadJob,
};
use crate::model::models::{self, Effective};
use crate::theme::theme;
use crate::widgets::{icon, tip};
#[cfg(not(target_family = "wasm"))]
use gpui::AppContext as _;
use gpui::{
    AnyElement, App, Context, ImageFormat, InteractiveElement as _, IntoElement, MouseButton,
    ObjectFit, ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    div, img, px,
};
use perry_client_core::ClientStore;
use perry_client_core::ServerId;
use perry_client_core::session::UserImage;
use perry_protocol::WorkspaceId;
use std::collections::HashMap;
use std::sync::Arc;

/// The size of the preview in a chip.
const CHIP_PREVIEW: f32 = 44.;
/// The height of a preview in the transcript.
const ROW_PREVIEW: f32 = 96.;

/// The most decoded transcript images that a pane keeps.
const DECODED_LIMIT: usize = 32;

/// The state of the attachments of one pane or draft.
#[derive(Default)]
pub(crate) struct AttachUi {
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

/// Read files. A file that is too large is not read. Returns the files and the first error.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn read_paths(
    paths: Vec<std::path::PathBuf>,
) -> (Vec<host::PickedFile>, Option<String>) {
    let mut files = Vec::new();
    let mut error = None;
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_owned());
        let meta = std::fs::metadata(&path);
        if meta.as_ref().is_ok_and(|m| m.is_dir()) {
            error.get_or_insert(format!("{name} is a folder. Attach files, not folders."));
            continue;
        }
        let size = meta.map(|m| m.len()).unwrap_or(0);
        if size > attachments::MAX_FILE_BYTES as u64 {
            error.get_or_insert(format!(
                "{name} is {}. A file can have {} at most.",
                attachments::size_label(size as usize),
                attachments::size_label(attachments::MAX_FILE_BYTES)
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

impl AttachUi {
    /// Make the previews of the new images and drop the ones of removed images.
    pub(crate) fn sync_previews(&mut self) {
        let ids = self.items.ids();
        self.previews.retain(|id, _| ids.contains(id));
        for a in self.items.items() {
            self.previews.entry(a.id).or_insert_with(|| {
                Arc::new(gpui::Image::from_bytes(
                    format_of(a.mime_type),
                    a.bytes.to_vec(),
                ))
            });
        }
    }

    /// Add files and keep the previews right. Returns the uploads that the owner must start.
    pub(crate) fn add(&mut self, files: Vec<host::PickedFile>, mode: ImageMode) -> Intake {
        let intake = self.items.intake(files, mode);
        self.sync_previews();
        intake
    }
}

/// How an image goes to the model of a session: as an image, or as a file with a note.
pub(crate) fn image_mode(blocked: bool, accepts_images: bool, draft: bool) -> ImageMode {
    if draft {
        ImageMode::File(DRAFT_IMAGE_NOTE)
    } else if blocked {
        ImageMode::File(BLOCKED_NOTE)
    } else if !accepts_images {
        ImageMode::File(NO_IMAGE_NOTE)
    } else {
        ImageMode::Image
    }
}

/// The note on the chip of an image in the draft (the create request has no image field).
pub(crate) const DRAFT_IMAGE_NOTE: &str = "A new session sends images as files.";

/// Start the uploads. Each job runs on its own. The result goes to the `AttachUi` that `get`
/// finds in the owner, and the owner repaints.
pub(crate) fn start_uploads<T: 'static>(
    jobs: Vec<UploadJob>,
    store: ClientStore,
    target: Option<(ServerId, WorkspaceId)>,
    get: fn(&mut T) -> &mut AttachUi,
    cx: &mut Context<T>,
) {
    for job in jobs {
        let store = store.clone();
        let id = job.id;
        cx.spawn(async move |this, cx| {
            let result = match target {
                Some((server, ws)) => store
                    .upload_attachment(server, ws, &job.name, job.mime, job.bytes)
                    .await
                    .map(|a| a.id)
                    .map_err(|e| e.to_string()),
                None => Err("There is no workspace for the file.".to_owned()),
            };
            let _ = this.update(cx, |this, cx| {
                get(this).items.finish_upload(id, result);
                cx.notify();
            });
        })
        .detach();
    }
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

    /// `true` when the model of the session can read images. An unknown model (the list is not
    /// loaded) counts as yes: the server and pi decide then.
    pub(super) fn model_accepts_images(&self, cx: &App) -> bool {
        let Some(ws) = self.workspace_id(cx) else {
            return true;
        };
        let Some(list) = self.model.read(cx).store.cached_models(self.key.server, ws) else {
            return true;
        };
        let current = self
            .model
            .read(cx)
            .snapshot
            .any_session(self.key)
            .and_then(|s| s.model.clone());
        match models::effective(&list.items, list.default.as_ref(), None, current.as_deref()) {
            Effective::Model(m) => m.accepts_images(),
            _ => true,
        }
    }

    fn current_image_mode(&self, cx: &App) -> ImageMode {
        image_mode(
            self.images_blocked(cx),
            self.model_accepts_images(cx),
            false,
        )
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

    fn upload_target(&self, cx: &App) -> Option<(ServerId, WorkspaceId)> {
        self.workspace_id(cx).map(|ws| (self.key.server, ws))
    }

    fn begin_uploads(&mut self, jobs: Vec<UploadJob>, cx: &mut Context<Self>) {
        if jobs.is_empty() {
            return;
        }
        let store = self.model.read(cx).store.clone();
        let target = self.upload_target(cx);
        start_uploads(jobs, store, target, |this: &mut Self| &mut this.attach, cx);
    }

    /// Add files from any source. The error of the first bad file shows in the pane.
    pub(super) fn add_files(&mut self, files: Vec<host::PickedFile>, cx: &mut Context<Self>) {
        if files.is_empty() {
            return;
        }
        let mode = self.current_image_mode(cx);
        let intake = self.attach.add(files, mode);
        self.error = intake.error;
        self.begin_uploads(intake.jobs, cx);
        cx.notify();
    }

    /// The model cannot see images (or pi blocks them), but the box holds images: send them as
    /// files. Call it when the model or the setting changes, and before a send.
    pub(super) fn reclassify_images(&mut self, cx: &mut Context<Self>) -> bool {
        if self.attach.items.image_count() == 0 {
            return false;
        }
        let ImageMode::File(note) = self.current_image_mode(cx) else {
            return false;
        };
        let intake = self.attach.items.images_to_files(note);
        self.attach.sync_previews();
        if intake.error.is_some() {
            self.error = intake.error;
        }
        self.begin_uploads(intake.jobs, cx);
        cx.notify();
        true
    }

    /// Images from the clipboard. A clipboard image has no name, so it gets "pasted-N".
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
        self.add_files(files, cx);
    }

    /// Files from a paste or a drop. The desktop has real paths. The web has the names and the
    /// host has the bytes (`Host::take_dropped_files`): the file keeps its real name.
    pub(super) fn on_pasted_files(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        read_dropped(self, paths, cx, Self::add_files_and_error);
    }

    /// The attach button: the host chooser (web) or the GPUI path prompt (desktop).
    pub(super) fn attach_clicked(&mut self, cx: &mut Context<Self>) {
        self.load_block_images(cx);
        choose_files(cx, Self::add_files_and_error);
    }

    /// Add the files and show the error of a read, if any.
    pub(super) fn add_files_and_error(
        &mut self,
        files: Vec<host::PickedFile>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.add_files(files, cx);
        if let Some(e) = error {
            self.error = Some(e);
            cx.notify();
        }
    }

    /// Add the files at these paths (a drop on the desktop).
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn add_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        read_paths_async(paths, cx, Self::add_files_and_error);
    }

    pub(super) fn remove_attachment(&mut self, id: u64, cx: &mut Context<Self>) {
        self.attach.items.remove(id);
        self.attach.sync_previews();
        cx.notify();
    }

    /// Show a preview of the transcript, or of a chip, in the large view.
    fn open_zoom(&mut self, image: Arc<gpui::Image>, cx: &mut Context<Self>) {
        self.attach.zoom = Some(image);
        cx.notify();
    }

    /// The chips above the prompt card: the images and the files.
    pub(super) fn attachment_slot(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        attachment_chips(
            &self.attach,
            cx,
            |this: &mut Self, id, cx| this.remove_attachment(id, cx),
            |this: &mut Self, image, cx| this.open_zoom(image, cx),
        )
    }

    /// The attach button for the footer of the prompt card.
    pub(super) fn attach_button(&self, cx: &mut Context<Self>) -> AnyElement {
        attach_button(cx, |this: &mut Self, cx| this.attach_clicked(cx))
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

/// What a file source tells its owner: the files that it read, and the first error.
pub(crate) type FilesDone<T> = fn(&mut T, Vec<host::PickedFile>, Option<String>, &mut Context<T>);

/// Read the files at `paths` in the background (the desktop).
#[cfg(not(target_family = "wasm"))]
pub(crate) fn read_paths_async<T: 'static>(
    paths: Vec<std::path::PathBuf>,
    cx: &mut Context<T>,
    done: FilesDone<T>,
) {
    cx.spawn(async move |this, cx| {
        let (files, error) = cx.background_spawn(async move { read_paths(paths) }).await;
        let _ = this.update(cx, |this, cx| done(this, files, error, cx));
    })
    .detach();
}

/// Files of a paste or a drop. The desktop has real paths. The web has file names, and the
/// host has the names and the bytes.
pub(crate) fn read_dropped<T: 'static>(
    this: &mut T,
    paths: Vec<std::path::PathBuf>,
    cx: &mut Context<T>,
    done: FilesDone<T>,
) {
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = this;
        read_paths_async(paths, cx, done);
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = paths;
        let mut files = Vec::new();
        let mut error = None;
        for (name, bytes) in host::host(cx).take_dropped_files() {
            match bytes {
                Ok(bytes) => files.push((name, bytes)),
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        done(this, files, error, cx);
    }
}

/// The file chooser: the host chooser (web) or the GPUI path prompt (desktop).
pub(crate) fn choose_files<T: 'static>(cx: &mut Context<T>, done: FilesDone<T>) {
    if let Some(pick) = host::host(cx).pick_files() {
        cx.spawn(async move |this, cx| {
            let result = pick.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(files) => done(this, files, None, cx),
                Err(e) => done(this, Vec::new(), Some(e), cx),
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
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match rx.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| {
                        done(
                            this,
                            Vec::new(),
                            Some(format!("Cannot open the file chooser: {e}")),
                            cx,
                        )
                    });
                    return;
                }
            };
            let (files, error) = cx.background_spawn(async move { read_paths(paths) }).await;
            let _ = this.update(cx, |this, cx| done(this, files, error, cx));
        })
        .detach();
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = done;
        let _ = cx;
    }
}

/// The attach button of a prompt card. `on_click` starts the chooser.
pub(crate) fn attach_button<T: 'static>(
    cx: &mut Context<T>,
    on_click: fn(&mut T, &mut Context<T>),
) -> AnyElement {
    let t = theme(cx).clone();
    div()
        .id("attach")
        .debug_selector(|| "attach".to_owned())
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_lg()
        .cursor_pointer()
        .hover(|d| d.bg(t.hover))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(icon("paperclip", t.muted).size(px(16.)))
        .tooltip(tip("Attach files"))
        .into_any_element()
}

/// The chips of the images and the files of `attach`. `remove` removes an item by its number.
/// `zoom` opens the large view of an image.
pub(crate) fn attachment_chips<T: 'static>(
    attach: &AttachUi,
    cx: &mut Context<T>,
    remove: fn(&mut T, u64, &mut Context<T>),
    zoom: fn(&mut T, Arc<gpui::Image>, &mut Context<T>),
) -> Option<AnyElement> {
    if attach.items.is_empty() {
        return None;
    }
    let t = theme(cx).clone();
    let remove_button = |id: u64, label: &'static str, cx: &mut Context<T>| {
        div()
            .id(("attachment-remove", id))
            .debug_selector(move || format!("attachment-remove-{id}"))
            .flex_none()
            .p_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(t.hover))
            .child(icon("x", t.muted).size(px(12.)))
            .tooltip(tip(label))
            .on_click(cx.listener(move |this, _, _, cx| remove(this, id, cx)))
    };
    let image_chips = attach.items.items().iter().filter_map(|a| {
        let preview = attach.previews.get(&a.id)?.clone();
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
                        .on_click(
                            cx.listener(move |this, _, _, cx| zoom(this, zoom_image.clone(), cx)),
                        )
                        .child(img(preview).size_full().object_fit(ObjectFit::Cover)),
                )
                .child(name_and_size(&a.name, a.bytes.len(), &t))
                .child(remove_button(id, "Remove the image", cx))
                .into_any_element(),
        )
    });
    let image_chips: Vec<AnyElement> = image_chips.collect();
    let file_chips = attach.items.files().iter().map(|f| {
        let id = f.id;
        let state = match &f.state {
            FileState::Uploading => Some((t.muted, "Uploading…".to_owned())),
            FileState::Failed(e) => Some((t.error, format!("Not uploaded: {e}"))),
            FileState::Ready(_) => None,
        };
        let note = f.note;
        div()
            .id(("attachment", id))
            .debug_selector(move || format!("attachment-{id}"))
            .flex()
            .flex_col()
            .max_w(px(260.))
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(if matches!(f.state, FileState::Failed(_)) {
                t.error
            } else {
                t.border
            })
            .bg(t.card)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .size(px(CHIP_PREVIEW))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("file", t.muted).size(px(20.))),
                    )
                    .child(name_and_size(&f.name, f.size, &t))
                    .child(remove_button(id, "Remove the file", cx)),
            )
            .children(state.map(|(color, text)| {
                div()
                    .debug_selector(move || format!("attachment-state-{id}"))
                    .px_1()
                    .text_size(px(11.))
                    .text_color(color)
                    .child(text)
            }))
            .children(note.map(|n| {
                div()
                    .debug_selector(move || format!("attachment-note-{id}"))
                    .px_1()
                    .text_size(px(11.))
                    .text_color(t.muted)
                    .child(n)
            }))
            .into_any_element()
    });
    Some(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .pb_2()
            .children(image_chips)
            .children(file_chips)
            .into_any_element(),
    )
}

/// The name (one line, cut) and the size of an attachment.
fn name_and_size(name: &str, size: usize, t: &crate::theme::Theme) -> impl IntoElement {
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
                .child(name.to_owned()),
        )
        .child(
            div()
                .text_color(t.muted)
                .child(attachments::size_label(size)),
        )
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

    /// The files of the box: the name, and `ready`, `uploading` or the error.
    pub(crate) fn test_file_chips(&self) -> Vec<(String, String)> {
        self.attach
            .items
            .files()
            .iter()
            .map(|f| {
                let state = match &f.state {
                    FileState::Uploading => "uploading".to_owned(),
                    FileState::Ready(_) => "ready".to_owned(),
                    FileState::Failed(e) => e.clone(),
                };
                (f.name.clone(), state)
            })
            .collect()
    }

    pub(crate) fn test_pasted_files(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.on_pasted_files(paths, cx);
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
        self.add_files(files, cx);
    }

    pub(crate) fn test_model_accepts_images(&self, cx: &App) -> bool {
        self.model_accepts_images(cx)
    }

    pub(crate) fn test_images_blocked(&self, cx: &App) -> bool {
        self.images_blocked(cx)
    }
}
