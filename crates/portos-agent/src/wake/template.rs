//! The enrolled wake word: a template matcher in pure Rust.
//!
//! Enrolment turns a few recordings of the wake word into templates: MFCC
//! frames (25 ms windows every 10 ms, 26 mel filters, 13 coefficients,
//! mean-normalized) of each recording with its leading and trailing silence
//! trimmed. Detection keeps the last couple of seconds of the same features
//! and, every three frames (90 ms), aligns the most recent stretch against
//! each template with dynamic time warping (DTW). The best alignment's cost
//! maps to a similarity from 0 to 1; at `wake_threshold` or above it wakes,
//! then stays quiet for 1.5 s.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use portos_jsonrpc::{RpcError, error_codes};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::{Deserialize, Serialize};

use super::{Detector, FRAME, SAMPLE_RATE, wav};
use crate::settings::{invalid_config, typed};

/// MFCC coefficients a feature frame.
pub const COEFFS: usize = 13;
/// The model file's format version.
pub const MODEL_VERSION: u32 = 1;

/// The analysis window: 25 ms.
const WIN: usize = 400;
/// The hop between feature frames: 10 ms.
const HOP: usize = 160;
const NFFT: usize = 512;
const MELS: usize = 26;
const PRE_EMPHASIS: f32 = 0.97;
/// An enrolled word is 0.25 s to 3 s long once trimmed.
const MIN_HOPS: usize = 25;
const MAX_HOPS: usize = 300;
/// A recording whose loudest 25 ms is quieter than this (RMS, of full
/// scale; about -46 dBFS) is silence. Live audio this quiet is not scored.
const SPEECH_RMS: f32 = 0.005;
/// Feature frames of silence kept around a trimmed recording.
const MARGIN: usize = 2;
/// Score every this many audio frames (90 ms).
const EVAL_EVERY: u32 = 3;
/// Audio frames after a wake before the next can fire: 1.5 s.
const REFRACTORY: u32 = 50;
/// The live stretches compared with a template, as a share of its length:
/// the word said a little faster or slower.
const SCALES: [f32; 3] = [0.8, 1.0, 1.25];
/// DTW may stray this share of the template's length from the diagonal.
const BAND: f32 = 0.3;
/// The average cosine distance along an alignment at which similarity
/// reaches 0 (identical frames have distance 0).
const ZERO_SIMILARITY_COST: f32 = 0.6;

type Coeffs = [f32; COEFFS];

/// An enrolled wake word (`portos agent wake-enroll`), saved as JSON.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Model {
    pub version: u32,
    /// The audio rate the features were computed at.
    pub sample_rate: u32,
    /// One template for each recording: its feature frames, 10 ms apart,
    /// mean-normalized.
    pub templates: Vec<Vec<Coeffs>>,
}

fn enroll_invalid(message: impl Into<String>) -> RpcError {
    typed(error_codes::INVALID_CONFIG, "WAKE_ENROLL_INVALID", message)
}

fn model_invalid(message: impl Into<String>) -> RpcError {
    invalid_config("WAKE_MODEL_INVALID", message)
}

/// Learns the wake word from recordings of it (16 kHz or any rate WAV; a
/// few, said the way it will be said, work best).
pub fn enroll(wavs: &[PathBuf]) -> Result<Model, RpcError> {
    if wavs.is_empty() {
        return Err(enroll_invalid("enrolling a wake word needs at least one recording"));
    }
    let mut mfcc = Mfcc::new();
    let mut templates = Vec::with_capacity(wavs.len());
    for path in wavs {
        let samples = wav::read(path).map_err(|e| enroll_invalid(format!("cannot read {}: {e}", path.display())))?;
        let hops = mfcc.features(&samples);
        let word = trim(&hops).map_err(|why| enroll_invalid(format!("{}: {why}", path.display())))?;
        templates.push(normalize(word));
    }
    Ok(Model { version: MODEL_VERSION, sample_rate: SAMPLE_RATE, templates })
}

