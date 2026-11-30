use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::base64;

const SHOWN_IMAGES: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/bmp"];
const OPAQUE: &str = "application/octet-stream";

/// A file an event carried, inlined as a data URL so any view can show or save it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PresentedFile {
    /// A name safe to save under.
    pub name: String,
    pub media_type: String,
    /// Whether a view may draw it as a picture.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image: bool,
    pub url: String,
}

impl PresentedFile {
    #[must_use]
    pub fn inline(name: &str, media_type: &str, bytes: &[u8]) -> Self {
        let image = SHOWN_IMAGES.contains(&media_type);
        let served = if image { media_type } else { OPAQUE };
        Self {
            name: safe_name(name),
            media_type: media_type.to_owned(),
            image,
            url: format!("data:{served};base64,{}", base64::encode(bytes)),
        }
    }
}

fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_type_and_anything_else_only_downloads() {
        let slide = PresentedFile::inline("slide.png", "image/png", b"png");
        assert!(slide.image);
        assert_eq!(slide.url, "data:image/png;base64,cG5n");

        let page = PresentedFile::inline("../page\n.html", "text/html", b"<b>");
        assert!(!page.image);
        assert_eq!(page.name, ".._page_.html");
        assert!(
            page.url
                .starts_with("data:application/octet-stream;base64,")
        );
    }
}
