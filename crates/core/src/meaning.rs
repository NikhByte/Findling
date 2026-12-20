//! Meaning search: a typed word is also matched by words that mean something close to it.
//!
//! A small text model, run on this computer, turns every word of the index into a list of numbers.
//! Words with close meanings get close numbers, so "kettle" can find a file that only says "teapot".
//! The model never sees the network, and the files are never changed.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use ort::session::Session;
use ort::value::Tensor;
use rusqlite::{params, Connection};
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

/// Longest piece of text given to the model, in tokens. Single words need far fewer.
const MAX_TOKENS: usize = 64;
/// Words closer than this (cosine) are taken to mean the same kind of thing.
pub const MIN_SIMILARITY: f32 = 0.78;
/// At most this many stand-in words per typed word.
pub const MAX_SIMILAR: usize = 8;

/// Something that turns text into unit-length vectors of one fixed size.
pub trait Embedder: Send + Sync {
    /// Names the model, so an index made with another model is rebuilt.
    fn id(&self) -> String;
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pooling {
    /// The first token stands for the whole text (BGE models).
    First,
    /// The average of all tokens (MiniLM and similar).
    Average,
}

/// A sentence-embedding model in ONNX format, with its tokenizer.
pub struct Onnx {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
    names: Vec<String>,
    pooling: Pooling,
    id: String,
}

impl Onnx {
    /// `dir` holds `model.onnx` and `tokenizer.json`, and optionally `pooling.txt` ("average").
    pub fn load(dir: &Path) -> Result<Self> {
        let (model, tokens) = (dir.join("model.onnx"), dir.join("tokenizer.json"));
        if let Some(missing) = [&model, &tokens].into_iter().find(|p| !p.is_file()) {
            bail!("meaning model missing: {}", missing.display());
        }
        let mut tokenizer = Tokenizer::from_file(&tokens).map_err(|e| anyhow!("{e}"))?;
        tokenizer
            .with_truncation(Some(TruncationParams { max_length: MAX_TOKENS, ..Default::default() }))
            .map_err(|e| anyhow!("{e}"))?;
        tokenizer.with_padding(Some(PaddingParams::default()));

        // ONNX Runtime allows one environment per process, and the text recognition shares it.
        let environment = oar_ocr::core::inference::initialize_ort_environment()?;
        let ort = |e: ort::Error<_>| anyhow!("{e}");
        let mut builder = Session::builder(&environment).map_err(ort)?;
        builder = builder.with_intra_threads(2).map_err(|e| anyhow!("{e}"))?;
        let session = builder.commit_from_file(&model).map_err(ort)?;
        let names: Vec<String> = session.inputs().iter().map(|i| i.name().to_owned()).collect();
        if !names.iter().any(|n| n == "input_ids") {
            bail!("the meaning model has no input_ids input");
        }
        let pooling = match std::fs::read_to_string(dir.join("pooling.txt")).as_deref().map(str::trim) {
            Ok("average") => Pooling::Average,
            _ => Pooling::First,
        };
        let size = std::fs::metadata(&model)?.len();
        Ok(Self { session: Mutex::new(session), tokenizer, names, pooling, id: format!("onnx:{size}:{pooling:?}") })
    }
}

impl Embedder for Onnx {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let encoded = self.tokenizer.encode_batch(texts.to_vec(), true).map_err(|e| anyhow!("{e}"))?;
        let (rows, width) = (encoded.len(), encoded[0].get_ids().len());
        let flat = |pick: &dyn Fn(&tokenizers::Encoding) -> Vec<i64>| -> Vec<i64> {
            encoded.iter().flat_map(pick).collect()
        };
        let ids = flat(&|e| e.get_ids().iter().map(|&i| i64::from(i)).collect());
        let mask = flat(&|e| e.get_attention_mask().iter().map(|&i| i64::from(i)).collect());
        let kinds = flat(&|e| e.get_type_ids().iter().map(|&i| i64::from(i)).collect());

        let mut inputs: Vec<(&str, Tensor<i64>)> = Vec::new();
        for name in &self.names {
            let data = match name.as_str() {
                "input_ids" => ids.clone(),
                "attention_mask" => mask.clone(),
                "token_type_ids" => kinds.clone(),
                other => bail!("the meaning model wants an input this app does not know: {other}"),
            };
            inputs.push((name.as_str(), Tensor::from_array(([rows, width], data))?));
        }

        let mut session = self.session.lock().map_err(|_| anyhow!("the meaning model lock was poisoned"))?;
        let outputs = session.run(inputs)?;
        let array = outputs[0].try_extract_array::<f32>()?;
        let shape = array.shape().to_vec();
        let values: Vec<f32> = array.iter().copied().collect();

