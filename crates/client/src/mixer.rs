use anyhow::Result;
use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};
use voicechat_audio::{VoiceDecoder, FRAME_SAMPLES};
use voicechat_protocol::VoicePacket;

const PREFILL: Duration = Duration::from_millis(60);
const MAX_PACKETS: usize = 25;
const MAX_STREAMS: usize = 10;
const HIGH_WATER: usize = 5;
const URGENT_WATER: usize = 9;
const QUIET_LEVEL: u64 = 256;
const FADE: usize = 120;

#[derive(Default)]
struct DepthControl {
    high_since: Option<Instant>,
}

impl DepthControl {
    fn should_skip(&mut self, depth: usize, now: Instant, quiet: bool) -> bool {
        if depth <= HIGH_WATER {
            self.high_since = None;
            return false;
        }
        let elevated = now.duration_since(*self.high_since.get_or_insert(now));
        if depth >= URGENT_WATER
            || elevated >= Duration::from_secs(5)
            || (quiet && elevated >= Duration::from_secs(2))
        {
            self.high_since = Some(now);
            true
        } else {
            false
        }
    }
}

struct Stream {
    codec: VoiceDecoder,
    packets: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    // Only actually received frames advance the floor across a PTT pause.
    floor: u64,
    started: Instant,
    last_received: Instant,
    losses: usize,
    correction: DepthControl,
    last_hold: Instant,
    last_sample: i16,
    plc: u64,
    late: u64,
    skipped: u64,
    held: u64,
}

impl Stream {
    fn new(now: Instant) -> Result<Self> {
        Ok(Self {
            codec: VoiceDecoder::new()?,
            packets: BTreeMap::new(),
            next: None,
            floor: 0,
            started: now,
            last_received: now,
            losses: 0,
            correction: DepthControl::default(),
            last_hold: now,
            last_sample: 0,
            plc: 0,
            late: 0,
            skipped: 0,
            held: 0,
        })
    }
    fn push(&mut self, packet: VoicePacket, now: Instant) {
        if packet.sequence < self.floor {
            self.late += 1;
            return;
        }
        let paused = now.duration_since(self.last_received) >= Duration::from_millis(200);
        if packet.flags & 2 != 0 {
            // A talk-start packet can arrive after later packets in the same burst.
            self.packets
                .retain(|sequence, _| *sequence >= packet.sequence);
            self.next = None;
            self.started = now;
            self.losses = 0;
            self.correction = DepthControl::default();
        } else if paused
            || self
                .next
                .is_some_and(|n| packet.sequence.saturating_sub(n) > MAX_PACKETS as u64)
        {
            self.packets.clear();
            self.next = None;
            self.started = now;
            self.losses = 0;
            self.correction = DepthControl::default();
        }
        if self.next.is_some_and(|n| packet.sequence < n) {
            self.late += 1;
            return;
        }
        if self.next.is_none() && self.packets.is_empty() {
            self.started = now;
        }
        self.last_received = now;
        self.packets
            .entry(packet.sequence)
            .or_insert(packet.payload);
        while self.packets.len() > MAX_PACKETS {
            self.packets.pop_first();
        }
    }
    fn render(&mut self, now: Instant) -> Option<Vec<i16>> {
        if self.next.is_none() {
            if now.duration_since(self.started) < PREFILL {
                return None;
            }
            self.next = self.packets.keys().next().copied();
        }
        let sequence = self.next?;
        // A slightly slower clock occasionally empties the queue before the next
        // packet arrives. Conceal one frame while keeping its sequence playable.
        if self.packets.is_empty()
            && self.losses == 0
            && now.duration_since(self.last_hold) >= Duration::from_secs(2)
        {
            self.last_hold = now;
            self.losses += 1;
            self.held += 1;
            return self.conceal();
        }
        let depth = self.packets.len();
        let mut frame = self.decode_next(sequence)?;
        let quiet = frame
            .iter()
            .map(|sample| u64::from(sample.unsigned_abs()))
            .sum::<u64>()
            <= QUIET_LEVEL * frame.len() as u64;
        let skip = self.correction.should_skip(depth, now, quiet);
        if skip && self.packets.contains_key(&sequence.saturating_add(1)) {
            frame = self.decode_next(sequence.saturating_add(1))?;
            self.skipped += 1;
            for (index, sample) in frame.iter_mut().take(FADE).enumerate() {
                *sample = ((i32::from(self.last_sample) * (FADE - index) as i32
                    + i32::from(*sample) * index as i32)
                    / FADE as i32) as i16;
            }
        }
        self.last_sample = frame.last().copied().unwrap_or(0);
        Some(frame)
    }

