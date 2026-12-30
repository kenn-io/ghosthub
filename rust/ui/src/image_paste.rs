use std::io::Cursor;

use gpui::{ClipboardEntry, ClipboardItem, ImageFormat};

const MAX_DECODE_DIMENSION: u32 = 16_384;
const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ClipboardImage {
    format: ImageFormat,
    bytes: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum ClipboardPaste {
    Text(String),
    Image(ClipboardImage),
}

/// Resolve an explicit terminal paste from a GPUI clipboard item without
/// decoding or re-encoding image data on the UI thread.
///
/// Non-empty text always takes precedence over images. Supported raster image
/// entries are returned raw so the caller can check terminal support first and
/// run any PNG conversion off the UI thread.
pub(crate) fn extract_clipboard_paste(item: &ClipboardItem) -> Option<ClipboardPaste> {
    extract_clipboard_paste_entries(item.entries())
}

fn extract_clipboard_paste_entries(entries: &[ClipboardEntry]) -> Option<ClipboardPaste> {
    let mut text = String::new();
    for entry in entries {
        if let ClipboardEntry::String(string) = entry {
            text.push_str(string.text());
        }
    }
    if !text.is_empty() {
        return Some(ClipboardPaste::Text(text));
    }

    for entry in entries {
        if let ClipboardEntry::Image(image) = entry
            && !image.bytes.is_empty()
            && is_supported_raster_format(image.format)
        {
            return Some(ClipboardPaste::Image(ClipboardImage {
                format: image.format,
                bytes: image.bytes.clone(),
            }));
        }
    }

    None
}

const fn is_supported_raster_format(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Webp
            | ImageFormat::Gif
            | ImageFormat::Bmp
            | ImageFormat::Tiff
    )
}

/// Convert a raw clipboard raster image to PNG bytes. Intended to run on a
/// background worker thread so large BMP/JPEG/TIFF/GIF/WebP images never block
/// UI input, navigation, or cancellation.
pub(crate) fn encode_clipboard_image_as_png(image: ClipboardImage) -> Option<Vec<u8>> {
    if image.bytes.is_empty() {
        return None;
    }
    let source_format = match image.format {
        ImageFormat::Png => return Some(image.bytes),
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Svg | ImageFormat::Ico | ImageFormat::Pnm => return None,
    };

    let mut reader = image::ImageReader::with_format(Cursor::new(&image.bytes), source_format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let decoded = reader.decode().ok()?;
    let mut png = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    (!png.is_empty()).then_some(png)
}

#[cfg(test)]
mod tests {
    use gpui::{ClipboardEntry, ClipboardItem, ClipboardString, Image, ImageFormat};

    use super::*;

    fn sample_png_bytes() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0x22, 0x88, 0xdd, 0xff]));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode sample png");
        out
    }

    #[test]
    fn text_wins_when_clipboard_has_both_text_and_image() {
        let image = Image::from_bytes(ImageFormat::Png, sample_png_bytes());
        let entries = [
            ClipboardEntry::Image(image),
            ClipboardEntry::String(ClipboardString::new("keep text".to_owned())),
        ];

        assert_eq!(
            extract_clipboard_paste_entries(&entries),
            Some(ClipboardPaste::Text("keep text".to_owned()))
        );
        assert_eq!(
            extract_clipboard_paste(&ClipboardItem::new_string("plain text".to_owned())),
            Some(ClipboardPaste::Text("plain text".to_owned()))
        );
    }

    #[test]
    fn empty_text_entry_falls_back_to_raw_image_without_decoding() {
        let png = sample_png_bytes();
        let entries = [
            ClipboardEntry::String(ClipboardString::new(String::new())),
            ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, png.clone())),
        ];

        assert_eq!(
            extract_clipboard_paste_entries(&entries),
            Some(ClipboardPaste::Image(ClipboardImage {
                format: ImageFormat::Png,
                bytes: png,
            }))
        );

        // Corrupt raster bytes are still extracted cheaply on the UI thread;
        // decoding happens only on the background worker after terminal checks.
        let corrupt =
            ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Bmp, b"not a bmp".to_vec()));
        let Some(ClipboardPaste::Image(raw)) = extract_clipboard_paste(&corrupt) else {
            panic!("expected raw raster clipboard image");
        };
        assert_eq!(encode_clipboard_image_as_png(raw), None);
    }

    #[test]
    fn png_image_passes_through_without_reencoding() {
        let raw = b"\x89PNG\r\n\x1a\nexact-bytes".to_vec();
        let item = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, raw.clone()));

        let Some(ClipboardPaste::Image(clipboard_image)) = extract_clipboard_paste(&item) else {
            panic!("expected clipboard image");
        };
        assert_eq!(encode_clipboard_image_as_png(clipboard_image), Some(raw));
    }

    #[test]
    fn raster_clipboard_formats_encode_to_valid_png() {
        let dynamic = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            3,
            2,
            image::Rgb([0x40, 0x90, 0xc0]),
        ));
        for (gpui_fmt, image_fmt) in [
            (ImageFormat::Bmp, image::ImageFormat::Bmp),
            (ImageFormat::Jpeg, image::ImageFormat::Jpeg),
            (ImageFormat::Tiff, image::ImageFormat::Tiff),
        ] {
            let mut encoded = Vec::new();
            dynamic
                .write_to(&mut Cursor::new(&mut encoded), image_fmt)
                .expect("encode fixture");
            let item = ClipboardItem::new_image(&Image::from_bytes(gpui_fmt, encoded));
            let Some(ClipboardPaste::Image(clipboard_image)) = extract_clipboard_paste(&item)
            else {
                panic!("expected clipboard image for {gpui_fmt:?}");
            };
            let Some(png) = encode_clipboard_image_as_png(clipboard_image) else {
                panic!("expected PNG output for {gpui_fmt:?}");
            };
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .expect("decode produced png");
            assert_eq!(decoded.width(), 3);
            assert_eq!(decoded.height(), 2);
        }
    }

    #[test]
    fn empty_and_svg_images_are_skipped_before_background_work() {
        let empty = ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, Vec::new()));
        assert_eq!(extract_clipboard_paste(&empty), None);

        let svg = ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Svg,
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
        ));
        assert_eq!(extract_clipboard_paste(&svg), None);
    }
}