/// The recording with its leading and trailing silence cut, by energy.
fn trim(hops: &[Hop]) -> Result<&[Hop], String> {
    let peak = hops.iter().map(|h| h.rms).fold(0.0f32, f32::max);
    if peak < SPEECH_RMS {
        return Err("the recording is silent".to_owned());
    }
    // The quietest tenth of the recording is its noise floor.
    let mut levels: Vec<f32> = hops.iter().map(|h| h.rms).collect();
    levels.sort_by(f32::total_cmp);
    let floor = levels[levels.len() / 10];
    let threshold = (floor * 3.0).max(peak * 0.05).min(peak * 0.3);
    let first = hops.iter().position(|h| h.rms >= threshold).unwrap_or(0);
    let last = hops.iter().rposition(|h| h.rms >= threshold).unwrap_or(0);
    let (start, end) = (first.saturating_sub(MARGIN), (last + 1 + MARGIN).min(hops.len()));
    let word = &hops[start..end];
    if word.len() < MIN_HOPS {
        return Err(format!("the word is too short ({} ms; at least {} ms)", word.len() * 10, MIN_HOPS * 10));
    }
    if word.len() > MAX_HOPS {
        return Err(format!("the word is too long ({} ms; at most {} ms): record just the wake word", word.len() * 10, MAX_HOPS * 10));
    }
    Ok(word)
}

impl Model {
    pub fn load(path: &Path) -> Result<Model, RpcError> {
        let text = std::fs::read_to_string(path).map_err(|e| model_invalid(format!("cannot read wake_model {}: {e}", path.display())))?;
        let model: Model = serde_json::from_str(&text)
            .map_err(|e| model_invalid(format!("wake_model {} is not a wake word model: {e}", path.display())))?;
        model.check().map_err(|why| model_invalid(format!("wake_model {}: {why}", path.display())))?;
        Ok(model)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }

    fn check(&self) -> Result<(), String> {
        if self.version != MODEL_VERSION {
            return Err(format!("format version {} is not {MODEL_VERSION}; enroll the wake word again", self.version));
        }
        if self.sample_rate != SAMPLE_RATE {
            return Err(format!("sample rate {} is not {SAMPLE_RATE}", self.sample_rate));
        }
        if self.templates.is_empty() {
            return Err("it has no templates".to_owned());
        }
        for t in &self.templates {
            if !(MIN_HOPS..=MAX_HOPS).contains(&t.len()) {
                return Err(format!("a template has {} frames (expected {MIN_HOPS} to {MAX_HOPS})", t.len()));
            }
            if t.iter().flatten().any(|v| !v.is_finite()) {
                return Err("a template has a value that is not a number".to_owned());
            }
        }
        Ok(())
    }
}

/// One feature frame: its coefficients and the window's RMS (of full scale).
#[derive(Clone, Copy)]
struct Hop {
    c: Coeffs,
    rms: f32,
}

/// The MFCC front end.
struct Mfcc {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// Each mel filter: its first FFT bin and weights from there.
    filters: Vec<(usize, Vec<f32>)>,
    /// DCT-II rows (orthonormal), `COEFFS` x `MELS`.
    dct: Vec<[f32; MELS]>,
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

fn mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn hz(mel: f32) -> f32 {
    700.0 * (10f32.powf(mel / 2595.0) - 1.0)
}

#[allow(clippy::cast_precision_loss)] // small indices and sizes
impl Mfcc {
    fn new() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(NFFT);
        let window = (0..WIN).map(|n| 0.54 - 0.46 * (std::f32::consts::TAU * n as f32 / (WIN - 1) as f32).cos()).collect();
        let bin_hz = SAMPLE_RATE as f32 / NFFT as f32;
        let (lo, hi) = (mel(20.0), mel(SAMPLE_RATE as f32 / 2.0));
        let edges: Vec<f32> = (0..MELS + 2).map(|i| hz(lo + (hi - lo) * i as f32 / (MELS + 1) as f32)).collect();
        let filters = edges
            .windows(3)
            .map(|e| {
                let (left, center, right) = (e[0], e[1], e[2]);
                let bins: Vec<usize> = (0..=NFFT / 2).filter(|&k| (left..right).contains(&(k as f32 * bin_hz))).collect();
                let first = bins.first().copied().unwrap_or(0);
                let weights = bins
                    .iter()
                    .map(|&k| {
                        let f = k as f32 * bin_hz;
                        if f <= center { (f - left) / (center - left) } else { (right - f) / (right - center) }
                    })
                    .collect();
                (first, weights)
            })
            .collect();
        let dct = (0..COEFFS)
            .map(|i| {
                let scale = if i == 0 { (1.0 / MELS as f32).sqrt() } else { (2.0 / MELS as f32).sqrt() };
                let mut row = [0.0; MELS];
                for (m, r) in row.iter_mut().enumerate() {
                    *r = scale * (std::f32::consts::PI * i as f32 * (m as f32 + 0.5) / MELS as f32).cos();
                }
                row
            })
            .collect();
        let scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        Self { fft, window, filters, dct, buf: vec![Complex::default(); NFFT], scratch }
    }

