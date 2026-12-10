//! The tone "wake word": a sustained 1 kHz tone. For tests and demos, where
//! a recorded voice would make results depend on the speaker.

use super::{Detector, SAMPLE_RATE};

const TONE_HZ: f64 = 1000.0;
/// Frames (30 ms each) of tone before it counts: 300 ms.
const RUN: u32 = 10;
/// Frames without the tone before another burst can wake: 150 ms.
const REARM: u32 = 5;
/// The share of the frame's energy at 1 kHz.
const MIN_SHARE: f64 = 0.5;
/// The frame's RMS, in 16-bit sample units.
const MIN_RMS: f64 = 500.0;

/// Fires once for each burst of a 1 kHz tone at least 300 ms long.
pub struct ToneDetector {
    /// The Goertzel coefficient, `2 cos(2π k / N)`.
    coeff: f64,
    /// Consecutive tone frames.
    run: u32,
    /// Consecutive frames without the tone.
    quiet: u32,
    /// This burst already woke.
    fired: bool,
}

impl Default for ToneDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl ToneDetector {
    #[must_use]
    pub fn new() -> Self {
        Self { coeff: 2.0 * (std::f64::consts::TAU * TONE_HZ / f64::from(SAMPLE_RATE)).cos(), run: 0, quiet: 0, fired: false }
    }

    /// The frame is mostly a loud 1 kHz tone.
    fn is_tone(&self, frame: &[i16]) -> bool {
        if frame.is_empty() {
            return false;
        }
        let (mut s1, mut s2, mut energy) = (0.0f64, 0.0f64, 0.0f64);
        for &x in frame {
            let x = f64::from(x);
            let s0 = x + self.coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
            energy += x * x;
        }
        #[allow(clippy::cast_precision_loss)] // a frame length
        let n = frame.len() as f64;
        if energy <= 0.0 || (energy / n).sqrt() < MIN_RMS {
            return false;
        }
        // |X(k)|² at the 1 kHz bin; a pure tone there gives (A N / 2)² against
        // an energy of A² N / 2, so this share is 1 for a pure tone.
        let power = s1 * s1 + s2 * s2 - self.coeff * s1 * s2;
        2.0 * power / (n * energy) > MIN_SHARE
    }
}

impl Detector for ToneDetector {
    fn feed(&mut self, frame: &[i16]) -> bool {
        if self.is_tone(frame) {
            self.quiet = 0;
            self.run = self.run.saturating_add(1);
            if self.run >= RUN && !self.fired {
                self.fired = true;
                return true;
            }
        } else {
            self.run = 0;
            self.quiet = self.quiet.saturating_add(1);
            if self.quiet >= REARM {
                self.fired = false;
            }
        }
        false
    }

    fn reset(&mut self) {
        self.run = 0;
        self.quiet = 0;
        self.fired = false;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::FRAME;
    use super::super::wav::to_i16;
    use super::*;

    /// `seconds` of a sine at `hz` and `amplitude` (of full scale).
    pub(crate) fn sine(hz: f32, amplitude: f32, seconds: f32) -> Vec<i16> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (seconds * 16_000.0) as usize;
        #[allow(clippy::cast_precision_loss)]
        (0..n).map(|i| to_i16(amplitude * (std::f32::consts::TAU * hz * i as f32 / 16_000.0).sin())).collect()
    }

    /// A tiny deterministic PRNG (xorshift32): uniform in -1..1.
    pub(crate) struct Noise(pub u32);

    impl Noise {
        pub(crate) fn next(&mut self) -> f32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            #[allow(clippy::cast_precision_loss)]
            let v = x as f32 / u32::MAX as f32;
            v * 2.0 - 1.0
        }

        pub(crate) fn samples(&mut self, amplitude: f32, seconds: f32) -> Vec<i16> {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (seconds * 16_000.0) as usize;
            (0..n).map(|_| to_i16(amplitude * self.next())).collect()
        }
    }

    fn wakes(detector: &mut dyn Detector, samples: &[i16]) -> usize {
        samples.as_chunks::<FRAME>().0.iter().filter(|f| detector.feed(f.as_slice())).count()
    }

    #[test]
    fn tone_fires_on_1khz() {
        let mut d = ToneDetector::new();
        let mut audio = vec![0; 16_000];
        audio.extend(sine(1000.0, 0.3, 1.0));
        // Fires 300 ms into the tone, not before.
        let frames = audio.as_chunks::<FRAME>().0;
        let first = frames.iter().position(|f| d.feed(f)).unwrap_or(usize::MAX);
        let tone_start = 16_000 / FRAME;
        assert!((tone_start + 9..=tone_start + 11).contains(&first), "fired at frame {first}");
    }

    #[test]
    fn tone_ignores_silence_and_noise() {
        let mut d = ToneDetector::new();
        assert_eq!(wakes(&mut d, &vec![0; 32_000]), 0);
        assert_eq!(wakes(&mut d, &Noise(0x1234_5678).samples(0.3, 3.0)), 0);
        // Other tones, and a 1 kHz tone too quiet to count.
        assert_eq!(wakes(&mut d, &sine(440.0, 0.5, 1.0)), 0);
        assert_eq!(wakes(&mut d, &sine(1500.0, 0.5, 1.0)), 0);
        assert_eq!(wakes(&mut d, &sine(1000.0, 0.005, 1.0)), 0);
        // Too short a burst.
        assert_eq!(wakes(&mut d, &sine(1000.0, 0.5, 0.2)), 0);
    }

    #[test]
    fn tone_fires_once_per_burst() {
        let mut d = ToneDetector::new();
        let mut noise = Noise(42);
        let mut audio = Vec::new();
        for _ in 0..3 {
            // A long burst with a little noise on it, then a gap.
            let tone = sine(1000.0, 0.4, 2.0);
            audio.extend(tone.iter().map(|&s| s.saturating_add(to_i16(0.02 * noise.next()))));
            audio.extend(vec![0; 8_000]);
        }
        assert_eq!(wakes(&mut d, &audio), 3);
        // A reset re-arms mid-burst.
        let tone = sine(1000.0, 0.4, 1.0);
        let mut d = ToneDetector::new();
        assert_eq!(wakes(&mut d, &tone), 1);
        d.reset();
        assert_eq!(wakes(&mut d, &tone), 1);
    }
}
