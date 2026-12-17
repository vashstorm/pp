use ::image::{DynamicImage, ImageFormat, ImageReader as Decoder, Limits, imageops::FilterType};
use anyhow::{Result, ensure};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    io::Cursor,
    sync::{Arc, Mutex},
};

/// Per-input byte limit for image encoding (kept in sync with `pp_llm::http::MAX_INPUT_BYTES`).
pub const MAX_IMAGE_INPUT_BYTES: usize = 20 * 1024 * 1024;

/// Providers reject images by per-side pixels: DeepSeek returns 400 above 8192, Anthropic caps at 8000.
/// Kept as a hard safety red line; no call site may relax it beyond this value.
pub const MAX_IMAGE_SIDE: u32 = 8000;

/// Optimal input side limit for vision models: 2K/4K/Retina screenshots above 1568 px bloat vision tokens
/// and base64 size without improving readability, so they are downscaled proportionally to this side by default.
pub const VISION_MAX_IMAGE_SIDE: u32 = 1568;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolImage {
    pub data_url: String,
}

pub struct DecodedImage {
    pub value: Value,
    pub images: Vec<ToolImage>,
}

struct Encoded {
    data_url: String,
    mime: &'static str,
    sent: (u32, u32),
    original: (u32, u32),
    gif: bool,
}

#[derive(Default, Clone)]
pub struct ImageCache(Arc<Mutex<VecDeque<Entry>>>);

struct Entry {
    key: ([u8; 32], u32),
    image: Arc<Encoded>,
}

impl ImageCache {
    pub fn decode(&self, source: &str, bytes: &[u8]) -> Result<DecodedImage> {
        ensure!(
            bytes.len() <= MAX_IMAGE_INPUT_BYTES,
            "image exceeds 20 MiB limit"
        );
        let key = (
            Sha256::digest(bytes).into(),
            VISION_MAX_IMAGE_SIDE.min(MAX_IMAGE_SIDE),
        );
        let hit = self.0.lock().ok().and_then(|mut entries| {
            let index = entries.iter().position(|entry| entry.key == key)?;
            let entry = entries.remove(index)?;
            let image = Arc::clone(&entry.image);
            entries.push_back(entry);
            Some(image)
        });
        let image = match hit {
            Some(image) => image,
            None => {
                // Do not hold the cache lock during decoding, resizing or base64 encoding.
                let image = Arc::new(encode(bytes)?);
                if let Ok(mut entries) = self.0.lock() {
                    entries.retain(|entry| entry.key != key);
                    entries.push_back(Entry {
                        key,
                        image: Arc::clone(&image),
                    });
                    while entries.len() > 32
                        || entries
                            .iter()
                            .map(|e| e.image.data_url.len())
                            .sum::<usize>()
                            > 64 * 1024 * 1024
                    {
                        entries.pop_front();
                    }
                }
                image
            }
        };
        Ok(describe(
            source,
            bytes.len(),
            &image,
            image.data_url.clone(),
        ))
    }
}

pub fn decode_image(source: &str, bytes: &[u8]) -> Result<DecodedImage> {
    let mut image = encode(bytes)?;
    let data_url = std::mem::take(&mut image.data_url);
    Ok(describe(source, bytes.len(), &image, data_url))
}

fn encode(bytes: &[u8]) -> Result<Encoded> {
    ensure!(
        bytes.len() <= MAX_IMAGE_INPUT_BYTES,
        "image exceeds 20 MiB limit"
    );
    let format =
        ::image::guess_format(bytes).map_err(|_| anyhow::anyhow!("unsupported image format"))?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif
        ),
        "unsupported image format"
    );
    let mut reader = Decoder::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits.clone());
    let (width, height) = Decoder::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| anyhow::anyhow!("invalid image dimensions"))?;
    ensure!(
        u64::from(width) * u64::from(height) <= 32_000_000,
        "image exceeds 32000000 pixel limit"
    );
    let decoded = reader
        .decode()
        .map_err(|_| anyhow::anyhow!("image decoding failed"))?;
    let target_side = VISION_MAX_IMAGE_SIDE.min(MAX_IMAGE_SIDE);
    let mut converted = Cursor::new(Vec::new());
    let (data, mime, sent) = if width > target_side || height > target_side {
        let scaled = decoded.resize(target_side, target_side, FilterType::Triangle);
        let (encoded, mime) = encode_image(&scaled)?;
        converted = Cursor::new(encoded);
        (
            converted.get_ref().as_slice(),
            mime,
            (scaled.width(), scaled.height()),
        )
    } else if format == ImageFormat::Gif {
        decoded
            .write_to(&mut converted, ImageFormat::Png)
            .map_err(|_| anyhow::anyhow!("image conversion failed"))?;
        (converted.get_ref().as_slice(), "image/png", (width, height))
    } else {
        (bytes, format.to_mime_type(), (width, height))
    };
    ensure!(
        data.len() <= MAX_IMAGE_INPUT_BYTES,
        "converted image exceeds 20 MiB limit"
    );
    let data_url = format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    );
    Ok(Encoded {
        data_url,
        mime,
        sent,
        original: (width, height),
        gif: format == ImageFormat::Gif,
    })
}

