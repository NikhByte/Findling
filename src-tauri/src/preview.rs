//! The pictures the preview shows: fitted to the screen, and kept for a while so stepping back and forth through
//! results does not decode or draw the same thing again.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use findling_core::extract::render_page;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{PngDecoder, PngEncoder};
use image::codecs::webp::WebPDecoder;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader};

use crate::{data_url, fail, platform, Reply};

/// A picture with a longer side than this is made smaller.
const LONG_SIDE: f64 = 2400.0;
/// But not so far that the shorter side drops under this, or a long screenshot could no longer be read.
const SHORT_SIDE: f64 = 1600.0;
/// No picture is sent with more dots than this.
const MOST_DOTS: f64 = 20_000_000.0;
/// A file up to this size is sent as it is, whatever its size in dots: the window shows it quicker than a
/// copy could be made.
const AS_IS_BYTES: usize = 8 * 1024 * 1024;
const QUALITY: u8 = 88;
/// How much is kept in memory, the oldest going first.
const CACHE_BYTES: usize = 96 * 1024 * 1024;

pub struct Shown {
    /// The picture as a data URL.
    pub url: String,
    /// The real width, set only when this is not the file as it is.
    pub full_width: Option<u32>,
}

#[derive(Clone)]
enum Kept {
    Shown(Arc<Shown>),
    Page(Arc<DynamicImage>),
}

impl Kept {
    fn bytes(&self) -> usize {
        match self {
            Kept::Shown(shown) => shown.url.len(),
            Kept::Page(page) => page.as_bytes().len(),
        }
    }
}

/// Which file as it is now, which page of it (0 for a picture), and how finely it was drawn.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
    page: usize,
    dpi: u32,
}

#[derive(Default)]
struct Cache {
    /// With the turn each was last used in.
    entries: HashMap<Key, (Kept, u64)>,
    bytes: usize,
    turn: u64,
}

impl Cache {
    fn get(&mut self, key: &Key) -> Option<Kept> {
        self.turn += 1;
        let (kept, used) = self.entries.get_mut(key)?;
        *used = self.turn;
        Some(kept.clone())
    }

    fn put(&mut self, key: Key, kept: Kept, limit: usize) {
        // One huge thing would push out everything else.
        if kept.bytes() > limit / 3 {
            return;
        }
        self.turn += 1;
        self.bytes += kept.bytes();
        if let Some((old, _)) = self.entries.insert(key, (kept, self.turn)) {
            self.bytes -= old.bytes();
        }
        while self.bytes > limit {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, (_, used))| *used).map(|(key, _)| key.clone()) else {
                break;
            };
            if let Some((old, _)) = self.entries.remove(&oldest) {
                self.bytes -= old.bytes();
            }
        }
    }
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// What was kept, or else what `make` gives. The cache is not locked while it works.
fn kept(path: &Path, page: usize, dpi: u32, make: impl FnOnce() -> Reply<Kept>) -> Reply<Kept> {
    let Ok(meta) = std::fs::metadata(path) else {
        return make();
    };
    let key = Key { path: path.to_owned(), modified: meta.modified().ok(), size: meta.len(), page, dpi };
    if let Some(found) = CACHE.lock().map_err(fail)?.get(&key) {
        return Ok(found);
    }
    let made = make()?;
    // A file sent as it is (no page, no copy made) is quick to read again, and would crowd out what is not.
    if !matches!(&made, Kept::Shown(shown) if page == 0 && shown.full_width.is_none()) {
        CACHE.lock().map_err(fail)?.put(key, made.clone(), CACHE_BYTES);
    }
    Ok(made)
}

fn kept_shown(path: &Path, page: usize, dpi: u32, make: impl FnOnce() -> Reply<Shown>) -> Reply<Arc<Shown>> {
    match kept(path, page, dpi, || make().map(|s| Kept::Shown(Arc::new(s))))? {
        Kept::Shown(shown) => Ok(shown),
        Kept::Page(_) => Err("the wrong picture was kept".into()),
    }
}

