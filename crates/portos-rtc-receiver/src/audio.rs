//! Session audio: plays the caller's Opus on this computer's speaker and,
//! when the microphone is on, sends it back as Opus.
//!
//! The session's network thread owns the codecs and calls [`Audio::play`]
//! and [`Audio::next_packet`]; it never waits on a device. The devices run
//! on a thread of their own (their streams belong to the thread that opened
//! them) and meet the network thread at two queues of 48 kHz mono samples.
//! Device rates and channel counts are converted in the device callbacks.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

use crate::resample::Linear;
use crate::wav::WavWriter;
use crate::{AudioSetup, Stats};

/// The Opus clock and the rate of both queues.
pub const RATE: u32 = 48_000;
/// Samples in one sent packet: 20 ms, as WebRTC callers expect.
pub const FRAME: usize = 960;
/// Playback starts (and restarts after running dry) once this much is queued: 40 ms.
const PRIME: usize = 1920;
/// More queued than this (250 ms) and playback skips ahead to `RESYNC`, so
/// a burst after a stall does not leave the speaker lagging for good.
const MAX_QUEUED: usize = 12_000;
const RESYNC: usize = 2880;
/// The microphone queue holds at most one second; older samples are dropped.
const MAX_CAPTURED: usize = 48_000;
/// The longest packet Opus decodes: 120 ms.
const MAX_DECODED: usize = 5760;
/// The microphone bitrate, bits a second: clear speech.
const BITRATE: i32 = 32_000;

/// 48 kHz mono samples between a device callback and the network thread.
#[derive(Default)]
struct Queue {
    samples: VecDeque<f32>,
    /// Playback only: the speaker is playing (not waiting for `PRIME`).
    primed: bool,
}

type Shared = Arc<Mutex<Queue>>;

fn lock(q: &Shared) -> MutexGuard<'_, Queue> {
    match q.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// A session's audio. Dropping it closes the devices.
pub struct Audio {
    decoder: Option<opus::Decoder>,
    playback: Option<Shared>,
    encoder: Option<opus::Encoder>,
    capture: Option<Shared>,
    pcm: Vec<f32>,
    frame: Vec<f32>,
    packet: Vec<u8>,
    stop: Option<Sender<()>>,
    devices: Option<JoinHandle<()>>,
    stats: Arc<Stats>,
    /// Debugging: what was played, and what the microphone sent.
    received_dump: Option<WavWriter>,
    sent_dump: Option<WavWriter>,
}

impl Audio {
    /// Opens the speaker and the microphone `setup` asks for. A device that
    /// cannot be opened is reported on stderr and left out: the session goes
    /// on without it. With `dump`, the received audio goes to
    /// `<dump>.received.wav` and the microphone's to `<dump>.microphone.wav`.
    pub fn open(setup: &AudioSetup, dump: Option<&Path>, stats: Arc<Stats>) -> Self {
        let (speaker, microphone) = (setup.speaker, setup.microphone);
        let wav = |suffix: &str| {
            let path = dump?.with_extension(suffix);
            WavWriter::create(&path, RATE).map_err(|e| eprintln!("rtc-receiver: cannot write {}: {e}", path.display())).ok()
        };
        let received_dump = wav("received.wav");
        let sent_dump = if microphone { wav("microphone.wav") } else { None };
        let decoder = (speaker || received_dump.is_some())
            .then(|| opus::Decoder::new(RATE, opus::Channels::Mono))
            .and_then(|r| r.map_err(log("Opus decoder")).ok());
        let encoder = microphone.then(new_encoder).and_then(|r| r.map_err(log("Opus encoder")).ok());
        let playback = (speaker && decoder.is_some()).then(Shared::default);
        let capture = encoder.as_ref().map(|_| Shared::default());
        let mut audio = Self {
            decoder,
            playback: playback.clone(),
            encoder,
            capture: capture.clone(),
            pcm: vec![0.0; MAX_DECODED],
            frame: Vec::with_capacity(FRAME),
            packet: vec![0; 1500],
            stop: None,
            devices: None,
            stats,
            received_dump,
            sent_dump,
        };
        if playback.is_none() && capture.is_none() {
            return audio;
        }
        let (stop, stopped) = mpsc::channel::<()>();
        let (speaker_name, microphone_name) = (setup.speaker_device.clone(), setup.microphone_device.clone());
        let devices = thread::Builder::new().name("rtc-audio".into()).spawn(move || {
            let host = cpal::default_host();
            let _speaker = playback.and_then(|q| open_speaker(&host, speaker_name.as_deref(), q).map_err(log("speaker")).ok());
            let _microphone = capture.and_then(|q| open_microphone(&host, microphone_name.as_deref(), q).map_err(log("microphone")).ok());
            // Hold the streams until the session drops its `Audio`.
            let _ = stopped.recv();
        });
        match devices {
            Ok(handle) => {
                audio.stop = Some(stop);
                audio.devices = Some(handle);
            }
            Err(e) => eprintln!("rtc-receiver: start the audio thread: {e}"),
        }
        audio
    }

