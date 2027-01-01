//! Picture search: type "red car" and find photos and screenshots that look like it, even when
//! they contain no text. A CLIP model, run on this computer, puts pictures and words in one space.
//!
//! The model never sees the network. Each picture is turned into a short list of numbers once,
//! in the background; a search turns the typed words into numbers and compares.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use image::DynamicImage;
use ort::session::Session;
use ort::value::Tensor;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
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
/// Which parts of a picture its vector stands for. Stored vectors that saw less are made again.
const VIEW: &str = "2";
/// The most squares a tall or wide picture is looked at in.
const MAX_LOOKS: u32 = 5;

/// Whether the middle square would miss a good part of a picture of this size.
fn is_long(width: u32, height: u32) -> bool {
    u64::from(width.max(height)) * 5 > u64::from(width.min(height)) * 8
}

/// Overlapping parts of a tall or wide picture, from one end to the other. Each is square, except in a very long
/// picture, where they are stretched so that together they still cover all of it.
fn looks(image: &DynamicImage) -> Vec<DynamicImage> {
    let (w, h) = (image.width(), image.height());
    let (long, short) = (w.max(h), w.min(h).max(1));
    let side = short.max(long.div_ceil(MAX_LOOKS));
    let count = (((long - side) as f32 / (side as f32 * 0.75)).ceil() as u32 + 1).clamp(2, MAX_LOOKS);
    (0..count)
        .map(|i| {
            let at = ((u64::from(long - side) * u64::from(i)) / u64::from(count - 1)) as u32;
            let part = if h > w { image.crop_imm(0, at, short, side) } else { image.crop_imm(at, 0, side, short) };
            if side == short {
                part
            } else {
                part.resize_exact(short, short, image::imageops::FilterType::Triangle)
            }
        })
        .collect()
}

/// Scales a vector to length 1.
fn unit(mut vector: Vec<f32>) -> Vec<f32> {
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length > 0.0 {
        vector.iter_mut().for_each(|v| *v /= length);
    }
    vector
}

/// The average of the vectors, each weighted by the square of how far it is from the plain average.
fn blend(parts: &[Vec<f32>]) -> Vec<f32> {
    let average = |weights: &[f32]| {
        let mut sum = vec![0.0; parts.first().map_or(0, Vec::len)];
        for (part, weight) in parts.iter().zip(weights) {
            sum.iter_mut().zip(part).for_each(|(s, v)| *s += v * weight);
        }
        unit(sum)
    };
    let plain = average(&vec![1.0; parts.len()]);
    let weights: Vec<f32> = parts
        .iter()
        .map(|part| (1.0 - part.iter().zip(&plain).map(|(a, b)| a * b).sum::<f32>()).max(1e-4).powi(2))
        .collect();
    average(&weights)
}

