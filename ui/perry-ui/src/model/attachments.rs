//! The images of a prompt that the user has not sent yet (WI-062). One path of checks serves all
//! sources: paste, drop and the attach button. It does not use GPUI.

use base64::Engine as _;
use perry_protocol::rest::ImageInput;
use std::sync::Arc;

/// The most images in one prompt.
pub const MAX_IMAGES: usize = 4;
/// The largest image, in bytes.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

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

/// A size for the user: "1.5 MB".
pub fn size_label(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// The images of the prompt box.
#[derive(Debug, Default, Clone)]
pub struct Attachments {
    items: Vec<Attachment>,
    next_id: u64,
}

impl Attachments {
    pub fn items(&self) -> &[Attachment] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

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
    }

    /// Remove the images with these ids (the images that a send used).
    pub fn remove_all(&mut self, ids: &[u64]) {
        self.items.retain(|a| !ids.contains(&a.id));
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