fn describe(source: &str, len: usize, image: &Encoded, data_url: String) -> DecodedImage {
    let (width, height) = image.original;
    let (sent, mime) = (image.sent, image.mime);
    let target_side = VISION_MAX_IMAGE_SIDE.min(MAX_IMAGE_SIDE);
    // The size the model sees is the usable size; also report the original size so resolution is not misread.
    let resized = if sent == (width, height) {
        String::new()
    } else {
        format!("\nResized from: {width} x {height} (max {target_side} px per side)")
    };
    let content = format!(
        "Image: {source}\nFormat: {mime}\nDimensions: {} x {}\nBytes: {}{}{}",
        sent.0,
        sent.1,
        len,
        if image.gif { "\nGIF: first frame" } else { "" },
        resized
    );
    let mut value = json!({"ok":true,"kind":"image","content":content,"mime_type":mime,"width":sent.0,"height":sent.1,"bytes":len});
    if source.starts_with("skill://") {
        value["source"] = source.into();
    }
    DecodedImage {
        value,
        images: vec![ToolImage { data_url }],
    }
}

/// After scaling, keep lossless PNG when alpha is present; otherwise compare PNG and JPEG sizes and take the smaller one,
/// keeping flat screenshots crisp while shrinking large photo-like images, without exceeding the input byte limit.
fn encode_image(image: &DynamicImage) -> Result<(Vec<u8>, &'static str)> {
    let mut png_buf = Cursor::new(Vec::new());
    image
        .write_to(&mut png_buf, ImageFormat::Png)
        .map_err(|_| anyhow::anyhow!("image conversion failed"))?;
    let png = png_buf.into_inner();
    if image.color().has_alpha() && png.len() <= MAX_IMAGE_INPUT_BYTES {
        return Ok((png, "image/png"));
    }
    let mut jpg_buf = Cursor::new(Vec::new());
    image
        .to_rgb8()
        .write_to(&mut jpg_buf, ImageFormat::Jpeg)
        .map_err(|_| anyhow::anyhow!("image conversion failed"))?;
    let jpg = jpg_buf.into_inner();
    if png.len() <= MAX_IMAGE_INPUT_BYTES && png.len() <= jpg.len() {
        Ok((png, "image/png"))
    } else {
        Ok((jpg, "image/jpeg"))
    }
}

pub fn is_image(bytes: &[u8]) -> bool {
    ::image::guess_format(bytes).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_encoding_preserves_current_source_and_distinguishes_changed_pixels() {
        let cache = ImageCache::default();
        let png = |width| {
            let mut out = Cursor::new(Vec::new());
            DynamicImage::new_rgb8(width, 3)
                .write_to(&mut out, ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let first = cache.decode("first.png", &png(2)).unwrap();
        let second = cache.decode("skill://fixture/image", &png(2)).unwrap();
        assert_eq!(first.images, second.images);
        assert_eq!(second.value["source"], "skill://fixture/image");
        assert!(
            !second.value["content"]
                .as_str()
                .unwrap()
                .contains("first.png")
        );
        let changed = cache.decode("first.png", &png(4)).unwrap();
        assert_ne!(changed.images, first.images);
        assert_eq!(changed.value["width"], 4);
        assert!(cache.decode("first.png", b"invalid").is_err());
    }
}
