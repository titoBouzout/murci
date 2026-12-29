//! Reading a picture, for the tab that shows it.

use std::cell::RefCell;
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// The longest side kept of one: what graphics cards take whole. A larger one
/// is made smaller, and says the size it has.
const LONGEST: u32 = 8192;
/// What decoding one may take: a file of a few bytes can say it is any size.
const MOST_BYTES: u64 = 512 << 20;

/// A picture read from a file, which is never written.
pub struct Picture {
    /// As the file says, whatever was kept of it.
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
    /// What the file weighs.
    pub bytes: u64,
    /// Whether what is behind it may be seen through it.
    pub is_clear: bool,
    pub shown: RefCell<Shown>,
}

/// The pixels, until the card has them.
pub enum Shown {
    Pixels(egui::ColorImage),
    Texture(egui::TextureHandle),
}

/// Whether a file by this name may be one, which its contents then decide.
pub fn may_be_one(path: &Path) -> bool {
    ImageFormat::from_path(path).is_ok_and(|format| format.reading_enabled())
}

/// The picture in a file, or why there is none. Of an animation, its first frame.
pub fn read(path: &Path) -> Result<Picture, String> {
    let bytes = std::fs::metadata(path).map_err(|err| err.to_string())?;
    if !bytes.is_file() {
        return Err("not a file".into());
    }
    let mut reader = ImageReader::open(path).and_then(ImageReader::with_guessed_format).map_err(|err| err.to_string())?;
    let format = reader.format().ok_or("not a picture")?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MOST_BYTES);
    reader.limits(limits);
    let failed = |err: image::ImageError| err.to_string();
    let mut decoder = reader.into_decoder().map_err(failed)?;
    // A photograph says which way up it was taken.
    let orientation = decoder.orientation().map_err(failed)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(failed)?;
    picture.apply_orientation(orientation);
    let (width, height) = (picture.width(), picture.height());
    if width == 0 || height == 0 {
        return Err("a picture of nothing".into());
    }
    if width.max(height) > LONGEST {
        picture = picture.thumbnail(LONGEST, LONGEST);
    }
    let kept = [picture.width() as usize, picture.height() as usize];
    let rgba = picture.into_rgba8();
    let is_clear = rgba.pixels().any(|pixel| pixel.0[3] < u8::MAX);
    Ok(Picture {
        width,
        height,
        format: match format {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::Gif => "GIF",
            ImageFormat::WebP => "WebP",
            ImageFormat::Bmp => "BMP",
            ImageFormat::Ico => "ICO",
            _ => "Image",
        },
        bytes: bytes.len(),
        is_clear,
        shown: RefCell::new(Shown::Pixels(egui::ColorImage::from_rgba_unmultiplied(kept, &rgba))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(name: &str, picture: &DynamicImage) -> std::path::PathBuf {
        let path = crate::testing::temp_path(name);
        picture.save(&path).unwrap();
        path
    }

    #[test]
    fn every_format_is_read_and_what_is_not_one_is_not() {
        let small = DynamicImage::new_rgb8(5, 3);
        for (name, format) in [("a.png", "PNG"), ("a.jpg", "JPEG"), ("a.gif", "GIF"), ("a.webp", "WebP"), ("a.bmp", "BMP")] {
            let path = written(name, &small);
            assert!(may_be_one(&path));
            let read = read(&path).unwrap();
            assert_eq!((read.width, read.height, read.format, read.is_clear), (5, 3, format, false), "{name}");
        }
        assert!(read(&written("clear.png", &DynamicImage::new_rgba8(2, 2))).unwrap().is_clear);
        // Named as another: what it holds is what counts.
        let lies = crate::testing::temp_path("lies.png");
        std::fs::copy(written("b.jpg", &small), &lies).unwrap();
        assert_eq!(read(&lies).unwrap().format, "JPEG");

        let broken = crate::testing::temp_path("broken.png");
        for bytes in [&b""[..], b"text", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"] {
            std::fs::write(&broken, bytes).unwrap();
            assert!(read(&broken).is_err());
        }
        assert!(read(&crate::testing::temp_path("none.png")).is_err());
        assert!(!may_be_one(Path::new("a.rs")) && !may_be_one(Path::new("a.svg")) && !may_be_one(Path::new("a.tiff")));
    }

    /// One longer than a card takes is made smaller, and still says its size.
    #[test]
    fn a_long_one_is_kept_smaller() {
        let read = read(&written("long.png", &DynamicImage::new_luma8(LONGEST * 2, 4))).unwrap();
        assert_eq!((read.width, read.height), (LONGEST * 2, 4));
        let Shown::Pixels(pixels) = &*read.shown.borrow() else { panic!("not drawn yet") };
        assert_eq!(pixels.resolution(), [LONGEST as usize, 2]);
    }
}