    /// One 25 ms window of samples in -1.0..=1.0.
    fn compute(&mut self, x: &[f32]) -> Hop {
        let energy: f32 = x.iter().map(|v| v * v).sum();
        let rms = (energy / WIN as f32).sqrt();
        let mut prev = x[0];
        for (n, slot) in self.buf.iter_mut().enumerate() {
            *slot = if n < WIN {
                let y = x[n] - PRE_EMPHASIS * prev;
                prev = x[n];
                Complex::new(y * self.window[n], 0.0)
            } else {
                Complex::default()
            };
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        let mut logs = [0.0f32; MELS];
        for (l, (first, weights)) in logs.iter_mut().zip(&self.filters) {
            let e: f32 = weights.iter().zip(&self.buf[*first..]).map(|(w, c)| w * c.norm_sqr()).sum();
            *l = e.max(1e-10).ln();
        }
        let mut c = [0.0; COEFFS];
        for (ci, row) in c.iter_mut().zip(&self.dct) {
            *ci = row.iter().zip(&logs).map(|(a, b)| a * b).sum();
        }
        Hop { c, rms }
    }

    /// Feature frames of a whole recording.
    fn features(&mut self, samples: &[i16]) -> Vec<Hop> {
        let x: Vec<f32> = samples.iter().map(|&s| f32::from(s) / 32_768.0).collect();
        let mut hops = Vec::new();
        let mut start = 0;
        while start + WIN <= x.len() {
            hops.push(self.compute(&x[start..start + WIN]));
            start += HOP;
        }
        hops
    }
}

/// Mean normalization: each coefficient less its mean over the stretch.
fn normalize(hops: &[Hop]) -> Vec<Coeffs> {
    let mut mean = [0.0f32; COEFFS];
    for h in hops {
        for (m, v) in mean.iter_mut().zip(&h.c) {
            *m += v;
        }
    }
    #[allow(clippy::cast_precision_loss)] // a frame count
    let n = hops.len().max(1) as f32;
    for m in &mut mean {
        *m /= n;
    }
    hops.iter()
        .map(|h| {
            let mut c = h.c;
            for (v, m) in c.iter_mut().zip(&mean) {
                *v -= m;
            }
            c
        })
        .collect()
}

/// Scaled to unit length, so a dot product is the cosine similarity.
fn unit(mut c: Coeffs) -> Coeffs {
    let norm = c.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for v in &mut c {
            *v /= norm;
        }
    }
    c
}

fn distance(a: &Coeffs, b: &Coeffs) -> f32 {
    1.0 - a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>()
}

