//! Images in messages: normalized (size limits models accept), stored by
//! content hash so sessions keep only a path, and loaded when a request is built.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::Digest;

/// Longest edge models handle without downscaling themselves.
pub const MAX_EDGE: u32 = 1568;
/// About 1.15 megapixels.
pub const MAX_PIXELS: u64 = 1_150_000;

/// An image in a message or tool result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageRef {
    /// `image/png` or `image/jpeg`.
    pub media_type: String,
    /// The stored (normalized) file.
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

impl ImageRef {
    /// Rough token cost (Anthropic's w·h/750).
    pub fn tokens(&self) -> u64 {
        (self.width as u64 * self.height as u64) / 750
    }
    /// The file's bytes as base64.
    pub fn base64(&self) -> Result<String> {
        let bytes = std::fs::read(&self.path)
            .with_context(|| format!("reading image {}", self.path.display()))?;
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }
    /// `data:` URL (OpenAI-style providers).
    pub fn data_url(&self) -> Result<String> {
        Ok(format!(
            "data:{};base64,{}",
            self.media_type,
            self.base64()?
        ))
    }
    /// Short label for UIs: `image 1280×800`.
    pub fn label(&self) -> String {
        format!("image {}×{}", self.width, self.height)
    }
}

/// Does `bytes` look like an image we can read?
pub fn is_image(bytes: &[u8]) -> bool {
    matches!(
        image::guess_format(bytes),
        Ok(image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
            | image::ImageFormat::Bmp)
    )
}

/// Size that fits both limits, keeping the aspect ratio.
pub fn fit(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let mut scale = 1.0f64;
    let edge = width.max(height) as f64;
    if edge > max_edge as f64 {
        scale = max_edge as f64 / edge;
    }
    let px = width as f64 * height as f64 * scale * scale;
    if px > MAX_PIXELS as f64 {
        scale *= (MAX_PIXELS as f64 / px).sqrt();
    }
    if scale >= 1.0 {
        return (width, height);
    }
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

/// Where images are kept (`<data>/images`), content-addressed.
#[derive(Clone, Debug)]
pub struct ImageStore {
    pub dir: PathBuf,
    pub max_edge: u32,
}

impl ImageStore {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            max_edge: MAX_EDGE,
        }
    }

    /// Normalize and store image file bytes (PNG, JPEG, GIF, WebP, BMP).
    pub fn store_bytes(&self, bytes: &[u8]) -> Result<ImageRef> {
        let img = image::load_from_memory(bytes).context("not an image Pigeon can read")?;
        self.store(img).map(|(r, _)| r)
    }

    /// Read and store an image file.
    pub fn store_file(&self, path: &Path) -> Result<ImageRef> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        self.store_bytes(&bytes)
    }

    /// Normalize and store a decoded image. Returns the stored image and the
    /// factor from stored pixels to original pixels (≥ 1; 1 when not shrunk).
    pub fn store(&self, img: image::DynamicImage) -> Result<(ImageRef, f64)> {
        let (w, h) = (img.width(), img.height());
        let (nw, nh) = fit(w, h, self.max_edge);
        let img = if (nw, nh) != (w, h) {
            img.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3)
        } else {
            img
        };
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
        // Photos compress far better as JPEG.
        let (bytes, media_type, ext) = if png.len() > 1_000_000 && !img.color().has_alpha() {
            let mut jpg = Vec::new();
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 85);
            img.to_rgb8().write_with_encoder(enc)?;
            (jpg, "image/jpeg", "jpg")
        } else {
            (png, "image/png", "png")
        };
        let hash = sha2::Sha256::digest(&bytes);
        let name: String = hash.iter().take(16).map(|b| format!("{b:02x}")).collect();
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{name}.{ext}"));
        if !path.exists() {
            std::fs::write(&path, &bytes)?;
        }
        let scale = w as f64 / nw as f64;
        Ok((
            ImageRef {
                media_type: media_type.into(),
                path,
                width: nw,
                height: nh,
            },
            scale,
        ))
    }
}

impl Default for ImageStore {
    fn default() -> Self {
        Self::new(std::env::temp_dir().join(format!("pigeon-images-{}", std::process::id())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_limits() {
        assert_eq!(fit(800, 600, MAX_EDGE), (800, 600));
        let (w, h) = fit(3840, 2160, MAX_EDGE);
        assert!(
            w <= MAX_EDGE && (w as u64 * h as u64) <= MAX_PIXELS + 2000,
            "{w}x{h}"
        );
        assert!((w as f64 / h as f64 - 3840.0 / 2160.0).abs() < 0.01);
        assert_eq!(fit(4000, 100, 1000), (1000, 25));
    }

    #[test]
    fn stores_and_dedups() {
        let t = tempfile::tempdir().unwrap();
        let s = ImageStore::new(t.path().to_path_buf());
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            3000,
            1000,
            image::Rgba([10, 20, 30, 255]),
        ));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(is_image(&png) && !is_image(b"hello"));
        let a = s.store_bytes(&png).unwrap();
        assert_eq!((a.width, a.height), (1568, 523));
        assert_eq!(a.media_type, "image/png");
        let b = s.store_bytes(&png).unwrap();
        assert_eq!(a.path, b.path);
        assert!(a.base64().unwrap().len() > 10);
        assert!(a.data_url().unwrap().starts_with("data:image/png;base64,"));
        let (_, scale) = s.store(img).unwrap();
        assert!((scale - 3000.0 / 1568.0).abs() < 1e-9);
    }
}
