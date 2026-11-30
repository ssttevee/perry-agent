//! The images and files of a prompt that the user has not sent yet (WI-062, WI-075). One path of
//! checks serves all sources: paste, drop and the attach button. It does not use GPUI.
//!
//! An image goes to the model as an image (`items`). Any other file, and an image for a model
//! that cannot see images, goes as an uploaded file (`files`). The view uploads the file
//! (`UploadJob`) and tells the result with `finish_upload`.

use base64::Engine as _;
use perry_protocol::rest::ImageInput;
use std::sync::Arc;

/// The most images in one prompt.
pub const MAX_IMAGES: usize = 4;
/// The largest image, in bytes.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// The most uploaded files in one prompt (the server limit).
pub const MAX_FILES: usize = 10;
/// The largest file, in bytes. The server has a setting for its own limit (25 MiB by default).
pub const MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
/// The note on the chip of an image that goes as a file because the model has no image input.
pub const NO_IMAGE_NOTE: &str = "This model cannot see images. The file goes as a file.";
/// The note on the chip of an image that goes as a file because pi blocks images.
pub const BLOCKED_NOTE: &str = "Images are blocked in the pi settings. The file goes as a file.";

/// An image that waits for the next prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// A number that is not used again in the same set. The send uses it to remove the images
    /// that it sent.
    pub id: u64,
    /// The file name, or a made-up name for a pasted image.
    pub name: String,
    pub mime_type: &'static str,
    pub bytes: Arc<[u8]>,
}

/// The mime type that the bytes show, if it is an image that pi accepts.
pub fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The mime type for an upload: the image type that the bytes show, else a type by the file
/// extension, else `application/octet-stream`.
pub fn guess_mime(name: &str, bytes: &[u8]) -> &'static str {
    if let Some(m) = sniff_mime(bytes) {
        return m;
    }
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
    match ext.as_str() {
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// A size for the user: "1.5 MB".
pub fn size_label(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// The state of the upload of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Uploading,
    /// The server has the file. The text is the attachment id of the prompt request.
    Ready(String),
    /// The upload failed. The text is for the user.
    Failed(String),
}

/// A file that waits for the next prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileItem {
    pub id: u64,
    pub name: String,
    pub size: usize,
    pub state: FileState,
    /// A note for the chip (an image that goes as a file).
    pub note: Option<&'static str>,
}

/// A file that the view must upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadJob {
    pub id: u64,
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// How an image goes to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMode {
    /// As an image.
    Image,
    /// As a file, with this note on the chip.
    File(&'static str),
}

/// The result of adding files.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Intake {
    pub jobs: Vec<UploadJob>,
    /// The first error. The files without an error were added.
    pub error: Option<String>,
}

/// The images and the files of the prompt box.
#[derive(Debug, Default, Clone)]
pub struct Attachments {
    items: Vec<Attachment>,
    files: Vec<FileItem>,
    next_id: u64,
}

impl Attachments {
    pub fn items(&self) -> &[Attachment] {
        &self.items
    }

