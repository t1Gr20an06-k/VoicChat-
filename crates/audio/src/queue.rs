use std::sync::{
    atomic::{AtomicUsize, Ordering::Relaxed},
    Arc,
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::{FRAME_SAMPLES, SAMPLE_RATE};

const PLAYBACK_CAPACITY: usize = FRAME_SAMPLES * 5;
const TARGET: usize = FRAME_SAMPLES * 2;
const FADE: usize = 120;
pub type CaptureFrame = [i16; FRAME_SAMPLES];
pub type CaptureQueue = Consumer<CaptureFrame>;

#[derive(Default)]
pub struct AudioStats {
    pub(crate) capture_frames: AtomicUsize,
    pub(crate) capture_drops: AtomicUsize,
    playback_samples: AtomicUsize,
    playback_drops: AtomicUsize,
    underruns: AtomicUsize,
}

impl AudioStats {
    pub fn report(&self) {
        tracing::info!(
            capture_frames = self.capture_frames.load(Relaxed),
            capture_drops = self.capture_drops.load(Relaxed),
            playback_ms = self.playback_samples.load(Relaxed) * 1000 / SAMPLE_RATE as usize,
            playback_drops = self.playback_drops.load(Relaxed),
            playback_underruns = self.underruns.load(Relaxed),
            "audio device queues"
        );
    }
}

pub struct PlaybackWriter {
    queue: Producer<i16>,
    stats: Arc<AudioStats>,
}

impl PlaybackWriter {
    pub fn push(&mut self, frame: &[i16]) {
        if self.queue.push_entire_slice(frame).is_err() {
            self.stats.playback_drops.fetch_add(1, Relaxed);
        }
    }
}

pub(crate) struct PlaybackReader {
    queue: Consumer<i16>,
    stats: Arc<AudioStats>,
    pair: [f32; 2],
    phase: f32,
    step: f32,
    depth: f32,
    playing: bool,
    fade: usize,
    last: f32,
}

impl PlaybackReader {
    pub(crate) fn new(stats: Arc<AudioStats>) -> (PlaybackWriter, Self) {
        let (writer, reader) = RingBuffer::new(PLAYBACK_CAPACITY);
        (
            PlaybackWriter {
                queue: writer,
                stats: stats.clone(),
            },
            Self {
                queue: reader,
                stats,
                pair: [0.0; 2],
                phase: 0.0,
                step: 1.0,
                depth: TARGET as f32,
                playing: false,
                fade: 0,
                last: 0.0,
            },
        )
    }

    pub(crate) fn begin_callback(&mut self) {
        let depth = self.queue.slots();
        self.stats.playback_samples.store(depth, Relaxed);
        if !self.playing && depth >= TARGET {
            self.pair = [
                self.queue.pop().unwrap() as f32,
                self.queue.pop().unwrap() as f32,
            ];
            self.playing = true;
            self.phase = 0.0;
            self.depth = TARGET as f32;
            self.fade = FADE;
        }
        // Smooth over the natural depth oscillation from 20 ms packet writes.
        // Adjust the rate by a fraction of a percent instead of dropping samples abruptly.
        self.depth += (depth as f32 - self.depth) * 0.015;
        self.step =
            1.0 + ((self.depth - TARGET as f32) / TARGET as f32 * 0.003).clamp(-0.004, 0.004);
    }

    pub(crate) fn next(&mut self) -> i16 {
        if !self.playing {
            let sample = self.last * self.fade as f32 / FADE as f32;
            self.fade = self.fade.saturating_sub(1);
            return sample.round() as i16;
        }
        let mut sample = self.pair[0] + (self.pair[1] - self.pair[0]) * self.phase;
        if self.fade > 0 {
            sample *= (FADE - self.fade) as f32 / FADE as f32;
            self.fade -= 1;
        }
        self.last = sample;
        self.phase += self.step;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            match self.queue.pop() {
                Ok(next) => self.pair = [self.pair[1], next as f32],
                Err(_) => {
                    self.stats.underruns.fetch_add(1, Relaxed);
                    self.playing = false;
                    self.fade = FADE;
                    break;
                }
            }
        }
        sample.round() as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_uses_headroom_to_track_both_clock_directions() {
        for ppm in [-200.0, 200.0] {
            let stats = Arc::new(AudioStats::default());
            let (mut writer, mut reader) = PlaybackReader::new(stats.clone());
            let frame = [1234; FRAME_SAMPLES];
            for _ in 0..3 {
                writer.push(&frame);
            }
            let mut due = 0.0;
            for callback in 0..20_000 {
                let elapsed = callback as f64 * 10_000.0;
                if elapsed >= due {
                    writer.push(&frame);
                    due += 20_000.0 * (1.0 + ppm / 1_000_000.0);
                }
                reader.begin_callback();
                for _ in 0..480 {
                    reader.next();
                }
                if callback > 1_000 {
                    assert!((480..3840).contains(&reader.queue.slots()));
                }
            }
            assert_eq!(stats.underruns.load(Relaxed), 0);
            assert_eq!(stats.playback_drops.load(Relaxed), 0);
        }
    }
}
