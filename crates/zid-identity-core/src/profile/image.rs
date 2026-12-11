//! Avatar images: type detection from the bytes and the size cap.
//!
//! The type a client declares is never trusted: the stored type, and the
//! `Content-Type` the image is later served with, come from the file's own
//! signature. SVG is not accepted, since it can carry script.

use serde::{Deserialize, Serialize};

use super::ProfileError;

/// Largest avatar image, in bytes (2 MiB). Well under Vercel's 4.5 MB
/// serverless request body limit.
pub const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;

/// An accepted image format. Stored as its bincode variant index:
/// append new variants only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageType {
    Png,
    Jpeg,
    WebP,
    Gif,
}

impl ImageType {
    /// The MIME type the image is served with.
    pub fn mime_type(self) -> &'static str {
        match self {
            ImageType::Png => "image/png",
            ImageType::Jpeg => "image/jpeg",
            ImageType::WebP => "image/webp",
            ImageType::Gif => "image/gif",
        }
    }

    /// The format whose signature `bytes` start with, if any.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
        if bytes.starts_with(PNG) && bytes.get(12..16) == Some(b"IHDR") {
            return Some(ImageType::Png);
        }
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Some(ImageType::Jpeg);
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return Some(ImageType::Gif);
        }
        if is_webp(bytes) {
            return Some(ImageType::WebP);
        }
        None
    }
}

/// A RIFF container of type `WEBP` whose first chunk is a WebP one.
fn is_webp(bytes: &[u8]) -> bool {
    let first_chunk = bytes.get(12..16);
    bytes.starts_with(b"RIFF")
        && bytes.get(8..12) == Some(b"WEBP")
        && matches!(first_chunk, Some(b"VP8 " | b"VP8L" | b"VP8X"))
}

/// The type of an avatar upload, or why it is refused: empty, over
/// [`MAX_AVATAR_BYTES`], or not a PNG, JPEG, WebP or GIF by its bytes.
pub fn validate_avatar(bytes: &[u8]) -> Result<ImageType, ProfileError> {
    if bytes.is_empty() {
        return Err(ProfileError::EmptyAvatar);
    }
    if bytes.len() > MAX_AVATAR_BYTES {
        return Err(ProfileError::AvatarTooLarge {
            max_bytes: MAX_AVATAR_BYTES,
        });
    }
    ImageType::sniff(bytes).ok_or(ProfileError::UnsupportedImage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01";
    const WEBP: &[u8] = b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0";

    #[test]
    fn signatures_are_recognized() {
        let cases: [(&[u8], Option<ImageType>); 9] = [
            (PNG, Some(ImageType::Png)),
            (b"\xFF\xD8\xFF\xE0\0\x10JFIF", Some(ImageType::Jpeg)),
            (b"GIF89a\x01\0\x01\0", Some(ImageType::Gif)),
            (b"GIF87a\x01\0\x01\0", Some(ImageType::Gif)),
            (WEBP, Some(ImageType::WebP)),
            (b"\x89PNG\r\n\x1a\n\0\0\0\x0dXXXX", None),
            (b"RIFF\x1a\0\0\0WAVEfmt ", None),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", None),
            (b"\x89PN", None),
        ];
        for (bytes, expected) in cases {
            assert_eq!(ImageType::sniff(bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn mime_types_match_formats() {
        assert_eq!(ImageType::Png.mime_type(), "image/png");
        assert_eq!(ImageType::Jpeg.mime_type(), "image/jpeg");
        assert_eq!(ImageType::WebP.mime_type(), "image/webp");
        assert_eq!(ImageType::Gif.mime_type(), "image/gif");
    }

    #[test]
    fn uploads_are_checked_for_size_and_type() {
        assert_eq!(validate_avatar(PNG), Ok(ImageType::Png));
        assert_eq!(validate_avatar(b""), Err(ProfileError::EmptyAvatar));
        assert_eq!(
            validate_avatar(b"plain text"),
            Err(ProfileError::UnsupportedImage)
        );
        let mut largest = PNG.to_vec();
        largest.resize(MAX_AVATAR_BYTES, 0);
        assert_eq!(validate_avatar(&largest), Ok(ImageType::Png));
        largest.push(0);
        assert_eq!(
            validate_avatar(&largest),
            Err(ProfileError::AvatarTooLarge {
                max_bytes: MAX_AVATAR_BYTES
            })
        );
    }
}
