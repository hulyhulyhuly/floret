//! Runtime application icon updates (macOS Dock / Cmd+Tab switcher).
//!
//! - macOS: sets `NSApplication.applicationIconImage` from PNG bytes padded to
//!   the Apple HIG 824/1024 safe-area ratio, so both unbundled `cargo run`
//!   builds and `.app` bundles display the live light/dark icon at native Dock
//!   scale.
//! - Windows: executable icons come from the static `.ico` embedded at link
//!   time; this function is a no-op.
//! - Linux: Wayland matches windows via `app_id` + `.desktop` + hicolor icons,
//!   and X11 receives per-window `_NET_WM_ICON` pixels through GPUI's
//!   `WindowOptions::icon`; this function is a no-op.

use crate::Result;

/// Apple macOS Big Sur+ HIG squircle-to-canvas ratio (`824 / 1024`).
/// Without this outer transparent margin, `setApplicationIconImage:` draws the
/// rounded square edge-to-edge and makes the Dock icon look oversized next to
/// native macOS apps.
#[cfg(any(target_os = "macos", test))]
const MACOS_HIG_CONTENT_RATIO: f64 = 824.0 / 1024.0;

/// Updates the running application's dock/switcher icon where supported.
///
/// Must be called on the main thread after the app event loop has started.
/// `png_bytes` is a full-bleed square icon PNG (e.g. `floret-dark.png` or
/// `floret-light.png`).
pub fn set_app_icon(png_bytes: &[u8]) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::set(png_bytes)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = png_bytes;
        Ok(())
    }
}

/// Centers `source` inside a same-sized transparent canvas scaled to Apple's
/// HIG safe-area ratio (`824 / 1024`).
#[cfg(any(target_os = "macos", test))]
fn pad_for_macos_dock(source: &image::RgbaImage) -> image::RgbaImage {
    let (width, height) = source.dimensions();
    if width == 0 || height == 0 {
        return source.clone();
    }
    let inner_w = ((f64::from(width) * MACOS_HIG_CONTENT_RATIO).round() as u32).clamp(1, width);
    let inner_h = ((f64::from(height) * MACOS_HIG_CONTENT_RATIO).round() as u32).clamp(1, height);
    let resized = image::imageops::resize(
        source,
        inner_w,
        inner_h,
        image::imageops::FilterType::Lanczos3,
    );
    let mut canvas = image::RgbaImage::new(width, height);
    let offset_x = i64::from((width - inner_w) / 2);
    let offset_y = i64::from((height - inner_h) / 2);
    image::imageops::overlay(&mut canvas, &resized, offset_x, offset_y);
    canvas
}

#[cfg(any(target_os = "macos", test))]
fn encode_png(image: &image::RgbaImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok(out)
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::{AnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    use super::{encode_png, pad_for_macos_dock};
    use crate::{PlatformError, Result};

    pub(super) fn set(png_bytes: &[u8]) -> Result<()> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::InvalidWindowHandle(
            "AppKit application icon can only be changed on the main thread",
        ))?;
        let decoded = image::load_from_memory(png_bytes)?.into_rgba8();
        let padded = encode_png(&pad_for_macos_dock(&decoded))?;

        let data = NSData::with_bytes(&padded);
        let image = NSImage::initWithData(NSImage::alloc(), &data).ok_or_else(|| {
            PlatformError::InvalidArgument {
                what: "application icon PNG",
                value: format!("{} bytes", padded.len()),
                reason: "NSImage rejected the encoded PNG data",
            }
        })?;
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: we are on the main thread (`mtm`) and pass `Some(&image)`,
        // never `None`, to a live `NSApplication` singleton.
        unsafe { app.setApplicationIconImage(Some(&image)) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_dock_padding_preserves_size_and_adds_transparent_margin() {
        let solid = image::RgbaImage::from_pixel(128, 128, image::Rgba([45, 38, 31, 255]));
        let padded = pad_for_macos_dock(&solid);

        assert_eq!(padded.dimensions(), (128, 128));
        // Outer corners fall inside the ~10% HIG margin and must be transparent.
        for (x, y) in [(0, 0), (127, 0), (0, 127), (127, 127), (4, 64), (123, 64)] {
            assert_eq!(padded.get_pixel(x, y)[3], 0, "margin ({x}, {y})");
        }
        // Center remains opaque with the original tile color.
        assert_eq!(*padded.get_pixel(64, 64), image::Rgba([45, 38, 31, 255]));

        // Encoded PNG round-trips cleanly back through the image decoder.
        let png = encode_png(&padded).expect("encode padded PNG");
        let round_tripped = image::load_from_memory(&png).expect("decode").into_rgba8();
        assert_eq!(round_tripped.dimensions(), (128, 128));
    }
}
