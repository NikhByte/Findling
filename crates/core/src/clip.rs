//! Picture search: type "red car" and find photos and screenshots that look like it, even when
//! they contain no text. A CLIP model, run on this computer, puts pictures and words in one space.
//!
//! The model never sees the network. Each picture is turned into a short list of numbers once,
//! in the background; a search turns the typed words into numbers and compares.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use image::DynamicImage;
use ort::session::Session;
use ort::value::Tensor;
use rusqlite::{params, Connection};
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

const SIDE: usize = 224;
const MEAN: [f32; 3] = [0.481_454_66, 0.457_827_5, 0.408_210_73];
const STD: [f32; 3] = [0.268_629_54, 0.261_302_6, 0.275_777_1];
/// CLIP scores are small numbers. Measured on 64 real screenshots with this model: a word that no picture
/// shows (alligator, red car, whiteboard) tops out at 0.21 to 0.23, while a real match (dog) reaches 0.26 to 0.28.
/// A picture needs at least this much, and must be near the best one for the same words.
pub const MIN_SCORE: f32 = 0.26;
pub const NEAR_BEST: f32 = 0.04;
/// The score that counts as a very good match, for the label.
pub const GOOD_SCORE: f32 = 0.33;

fn session(path: &Path) -> Result<Session> {
    // ONNX Runtime allows one environment per process, and the other models share it.
    let environment = oar_ocr::core::inference::initialize_ort_environment()?;
    let mut builder = Session::builder(&environment).map_err(|e| anyhow!("{e}"))?;
    builder = builder.with_intra_threads(2).map_err(|e| anyhow!("{e}"))?;
    builder.commit_from_file(path).map_err(|e| anyhow!("{e}"))
}

pub struct Clip {
    vision: Mutex<Session>,
    text: Mutex<Session>,
    tokenizer: Tokenizer,
    text_inputs: Vec<String>,
    id: String,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    /// How many vectors there were, and the count of changes to them so far.
    built_from: (i64, i64),
    size: usize,
    ids: Vec<i64>,
    vectors: Vec<i8>,
}

impl Clip {
    /// `dir` holds `vision.onnx`, `text.onnx` and `tokenizer.json`.
    pub fn load(dir: &Path) -> Result<Self> {
        let [vision, text, tokens] = ["vision.onnx", "text.onnx", "tokenizer.json"].map(|n| dir.join(n));
        if let Some(missing) = [&vision, &text, &tokens].into_iter().find(|p| !p.is_file()) {
            bail!("picture model missing: {}", missing.display());
        }
        let mut tokenizer = Tokenizer::from_file(&tokens).map_err(|e| anyhow!("{e}"))?;
        tokenizer
            .with_truncation(Some(TruncationParams { max_length: 77, ..Default::default() }))
            .map_err(|e| anyhow!("{e}"))?;
        tokenizer.with_padding(Some(PaddingParams::default()));
        let (vision_session, text_session) = (session(&vision)?, session(&text)?);
        let text_inputs: Vec<String> = text_session.inputs().iter().map(|i| i.name().to_owned()).collect();
        if !text_inputs.iter().any(|n| n == "input_ids") {
            bail!("the picture text model has no input_ids input");
        }
        let size = std::fs::metadata(&vision)?.len() + std::fs::metadata(&text)?.len();
        Ok(Self {
            vision: Mutex::new(vision_session),
            text: Mutex::new(text_session),
            tokenizer,
            text_inputs,
            id: format!("clip:{size}"),
            cache: Mutex::default(),
        })
    }

    /// The picture, scaled so its short side is 224, cropped to the middle and normalised.
    fn pixels(image: &DynamicImage) -> Vec<f32> {
        let (w, h) = (image.width() as f32, image.height() as f32);
        let scale = SIDE as f32 / w.min(h);
        let resized = image.resize_exact(
            ((w * scale).round() as u32).max(SIDE as u32),
            ((h * scale).round() as u32).max(SIDE as u32),
            image::imageops::FilterType::CatmullRom,
        );
        let rgb = resized.to_rgb8();
        let (left, top) = ((rgb.width() as usize - SIDE) / 2, (rgb.height() as usize - SIDE) / 2);
        let mut out = vec![0.0; 3 * SIDE * SIDE];
        for y in 0..SIDE {
            for x in 0..SIDE {
                let pixel = rgb.get_pixel((left + x) as u32, (top + y) as u32);
                for c in 0..3 {
                    out[c * SIDE * SIDE + y * SIDE + x] = (f32::from(pixel[c]) / 255.0 - MEAN[c]) / STD[c];
                }
            }
        }
        out
    }

    fn run(session: &Mutex<Session>, inputs: Vec<(&str, ort::value::DynTensor)>) -> Result<Vec<f32>> {
        let mut session = session.lock().map_err(|_| anyhow!("the picture model lock was poisoned"))?;
        let outputs = session.run(inputs).map_err(|e| anyhow!("{e}"))?;
        let array = outputs[0].try_extract_array::<f32>().map_err(|e| anyhow!("{e}"))?;
        let mut vector: Vec<f32> = array.iter().copied().collect();
        let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        if length > 0.0 {
            vector.iter_mut().for_each(|v| *v /= length);
        }
        Ok(vector)
    }

    pub fn embed_image(&self, image: &DynamicImage) -> Result<Vec<f32>> {
        let tensor = Tensor::from_array(([1usize, 3, SIDE, SIDE], Self::pixels(image))).map_err(|e| anyhow!("{e}"))?;
        Self::run(&self.vision, vec![("pixel_values", tensor.upcast())])
    }

