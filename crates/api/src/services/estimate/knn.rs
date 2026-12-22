//! The pay of the training ads whose titles are closest to a job's, as features of the pay model (werkright-model
//! `heads.paymodel`, knn features). The release ships every training title as a unit vector reduced to `dims` by its
//! own PCA, with its log yearly pay in euros and its country.

use anyhow::{Context, Result, bail};
use half::f16;
use half::slice::HalfFloatSliceExt;
use serde_json::Value;
use std::path::Path;

/// The feature names the release lists among its numerics, in this order.
pub const FEATURES: [&str; 5] = ["knn20", "knn5", "knn_w", "knn_top", "knn_country"];

pub struct Knn {
    dims: usize,
    k: usize,
    k_small: usize,
    scale: f32,
    min_country_rows: usize,
    vectors: Vec<f16>,
    y: Vec<f32>,
    country: Vec<u8>,
    countries: Vec<String>,
    /// Reference rows per country, for the minimum the country median needs.
    country_rows: Vec<usize>,
    /// Input dims x `dims`, so a projected vector is (x - mean) times this.
    projection: Vec<f32>,
    mean: Vec<f32>,
}

pub fn floats(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
    Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// The lower of the two middle values for an even count, as torch.median gives it in training.
fn median(values: &mut [f32]) -> f32 {
    values.sort_by(f32::total_cmp);
    values[(values.len() - 1) / 2]
}

impl Knn {
    /// The release's reference set, none when it has none (releases before 2026-12-21).
    pub fn load(dir: &Path, meta: &Value, input_dims: usize) -> Result<Option<Self>> {
        let Some(spec) = meta.get("knn").filter(|v| v.is_object()) else { return Ok(None) };
        let int = |key: &str| spec[key].as_u64().map(|v| v as usize).with_context(|| format!("meta knn.{key}"));
        let (dims, rows) = (int("dims")?, int("rows")?);
        let bytes = std::fs::read(dir.join("knn_vectors.f16")).context("knn_vectors.f16")?;
        let vectors: Vec<f16> = bytes.chunks_exact(2).map(|b| f16::from_le_bytes([b[0], b[1]])).collect();
        let y = floats(&dir.join("knn_y.f32"))?;
        let country = std::fs::read(dir.join("knn_country.u8")).context("knn_country.u8")?;
        let projection = floats(&dir.join("knn_projection.f32"))?;
        let mean = floats(&dir.join("knn_mean.f32"))?;
        let countries: Vec<String> = serde_json::from_value(spec["countries"].clone()).context("meta knn.countries")?;
        if vectors.len() != rows * dims || y.len() != rows || country.len() != rows || projection.len() != input_dims * dims || mean.len() != input_dims {
            bail!("knn files do not match {rows} rows of {dims} dims from {input_dims} input dims");
        }
        let mut country_rows = vec![0usize; countries.len()];
        for c in &country {
            *country_rows.get_mut(*c as usize).context("knn country index")? += 1;
        }
        Ok(Some(Self {
            dims,
            k: int("k")?,
            k_small: int("k_small")?,
            scale: spec["softmax_scale"].as_f64().context("meta knn.softmax_scale")? as f32,
            min_country_rows: int("min_country_rows")?,
            vectors,
            y,
            country,
            countries,
            country_rows,
            projection,
            mean,
        }))
    }

    /// A title vector projected and made unit length again.
    fn project(&self, emb: &[f32]) -> Vec<f32> {
        let mut out = vec![0f32; self.dims];
        for (i, (x, m)) in emb.iter().zip(&self.mean).enumerate() {
            let centered = x - m;
            for (o, p) in out.iter_mut().zip(&self.projection[i * self.dims..(i + 1) * self.dims]) {
                *o += centered * p;
            }
        }
        let norm = out.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            out.iter_mut().for_each(|v| *v /= norm);
        }
        out
    }

    /// The features in `FEATURES` order for a job's title vector and country. NaN where a feature has no value.
    pub fn features(&self, emb: &[f32], country: &str) -> [f64; 5] {
        const BLOCK: usize = 512;
        let query = self.project(emb);
        let own = self.countries.iter().position(|c| c == country).filter(|i| self.country_rows[*i] >= self.min_country_rows);
        // The best k overall and within the job's country, kept sorted by similarity, ties to the lower row.
        let (mut all, mut local): (Vec<(f32, usize)>, Vec<(f32, usize)>) = (Vec::with_capacity(self.k + 1), Vec::with_capacity(self.k + 1));
        let keep = |best: &mut Vec<(f32, usize)>, sim: f32, row: usize, k: usize| {
            if best.len() == k && sim <= best[k - 1].0 {
                return;
            }
            let at = best.partition_point(|(s, _)| *s >= sim);
            best.insert(at, (sim, row));
            best.truncate(k);
        };
        let mut buffer = vec![0f32; BLOCK * self.dims];
        for (b, chunk) in self.vectors.chunks(BLOCK * self.dims).enumerate() {
            let block = &mut buffer[..chunk.len()];
            chunk.convert_to_f32_slice(block);
            for (i, v) in block.chunks_exact(self.dims).enumerate() {
                let row = b * BLOCK + i;
                let sim = super::dot(v, &query);
                keep(&mut all, sim, row, self.k);
                if own.is_some_and(|c| self.country[row] as usize == c) {
                    keep(&mut local, sim, row, self.k);
                }
            }
        }
        let pay = |best: &[(f32, usize)], n: usize| -> f64 {
            let mut ys: Vec<f32> = best.iter().take(n).map(|(_, r)| self.y[*r]).collect();
            if ys.is_empty() { f64::NAN } else { median(&mut ys) as f64 }
        };
        let top = all.first().map_or(f32::NAN, |(s, _)| *s);
        let weights: Vec<f32> = all.iter().map(|(s, _)| (self.scale * (s - top)).exp()).collect();
        let total: f32 = weights.iter().sum();
        let weighted = all.iter().zip(&weights).map(|((_, r), w)| self.y[*r] * w).sum::<f32>() / total;
        [pay(&all, self.k), pay(&all, self.k_small), weighted as f64, top as f64, if own.is_some() { pay(&local, self.k) } else { f64::NAN }]
    }
}
