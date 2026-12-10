//! WAV files: wake audio for tests and demos (`wake_wav`), and the
//! recordings `portos agent wake-enroll` learns a wake word from.
//!
//! Reads RIFF WAVE with integer PCM (8, 16, 24 or 32 bits) or IEEE float
//! (32 or 64 bits), plain or `WAVE_FORMAT_EXTENSIBLE`; any channel count is
//! mixed to mono and any rate converted to [`SAMPLE_RATE`]. Writes 16-bit mono.

use std::io::{self, Write};
use std::path::Path;

use super::resample::Resampler;
use super::{FRAME, SAMPLE_RATE};

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xFFFE;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// The file at `path` as 16 kHz mono samples.
pub fn read(path: &Path) -> io::Result<Vec<i16>> {
    decode(&std::fs::read(path)?)
}

/// The file at `path` as 16 kHz mono frames of [`FRAME`] samples; the last
/// frame is padded with silence.
pub fn frames(path: &Path) -> io::Result<Vec<Vec<i16>>> {
    Ok(into_frames(&read(path)?))
}

pub(crate) fn into_frames(samples: &[i16]) -> Vec<Vec<i16>> {
    samples
        .chunks(FRAME)
        .map(|c| {
            let mut frame = c.to_vec();
            frame.resize(FRAME, 0);
            frame
        })
        .collect()
}

/// Writes `samples` to `path` as a 16-bit mono WAV file at `rate` Hz.
pub fn write(path: &Path, rate: u32, samples: &[i16]) -> io::Result<()> {
    let data = u32::try_from(samples.len() * 2).map_err(|_| invalid("too many samples for a WAV file"))?;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&data.saturating_add(36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&PCM.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&rate.saturating_mul(2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    let mut file = std::fs::File::create(path)?;
    file.write_all(&bytes)?;
    file.sync_all()
}

struct Format {
    tag: u16,
    channels: usize,
    rate: u32,
    bits: u16,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn parse_format(chunk: &[u8]) -> io::Result<Format> {
    let short = || invalid("the WAV fmt chunk is too short");
    let mut tag = u16_at(chunk, 0).ok_or_else(short)?;
    let channels = usize::from(u16_at(chunk, 2).ok_or_else(short)?);
    let rate = u32_at(chunk, 4).ok_or_else(short)?;
    let bits = u16_at(chunk, 14).ok_or_else(short)?;
    if tag == EXTENSIBLE {
        // The sub-format GUID starts with the plain format tag.
        tag = u16_at(chunk, 24).ok_or_else(|| invalid("the WAV extensible fmt chunk is too short"))?;
    }
    if channels == 0 || rate == 0 {
        return Err(invalid("the WAV file has no channels or a zero sample rate"));
    }
    match (tag, bits) {
        (PCM, 8 | 16 | 24 | 32) | (FLOAT, 32 | 64) => Ok(Format { tag, channels, rate, bits }),
        _ => Err(invalid(format!("WAV format {tag} with {bits}-bit samples is not supported (use 16-bit PCM or 32-bit float)"))),
    }
}

/// One sample in -1.0..=1.0.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // f64 and 24-bit samples to f32
fn sample(format: &Format, b: &[u8]) -> f32 {
    match (format.tag, format.bits) {
        (PCM, 8) => (f32::from(b[0]) - 128.0) / 128.0,
        (PCM, 16) => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
        (PCM, 24) => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
        (PCM, _) => (f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 2_147_483_648.0) as f32,
        (_, 32) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        _ => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32,
    }
}

pub(crate) fn to_i16(x: f32) -> i16 {
    #[allow(clippy::cast_possible_truncation)] // clamped to the i16 range first
    let v = (x * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
    v
}

fn decode(bytes: &[u8]) -> io::Result<Vec<i16>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(invalid("not a RIFF WAVE file"));
    }
    let mut format = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32_at(bytes, at + 4).map_or(0, |s| s as usize);
        let body = &bytes[at + 8..(at + 8).saturating_add(size).min(bytes.len())];
        match id {
            b"fmt " => format = Some(parse_format(body)?),
            b"data" => {
                let format = format.ok_or_else(|| invalid("the WAV data chunk comes before its fmt chunk"))?;
                return Ok(convert(&format, body));
            }
            _ => {}
        }
        // Chunks are padded to an even size.
        at = at.saturating_add(8).saturating_add(size).saturating_add(size & 1);
    }
    Err(invalid("the WAV file has no data chunk"))
}

fn convert(format: &Format, data: &[u8]) -> Vec<i16> {
    let width = usize::from(format.bits / 8);
    let block = width * format.channels;
    #[allow(clippy::cast_precision_loss)] // a channel count
    let scale = 1.0 / format.channels as f32;
    let mut resampler = Resampler::new(format.rate, SAMPLE_RATE);
    let mut out = Vec::with_capacity(data.len() / block * SAMPLE_RATE as usize / format.rate as usize + 1);
    for frame in data.chunks_exact(block) {
        let mono = frame.chunks_exact(width).map(|b| sample(format, b)).sum::<f32>() * scale;
        resampler.push(mono, |y| out.push(to_i16(y)));
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn wav_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.wav");
        let samples: Vec<i16> = (0..1000).map(|i| i16::try_from((i * 37) % 2000 - 1000).unwrap()).collect();
        write(&path, SAMPLE_RATE, &samples).unwrap();
        let back = read(&path).unwrap();
        // The resampler passes equal rates through one sample late.
        assert_eq!(back.len(), samples.len());
        assert_eq!(&back[1..], &samples[..samples.len() - 1]);
        let frames = frames(&path).unwrap();
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.len() == FRAME));
    }

    #[test]
    fn wav_resamples_48k_stereo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        // One second of 48 kHz stereo: a 440 Hz tone on the left, silence on the right.
        let n = 48_000usize;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&u32::try_from(36 + n * 4).unwrap().to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        // An unknown chunk before fmt is skipped.
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"abc\0");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&u32::try_from(n * 4).unwrap().to_le_bytes());
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / 48_000.0;
            let left = to_i16(0.5 * (std::f32::consts::TAU * 440.0 * t).sin());
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        let back = read(&path).unwrap();
        assert!(back.len().abs_diff(16_000) <= 1, "{} samples", back.len());
        // Mixed to mono: half the left channel's amplitude.
        let peak = back.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((7_500..=8_400).contains(&peak), "peak {peak}");
    }

    #[test]
    fn rejects_what_is_not_a_wav_file() {
        assert!(decode(b"not a wav file at all").is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(read(&dir.path().join("missing.wav")).is_err());
    }
}