    /// Plays one Opus packet from the caller.
    pub fn play(&mut self, packet: &[u8]) {
        self.stats.audio_packets_received.fetch_add(1, Ordering::Relaxed);
        let Some(decoder) = self.decoder.as_mut() else { return };
        let n = match decoder.decode_float(packet, &mut self.pcm, false) {
            Ok(n) => n.min(self.pcm.len()),
            Err(e) => {
                eprintln!("rtc-receiver: Opus decode: {e}");
                return;
            }
        };
        let pcm = &self.pcm[..n];
        if let Some(wav) = self.received_dump.as_mut()
            && let Err(e) = wav.write(pcm)
        {
            eprintln!("rtc-receiver: audio dump: {e}");
            self.received_dump = None;
        }
        let Some(queue) = self.playback.as_ref() else { return };
        let mut q = lock(queue);
        q.samples.extend(pcm);
        if q.samples.len() > MAX_QUEUED {
            let extra = q.samples.len() - RESYNC;
            q.samples.drain(..extra);
        }
    }

    /// The next 20 ms of the microphone as an Opus packet, once that much
    /// has been captured. The packet borrows from `self` until the next call.
    pub fn next_packet(&mut self) -> Option<&[u8]> {
        let (encoder, queue) = (self.encoder.as_mut()?, self.capture.as_ref()?);
        {
            let mut q = lock(queue);
            if q.samples.len() < FRAME {
                return None;
            }
            self.frame.clear();
            self.frame.extend(q.samples.drain(..FRAME));
        }
        if let Some(wav) = self.sent_dump.as_mut()
            && let Err(e) = wav.write(&self.frame)
        {
            eprintln!("rtc-receiver: microphone dump: {e}");
            self.sent_dump = None;
        }
        match encoder.encode_float(&self.frame, &mut self.packet) {
            Ok(n) => {
                self.stats.audio_packets_sent.fetch_add(1, Ordering::Relaxed);
                Some(&self.packet[..n])
            }
            Err(e) => {
                eprintln!("rtc-receiver: Opus encode: {e}");
                None
            }
        }
    }

    /// Drops what the microphone captured so far (before the session
    /// connects, nothing can be sent).
    pub fn discard_captured(&mut self) {
        if let Some(queue) = self.capture.as_ref() {
            lock(queue).samples.clear();
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        for wav in [self.received_dump.take(), self.sent_dump.take()].into_iter().flatten() {
            if let Err(e) = wav.finish(RATE) {
                eprintln!("rtc-receiver: audio dump: {e}");
            }
        }
        drop(self.stop.take());
        if let Some(devices) = self.devices.take() {
            let _ = devices.join();
        }
    }
}

fn new_encoder() -> Result<opus::Encoder, opus::Error> {
    let mut encoder = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)?;
    encoder.set_bitrate(opus::Bitrate::Bits(BITRATE))?;
    // Lets the caller rebuild a lost packet from the next one.
    encoder.set_inband_fec(true)?;
    Ok(encoder)
}

