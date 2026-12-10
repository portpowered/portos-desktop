//! The microphone, as 16 kHz mono frames.
//!
//! A cpal stream belongs to the thread that opened it (it is not `Send`),
//! so a thread of its own opens the device and holds the stream until the
//! [`Microphone`] is dropped. The device callback mixes to mono, converts
//! the rate and hands whole frames to a channel; it never waits.

use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use portos_jsonrpc::{RpcError, error_codes};
use tokio::sync::mpsc;

use super::resample::Resampler;
use super::wav::to_i16;
use super::{FRAME, SAMPLE_RATE};
use crate::settings::typed;

/// Frames queued for the wake loop: 3 s. Older audio is dropped when it lags.
const QUEUE: usize = 100;

fn unavailable(message: impl Into<String>) -> RpcError {
    typed(error_codes::UNAVAILABLE, "MICROPHONE_UNAVAILABLE", message)
}

/// An open microphone. Dropping it closes the device.
pub struct Microphone {
    frames: mpsc::Receiver<Vec<i16>>,
    name: String,
    stop: Option<std_mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Microphone {
    /// Opens the input device whose name contains `device` (any case), or
    /// the default one. Waits for the device to open (briefly blocking).
    pub fn open(device: Option<&str>) -> Result<Microphone, RpcError> {
        let (frames_tx, frames) = mpsc::channel(QUEUE);
        let (opened_tx, opened) = std_mpsc::sync_channel::<Result<String, String>>(1);
        let (stop, stopped) = std_mpsc::channel::<()>();
        let wanted = device.map(str::to_owned);
        let thread = thread::Builder::new()
            .name("wake-microphone".into())
            .spawn(move || {
                let host = cpal::default_host();
                match open_stream(&host, wanted.as_deref(), frames_tx) {
                    Ok((stream, name)) => {
                        let _ = opened_tx.send(Ok(name));
                        // Hold the stream until the `Microphone` is dropped.
                        let _ = stopped.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = opened_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| unavailable(format!("cannot start the microphone thread: {e}")))?;
        let mut mic = Microphone { frames, name: String::new(), stop: Some(stop), thread: Some(thread) };
        match opened.recv() {
            Ok(Ok(name)) => {
                mic.name = name;
                Ok(mic)
            }
            Ok(Err(e)) => Err(unavailable(format!("cannot open the microphone: {e}"))),
            Err(_) => Err(unavailable("the microphone thread stopped while opening the device")),
        }
    }

    /// The device's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The next frame of [`FRAME`] samples; `None` once the device is gone.
    pub async fn next_frame(&mut self) -> Option<Vec<i16>> {
        self.frames.recv().await
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn stream_error(e: cpal::Error) {
    eprintln!("agent: microphone: {e}");
}

fn label(device: &cpal::Device) -> String {
    device.description().map_or_else(|_| String::new(), |d| d.name().to_owned())
}

/// The input device whose name contains `name` (any case), or the default.
fn pick(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device, String> {
    let Some(name) = name else { return host.default_input_device().ok_or_else(|| "this computer has no microphone".to_owned()) };
    let wanted = name.to_lowercase();
    let mut seen = Vec::new();
    for device in host.input_devices().map_err(|e| e.to_string())? {
        let label = label(&device);
        if label.to_lowercase().contains(&wanted) {
            return Ok(device);
        }
        seen.push(label);
    }
    Err(format!("no microphone named like {name:?}; this computer has: {}", seen.join(", ")))
}

fn open_stream(host: &cpal::Host, name: Option<&str>, frames: mpsc::Sender<Vec<i16>>) -> Result<(Stream, String), String> {
    let device = pick(host, name)?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let stream = match format {
        SampleFormat::F32 => input_stream::<f32>(&device, config, frames),
        SampleFormat::I16 => input_stream::<i16>(&device, config, frames),
        SampleFormat::I32 => input_stream::<i32>(&device, config, frames),
        SampleFormat::U16 => input_stream::<u16>(&device, config, frames),
        other => return Err(format!("the microphone's sample format {other} is not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, label(&device)))
}

fn input_stream<T>(device: &cpal::Device, config: StreamConfig, frames: mpsc::Sender<Vec<i16>>) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resampler = Resampler::new(config.sample_rate, SAMPLE_RATE);
    #[allow(clippy::cast_precision_loss)] // a channel count
    let scale = 1.0 / channels as f32;
    let mut frame = Vec::with_capacity(FRAME);
    let take = move |data: &[T], _: &cpal::InputCallbackInfo| {
        for samples in data.chunks(channels) {
            let mono = samples.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() * scale;
            resampler.push(mono, |y| {
                frame.push(to_i16(y));
                if frame.len() == FRAME {
                    // A full queue means the loop lags: drop this frame rather than wait.
                    let _ = frames.try_send(std::mem::replace(&mut frame, Vec::with_capacity(FRAME)));
                }
            });
        }
    };
    device.build_input_stream(config, take, stream_error, None)
}