    pub fn embed_text(&self, text: &str) -> Result<Vec<f32>> {
        let encoded = self.tokenizer.encode(text.to_owned(), true).map_err(|e| anyhow!("{e}"))?;
        let width = encoded.get_ids().len();
        let ids: Vec<i64> = encoded.get_ids().iter().map(|&i| i64::from(i)).collect();
        let mask: Vec<i64> = encoded.get_attention_mask().iter().map(|&i| i64::from(i)).collect();
        let mut inputs: Vec<(&str, ort::value::DynTensor)> = Vec::new();
        for name in &self.text_inputs {
            let data = match name.as_str() {
                "input_ids" => ids.clone(),
                "attention_mask" => mask.clone(),
                other => bail!("the picture text model wants an input this app does not know: {other}"),
            };
            inputs.push((name.as_str(), Tensor::from_array(([1usize, width], data)).map_err(|e| anyhow!("{e}"))?.upcast()));
        }
        Self::run(&self.text, inputs)
    }

    /// Gives pictures that have no vector yet one, a few at a time. Returns how many remain.
    /// An index built with another model is emptied first. A picture that cannot be read gets an
    /// empty vector, so it is not tried again.
    pub fn embed_pending(&self, db: &Connection, batch: usize) -> Result<usize> {
        let current: Option<String> =
            db.query_row("SELECT value FROM settings WHERE key = 'picture_model'", [], |r| r.get(0)).ok();
        if current.as_deref() != Some(self.id.as_str()) {
            db.execute("DELETE FROM image_vecs", [])?;
            db.execute(
                "INSERT INTO settings (key, value) VALUES ('picture_model', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [&self.id],
            )?;
        }
        let todo: Vec<(i64, String)> = db
            .prepare("SELECT id, path FROM files WHERE kind = 'image' AND failed = 0 AND partial != 2 AND id NOT IN (SELECT id FROM image_vecs) LIMIT ?1")?
            .query_map([batch as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path) in todo {
            let vector = image::ImageReader::open(&path)
                .and_then(|r| r.with_guessed_format())
                .ok()
                .and_then(|r| r.decode().ok())
                .map(crate::extract::fit_for_reading)
                .and_then(|image| self.embed_image(&image).ok())
                .map(|v| crate::meaning::quantise(&v))
                .unwrap_or_default();
            // Only while the file is still there: it may have been removed meanwhile, and its number given away.
            db.execute(
                "INSERT OR REPLACE INTO image_vecs (id, vec) SELECT id, ?2 FROM files WHERE id = ?1 AND path = ?3",
                params![id, vector, path],
            )?;
        }
        self.pending(db)
    }

    pub fn pending(&self, db: &Connection) -> Result<usize> {
        let sql = "SELECT count(*) FROM files WHERE kind = 'image' AND failed = 0 AND partial != 2 AND id NOT IN (SELECT id FROM image_vecs)";
        Ok(db.query_row(sql, [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Pictures that look like the words, best first, with their scores. The best score is
    /// always included if it clears the floor, and others must be close to it.
    /// Every stored picture with its score for the words, best first, before any cut-off.
    pub fn look_like_all(&self, db: &Connection, words: &str) -> Result<Vec<(i64, f32)>> {
        let mut cache = self.cache.lock().map_err(|_| anyhow!("the picture cache lock was poisoned"))?;
        let stored: (i64, i64) =
            db.query_row(
                "SELECT count(*), (SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'picture_revision') FROM image_vecs",
                [],
                |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
            )?;
        if stored.0 == 0 {
            return Ok(Vec::new());
        }
        if cache.built_from != stored {
            let (mut ids, mut vectors, mut size) = (Vec::new(), Vec::<i8>::new(), 0);
            let mut statement = db.prepare("SELECT id, vec FROM image_vecs WHERE length(vec) > 0")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let blob: Vec<u8> = row.get(1)?;
                if size == 0 {
                    size = blob.len();
                }
                if blob.len() == size {
                    ids.push(row.get::<_, i64>(0)?);
                    vectors.extend(blob.into_iter().map(|b| b as i8));
                }
            }
            *cache = Cache { built_from: stored, size, ids, vectors };
        }
        if cache.size == 0 {
            return Ok(Vec::new());
        }
        let query = self.embed_text(words).context("could not read the words")?;
        if query.len() != cache.size {
            bail!("the stored picture vectors were made by another model");
        }
        let mut scored: Vec<(i64, f32)> = cache
            .ids
            .iter()
            .zip(cache.vectors.chunks_exact(cache.size))
            .map(|(id, v)| (*id, query.iter().zip(v).map(|(x, y)| x * f32::from(*y)).sum::<f32>() / 127.0))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        Ok(scored)
    }

    /// Pictures that really look like the words: above the floor and near the best one.
    /// `within` limits it to some files, so the best of those sets the bar and not a better one elsewhere.
    pub fn look_like(&self, db: &Connection, words: &str, within: Option<&HashSet<i64>>) -> Result<Vec<(i64, f32)>> {
        let mut scored = self.look_like_all(db, words)?;
        scored.retain(|(id, _)| within.is_none_or(|ids| ids.contains(id)));
        let best = scored.first().map_or(0.0, |s| s.1);
        scored.retain(|(_, s)| *s >= MIN_SCORE && *s >= best - NEAR_BEST);
        Ok(scored)
    }
}
