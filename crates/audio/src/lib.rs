use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, Host, Sample, SampleFormat, Stream, StreamConfig,
};
use thiserror::Error;

#[cfg(feature = "opus-codec")]
use opus::{Application, Channels, Decoder, Encoder};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 1;
pub const FRAME_DURATION_MS: u32 = 20;
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE / 1_000 * FRAME_DURATION_MS) as usize;
pub const MAX_OPUS_PACKET: usize = 1_276;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio device is unavailable")]
    NoDevice,
    #[error("unsupported audio sample format")]
    UnsupportedSampleFormat,
    #[error("audio backend error: {0}")]
    Backend(String),
    #[cfg(feature = "opus-codec")]
    #[error("Opus error: {0}")]
    Opus(#[from] opus::Error),
}

#[cfg(feature = "opus-codec")]
pub struct VoiceCodec {
    encoder: Encoder,
    decoder: Decoder,
}

#[cfg(not(feature = "opus-codec"))]
pub struct VoiceCodec;

#[cfg(feature = "opus-codec")]
impl VoiceCodec {
    pub fn new() -> Result<Self, AudioError> {
        Ok(Self {
            encoder: Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip)?,
            decoder: Decoder::new(SAMPLE_RATE, Channels::Mono)?,
        })
    }

    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError> {
        if pcm.len() != FRAME_SAMPLES {
            return Err(AudioError::Backend(format!(
                "expected {} samples, got {}",
                FRAME_SAMPLES,
                pcm.len()
            )));
        }
        let mut output = vec![0u8; MAX_OPUS_PACKET];
        let size = self.encoder.encode(pcm, &mut output)?;
        output.truncate(size);
        Ok(output)
    }

    pub fn decode(&mut self, encoded: &[u8]) -> Result<Vec<i16>, AudioError> {
        let mut output = vec![0i16; FRAME_SAMPLES];
        let samples = self.decoder.decode(encoded, &mut output, false)?;
        output.truncate(samples);
        Ok(output)
    }

    pub fn decode_loss(&mut self) -> Result<Vec<i16>, AudioError> {
        let mut output = vec![0i16; FRAME_SAMPLES];
        let samples = self.decoder.decode(&[], &mut output, false)?;
        output.truncate(samples);
        Ok(output)
    }
}

#[cfg(not(feature = "opus-codec"))]
impl VoiceCodec {
    /// Development fallback used when libopus/CMake is unavailable.
    /// Enable `opus-codec` for production voice packets.
    pub fn new() -> Result<Self, AudioError> {
        Ok(Self)
    }

    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError> {
        if pcm.len() != FRAME_SAMPLES {
            return Err(AudioError::Backend(format!(
                "expected {} samples, got {}",
                FRAME_SAMPLES,
                pcm.len()
            )));
        }
        // A one-byte signed PCM fallback keeps a development datagram below
        // the usual QUIC path MTU. It is deliberately not used for release
        // builds; enable `opus-codec` for voice quality and compression.
        Ok(pcm
            .iter()
            .map(|sample| ((*sample as i32 + 32_768) / 256) as u8)
            .collect())
    }

    pub fn decode(&mut self, encoded: &[u8]) -> Result<Vec<i16>, AudioError> {
        if encoded.len() != FRAME_SAMPLES {
            return Err(AudioError::Backend("invalid PCM fallback frame".into()));
        }
        Ok(encoded
            .iter()
            .map(|sample| (*sample as i16 - 128) * 256)
            .collect())
    }

    pub fn decode_loss(&mut self) -> Result<Vec<i16>, AudioError> {
        Ok(vec![0; FRAME_SAMPLES])
    }
}

pub fn default_host() -> Host {
    cpal::default_host()
}

pub fn input_devices(host: &Host) -> Result<Vec<String>, AudioError> {
    let devices = host
        .input_devices()
        .map_err(|error| AudioError::Backend(error.to_string()))?;
    Ok(devices.filter_map(|device| device.name().ok()).collect())
}

pub fn output_devices(host: &Host) -> Result<Vec<String>, AudioError> {
    let devices = host
        .output_devices()
        .map_err(|error| AudioError::Backend(error.to_string()))?;
    Ok(devices.filter_map(|device| device.name().ok()).collect())
}

pub struct AudioCapture {
    _stream: Stream,
}

