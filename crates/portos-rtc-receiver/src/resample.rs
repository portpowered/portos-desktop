//! Sample-rate conversion between audio devices and Opus's 48 kHz.

/// A streaming linear-interpolation resampler for one channel. Good enough
/// for speech between common device rates; equal rates pass samples through.
pub struct Linear {
    /// Input samples a step for each output sample.
    step: f64,
    /// Where the next output sample falls, in input samples after `prev`.
    position: f64,
    prev: f32,
}

impl Linear {
    #[must_use]
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self { step: f64::from(from_rate.max(1)) / f64::from(to_rate.max(1)), position: 0.0, prev: 0.0 }
    }

    /// Feeds one input sample; `emit` gets every output sample that falls
    /// between the previous input sample and this one.
    pub fn push(&mut self, x: f32, mut emit: impl FnMut(f32)) {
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
    use super::Linear;

    fn run(from: u32, to: u32, input: &[f32]) -> Vec<f32> {
        let mut r = Linear::new(from, to);
        let mut out = Vec::new();
        for &x in input {
            r.push(x, |y| out.push(y));
        }
        out
    }

    #[test]
    fn equal_rates_pass_through_one_sample_late() {
        let out = run(48_000, 48_000, &[1.0, 2.0, 3.0]);
        assert_eq!(out, vec![0.0, 1.0, 2.0]);
    }

    #[test]
    fn converts_the_count_by_the_rate_ratio() {
        let input = vec![0.5; 44_100];
        assert!(run(44_100, 48_000, &input).len().abs_diff(48_000) <= 1);
        let input = vec![0.5; 48_000];
        assert!(run(48_000, 16_000, &input).len().abs_diff(16_000) <= 1);
    }

    #[test]
    fn interpolates_between_samples() {
        // Doubling the rate puts a midpoint between each pair.
        let out = run(24_000, 48_000, &[2.0, 4.0]);
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0]);
    }
}
