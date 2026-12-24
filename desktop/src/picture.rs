//! Decoding and scaling images into textures the interface can draw.
use crate::failure::{Failure, Outcome};
use crate::i18n::tr;
use gpui_kit::RenderImage;
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, RgbaImage,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    imageops::{self, FilterType},
};
use std::io::Cursor;
use std::sync::Arc;

/// Most graphics hardware rejects textures above 8192 or 16384 pixels; taller pages are split.
pub const MAX_SIDE: u32 = 4096;
const MAX_DECODED: u64 = 512 * 1024 * 1024;
const MAX_ANIMATION: usize = 256 * 1024 * 1024;

pub enum Decoded {
    Still(RgbaImage),
    Animated(Vec<Frame>),
}

/// An image ready to draw: horizontal strips from top to bottom.
pub struct Picture {
    pub strips: Vec<(u32, Arc<RenderImage>)>,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

pub fn decode(bytes: &[u8]) -> Outcome<Decoded> {
    let bad = |_| Failure::new(tr("图片已损坏或格式不受支持。"));
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Failure::new(tr("图片无法读取。")))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    let frames = match reader.format() {
        Some(ImageFormat::Gif) => {
            Some(animation(GifDecoder::new(Cursor::new(bytes)).map_err(bad)?))
        }
        Some(ImageFormat::WebP) => {
            let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(bad)?;
            decoder.has_animation().then(|| animation(decoder))
        }
        _ => None,
    };
    if let Some(Some(frames)) = frames {
        return Ok(Decoded::Animated(frames));
    }
    let mut decoder = reader.into_decoder().map_err(bad)?;
    let orientation = decoder.orientation().map_err(bad)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(bad)?;
    image.apply_orientation(orientation);
    Ok(Decoded::Still(image.into_rgba8()))
}

/// All frames, or `None` for a single frame or one too large to keep in memory.
fn animation<'a>(decoder: impl AnimationDecoder<'a>) -> Option<Vec<Frame>> {
    let mut frames = Vec::new();
    let mut total = 0;
    for frame in decoder.into_frames() {
        // A truncated tail still leaves the earlier frames usable.
        let Ok(frame) = frame else { break };
        let (width, height) = frame.buffer().dimensions();
        total += frame.buffer().len();
        if total > MAX_ANIMATION || width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        frames.push(frame);
    }
    (frames.len() > 1).then_some(frames)
}

/// GPUI expects BGRA.
fn swap(mut image: RgbaImage) -> RgbaImage {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    image
}

impl Picture {
    pub fn animated(frames: Vec<Frame>) -> Self {
        let (width, height) = frames[0].buffer().dimensions();
        let bytes = frames.iter().map(|frame| frame.buffer().len()).sum();
        let frames: smallvec::SmallVec<[Frame; 1]> = frames
            .into_iter()
            .map(|frame| {
                let delay = frame.delay();
                Frame::from_parts(swap(frame.into_buffer()), 0, 0, delay)
            })
            .collect();
        Self {
            strips: vec![(height, Arc::new(RenderImage::new(frames)))],
            width,
            height,
            bytes,
        }
    }

    /// Resamples to `width` × `height` device pixels. Textures have no mipmaps, so letting the
    /// graphics card shrink a scan would turn fine screentone into moiré.
    pub fn scaled(image: &RgbaImage, width: u32, height: u32) -> Self {
        let width = width.clamp(1, image.width()).min(MAX_SIDE);
        let height = height.clamp(1, image.height());
        let resized = if (width, height) == image.dimensions() {
            image.clone()
        } else {
            imageops::resize(image, width, height, FilterType::CatmullRom)
        };
        let resized = swap(resized);
        let bytes = resized.len();
        let strip = |image| Arc::new(RenderImage::new(smallvec::smallvec![Frame::new(image)]));
        let strips = if height <= MAX_SIDE {
            vec![(height, strip(resized))]
        } else {
            (0..height)
                .step_by(MAX_SIDE as usize)
                .map(|top| {
                    let part = MAX_SIDE.min(height - top);
                    let view = imageops::crop_imm(&resized, 0, top, width, part).to_image();
                    (part, strip(view))
                })
                .collect()
        };
        Self {
            strips,
            width,
            height,
            bytes,
        }
    }

    /// Shrinks a still image to fit `bounds`, if given.
    pub fn from_bytes(bytes: &[u8], bounds: Option<(u32, u32)>) -> Outcome<Self> {
        Ok(match decode(bytes)? {
            Decoded::Still(image) => {
                let (width, height) = image.dimensions();
                let scale = bounds.map_or(1., |(w, h)| {
                    (f64::from(w) / f64::from(width))
                        .min(f64::from(h) / f64::from(height))
                        .min(1.)
                });
                let fit = |side: u32| (f64::from(side) * scale).round() as u32;
                Self::scaled(&image, fit(width), fit(height))
            }
            Decoded::Animated(frames) => Self::animated(frames),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn tall_pages_are_split_into_strips_that_cover_the_whole_image() {
        let image = RgbaImage::from_pixel(20, 9000, image::Rgba([1, 2, 3, 255]));
        let picture = Picture::from_bytes(&encode(&image, ImageFormat::Png), None).unwrap();
        assert_eq!((picture.width, picture.height), (20, 9000));
        assert_eq!(
            picture.strips.iter().map(|strip| strip.0).sum::<u32>(),
            9000
        );
        assert_eq!(
            picture.strips[0].1.as_bytes(0).unwrap()[..4],
            [3, 2, 1, 255]
        );
    }

    #[test]
    fn scaling_never_enlarges() {
        let image = RgbaImage::new(100, 50);
        let small = Picture::scaled(&image, 40, 20);
        assert_eq!((small.width, small.height), (40, 20));
        let same = Picture::scaled(&image, 400, 200);
        assert_eq!((same.width, same.height), (100, 50));
        let cover = Picture::from_bytes(&encode(&image, ImageFormat::Png), Some((50, 50))).unwrap();
        assert_eq!((cover.width, cover.height), (50, 25));
    }

    #[test]
    fn animations_keep_their_frames_and_garbage_is_refused() {
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            encoder
                .encode_frames((0..3).map(|_| Frame::new(RgbaImage::new(4, 4))))
                .unwrap();
        }
        let picture = Picture::from_bytes(&out, None).unwrap();
        assert_eq!(picture.strips[0].1.frame_count(), 3);
        assert!(Picture::from_bytes(b"<html>not an image</html>", None).is_err());
    }
}
