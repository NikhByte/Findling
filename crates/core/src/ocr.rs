//! Text recognition with the PaddleOCR models, run locally.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use image::RgbImage;
use oar_ocr::oarocr::{OAROCRBuilder, OAROCR};

use crate::extract::TextLine;

pub struct Ocr {
    engine: OAROCR,
}

thread_local! {
    /// Set by whoever gave this thread a file to read, to say the file has taken too long and the work should stop
    /// at the next safe point.
    static CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Ties a cancel flag to the current thread. Reading checks it between slices and pages.
pub fn set_cancel(flag: Option<Arc<AtomicBool>>) {
    CANCEL.with(|c| *c.borrow_mut() = flag);
}

/// True when the file being read on this thread has been given up on.
pub fn cancelled() -> bool {
    CANCEL.with(|c| c.borrow().as_ref().is_some_and(|f| f.load(Ordering::Relaxed)))
}

/// `FINDLING_MODELS` overrides where `det.onnx`, `rec.onnx` and `dict.txt` are read from.
pub fn models_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("FINDLING_MODELS") {
        return Ok(dir.into());
    }
    Ok(crate::data_dir()?.join("models"))
}

impl Ocr {
    pub fn load(dir: &Path) -> Result<Self> {
        let [det, rec, dict] = ["det.onnx", "rec.onnx", "dict.txt"].map(|n| dir.join(n));
        if let Some(missing) = [&det, &rec, &dict].iter().find(|p| !p.is_file()) {
            bail!("text recognition model missing: {}", missing.display());
        }
        let engine = OAROCRBuilder::new(det, rec, dict).build().map_err(|e| anyhow!("{e}"))?;
        Ok(Self { engine })
    }

    /// Lines of text with their position as fractions of the image size.
    ///
    /// The detector shrinks what it is given, which turns small text in a tall picture, such as
    /// a phone screenshot, into noise. So tall pictures are read in overlapping slices.
    pub fn read(&self, image: RgbImage) -> Result<Vec<TextLine>> {
        let (w, h) = (image.width(), image.height());
        if h * 2 <= w * 3 {
            return self.read_one(image);
        }
        let slice = w * 5 / 4;
        let overlap = slice * 15 / 100;
        let mut lines = Vec::new();
        let mut top = 0;
        loop {
            if cancelled() {
                bail!("reading took too long");
            }
            let bottom = (top + slice).min(h);
            let part = image::imageops::crop_imm(&image, 0, top, w, bottom - top).to_image();
            let first = top == 0;
            let last = bottom == h;
            // A line is kept from the slice where it lies clear of the cut.
            let (keep_from, keep_to) = (
                if first { 0.0 } else { top as f32 + overlap as f32 / 2.0 },
                if last { h as f32 } else { bottom as f32 - overlap as f32 / 2.0 },
            );
            for line in self.read_one(part)? {
                let y0 = top as f32 + line.y0 * (bottom - top) as f32;
                let y1 = top as f32 + line.y1 * (bottom - top) as f32;
                let middle = (y0 + y1) / 2.0;
                if middle >= keep_from && middle < keep_to {
                    lines.push(TextLine { y0: y0 / h as f32, y1: y1 / h as f32, ..line });
                }
            }
            if last {
                break;
            }
            top = bottom - overlap;
        }
        Ok(lines)
    }

    fn read_one(&self, image: RgbImage) -> Result<Vec<TextLine>> {
        let (width, height) = (image.width() as f32, image.height() as f32);
        let results = self.engine.predict(vec![image]).map_err(|e| anyhow!("{e}"))?;
        let Some(result) = results.first() else {
            return Ok(Vec::new());
        };
        Ok(result
            .text_regions
            .iter()
            .filter_map(|region| {
                let text = region.text.as_ref()?.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                let b = &region.bounding_box;
                Some(TextLine {
                    text,
                    x0: b.x_min() / width,
                    y0: b.y_min() / height,
                    x1: b.x_max() / width,
                    y1: b.y_max() / height,
                })
            })
            .collect())
    }
}