/// The file as it is.
pub fn original(path: &Path) -> Reply<String> {
    let bytes = std::fs::read(path).map_err(fail)?;
    let mime = image::guess_format(&bytes).map_err(fail)?.to_mime_type();
    Ok(data_url(mime, &bytes))
}

/// A picture file for the preview.
pub fn picture(path: &Path) -> Reply<Arc<Shown>> {
    kept_shown(path, 0, 0, || fit(std::fs::read(path).map_err(fail)?))
}

/// A PDF page for the preview.
pub fn pdf_page(path: &Path, page: usize) -> Reply<Arc<Shown>> {
    kept_shown(path, page, 110, || {
        let mut png = Cursor::new(Vec::new());
        render_page(path, page, 110).map_err(fail)?.write_to(&mut png, ImageFormat::Png).map_err(fail)?;
        Ok(Shown { url: data_url("image/png", png.get_ref()), full_width: None })
    })
}

/// A small picture of a PDF page, for the page strip.
pub fn pdf_thumb(path: &Path, page: usize) -> Reply<Arc<Shown>> {
    kept_shown(path, page, 24, || {
        let drawn = render_page(path, page, 24).map_err(fail)?;
        let mut jpeg = Cursor::new(Vec::new());
        drawn.thumbnail(140, 200).to_rgb8().write_to(&mut jpeg, ImageFormat::Jpeg).map_err(fail)?;
        Ok(Shown { url: data_url("image/jpeg", jpeg.get_ref()), full_width: None })
    })
}

/// A drawn PDF page as dots, to cut pieces from.
pub fn pdf_pixels(path: &Path, page: usize, dpi: u32) -> Reply<Arc<DynamicImage>> {
    match kept(path, page, dpi, || Ok(Kept::Page(Arc::new(render_page(path, page, dpi).map_err(fail)?))))? {
        Kept::Page(page) => Ok(page),
        Kept::Shown(_) => Err("the wrong picture was kept".into()),
    }
}

/// How much to shrink a picture of this size; 1 means not at all.
fn scale_for(width: u32, height: u32) -> f64 {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    (LONG_SIDE / w.max(h))
        .max((SHORT_SIDE / w.min(h)).min(1.0))
        .min((MOST_DOTS / (w * h)).sqrt())
        .min(1.0)
}

fn moves(bytes: &[u8], format: ImageFormat) -> bool {
    match format {
        ImageFormat::Gif => true,
        ImageFormat::WebP => WebPDecoder::new(Cursor::new(bytes)).is_ok_and(|d| d.has_animation()),
        ImageFormat::Png => PngDecoder::new(Cursor::new(bytes)).and_then(|d| d.is_apng()).unwrap_or(false),
        _ => false,
    }
}

fn as_it_is(bytes: &[u8], format: ImageFormat) -> Shown {
    Shown { url: data_url(format.to_mime_type(), bytes), full_width: None }
}

/// The file as it is when it is small enough, otherwise a fitted copy of it.
fn fit(bytes: Vec<u8>) -> Reply<Shown> {
    let format = image::guess_format(&bytes).map_err(fail)?;
    Ok(if bytes.len() > AS_IS_BYTES { fitted(&bytes, format) } else { as_it_is(&bytes, format) })
}

/// A smaller or better packed copy, or the file itself when no good copy can be made.
fn fitted(bytes: &[u8], format: ImageFormat) -> Shown {
    let scale = ImageReader::with_format(Cursor::new(bytes), format).into_dimensions().map(|(w, h)| scale_for(w, h));
    if let Ok(scale) = scale {
        if !moves(bytes, format) {
            let copy = repack(bytes, format, scale);
            platform::release_memory();
            // A copy of the same size that is no lighter is not worth having.
            if let Some((mime, data, width)) = copy.filter(|(_, data, _)| scale < 1.0 || data.len() < bytes.len()) {
                return Shown { url: data_url(mime, &data), full_width: Some(width) };
            }
        }
    }
    as_it_is(bytes, format)
}