/// The average distance along the best alignment of `input` with
/// `template` (both unit vectors; whole sequences, symmetric steps, a
/// Sakoe-Chiba band). `prev` and `cur` are scratch rows.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)] // sequence lengths
fn dtw(template: &[Coeffs], input: &[Coeffs], prev: &mut Vec<f32>, cur: &mut Vec<f32>) -> f32 {
    let (n, m) = (input.len(), template.len());
    if n == 0 || m == 0 {
        return f32::INFINITY;
    }
    let band = ((BAND * m as f32) as usize).max(n.abs_diff(m) + 2);
    prev.clear();
    prev.resize(m, f32::INFINITY);
    cur.clear();
    cur.resize(m, f32::INFINITY);
    for (i, x) in input.iter().enumerate() {
        let center = i * m / n;
        let (lo, hi) = (center.saturating_sub(band), (center + band + 1).min(m));
        cur.fill(f32::INFINITY);
        for j in lo..hi {
            let d = distance(x, &template[j]);
            cur[j] = if i == 0 && j == 0 {
                2.0 * d
            } else {
                let diagonal = if i > 0 && j > 0 { prev[j - 1] + 2.0 * d } else { f32::INFINITY };
                let up = if i > 0 { prev[j] + d } else { f32::INFINITY };
                let left = if j > 0 { cur[j - 1] + d } else { f32::INFINITY };
                diagonal.min(up).min(left)
            };
        }
        std::mem::swap(prev, cur);
    }
    prev[m - 1] / (n + m) as f32
}

fn similarity(cost: f32) -> f32 {
    if cost.is_finite() { (1.0 - cost / ZERO_SIMILARITY_COST).clamp(0.0, 1.0) } else { 0.0 }
}

/// Wakes on the enrolled word.
pub struct TemplateDetector {
    /// The model's templates as unit vectors.
    templates: Vec<Vec<Coeffs>>,
    threshold: f32,
    mfcc: Mfcc,
    /// Samples not yet in a feature frame.
    pending: Vec<f32>,
    /// Recent feature frames, enough for the longest stretch compared.
    history: VecDeque<Hop>,
    capacity: usize,
    since_eval: u32,
    /// Audio frames until the detector may fire again.
    quiet: u32,
    last_score: f32,
    window: Vec<Coeffs>,
    prev: Vec<f32>,
    cur: Vec<f32>,
}

impl TemplateDetector {
    /// `threshold` is the similarity (0 to 1) that wakes: higher is stricter.
    #[must_use]
    pub fn new(model: Model, threshold: f32) -> Self {
        let templates: Vec<Vec<Coeffs>> = model.templates.into_iter().map(|t| t.into_iter().map(unit).collect()).collect();
        let longest = templates.iter().map(Vec::len).max().unwrap_or(0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)] // a frame count
        let capacity = (longest as f32 * SCALES[SCALES.len() - 1]).ceil() as usize + 1;
        Self {
            templates,
            threshold,
            mfcc: Mfcc::new(),
            pending: Vec::with_capacity(WIN + FRAME),
            history: VecDeque::with_capacity(capacity + 1),
            capacity,
            since_eval: 0,
            quiet: 0,
            last_score: 0.0,
            window: Vec::with_capacity(capacity),
            prev: Vec::new(),
            cur: Vec::new(),
        }
    }

    /// The similarity at the last evaluation (0 to 1): for tuning `wake_threshold`.
    #[must_use]
    pub fn last_score(&self) -> f32 {
        self.last_score
    }

    /// The best similarity of the latest audio with any template.
    fn score(&mut self) -> f32 {
        let mut best = 0.0f32;
        for t in 0..self.templates.len() {
            let len = self.templates[t].len();
            for scale in SCALES {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)] // a frame count
                let n = (len as f32 * scale).round() as usize;
                if n == 0 || n > self.history.len() {
                    continue;
                }
                let stretch = self.history.range(self.history.len() - n..);
                if stretch.clone().all(|h| h.rms < SPEECH_RMS) {
                    continue;
                }
                let hops: Vec<Hop> = stretch.copied().collect();
                self.window.clear();
                self.window.extend(normalize(&hops).into_iter().map(unit));
                let cost = dtw(&self.templates[t], &self.window, &mut self.prev, &mut self.cur);
                best = best.max(similarity(cost));
            }
        }
        best
    }
}

