//! Streaming rational resampler. Coefficients are prepared outside audio callbacks.
//! A windowed sinc low-pass filter suppresses aliasing when reducing sample rate.
use crate::AudioError;

const PHASES: usize = 512;
pub struct Resampler {
    input_rate: u32,
    output_rate: u32,
    history: Vec<f32>,
    coefficients: Vec<Vec<f32>>,
    written: u64,
    next: u64,
}
impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Result<Self, AudioError> {
        if !(8_000..=192_000).contains(&input_rate) || !(8_000..=192_000).contains(&output_rate) {
            return Err(AudioError::Backend(
                "поддерживаются частоты устройств от 8000 до 192000 Гц".into(),
            ));
        }
        let mut result = Self {
            input_rate,
            output_rate,
            history: Vec::new(),
            coefficients: Vec::new(),
            written: 0,
            next: 0,
        };
        if input_rate == output_rate {
            return Ok(result);
        }
        let taps = 64 * input_rate.div_ceil(output_rate) as usize;
        result.history = vec![0.0; taps];
        let half = taps as f64 / 2.0;
        let cutoff = 0.94 * (output_rate as f64 / input_rate as f64).min(1.0);
        for phase in 0..PHASES {
            let fraction = phase as f64 / PHASES as f64;
            let mut coefficients: Vec<f32> = (0..taps)
                .map(|tap| {
                    let distance = tap as f64 - half + 1.0 - fraction;
                    let x = std::f64::consts::PI * cutoff * distance;
                    let sinc = if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
                    let window = 0.42
                        + 0.5 * (std::f64::consts::PI * distance / half).cos()
                        + 0.08 * (2.0 * std::f64::consts::PI * distance / half).cos();
                    (cutoff * sinc * window) as f32
                })
                .collect();
            let sum: f32 = coefficients.iter().sum();
            for weight in &mut coefficients {
                *weight /= sum;
            }
            result.coefficients.push(coefficients);
        }
        Ok(result)
    }
    pub fn push(&mut self, sample: i16, mut emit: impl FnMut(i16)) {
        if self.input_rate == self.output_rate {
            emit(sample);
            return;
        }
        let taps = self.history.len();
        self.history[self.written as usize % taps] = sample as f32;
        self.written += 1;
        loop {
            let center = self.next / self.output_rate as u64;
            if center + taps as u64 / 2 >= self.written {
                break;
            }
            let phase = ((self.next % self.output_rate as u64) * PHASES as u64
                / self.output_rate as u64) as usize;
            let mut sum = 0.0;
            for (tap, weight) in self.coefficients[phase].iter().enumerate() {
                let index = center as i64 + tap as i64 - taps as i64 / 2 + 1;
                if index >= 0 {
                    sum += self.history[index as usize % taps] * weight;
                }
            }
            emit(sum.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
            self.next += self.input_rate as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn convert(input: &[i16], from: u32, to: u32, chunk: usize) -> Vec<i16> {
        let mut converter = Resampler::new(from, to).unwrap();
        let mut output = Vec::new();
        for block in input.chunks(chunk) {
            for sample in block {
                converter.push(*sample, |s| output.push(s));
            }
        }
        output
    }
    fn tone(rate: u32, frequency: f64) -> Vec<i16> {
        (0..rate)
            .map(|i| {
                ((i as f64 * frequency * std::f64::consts::TAU / rate as f64).sin() * 12000.0)
                    as i16
            })
            .collect()
    }
    fn rms(samples: &[i16]) -> f64 {
        (samples.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }
    #[test]
    fn common_rates_preserve_duration_and_are_independent_of_callback_size() {
        for (from, to) in [
            (44100, 48000),
            (48000, 44100),
            (96000, 48000),
            (48000, 96000),
            (16000, 48000),
            (48000, 16000),
            (192000, 48000),
        ] {
            let input = tone(from, 1000.0);
            let output = convert(&input, from, to, 127);
            assert_eq!(output, convert(&input, from, to, 512));
            assert!(output.len() <= to as usize && output.len() > to as usize - 120);
            let level = rms(&output[1000..]);
            assert!((8000.0..9000.0).contains(&level), "{from}->{to}: {level}");
        }
    }
    #[test]
    fn downsampling_rejects_frequencies_above_destination_nyquist() {
        let output = convert(&tone(96000, 30000.0), 96000, 48000, 256);
        assert!(rms(&output[1000..]) < 20.0);
        let output = convert(&tone(48000, 12000.0), 48000, 16000, 256);
        assert!(rms(&output[1000..]) < 20.0);
    }
    #[test]
    fn equal_rate_is_exact_and_invalid_rates_fail() {
        let input = vec![i16::MIN, -100, 0, 100, i16::MAX];
        assert_eq!(convert(&input, 48000, 48000, 1), input);
        assert!(Resampler::new(0, 48000).is_err());
    }
}