/// Decodes, shrinks and packs a picture again, turned the way the window would have shown the file. Gives the
/// kind, the bytes and the real width; nothing when it cannot be done faithfully.
fn repack(bytes: &[u8], format: ImageFormat, scale: f64) -> Option<(&'static str, Vec<u8>, u32)> {
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    // The colour profile of a wide-colour photo has to go along, or its colours turn dull.
    let profile = decoder.icc_profile().ok().flatten();
    let space = profile.as_deref().and_then(|p| p.get(16..20));
    if space == Some(b"CMYK".as_slice()) {
        return None;
    }
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    // Measured after turning, as the window does.
    let (w, h) = (picture.width(), picture.height());
    let real_width = if turns_sideways(orientation) { h } else { w };
    if scale < 1.0 {
        let side = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
        // The quick way: looking closer loads the file itself anyway.
        picture = picture.thumbnail_exact(side(w), side(h));
    }
    picture.apply_orientation(orientation);

    let see_through = picture.color().has_alpha() && picture.to_rgba8().pixels().any(|p| p.0[3] < 255);
    let grey = !picture.color().has_color();
    let picture = match (see_through, grey) {
        (true, _) => DynamicImage::ImageRgba8(picture.into_rgba8()),
        (false, true) => DynamicImage::ImageLuma8(picture.into_luma8()),
        (false, false) => DynamicImage::ImageRgb8(picture.into_rgb8()),
    };
    let wanted: &[u8] = if grey && !see_through { b"GRAY" } else { b"RGB " };
    let profile = profile.filter(|p| p.get(16..20) == Some(wanted));

    let mut out = Vec::new();
    let mime = if see_through {
        let mut encoder = PngEncoder::new(&mut out);
        if let Some(profile) = profile {
            let _ = encoder.set_icc_profile(profile);
        }
        picture.write_with_encoder(encoder).ok()?;
        "image/png"
    } else {
        let mut encoder = JpegEncoder::new_with_quality(&mut out, QUALITY);
        if let Some(profile) = profile {
            let _ = encoder.set_icc_profile(profile);
        }
        picture.write_with_encoder(encoder).ok()?;
        "image/jpeg"
    };
    Some((mime, out, real_width))
}

