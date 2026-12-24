use crate::assets::MAX_IMAGE_BYTES;
use crate::site::SiteError;
use crate::ErrorCode;
use image::{AnimationDecoder, ImageDecoder, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VerifiedImage {
    pub extension: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn validate(bytes: &[u8]) -> Result<VerifiedImage, SiteError> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return Err(SiteError::new(
            ErrorCode::ResponseTooLarge,
            "Downloaded image exceeds the supported size",
        ));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?;
    let format = reader.format();
    let (extension, mime, terminal_valid) = match format {
        Some(ImageFormat::Jpeg) => ("jpg", "image/jpeg", bytes.ends_with(b"\xff\xd9")),
        Some(ImageFormat::Png) => (
            "png",
            "image/png",
            bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82"),
        ),
        Some(ImageFormat::Gif) => ("gif", "image/gif", bytes.ends_with(b";")),
        Some(ImageFormat::WebP) => (
            "webp",
            "image/webp",
            bytes.len() >= 12
                && u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize + 8 == bytes.len(),
        ),
        _ => return Err(SiteError::new(
            ErrorCode::UnsupportedImage,
            "Download verification supports JPEG, PNG, GIF and WebP; this format is unsupported",
        )),
    };
    // Decoders can tolerate truncation; require the terminal marker or exact container size as well.
    if !terminal_valid {
        return Err(invalid());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits.clone());
    let decoded = reader.decode().map_err(|_| invalid())?;
    if decoded.width() == 0 || decoded.height() == 0 {
        return Err(invalid());
    }
    let (width, height) = (decoded.width(), decoded.height());
    drop(decoded);
    match format {
        Some(ImageFormat::Gif) => {
            let mut decoder =
                image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(|_| invalid())?;
            decoder.set_limits(limits).map_err(|_| invalid())?;
            verify_frames(decoder.into_frames())?;
        }
        Some(ImageFormat::Png) => {
            let mut decoder =
                image::codecs::png::PngDecoder::new(Cursor::new(bytes)).map_err(|_| invalid())?;
            decoder.set_limits(limits).map_err(|_| invalid())?;
            if decoder.is_apng().map_err(|_| invalid())? {
                verify_frames(decoder.apng().map_err(|_| invalid())?.into_frames())?;
            }
        }
        Some(ImageFormat::WebP) => {
            let mut decoder =
                image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|_| invalid())?;
            decoder.set_limits(limits).map_err(|_| invalid())?;
            if decoder.has_animation() {
                verify_frames(decoder.into_frames())?;
            }
        }
        _ => {}
    }
    Ok(VerifiedImage {
        extension: extension.into(),
        mime: mime.into(),
        size: bytes.len() as u64,
        sha256: digest(bytes),
        width,
        height,
    })
}

fn verify_frames(frames: image::Frames<'_>) -> Result<(), SiteError> {
    let mut decoded_bytes = 0u64;
    let mut count = 0;
    for frame in frames {
        let frame = frame.map_err(|_| invalid())?;
        count += 1;
        decoded_bytes += frame.buffer().as_raw().len() as u64;
        if count > 10_000 || decoded_bytes > 1024 * 1024 * 1024 {
            return Err(invalid());
        }
    }
    if count == 0 {
        return Err(invalid());
    }
    Ok(())
}

fn invalid() -> SiteError {
    SiteError::new(
        ErrorCode::ParseError,
        "Downloaded image is incomplete, invalid or exceeds decode limits",
    )
}