    /// No image and no file.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.files.is_empty()
    }

    /// The number of images (not files).
    pub fn image_count(&self) -> usize {
        self.items.len()
    }

    pub fn files(&self) -> &[FileItem] {
        &self.files
    }

    /// The number of images (not files).
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Add an image. The error text is for the user.
    pub fn add(&mut self, name: &str, bytes: Vec<u8>) -> Result<u64, String> {
        let name = if name.is_empty() { "image" } else { name };
        if self.items.len() >= MAX_IMAGES {
            return Err(format!("A prompt can have {MAX_IMAGES} images at most."));
        }
        let Some(mime_type) = sniff_mime(&bytes) else {
            return Err(format!("{name} is not a PNG, JPEG, GIF or WebP image."));
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "{name} is {}. An image can have {} at most.",
                size_label(bytes.len()),
                size_label(MAX_IMAGE_BYTES)
            ));
        }
        self.next_id += 1;
        let id = self.next_id;
        self.items.push(Attachment {
            id,
            name: name.to_owned(),
            mime_type,
            bytes: bytes.into(),
        });
        Ok(id)
    }

    /// Add many images. Returns the first error, after it has tried all of them.
    pub fn add_all(&mut self, files: Vec<(String, Vec<u8>)>) -> Option<String> {
        let mut error = None;
        for (name, bytes) in files {
            if let Err(e) = self.add(&name, bytes) {
                error.get_or_insert(e);
            }
        }
        error
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|a| a.id != id);
        self.files.retain(|f| f.id != id);
    }

    /// Add files of any type. An image goes as an image when `mode` is `Image` (the checks of
    /// [`Attachments::add`] apply). Every other file goes into the upload list.
    pub fn intake(&mut self, files: Vec<(String, Vec<u8>)>, mode: ImageMode) -> Intake {
        let mut out = Intake::default();
        for (name, bytes) in files {
            let name = if name.is_empty() {
                "file".to_owned()
            } else {
                name
            };
            let as_image = sniff_mime(&bytes).is_some() && mode == ImageMode::Image;
            if as_image {
                if let Err(e) = self.add(&name, bytes) {
                    out.error.get_or_insert(e);
                }
                continue;
            }
            let note = match (sniff_mime(&bytes).is_some(), mode) {
                (true, ImageMode::File(note)) => Some(note),
                _ => None,
            };
            if self.files.len() >= MAX_FILES {
                out.error
                    .get_or_insert(format!("A prompt can have {MAX_FILES} files at most."));
                continue;
            }
            if bytes.len() > MAX_FILE_BYTES {
                out.error.get_or_insert(format!(
                    "{name} is {}. A file can have {} at most.",
                    size_label(bytes.len()),
                    size_label(MAX_FILE_BYTES)
                ));
                continue;
            }
            self.next_id += 1;
            let id = self.next_id;
            let mime = guess_mime(&name, &bytes);
            self.files.push(FileItem {
                id,
                name: name.clone(),
                size: bytes.len(),
                state: FileState::Uploading,
                note,
            });
            out.jobs.push(UploadJob {
                id,
                name,
                mime,
                bytes,
            });
        }
        out
    }

    /// Move the images into the upload list (the model cannot see images). Returns the jobs. An
    /// image that does not fit in the file limit stays in the list of images, and the error
    /// tells it: the user removes it.
    pub fn images_to_files(&mut self, note: &'static str) -> Intake {
        let room = MAX_FILES.saturating_sub(self.files.len());
        let take = room.min(self.items.len());
        let images: Vec<(String, Vec<u8>)> = self
            .items
            .drain(..take)
            .map(|a| (a.name, a.bytes.to_vec()))
            .collect();
        let mut intake = self.intake(images, ImageMode::File(note));
        if !self.items.is_empty() {
            intake.error.get_or_insert(format!(
                "A prompt can have {MAX_FILES} files at most. Remove files or images."
            ));
        }
        intake
    }

    /// Remove all images and files. The numbers of the items are not used again.
    pub fn clear(&mut self) {
        self.items.clear();
        self.files.clear();
    }

    /// Record the result of the upload of file `id`. A file that was removed meanwhile is
    /// ignored.
    pub fn finish_upload(&mut self, id: u64, result: Result<String, String>) {
        if let Some(f) = self.files.iter_mut().find(|f| f.id == id) {
            f.state = match result {
                Ok(server_id) => FileState::Ready(server_id),
                Err(e) => FileState::Failed(e),
            };
        }
    }

    /// An upload runs.
    pub fn uploading(&self) -> bool {
        self.files.iter().any(|f| f.state == FileState::Uploading)
    }

    /// The first failed upload, as a text for the user.
    pub fn upload_error(&self) -> Option<String> {
        self.files.iter().find_map(|f| match &f.state {
            FileState::Failed(e) => Some(format!("{} was not uploaded: {e}", f.name)),
            _ => None,
        })
    }

    /// The numbers of the images and of the uploaded files, for the removal after a send.
    pub fn sendable_ids(&self) -> Vec<u64> {
        let mut ids = self.ids();
        ids.extend(self.ready_file_numbers());
        ids
    }

    /// The attachment ids of the uploaded files, for the request.
    pub fn file_ids(&self) -> Vec<String> {
        self.files
            .iter()
            .filter_map(|f| match &f.state {
                FileState::Ready(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    /// The numbers of the files that [`Attachments::file_ids`] gives.
    pub fn ready_file_numbers(&self) -> Vec<u64> {
        self.files
            .iter()
            .filter(|f| matches!(f.state, FileState::Ready(_)))
            .map(|f| f.id)
            .collect()
    }

    /// Remove the images with these ids (the images that a send used).
    pub fn remove_all(&mut self, ids: &[u64]) {
        self.items.retain(|a| !ids.contains(&a.id));
        self.files.retain(|f| !ids.contains(&f.id));
    }

    pub fn ids(&self) -> Vec<u64> {
        self.items.iter().map(|a| a.id).collect()
    }

    /// The images for the request of the prompt API.
    pub fn to_inputs(&self) -> Vec<ImageInput> {
        self.items
            .iter()
            .map(|a| ImageInput {
                mime_type: a.mime_type.to_owned(),
                data: base64::engine::general_purpose::STANDARD.encode(&a.bytes),
            })
            .collect()
    }
}

/// The value of `images.blockImages` in the merged pi settings. A missing value is `false`.
pub fn block_images(settings: &perry_protocol::rest::PiSettingsResponse) -> bool {
    settings
        .values
        .get("images")
        .and_then(|v| v.merged.as_ref())
        .and_then(|v| v.get("blockImages"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];

    #[test]
    fn it_knows_the_image_types() {
        assert_eq!(sniff_mime(PNG), Some("image/png"));
        assert_eq!(sniff_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_mime(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_mime(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_mime(b"<svg></svg>"), None);
        assert_eq!(sniff_mime(b""), None);
    }

    #[test]
    fn it_checks_the_type_the_count_and_the_size() {
        let mut a = Attachments::default();
        assert!(
            a.add("a.txt", b"text".to_vec())
                .unwrap_err()
                .contains("not a PNG")
        );
        let mut big = PNG.to_vec();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(
            a.add("big.png", big)
                .unwrap_err()
                .contains("5.0 MB at most")
        );
        let mut exact = PNG.to_vec();
        exact.resize(MAX_IMAGE_BYTES, 0);
        assert!(a.add("exact.png", exact).is_ok());
        for _ in 1..MAX_IMAGES {
            assert!(a.add("p.png", PNG.to_vec()).is_ok());
        }
        assert!(
            a.add("p.png", PNG.to_vec())
                .unwrap_err()
                .contains("4 images")
        );
        assert_eq!(a.len(), MAX_IMAGES);
    }

    #[test]
    fn ids_are_not_used_again_and_remove_works() {
        let mut a = Attachments::default();
        let one = a.add("1.png", PNG.to_vec()).unwrap();
        let two = a.add("2.png", PNG.to_vec()).unwrap();
        a.remove(one);
        let three = a.add("3.png", PNG.to_vec()).unwrap();
        assert!(three > two);
        a.remove_all(&[two]);
        assert_eq!(a.ids(), vec![three]);
    }

    #[test]
    fn the_request_has_base64_without_a_prefix() {
        let mut a = Attachments::default();
        a.add("a.png", PNG.to_vec()).unwrap();
        let inputs = a.to_inputs();
        assert_eq!(inputs[0].mime_type, "image/png");
        assert!(inputs[0].data.starts_with("iVBORw0KGgo"));
        assert!(!inputs[0].data.contains("data:"));
    }

    #[test]
    fn add_all_keeps_the_good_files_and_reports_the_first_error() {
        let mut a = Attachments::default();
        let err = a.add_all(vec![
            ("x.txt".into(), b"no".to_vec()),
            ("a.png".into(), PNG.to_vec()),
            ("y.txt".into(), b"no".to_vec()),
        ]);
        assert!(err.unwrap().contains("x.txt"));
        assert_eq!(a.len(), 1);
    }

    #[test]
    fn any_file_goes_to_the_upload_list_and_an_image_goes_as_an_image() {
        let mut a = Attachments::default();
        let r = a.intake(
            vec![
                ("note.txt".into(), b"hello".to_vec()),
                ("a.png".into(), PNG.to_vec()),
                ("".into(), b"x".to_vec()),
            ],
            ImageMode::Image,
        );
        assert_eq!(r.error, None);
        assert_eq!(a.len(), 1);
        assert_eq!(a.files().len(), 2);
        assert_eq!(r.jobs[0].name, "note.txt");
        assert_eq!(r.jobs[0].mime, "text/plain");
        assert_eq!(r.jobs[1].name, "file");
        assert!(a.uploading());
        a.finish_upload(r.jobs[0].id, Ok("att-1".into()));
        assert!(a.uploading());
        a.finish_upload(r.jobs[1].id, Err("too large".into()));
        assert!(!a.uploading());
        assert_eq!(a.file_ids(), vec!["att-1".to_owned()]);
        assert!(a.upload_error().unwrap().contains("file was not uploaded"));
        a.remove(r.jobs[1].id);
        assert_eq!(a.files().len(), 1);
    }

    #[test]
    fn an_image_for_a_model_without_image_input_goes_as_a_file_with_a_note() {
        let mut a = Attachments::default();
        let r = a.intake(
            vec![("a.png".into(), PNG.to_vec())],
            ImageMode::File(NO_IMAGE_NOTE),
        );
        assert_eq!(a.len(), 0);
        assert_eq!(r.jobs[0].mime, "image/png");
        assert_eq!(a.files()[0].note, Some(NO_IMAGE_NOTE));
        // Images that are in the list go to the upload list when the model changes.
        let mut b = Attachments::default();
        b.add("b.png", PNG.to_vec()).unwrap();
        let moved = b.images_to_files(NO_IMAGE_NOTE);
        assert_eq!(b.len(), 0);
        assert_eq!(moved.jobs.len(), 1);
        assert_eq!(b.files()[0].name, "b.png");
    }

    #[test]
    fn images_that_do_not_fit_in_the_file_limit_stay_and_the_numbers_are_not_used_again() {
        let mut a = Attachments::default();
        for i in 0..MAX_FILES - 1 {
            a.intake(vec![(format!("f{i}.txt"), b"x".to_vec())], ImageMode::Image);
        }
        a.add("one.png", PNG.to_vec()).unwrap();
        a.add("two.png", PNG.to_vec()).unwrap();
        let r = a.images_to_files(NO_IMAGE_NOTE);
        // One image fits. The other stays, and the error tells it.
        assert_eq!(r.jobs.len(), 1);
        assert_eq!(a.len(), 1);
        assert!(r.error.unwrap().contains("10 files"));
        // After a clear, a new item has a new number.
        let last = a.files().last().unwrap().id;
        a.clear();
        assert!(a.is_empty());
        let r = a.intake(vec![("n.txt".into(), b"x".to_vec())], ImageMode::Image);
        assert!(r.jobs[0].id > last);
    }

    #[test]
    fn the_file_count_and_size_are_checked() {
        let mut a = Attachments::default();
        let many: Vec<_> = (0..MAX_FILES + 1)
            .map(|i| (format!("f{i}.txt"), b"x".to_vec()))
            .collect();
        let r = a.intake(many, ImageMode::Image);
        assert_eq!(a.files().len(), MAX_FILES);
        assert!(r.error.unwrap().contains("10 files"));
        let mut b = Attachments::default();
        let r = b.intake(
            vec![("big.bin".into(), vec![0; MAX_FILE_BYTES + 1])],
            ImageMode::Image,
        );
        assert!(r.error.unwrap().contains("25.0 MB at most"));
        assert!(b.files().is_empty());
    }

    #[test]
    fn block_images_reads_the_merged_value() {
        use perry_protocol::rest::{PiSettingValue, PiSettingsResponse};
        let mut r = PiSettingsResponse::default();
        assert!(!block_images(&r));
        r.values.insert(
            "images".into(),
            PiSettingValue {
                merged: Some(json!({"blockImages": true})),
                ..Default::default()
            },
        );
        assert!(block_images(&r));
        r.values.get_mut("images").unwrap().merged = Some(json!({"autoResize": true}));
        assert!(!block_images(&r));
    }
}
