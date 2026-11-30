mod noise;
mod resample;
pub use noise::NoiseReduction;
use resample::Resampler;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, Host, Sample, SampleFormat, Stream, StreamConfig,
};
use thiserror::Error;

use opus_rs::{Application, OpusDecoder, OpusEncoder};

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
    #[error("Opus error: {0}")]
    Opus(String),
}

pub struct VoiceCodec {
    encoder: OpusEncoder,
    decoder: VoiceDecoder,
}

pub struct VoiceDecoder {
    decoder: OpusDecoder,
}

impl VoiceCodec {
    pub fn new() -> Result<Self, AudioError> {
        Ok(Self {
            encoder: OpusEncoder::new(SAMPLE_RATE as i32, CHANNELS, Application::Voip)
                .map_err(|error| AudioError::Opus(error.to_string()))?,
            decoder: VoiceDecoder::new()?,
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
        let size = self
            .encoder
            .encode_i16(pcm, FRAME_SAMPLES, &mut output)
            .map_err(|error| AudioError::Opus(error.to_string()))?;
        output.truncate(size);
        Ok(output)
    }

    pub fn decode(&mut self, encoded: &[u8]) -> Result<Vec<i16>, AudioError> {
        self.decoder.decode(encoded)
    }

    pub fn decode_loss(&mut self) -> Result<Vec<i16>, AudioError> {
        self.decoder.decode_loss()
    }
}

impl VoiceDecoder {
    pub fn new() -> Result<Self, AudioError> {
        Ok(Self {
            decoder: OpusDecoder::new(SAMPLE_RATE as i32, CHANNELS)
                .map_err(|error| AudioError::Opus(error.to_string()))?,
        })
    }

    pub fn decode(&mut self, encoded: &[u8]) -> Result<Vec<i16>, AudioError> {
        let mut output = vec![0.0f32; FRAME_SAMPLES];
        let samples = self
            .decoder
            .decode(encoded, FRAME_SAMPLES, &mut output)
            .map_err(|error| AudioError::Opus(error.to_string()))?;
        Ok(output[..samples]
            .iter()
            .map(|sample| (sample.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect())
    }

    pub fn decode_loss(&mut self) -> Result<Vec<i16>, AudioError> {
        self.decode(&[])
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

pub fn input_device(host: &Host, requested_name: Option<&str>) -> Result<Device, AudioError> {
    if let Some(requested_name) = requested_name {
        let mut devices = host
            .input_devices()
            .map_err(|error| AudioError::Backend(error.to_string()))?;
        return devices
            .find(|device| device.name().ok().as_deref() == Some(requested_name))
            .ok_or(AudioError::NoDevice);
    }
    host.default_input_device().ok_or(AudioError::NoDevice)
}

pub fn output_devices(host: &Host) -> Result<Vec<String>, AudioError> {
    let devices = host
        .output_devices()
        .map_err(|error| AudioError::Backend(error.to_string()))?;
    Ok(devices.filter_map(|device| device.name().ok()).collect())
}

pub fn output_device(host: &Host, requested_name: Option<&str>) -> Result<Device, AudioError> {
    if let Some(requested_name) = requested_name {
        let mut devices = host
            .output_devices()
            .map_err(|error| AudioError::Backend(error.to_string()))?;
        return devices
            .find(|device| device.name().ok().as_deref() == Some(requested_name))
            .ok_or(AudioError::NoDevice);
    }
    host.default_output_device().ok_or(AudioError::NoDevice)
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
        let channels = config.channels as usize;
        let err_fn = |error| tracing::error!(%error, "audio input error");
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
        let channels = config.channels as usize;
        let err_fn = |error| tracing::error!(%error, "audio output error");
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
    let mut converter = Resampler::new(config.sample_rate.0, SAMPLE_RATE)?;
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
                    converter.push(
                        mixed.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                        |sample| {
                            pending.push(sample);
                            if pending.len() == FRAME_SAMPLES {
                                if let Ok(mut queue) = frames.lock() {
                                    if queue.len() >= 5 {
                                        queue.pop_front();
                                    }
                                    queue.push_back(std::mem::take(&mut pending));
                                }
                                pending = Vec::with_capacity(FRAME_SAMPLES);
                            }
                        },
                    );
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
    let mut converter = Resampler::new(SAMPLE_RATE, config.sample_rate.0)?;
    let mut ready = VecDeque::with_capacity(32);
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                if let Ok(mut queue) = samples.lock() {
                    for frame in data.chunks_mut(channels.max(1)) {
                        while ready.is_empty() {
                            converter.push(queue.pop_front().unwrap_or(0), |s| ready.push_back(s));
                        }
                        let sample = ready.pop_front().unwrap().to_sample::<T>();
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
        let input: Vec<i16> = (0..FRAME_SAMPLES)
            .map(|index| {
                let phase = index as f32 / SAMPLE_RATE as f32 * 440.0 * std::f32::consts::TAU;
                (phase.sin() * 10_000.0) as i16
            })
            .collect();
        let encoded = codec.encode(&input).unwrap();
        assert!(!encoded.is_empty());
        assert!(encoded.len() <= MAX_OPUS_PACKET);
        let decoded = codec.decode(&encoded).unwrap();
        assert_eq!(decoded.len(), FRAME_SAMPLES);
    }
}
