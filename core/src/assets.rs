use crate::site::SiteError;
use crate::ErrorCode;

pub const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Only raster formats are served: HTML and SVG must never become executable application resources.
pub fn image_mime(bytes: &[u8]) -> Result<&'static str, SiteError> {
    let mime = if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.len() >= 16
        && &bytes[4..8] == b"ftyp"
        && matches!(&bytes[8..12], b"avif" | b"avis")
    {
        "image/avif"
    } else {
        return Err(SiteError::new(
            ErrorCode::ParseError,
            "Response is not a supported raster image",
        ));
    };
    Ok(mime)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_executable_and_error_content() {
        for input in [
            b"<html>quota exceeded</html>".as_slice(),
            b"<svg></svg>",
            b"",
        ] {
            assert!(image_mime(input).is_err());
        }
        assert_eq!(image_mime(b"\x89PNG\r\n\x1a\nrest").unwrap(), "image/png");
        assert_eq!(image_mime(b"RIFF1234WEBPrest").unwrap(), "image/webp");
    }
}