fn turns_sideways(orientation: image::metadata::Orientation) -> bool {
    use image::metadata::Orientation::*;
    matches!(orientation, Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};

    fn packed(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// Detail that does not pack away, like a photo.
    fn photo(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            let noise = (x.wrapping_mul(7919) ^ y.wrapping_mul(104729)).wrapping_mul(2654435761) >> 27;
            image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 100 + noise as u8])
        }))
    }

    fn opened(shown: &Shown) -> (String, DynamicImage) {
        let (head, data) = shown.url.split_once(";base64,").unwrap();
        (head.trim_start_matches("data:").to_owned(), image::load_from_memory(&STANDARD.decode(data).unwrap()).unwrap())
    }

    fn copied(bytes: Vec<u8>) -> Shown {
        fitted(&bytes, image::guess_format(&bytes).unwrap())
    }

    #[test]
    fn only_a_file_over_the_limit_is_fitted_or_kept() {
        let path = std::env::temp_dir().join(format!("findling-limit-{}.bmp", std::process::id()));
        // A plain bitmap takes three bytes a dot, so its size in dots sets its size on disk.
        let show = |w: u32, h: u32| {
            std::fs::write(&path, packed(&DynamicImage::ImageRgb8(image::RgbImage::new(w, h)), ImageFormat::Bmp)).unwrap();
            let size = std::fs::metadata(&path).unwrap().len() as usize;
            let shown = picture(&path).unwrap();
            let kept = CACHE.lock().unwrap().entries.keys().any(|k| k.path == path && k.size as usize == size);
            (size > AS_IS_BYTES, shown.full_width, kept)
        };
        // Wider than a fitted picture would be, but light enough.
        assert_eq!(show(2700, 1000), (false, None, false));
        assert_eq!(show(3000, 1000), (true, Some(3000), true));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_large_photo_is_fitted() {
        let large = copied(packed(&photo(4000, 3000), ImageFormat::Jpeg));
        let (mime, seen) = opened(&large);
        assert_eq!((mime.as_str(), seen.width(), seen.height()), ("image/jpeg", 2400, 1800));
        assert_eq!(large.full_width, Some(4000));
    }

    #[test]
    fn long_screenshots_are_not_squashed() {
        assert_eq!(scale_for(1080, 12000), 1.0);
        assert_eq!(scale_for(1440, 3200), 1.0);
        // Very long ones still have a bound, and stay far wider than 2400 high would leave them.
        let s = scale_for(1080, 40000);
        assert!(1080.0 * s > 600.0 && 1080.0 * 40000.0 * s * s <= MOST_DOTS + 1.0);
    }

    #[test]
    fn a_turned_photo_looks_the_same_way_round_when_fitted() {
        let mut jpeg = packed(&photo(3000, 2000), ImageFormat::Jpeg);
        // An EXIF block that says: turn a quarter to the right to view.
        let exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut block = vec![0xff, 0xe1];
        block.extend((exif.len() as u16 + 2).to_be_bytes());
        block.extend(exif);
        jpeg.splice(2..2, block);
        let shown = copied(jpeg);
        let (_, seen) = opened(&shown);
        assert_eq!((seen.width(), seen.height()), (1600, 2400));
        assert_eq!(shown.full_width, Some(2000));
    }

    #[test]
    fn transparency_is_kept_and_a_broken_file_is_sent_as_it_is() {
        let clear = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(3000, 2000, image::Rgba([10, 20, 30, 40])));
        let (mime, seen) = opened(&copied(packed(&clear, ImageFormat::Png)));
        assert_eq!((mime.as_str(), seen.to_rgba8().get_pixel(5, 5).0[3]), ("image/png", 40));

        let mut cut = packed(&photo(4000, 3000), ImageFormat::Png);
        cut.truncate(cut.len() / 2);
        let shown = copied(cut.clone());
        assert_eq!(shown.url, data_url("image/png", &cut));
    }

    #[test]
    fn a_replaced_file_never_shows_the_old_picture() {
        let path = std::env::temp_dir().join(format!("findling-replaced-{}.bmp", std::process::id()));
        // A plain bitmap, so that every picture of one size makes a file of one size.
        // Large enough that a copy is made and kept.
        let save = |height: u32, shade: u8, modified: u64| {
            let flat = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2000, height, image::Rgb([shade; 3])));
            std::fs::write(&path, packed(&flat, ImageFormat::Bmp)).unwrap();
            let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(modified);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        };
        let seen = || {
            let shown = picture(&path).unwrap();
            assert!(shown.full_width.is_some());
            // Packing a flat grey again may be off by one.
            let shade = opened(&shown).1.to_rgb8().get_pixel(0, 0).0[0];
            (shade + 5) / 10 * 10
        };
        save(1500, 10, 1000);
        assert_eq!(seen(), 10);
        // Same size, changed later.
        save(1500, 20, 2000);
        assert_eq!(seen(), 20);
        // Another size with the old time, as an unpacked or copied file can have.
        save(1600, 30, 2000);
        assert_eq!(seen(), 30);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_oldest_leaves_first_when_the_cache_is_full() {
        let key = |page| Key { path: "a".into(), modified: None, size: 1, page, dpi: 0 };
        let item = || Kept::Shown(Arc::new(Shown { url: "x".repeat(30), full_width: None }));
        let mut cache = Cache::default();
        for page in 1..=3 {
            cache.put(key(page), item(), 100);
        }
        assert!(cache.get(&key(1)).is_some());
        cache.put(key(4), item(), 100);
        assert!(cache.get(&key(2)).is_none(), "the one used longest ago goes");
        assert!(cache.get(&key(1)).is_some() && cache.get(&key(4)).is_some());
        assert_eq!(cache.bytes, 90);
    }
}
