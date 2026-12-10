//! Sample-rate conversion to the wake word's 16 kHz (WAV files, microphones).

/// A streaming resampler for one channel: linear interpolation, after a box
/// filter when downsampling so the band above 8 kHz does not fold into the
/// speech band. Good enough for a wake word; equal rates pass samples through.
pub(crate) struct Resampler {
    /// Input samples a step for each output sample.
    step: f64,
    /// Where the next output sample falls, in input samples after `prev`.
    position: f64,
    prev: f32,
    /// The box filter: the last `taps` input samples and their sum.
    taps: Vec<f32>,
    next_tap: usize,
    sum: f32,
}

impl Resampler {
    pub(crate) fn new(from_rate: u32, to_rate: u32) -> Self {
        let step = f64::from(from_rate.max(1)) / f64::from(to_rate.max(1));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a small positive ratio
        let taps = if step >= 1.5 { step.round() as usize } else { 1 };
        Self { step, position: 0.0, prev: 0.0, taps: vec![0.0; taps], next_tap: 0, sum: 0.0 }
    }

    /// Feeds one input sample; `emit` gets every output sample that falls
    /// between the previous input sample and this one.
    pub(crate) fn push(&mut self, x: f32, mut emit: impl FnMut(f32)) {
        let x = if self.taps.len() > 1 {
            self.sum += x - self.taps[self.next_tap];
            self.taps[self.next_tap] = x;
            self.next_tap = (self.next_tap + 1) % self.taps.len();
            #[allow(clippy::cast_precision_loss)] // a few taps
            let n = self.taps.len() as f32;
            self.sum / n
        } else {
            x
        };
        while self.position < 1.0 {
            #[allow(clippy::cast_possible_truncation)] // a fraction in 0..1
            let t = self.position as f32;
            emit(self.prev + (x - self.prev) * t);
            self.position += self.step;
        }
        self.position -= 1.0;
        self.prev = x;
    }
}

#[cfg(test)]
mod tests {
    use super::Resampler;

    fn run(from: u32, to: u32, input: &[f32]) -> Vec<f32> {
        let mut r = Resampler::new(from, to);
        let mut out = Vec::new();
        for &x in input {
            r.push(x, |y| out.push(y));
        }
        out
    }

    #[test]
    fn converts_the_count_by_the_rate_ratio() {
        assert_eq!(run(16_000, 16_000, &[1.0, 2.0, 3.0]), vec![0.0, 1.0, 2.0]);
        assert!(run(44_100, 16_000, &vec![0.5; 44_100]).len().abs_diff(16_000) <= 1);
        assert!(run(48_000, 16_000, &vec![0.5; 48_000]).len().abs_diff(16_000) <= 1);
        assert!(run(8_000, 16_000, &vec![0.5; 8_000]).len().abs_diff(16_000) <= 1);
    }
}