    fn decode_next(&mut self, sequence: u64) -> Option<Vec<i16>> {
        self.next = Some(sequence.saturating_add(1));
        if let Some(payload) = self.packets.remove(&sequence) {
            self.floor = sequence.saturating_add(1);
            self.losses = 0;
            return self.codec.decode(&payload).ok().or_else(|| self.conceal());
        }
        self.losses += 1;
        if self.losses > 3 && self.packets.is_empty() {
            self.next = None;
            return None;
        }
        self.conceal()
    }

    fn conceal(&mut self) -> Option<Vec<i16>> {
        self.plc += 1;
        self.codec.decode_loss().ok()
    }
}

#[derive(Default)]
pub struct Mixer {
    streams: HashMap<u32, Stream>,
    sessions: HashMap<u32, u64>,
}
impl Mixer {
    pub fn push(&mut self, packet: VoicePacket, now: Instant) -> Result<()> {
        if !self.streams.contains_key(&packet.sender_id) {
            self.streams
                .retain(|_, s| now.duration_since(s.last_received) < Duration::from_secs(30));
            if self.streams.len() >= MAX_STREAMS {
                return Ok(());
            }
            self.streams.insert(packet.sender_id, Stream::new(now)?);
        }
        self.streams
            .get_mut(&packet.sender_id)
            .unwrap()
            .push(packet, now);
        Ok(())
    }
    pub fn synchronize(&mut self, people: &[voicechat_protocol::Participant]) {
        self.streams
            .retain(|id, _| !self.sessions.contains_key(id) || people.iter().any(|p| p.id == *id));
        self.sessions
            .retain(|id, _| people.iter().any(|p| p.id == *id));
        for person in people {
            if let Some(previous) = self.sessions.insert(person.id, person.session_id) {
                if previous != person.session_id {
                    self.streams.remove(&person.id);
                }
            }
        }
    }