        let mut vectors = Vec::with_capacity(rows);
        match shape.as_slice() {
            // Already one vector per text.
            [_, size] => {
                for row in 0..rows {
                    vectors.push(values[row * size..(row + 1) * size].to_vec());
                }
            }
            [_, tokens, size] => {
                for row in 0..rows {
                    let at = |t: usize| &values[(row * tokens + t) * size..(row * tokens + t + 1) * size];
                    vectors.push(match self.pooling {
                        Pooling::First => at(0).to_vec(),
                        Pooling::Average => {
                            let live = (0..*tokens).filter(|&t| mask[row * width + t] == 1).collect::<Vec<_>>();
                            let mut sum = vec![0.0; *size];
                            for &t in &live {
                                sum.iter_mut().zip(at(t)).for_each(|(s, v)| *s += v);
                            }
                            sum.iter_mut().for_each(|s| *s /= live.len().max(1) as f32);
                            sum
                        }
                    });
                }
            }
            other => bail!("unexpected output shape from the meaning model: {other:?}"),
        }
        for vector in &mut vectors {
            normalise(vector);
        }
        Ok(vectors)
    }
}

fn normalise(vector: &mut [f32]) {
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length > 0.0 {
        vector.iter_mut().for_each(|v| *v /= length);
    }
}

/// Unit vectors keep every value within -1 to 1, so one byte each is plenty for comparing words.
pub fn quantise(vector: &[f32]) -> Vec<u8> {
    vector.iter().map(|v| (v * 127.0).round().clamp(-127.0, 127.0) as i8 as u8).collect()
}

fn cosine(a: &[f32], b: &[i8]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * f32::from(*y)).sum::<f32>() / 127.0
}

/// The model plus the word vectors held in memory, so a search does not read them from disk.
pub struct Meaning {
    embedder: Box<dyn Embedder>,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    /// How many word vectors the cache was built from.
    built_from: i64,
    size: usize,
    words: Vec<String>,
    vectors: Vec<i8>,
}

impl Meaning {
    pub fn new(embedder: Box<dyn Embedder>) -> Self {
        Self { embedder, cache: Mutex::default() }
    }

    pub fn load(dir: &Path) -> Result<Self> {
        Ok(Self::new(Box::new(Onnx::load(dir)?)))
    }

    /// Gives words that have no vector yet one, a batch at a time. Returns how many remain.
    /// An index built with another model is emptied first.
    pub fn embed_pending(&self, db: &Connection, batch: usize) -> Result<usize> {
        let id = self.embedder.id();
        let current: Option<String> =
            db.query_row("SELECT value FROM settings WHERE key = 'meaning_model'", [], |r| r.get(0)).ok();
        if current.as_deref() != Some(id.as_str()) {
            db.execute("DELETE FROM word_vecs", [])?;
            db.execute(
                "INSERT INTO settings (key, value) VALUES ('meaning_model', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [&id],
            )?;
        }
        let todo: Vec<String> = db
            .prepare(
                "SELECT word FROM vocab WHERE word NOT IN (SELECT word FROM word_vecs)
                 AND NOT word GLOB '*[^a-z]*' LIMIT ?1",
            )?
            .query_map([batch as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if !todo.is_empty() {
            let vectors = self.embedder.embed(&todo)?;
            let tx = db.unchecked_transaction()?;
            for (word, vector) in todo.iter().zip(&vectors) {
                tx.execute(
                    "INSERT OR REPLACE INTO word_vecs (word, vec) VALUES (?1, ?2)",
                    params![word, quantise(vector)],
                )?;
            }
            tx.commit()?;
        }
        self.pending(db)
    }

    /// Words still waiting for a vector.
    pub fn pending(&self, db: &Connection) -> Result<usize> {
        let sql = "SELECT count(*) FROM vocab WHERE word NOT IN (SELECT word FROM word_vecs)
                   AND NOT word GLOB '*[^a-z]*'";
        Ok(db.query_row(sql, [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// Words of the index whose meaning is close to `word`, closest first.
    /// Words that only extend or contain the typed one are left out; ordinary search finds those.
    pub fn similar(&self, db: &Connection, word: &str) -> Result<Vec<String>> {
        let mut cache = self.cache.lock().map_err(|_| anyhow!("the word cache lock was poisoned"))?;
        let stored: i64 = db.query_row("SELECT count(*) FROM word_vecs", [], |r| r.get(0))?;
        if stored == 0 {
            return Ok(Vec::new());
        }
        if cache.built_from != stored {
            let mut words = Vec::with_capacity(stored as usize);
            let mut vectors: Vec<i8> = Vec::new();
            let mut size = 0;
            let mut statement = db.prepare("SELECT word, vec FROM word_vecs")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let blob: Vec<u8> = row.get(1)?;
                if size == 0 {
                    size = blob.len();
                }
                if blob.len() != size {
                    continue;
                }
                words.push(row.get::<_, String>(0)?);
                vectors.extend(blob.into_iter().map(|b| b as i8));
            }
            *cache = Cache { built_from: stored, size, words, vectors };
        }
        if cache.size == 0 {
            return Ok(Vec::new());
        }
        let query = self.embedder.embed(&[word.to_owned()])?.pop().context("the model returned nothing")?;
        if query.len() != cache.size {
            bail!("the stored word vectors were made by another model");
        }
        let mut scored: Vec<(f32, &String)> = cache
            .words
            .iter()
            .zip(cache.vectors.chunks_exact(cache.size))
            .map(|(w, v)| (cosine(&query, v), w))
            .filter(|(score, w)| {
                *score >= MIN_SIMILARITY && w.as_str() != word && !w.contains(word) && !word.contains(w.as_str())
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(scored.into_iter().take(MAX_SIMILAR).map(|(_, w)| w.clone()).collect())
    }
}