fn log<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) {
    move |e| eprintln!("rtc-receiver: {what}: {e}")
}

fn stream_error(e: cpal::Error) {
    eprintln!("rtc-receiver: audio device: {e}");
}

/// The device whose name contains `name` (any case), or with no name the
/// default one.
fn pick<I: Iterator<Item = cpal::Device>>(
    name: Option<&str>,
    devices: Result<I, cpal::Error>,
    default: Option<cpal::Device>,
    what: &str,
) -> Result<cpal::Device, String> {
    let Some(name) = name else { return default.ok_or_else(|| format!("this computer has no {what}")) };
    let wanted = name.to_lowercase();
    let mut seen = Vec::new();
    for device in devices.map_err(|e| e.to_string())? {
        let label = device.description().map_or_else(|_| String::new(), |d| d.name().to_owned());
        if label.to_lowercase().contains(&wanted) {
            return Ok(device);
        }
        seen.push(label);
    }
    Err(format!("no {what} named like {name:?}; this computer has: {}", seen.join(", ")))
}

fn open_speaker(host: &cpal::Host, name: Option<&str>, queue: Shared) -> Result<Stream, String> {
    let device = pick(name, host.output_devices(), host.default_output_device(), "speaker")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let stream = match format {
        SampleFormat::F32 => speaker_stream::<f32>(&device, config, queue),
        SampleFormat::I16 => speaker_stream::<i16>(&device, config, queue),
        SampleFormat::I32 => speaker_stream::<i32>(&device, config, queue),
        SampleFormat::U16 => speaker_stream::<u16>(&device, config, queue),
        other => return Err(format!("the speaker's sample format {other} is not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn speaker_stream<T>(device: &cpal::Device, config: StreamConfig, queue: Shared) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resampler = Linear::new(RATE, config.sample_rate);
    let mut ready: VecDeque<f32> = VecDeque::new();
    let fill = move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
        let frames = data.len() / channels;
        {
            let mut q = lock(&queue);
            if !q.primed && q.samples.len() >= PRIME {
                q.primed = true;
            }
            while ready.len() < frames {
                let x = if q.primed { q.samples.pop_front() } else { None };
                let Some(x) = x else {
                    // Ran dry: wait for `PRIME` again rather than stutter.
                    q.primed = false;
                    break;
                };
                resampler.push(x, |y| ready.push_back(y));
            }
        }
        for frame in data.chunks_mut(channels) {
            let y = T::from_sample(ready.pop_front().unwrap_or(0.0));
            frame.fill(y);
        }
    };
    device.build_output_stream(config, fill, stream_error, None)
}

fn open_microphone(host: &cpal::Host, name: Option<&str>, queue: Shared) -> Result<Stream, String> {
    let device = pick(name, host.input_devices(), host.default_input_device(), "microphone")?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let stream = match format {
        SampleFormat::F32 => microphone_stream::<f32>(&device, config, queue),
        SampleFormat::I16 => microphone_stream::<i16>(&device, config, queue),
        SampleFormat::I32 => microphone_stream::<i32>(&device, config, queue),
        SampleFormat::U16 => microphone_stream::<u16>(&device, config, queue),
        other => return Err(format!("the microphone's sample format {other} is not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn microphone_stream<T>(device: &cpal::Device, config: StreamConfig, queue: Shared) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut resampler = Linear::new(config.sample_rate, RATE);
    #[allow(clippy::cast_precision_loss)] // a channel count
    let scale = 1.0 / channels as f32;
    let take = move |data: &[T], _: &cpal::InputCallbackInfo| {
        let mut q = lock(&queue);
        for frame in data.chunks(channels) {
            let mono = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() * scale;
            resampler.push(mono, |y| q.samples.push_back(y));
        }
        if q.samples.len() > MAX_CAPTURED {
            let extra = q.samples.len() - MAX_CAPTURED;
            q.samples.drain(..extra);
        }
    };
    device.build_input_stream(config, take, stream_error, None)
}
