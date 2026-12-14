//! Text recognition with the PaddleOCR models, run locally.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use image::RgbImage;
use oar_ocr::oarocr::{OAROCRBuilder, OAROCR};

use crate::extract::TextLine;

pub struct Ocr {
    engine: OAROCR,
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
    pub fn read(&self, image: RgbImage) -> Result<Vec<TextLine>> {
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
