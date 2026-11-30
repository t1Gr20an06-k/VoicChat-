use nnnoiseless::DenoiseState;

use crate::FRAME_SAMPLES;

const BLOCK: usize = DenoiseState::FRAME_SIZE;
const _: () = assert!(FRAME_SAMPLES == 2 * BLOCK);

/// Keeps RNNoise history for a continuous microphone stream at 48 kHz.
#[derive(Default)]
pub struct NoiseReduction {
    state: Option<Box<DenoiseState<'static>>>,
}

impl NoiseReduction {
    pub fn reset(&mut self) {
        self.state = None;
    }

    pub fn process(&mut self, frame: &mut [i16], enabled: bool) {
        if !enabled {
            self.reset();
            return;
        }
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        let state = self.state.get_or_insert_with(DenoiseState::new);
        let mut input = [0.0; BLOCK];
        let mut output = [0.0; BLOCK];
        for chunk in frame.chunks_exact_mut(BLOCK) {
            for (dest, &sample) in input.iter_mut().zip(chunk.iter()) {
                *dest = f32::from(sample);
            }
            state.process_frame(&mut output, &input);
            for (dest, sample) in chunk.iter_mut().zip(output) {
                *dest = sample.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attenuates_steady_noise_and_bypasses_when_disabled() {
        let mut filter = NoiseReduction::default();
        let mut random = 7u32;
        let mut raw_energy = 0.0;
        let mut filtered_energy = 0.0;
        for index in 0..50 {
            let source = [(); FRAME_SAMPLES].map(|_| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((random >> 20) as i16 - 2048) / 2
            });
            let mut frame = source;
            filter.process(&mut frame, true);
            if index >= 25 {
                raw_energy += energy(&source);
                filtered_energy += energy(&frame);
            }
            if index == 49 {
                let mut bypassed = source;
                filter.process(&mut bypassed, false);
                assert_eq!(bypassed, source);
            }
        }
        assert!(
            filtered_energy < raw_energy * 0.5,
            "filtered energy: {filtered_energy}, raw energy: {raw_energy}"
        );
        assert!(filter.state.is_none());
    }

    fn energy(samples: &[i16]) -> f64 {
        samples
            .iter()
            .map(|&sample| f64::from(sample).powi(2))
            .sum()
    }
}