/// Leaves tall and wide pictures without a vector, once, so they are looked at again. Their shape is read from the
/// stored thumbnail, so no file is opened.
fn forget_part_views(db: &Connection) -> Result<()> {
    let done = |db: &Connection| db.prepare("SELECT 1 FROM settings WHERE key = 'picture_view' AND value = ?1")?.exists([VIEW]);
    if done(db)? {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let mut long = Vec::new();
    {
        let mut statement = tx.prepare(
            "SELECT files.id, files.thumb FROM image_vecs JOIN files ON files.id = image_vecs.id WHERE files.thumb IS NOT NULL",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let thumb: Vec<u8> = row.get(1)?;
            let size = image::ImageReader::new(Cursor::new(thumb)).with_guessed_format()?.into_dimensions();
            if size.is_ok_and(|(w, h)| is_long(w, h)) {
                long.push(row.get::<_, i64>(0)?);
            }
        }
    }
    for id in long {
        tx.execute("DELETE FROM image_vecs WHERE id = ?1", [id])?;
    }
    tx.execute(
        "INSERT INTO settings (key, value) VALUES ('picture_view', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [VIEW],
    )?;
    tx.commit()?;
    Ok(())
}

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
        Ok(unit(array.iter().copied().collect()))
    }

    /// One vector for the whole picture. A tall or wide one is looked at in parts, and the parts that differ most
    /// from the rest count most, so a subject in one of them is not watered down by plain or repeating parts.
    pub fn embed_image(&self, image: &DynamicImage) -> Result<Vec<f32>> {
        if !is_long(image.width(), image.height()) {
            return self.embed_square(image);
        }
        let parts = looks(image).iter().map(|part| self.embed_square(part)).collect::<Result<Vec<_>>>()?;
        Ok(blend(&parts))
    }

    /// The vector of the middle square of a picture.
    fn embed_square(&self, image: &DynamicImage) -> Result<Vec<f32>> {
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
        forget_part_views(db)?;
        let todo: Vec<(i64, String)> = db
            .prepare("SELECT id, path FROM files WHERE kind = 'image' AND failed = 0 AND partial != 2 AND id NOT IN (SELECT id FROM image_vecs) LIMIT ?1")?
            .query_map([batch as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path) in todo {
            self.embed_file(db, id, &path)?;
        }
        self.pending(db)
    }

    /// Gives one picture its vector, without looking for others that wait.
    pub(crate) fn embed_file(&self, db: &Connection, id: i64, path: &str) -> Result<()> {
        let vector = image::ImageReader::open(path)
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
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Index, Scope};
    use std::sync::Arc;

    /// An index with the stand-in model, which sees only average colour, holding one picture file.
    fn with_picture(width: u32, height: u32, colour: impl Fn(u32, u32) -> [u8; 3]) -> (tempfile::TempDir, Index) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.png");
        let image = image::RgbImage::from_fn(width, height, |x, y| image::Rgb(colour(x, y)));
        image.save(&path).unwrap();
        let mut thumb = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image).thumbnail(120, 120).write_to(&mut thumb, image::ImageFormat::Jpeg).unwrap();
        let mut index = Index::open(&tmp.path().join("db/index.db")).unwrap();
        index
            .db
            .execute(
                "INSERT INTO files (id, path, kind, mtime, size, failed, pages, thumb) VALUES (1, ?1, 'image', 0, 0, 0, '[]', ?2)",
                params![path.to_string_lossy(), thumb.into_inner()],
            )
            .unwrap();
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pictures");
        index.set_clip(Some(Arc::new(Clip::load(&model).unwrap())));
        (tmp, index)
    }

    #[test]
    fn a_subject_at_the_end_of_a_tall_or_wide_picture_is_seen() {
        let (red, blue) = ([220, 20, 20], [20, 20, 220]);
        for (width, height) in [(100, 300), (300, 100), (60, 420)] {
            let end = width.min(height);
            let (_tmp, index) = with_picture(width, height, |x, y| if x.max(y) < end { red } else { blue });
            assert_eq!(index.embed_pictures(8).unwrap(), 0);
            assert_eq!(index.pictures("red", &Scope::default()).unwrap().len(), 1, "{width}x{height}");
        }
    }

    #[test]
    fn looks_cover_the_whole_picture_and_ordinary_shapes_stay_as_they_were() {
        assert!(!is_long(4000, 3000) && !is_long(3000, 2000) && !is_long(1600, 1000) && is_long(1920, 1080) && is_long(1080, 2400));
        for (width, height, count) in [(200, 444, 3), (1920, 1080, 3), (100, 5000, 5)] {
            let found = looks(&DynamicImage::new_rgb8(width, height));
            assert_eq!(found.len(), count, "{width}x{height}");
            assert!(found.iter().all(|part| part.width() == part.height()), "{width}x{height}");
        }
    }

    #[test]
    fn only_tall_and_wide_pictures_are_looked_at_again_and_only_once() {
        for (width, height, again) in [(400, 300, 0), (1080, 2400, 1)] {
            let (_tmp, index) = with_picture(width, height, |_, _| [20, 200, 20]);
            assert_eq!(index.embed_pictures(8).unwrap(), 0);
            // As an index made before would be.
            index.db.execute("DELETE FROM settings WHERE key = 'picture_view'", []).unwrap();
            assert_eq!(index.embed_pictures(0).unwrap(), again, "{width}x{height}");
            assert_eq!(index.embed_pictures(8).unwrap(), 0);
            assert_eq!(index.embed_pictures(0).unwrap(), 0);
        }
    }
}