    pub fn log_depths(&self) {
        let mut streams: Vec<_> = self
            .streams
            .iter()
            .map(|(id, stream)| {
                (
                    *id,
                    stream.packets.len(),
                    stream.plc,
                    stream.late,
                    stream.skipped,
                    stream.held,
                )
            })
            .collect();
        streams.sort_unstable_by_key(|stream| stream.0);
        tracing::info!(streams = ?streams, columns = "sender,queue_frames,plc,late,skipped,held", "jitter buffer depths");
    }
    pub fn render(&mut self, now: Instant, volumes: &HashMap<u32, f32>) -> Vec<i16> {
        let mut sum = vec![0.0f32; FRAME_SAMPLES];
        for (id, stream) in &mut self.streams {
            if let Some(frame) = stream.render(now) {
                let gain = volumes.get(id).copied().unwrap_or(1.0).clamp(0.0, 2.0);
                add_frame(&mut sum, &frame, gain);
            }
        }
        finish_mix(&sum)
    }
}
fn add_frame(sum: &mut [f32], frame: &[i16], gain: f32) {
    for (out, sample) in sum.iter_mut().zip(frame) {
        *out += *sample as f32 * gain;
    }
}
fn finish_mix(sum: &[f32]) -> Vec<i16> {
    // One gain for the whole frame avoids integer overflow and preserves its waveform.
    let peak = sum.iter().fold(32767.0f32, |peak, s| peak.max(s.abs()));
    let gain = 32767.0 / peak;
    sum.iter()
        .map(|s| (s * gain).round().clamp(-32768.0, 32767.0) as i16)
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use voicechat_audio::VoiceCodec;

    #[test]
    fn fast_sender_stays_near_target_through_an_hour_of_clock_drift() {
        let mut control = DepthControl::default();
        let start = Instant::now();
        let mut depth = 3;
        let mut skips = 0;
        // A 200 ppm fast sender delivers one additional packet every 5000 ticks.
        for frame in 0..180_000 {
            if frame % 5000 == 0 {
                depth += 1;
            }
            if control.should_skip(depth, start + Duration::from_millis(frame * 20), false) {
                skips += 1;
                depth -= 1;
            }
            assert!(depth <= HIGH_WATER + 1);
        }
        assert!(skips > 30);
    }

    #[test]
    fn brief_jitter_does_not_skip_and_quiet_excess_is_corrected_earlier() {
        let mut control = DepthControl::default();
        let start = Instant::now();
        assert!(!control.should_skip(6, start, true));
        assert!(!control.should_skip(6, start + Duration::from_millis(800), true));
        assert!(!control.should_skip(4, start + Duration::from_secs(1), true));
        let later = start + Duration::from_secs(10);
        assert!(!control.should_skip(6, later, true));
        assert!(control.should_skip(6, later + Duration::from_secs(2), true));
    }
    fn packet(sequence: u64) -> VoicePacket {
        VoicePacket {
            sender_id: 1,
            sequence,
            timestamp: sequence * 20,
            flags: 1,
            payload: vec![],
        }
    }
    #[test]
    fn simultaneous_frames_and_individual_gain() {
        let mut sum = vec![0.0; FRAME_SAMPLES];
        add_frame(&mut sum, &vec![1000; FRAME_SAMPLES], 0.5);
        add_frame(&mut sum, &vec![2000; FRAME_SAMPLES], 1.0);
        add_frame(&mut sum, &vec![3000; FRAME_SAMPLES], 0.0);
        assert_eq!(finish_mix(&sum), vec![2500; FRAME_SAMPLES]);
        assert_eq!(finish_mix(&[60000.0, -60000.0]), vec![32767, -32767]);
    }
    #[test]
    fn reorder_loss_late_packets_and_ptt_resume() {
        let now = Instant::now();
        let mut stream = Stream::new(now).unwrap();
        for n in [2, 0, 1, 4] {
            stream.push(packet(n), now);
        }
        assert!(stream.render(now).is_none());
        for step in 0..5 {
            assert_eq!(
                stream
                    .render(now + PREFILL + Duration::from_millis(step * 20))
                    .unwrap()
                    .len(),
                FRAME_SAMPLES
            );
        }
        assert_eq!(stream.floor, 5);
        stream.push(packet(1), now + Duration::from_millis(150));
        assert!(stream.packets.is_empty());
        for step in 5..10 {
            stream.render(now + PREFILL + Duration::from_millis(step * 20));
        }
        assert!(stream.next.is_none());
        let resume = now + Duration::from_secs(2);
        stream.push(packet(5), resume);
        assert!(stream.render(resume).is_none());
        assert!(stream.render(resume + PREFILL).is_some());
        assert_eq!(stream.floor, 6);
    }
    #[test]
    fn queues_and_streams_are_bounded() {
        let now = Instant::now();
        let mut mixer = Mixer::default();
        for id in 0..30 {
            for seq in 0..100 {
                let mut p = packet(seq);
                p.sender_id = id;
                mixer.push(p, now).unwrap();
            }
        }
        assert_eq!(mixer.streams.len(), MAX_STREAMS);
        assert!(mixer
            .streams
            .values()
            .all(|s| s.packets.len() <= MAX_PACKETS));
        let alice = voicechat_protocol::Participant {
            id: 1,
            username: "Alice".into(),
            session_id: 1,
        };
        mixer.synchronize(std::slice::from_ref(&alice));
        assert_eq!(
            mixer.streams.len(),
            MAX_STREAMS,
            "first snapshot must retain unknown speakers"
        );
        mixer.synchronize(&[voicechat_protocol::Participant {
            session_id: 2,
            ..alice
        }]);
        assert!(
            !mixer.streams.contains_key(&1),
            "a replacement invalidates the old stream"
        );
        assert_eq!(mixer.streams.len(), MAX_STREAMS - 1);
    }
    #[test]
    fn opus_speakers_mix_in_one_frame_and_volume_mutes_one() {
        let now = Instant::now();
        let mut a = VoiceCodec::new().unwrap();
        let mut b = VoiceCodec::new().unwrap();
        let mut mixed = Mixer::default();
        let mut reference = Mixer::default();
        let mut both = Mixer::default();
        let mut second = Mixer::default();
        for seq in 0..5 {
            for (id, codec, freq) in [(1, &mut a, 440.0f32), (2, &mut b, 660.0)] {
                let pcm: Vec<i16> = (0..FRAME_SAMPLES)
                    .map(|i| {
                        (((i + seq as usize * FRAME_SAMPLES) as f32 * freq * std::f32::consts::TAU
                            / 48000.0)
                            .sin()
                            * 5000.0) as i16
                    })
                    .collect();
                let mut p = packet(seq);
                p.sender_id = id;
                p.payload = codec.encode(&pcm).unwrap();
                if id == 1 {
                    reference.push(p.clone(), now).unwrap();
                } else {
                    second.push(p.clone(), now).unwrap();
                }
                both.push(p.clone(), now).unwrap();
                mixed.push(p, now).unwrap();
            }
        }
        let gains = HashMap::from([(2, 0.0)]);
        for step in 0..5 {
            let time = now + PREFILL + Duration::from_millis(step * 20);
            let out = mixed.render(time, &gains);
            assert_eq!(out.len(), FRAME_SAMPLES);
            let first = reference.render(time, &HashMap::new());
            assert_eq!(out, first);
            let mut expected = vec![0.0; FRAME_SAMPLES];
            add_frame(&mut expected, &first, 1.0);
            add_frame(&mut expected, &second.render(time, &HashMap::new()), 1.0);
            assert_eq!(both.render(time, &HashMap::new()), finish_mix(&expected));
        }
    }
}