impl Detector for TemplateDetector {
    fn feed(&mut self, frame: &[i16]) -> bool {
        self.pending.extend(frame.iter().map(|&s| f32::from(s) / 32_768.0));
        let mut start = 0;
        while start + WIN <= self.pending.len() {
            let hop = self.mfcc.compute(&self.pending[start..start + WIN]);
            if self.history.len() == self.capacity {
                self.history.pop_front();
            }
            self.history.push_back(hop);
            start += HOP;
        }
        self.pending.drain(..start);
        if self.quiet > 0 {
            self.quiet -= 1;
            return false;
        }
        self.since_eval += 1;
        if self.since_eval < EVAL_EVERY {
            return false;
        }
        self.since_eval = 0;
        self.last_score = self.score();
        if self.last_score >= self.threshold {
            self.quiet = REFRACTORY;
            self.history.clear();
            return true;
        }
        false
    }

    fn reset(&mut self) {
        self.pending.clear();
        self.history.clear();
        self.since_eval = 0;
        self.quiet = 0;
        self.last_score = 0.0;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    use super::super::tone::tests::Noise;
    use super::super::wav::to_i16;
    use super::*;

    /// A stretch of a synthetic "word": `ms` long, pitch gliding from `f0`
    /// to `f1` Hz with harmonics shaped by a formant at `formant` Hz; or,
    /// with `f0` of 0, a hiss.
    type Segment = (f32, f32, f32, f32);

    const WORD: [Segment; 5] = [
        (120.0, 220.0, 260.0, 700.0),
        (100.0, 260.0, 240.0, 1800.0),
        (70.0, 0.0, 0.0, 0.0),
        (150.0, 200.0, 150.0, 500.0),
        (110.0, 180.0, 300.0, 1200.0),
    ];
    const OTHER: [Segment; 4] =
        [(150.0, 300.0, 200.0, 2400.0), (80.0, 0.0, 0.0, 0.0), (200.0, 150.0, 180.0, 900.0), (120.0, 250.0, 250.0, 3000.0)];

    /// The word with its timing and pitch jittered by `seed`, at a level of 0.3.
    fn say(word: &[Segment], seed: u32) -> Vec<f32> {
        let mut rng = Noise(seed.wrapping_mul(2_654_435_761).max(1));
        let pitch = 1.0 + 0.03 * rng.next();
        let mut out = Vec::new();
        let mut phase = 0.0f32;
        let mut last = 0.0f32;
        for &(ms, f0, f1, formant) in word {
            let n = (ms * (1.0 + 0.1 * rng.next()) * 16.0) as usize;
            for i in 0..n {
                let t = i as f32 / n as f32;
                if f0 == 0.0 {
                    let white = rng.next();
                    out.push(0.5 * (white - last));
                    last = white;
                } else {
                    let f = pitch * (f0 + (f1 - f0) * t);
                    phase += std::f32::consts::TAU * f / 16_000.0;
                    let mut y = 0.0;
                    for h in 1..=12 {
                        let hf = h as f32 * f;
                        if hf > 7_500.0 {
                            break;
                        }
                        let a = (-((hf - formant * pitch) / 350.0).powi(2)).exp() + 0.15 / h as f32;
                        y += a * (h as f32 * phase).sin();
                    }
                    out.push(0.25 * y);
                }
            }
        }
        // 20 ms fades at each end.
        let fade = 320.min(out.len() / 2);
        let len = out.len();
        for i in 0..fade {
            let g = i as f32 / fade as f32;
            out[i] *= g;
            out[len - 1 - i] *= g;
        }
        let peak = out.iter().fold(0.0f32, |p, v| p.max(v.abs())).max(1e-6);
        out.iter().map(|v| 0.3 * v / peak).collect()
    }

    /// `word` between `pad` seconds of noise at `noise` amplitude.
    fn scene(word: &[f32], pad: f32, noise: f32, seed: u32) -> Vec<i16> {
        let mut rng = Noise(seed);
        let n = (pad * 16_000.0) as usize;
        let mut x = vec![0.0f32; n];
        x.extend_from_slice(word);
        x.extend(vec![0.0f32; n]);
        x.iter().map(|v| to_i16(v + noise * rng.next())).collect()
    }

    fn enrolled(dir: &Path) -> Model {
        let wavs: Vec<PathBuf> = (1..=3)
            .map(|seed| {
                let path = dir.join(format!("take{seed}.wav"));
                wav::write(&path, SAMPLE_RATE, &scene(&say(&WORD, seed), 0.4, 0.002, seed)).unwrap();
                path
            })
            .collect();
        enroll(&wavs).unwrap()
    }

    /// Wakes, and the best score seen.
    fn run(detector: &mut TemplateDetector, audio: &[i16]) -> (usize, f32) {
        let mut wakes = 0;
        let mut best = 0.0f32;
        for frame in audio.as_chunks::<FRAME>().0 {
            if detector.feed(frame) {
                wakes += 1;
            }
            best = best.max(detector.last_score());
        }
        (wakes, best)
    }

    #[test]
    fn template_matches_enrolled_word_and_not_other() {
        let dir = tempfile::tempdir().unwrap();
        let model = enrolled(dir.path());
        assert_eq!(model.templates.len(), 3);
        // The enrolled word, said a fourth time in noise (about 25 dB below it), wakes once.
        let mut d = TemplateDetector::new(model.clone(), 0.5);
        let (wakes, best) = run(&mut d, &scene(&say(&WORD, 4), 1.0, 0.02, 99));
        eprintln!("word: {wakes} wakes, best {best}");
        assert_eq!(wakes, 1, "best score {best}");
        // Another sound, silence and noise do not.
        for (what, audio) in [
            ("other", scene(&say(&OTHER, 4), 1.0, 0.02, 98)),
            ("other2", scene(&say(&OTHER, 7), 1.0, 0.02, 97)),
            ("silence", vec![0; 48_000]),
            ("noise", Noise(5).samples(0.1, 3.0)),
        ] {
            let mut d = TemplateDetector::new(model.clone(), 0.5);
            let (wakes, best) = run(&mut d, &audio);
            eprintln!("{what}: {wakes} wakes, best {best}");
            assert_eq!(wakes, 0, "{what} woke (best score {best})");
        }
    }

    #[test]
    fn enroll_rejects_silence() {
        let dir = tempfile::tempdir().unwrap();
        let reason = |e: RpcError| e.data.and_then(|d| d.get("reason").cloned()).unwrap();
        let silent = dir.path().join("silent.wav");
        wav::write(&silent, SAMPLE_RATE, &vec![0; 32_000]).unwrap();
        let e = enroll(&[silent]).unwrap_err();
        assert_eq!(e.code, error_codes::INVALID_CONFIG);
        assert_eq!(reason(e), "WAKE_ENROLL_INVALID");
        // A click is too short, a missing file unreadable, and no recordings at all invalid.
        let click = dir.path().join("click.wav");
        let mut audio = vec![0i16; 16_000];
        audio[8_000..8_080].fill(20_000);
        wav::write(&click, SAMPLE_RATE, &audio).unwrap();
        assert_eq!(reason(enroll(&[click]).unwrap_err()), "WAKE_ENROLL_INVALID");
        assert_eq!(reason(enroll(&[dir.path().join("missing.wav")]).unwrap_err()), "WAKE_ENROLL_INVALID");
        assert_eq!(reason(enroll(&[]).unwrap_err()), "WAKE_ENROLL_INVALID");
    }

    #[test]
    fn model_save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let model = enrolled(dir.path());
        let path = dir.path().join("computer.wake.json");
        model.save(&path).unwrap();
        assert_eq!(Model::load(&path).unwrap(), model);
        // Not a model, another version, a missing file: WAKE_MODEL_INVALID.
        let reason = |e: RpcError| (e.code, e.data.and_then(|d| d.get("reason").cloned()).unwrap());
        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, "{\"hello\": 1}").unwrap();
        assert_eq!(reason(Model::load(&bad).unwrap_err()), (error_codes::INVALID_CONFIG, "WAKE_MODEL_INVALID".into()));
        let mut old = model.clone();
        old.version = 99;
        old.save(&bad).unwrap();
        assert_eq!(reason(Model::load(&bad).unwrap_err()).1, "WAKE_MODEL_INVALID");
        assert_eq!(reason(Model::load(&dir.path().join("missing.json")).unwrap_err()).1, "WAKE_MODEL_INVALID");
    }
}