impl AudioCapture {
    pub fn start(
        device: &Device,
        frames: Arc<Mutex<VecDeque<Vec<i16>>>>,
    ) -> Result<Self, AudioError> {
        let supported = device
            .default_input_config()
            .map_err(|error| AudioError::Backend(error.to_string()))?;
        let config = supported.config();
        if config.sample_rate.0 != SAMPLE_RATE {
            return Err(AudioError::Backend(format!(
                "микрофон использует {} Гц, требуется {} Гц",
                config.sample_rate.0, SAMPLE_RATE
            )));
        }
        let channels = config.channels as usize;
        let err_fn = |error| eprintln!("audio input error: {error}");
        let stream = match supported.sample_format() {
            SampleFormat::I16 => build_input::<i16>(device, &config, channels, frames, err_fn)?,
            SampleFormat::U16 => build_input::<u16>(device, &config, channels, frames, err_fn)?,
            SampleFormat::F32 => build_input::<f32>(device, &config, channels, frames, err_fn)?,
            _ => return Err(AudioError::UnsupportedSampleFormat),
        };
        stream
            .play()
            .map_err(|error| AudioError::Backend(error.to_string()))?;
        Ok(Self { _stream: stream })
    }
}

pub struct AudioPlayback {
    _stream: Stream,
}

impl AudioPlayback {
    pub fn start(device: &Device, samples: Arc<Mutex<VecDeque<i16>>>) -> Result<Self, AudioError> {
        let supported = device
            .default_output_config()
            .map_err(|error| AudioError::Backend(error.to_string()))?;
        let config = supported.config();
        if config.sample_rate.0 != SAMPLE_RATE {
            return Err(AudioError::Backend(format!(
                "устройство вывода использует {} Гц, требуется {} Гц",
                config.sample_rate.0, SAMPLE_RATE
            )));
        }
        let channels = config.channels as usize;
        let err_fn = |error| eprintln!("audio output error: {error}");
        let stream = match supported.sample_format() {
            SampleFormat::I16 => build_output::<i16>(device, &config, channels, samples, err_fn)?,
            SampleFormat::U16 => build_output::<u16>(device, &config, channels, samples, err_fn)?,
            SampleFormat::F32 => build_output::<f32>(device, &config, channels, samples, err_fn)?,
            _ => return Err(AudioError::UnsupportedSampleFormat),
        };
        stream
            .play()
            .map_err(|error| AudioError::Backend(error.to_string()))?;
        Ok(Self { _stream: stream })
    }
}

fn build_input<T>(
    device: &Device,
    config: &StreamConfig,
    channels: usize,
    frames: Arc<Mutex<VecDeque<Vec<i16>>>>,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<Stream, AudioError>
where
    T: cpal::SizedSample + cpal::Sample + Send + 'static,
    i16: cpal::FromSample<T>,
{
    let mut pending = Vec::with_capacity(FRAME_SAMPLES);
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                for frame in data.chunks(channels.max(1)) {
                    let mixed = frame
                        .iter()
                        .map(|sample| sample.to_sample::<i16>() as i32)
                        .sum::<i32>()
                        / frame.len().max(1) as i32;
                    pending.push(mixed.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
                    if pending.len() == FRAME_SAMPLES {
                        if let Ok(mut queue) = frames.lock() {
                            queue.push_back(std::mem::take(&mut pending));
                        }
                        pending = Vec::with_capacity(FRAME_SAMPLES);
                    }
                }
            },
            err_fn,
            None,
        )
        .map_err(|error| AudioError::Backend(error.to_string()))?;
    Ok(stream)
}

fn build_output<T>(
    device: &Device,
    config: &StreamConfig,
    channels: usize,
    samples: Arc<Mutex<VecDeque<i16>>>,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<Stream, AudioError>
where
    T: cpal::SizedSample + cpal::Sample + cpal::FromSample<i16> + Send + 'static,
{
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                if let Ok(mut queue) = samples.lock() {
                    for frame in data.chunks_mut(channels.max(1)) {
                        let sample = queue.pop_front().unwrap_or(0).to_sample::<T>();
                        for channel in frame {
                            *channel = sample;
                        }
                    }
                } else {
                    for frame in data.chunks_mut(channels.max(1)) {
                        for channel in frame {
                            *channel = 0i16.to_sample::<T>();
                        }
                    }
                }
            },
            err_fn,
            None,
        )
        .map_err(|error| AudioError::Backend(error.to_string()))?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_round_trip_has_a_frame() {
        let mut codec = VoiceCodec::new().unwrap();
        let input = vec![0i16; FRAME_SAMPLES];
        let encoded = codec.encode(&input).unwrap();
        assert!(!encoded.is_empty());
        let decoded = codec.decode(&encoded).unwrap();
        assert_eq!(decoded.len(), FRAME_SAMPLES);
    }
}
