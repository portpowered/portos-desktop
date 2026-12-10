//! The wake word.
//!
//! A [`Source`] (the microphone, or a WAV file for tests and demos) yields
//! 16 kHz mono frames of 30 ms; a [`Detector`] decides when the wake word
//! was said. [`spawn_wake_loop`] runs the two and reports each wake. It
//! drops audio while paused: during a session the avatar's webview owns the
//! microphone.

use std::path::PathBuf;
use std::time::Duration;

use portos_jsonrpc::RpcError;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::settings::{Settings, WakeEngine, invalid_config};

#[cfg(any(windows, target_os = "macos"))]
pub mod mic;
mod resample;
pub mod template;
pub mod tone;
pub mod wav;

pub use template::TemplateDetector;
pub use tone::ToneDetector;

/// The rate of all wake audio.
pub const SAMPLE_RATE: u32 = 16_000;
/// Samples in one frame: 30 ms.
pub const FRAME: usize = 480;
/// How long one frame lasts.
pub const FRAME_PERIOD: Duration = Duration::from_millis(30);

/// Decides, frame by frame, whether the wake word was said.
pub trait Detector: Send {
    /// One frame of [`FRAME`] samples; true when the wake word just ended.
    fn feed(&mut self, frame: &[i16]) -> bool;
    /// Forgets the audio so far (after a pause).
    fn reset(&mut self) {}
}

/// Where wake audio comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A WAV file, played once at real-time pace; the loop then ends.
    Wav(PathBuf),
    /// The input device whose name contains this (any case), or the default.
    Microphone(Option<String>),
}

/// The configured detector; `None` when the wake word is off.
pub fn detector(settings: &Settings) -> Result<Option<Box<dyn Detector>>, RpcError> {
    Ok(match settings.wake_engine {
        WakeEngine::Off => None,
        WakeEngine::Tone => Some(Box::new(ToneDetector::new())),
        WakeEngine::Template => {
            let Some(path) = settings.wake_model.as_deref() else {
                return Err(invalid_config(
                    "WAKE_MODEL_REQUIRED",
                    "wake_engine \"template\" needs wake_model, a file from `portos agent wake-enroll`",
                ));
            };
            let model = template::Model::load(path)?;
            Some(Box::new(TemplateDetector::new(model, settings.wake_threshold)))
        }
    })
}

/// The configured source: `wake_wav` if set, else the microphone.
#[must_use]
pub fn source(settings: &Settings) -> Source {
    match &settings.wake_wav {
        Some(path) => Source::Wav(path.clone()),
        None => Source::Microphone(settings.microphone_device.clone()),
    }
}

/// A running wake loop. Dropping it stops the loop (and closes the microphone).
pub struct WakeLoop {
    task: JoinHandle<()>,
}

impl WakeLoop {
    /// The loop ended: its WAV file played out, the microphone went away,
    /// or the receiver of wakes was dropped.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }
}

impl Drop for WakeLoop {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts reading `source` into `detector` on the current Tokio runtime,
/// sending `()` on `out` for each wake. While `*paused` is true, frames are
/// dropped and the detector is reset. A wake that finds `out` full is
/// dropped (one is already pending). Opening the source can fail:
/// `INVALID_CONFIG`/`WAKE_WAV_INVALID` for an unreadable WAV file,
/// `UNAVAILABLE`/`MICROPHONE_UNAVAILABLE` for the microphone. Opening the
/// microphone blocks briefly while the device starts.
pub fn spawn_wake_loop(
    source: Source,
    detector: Box<dyn Detector>,
    paused: watch::Receiver<bool>,
    out: mpsc::Sender<()>,
) -> Result<WakeLoop, RpcError> {
    spawn_paced(source, detector, paused, out, Some(FRAME_PERIOD))
}

/// [`spawn_wake_loop`] with a WAV file paced at `pace` a frame, or as fast as
/// it can go with `None` (tests).
pub(crate) fn spawn_paced(
    source: Source,
    detector: Box<dyn Detector>,
    paused: watch::Receiver<bool>,
    out: mpsc::Sender<()>,
    pace: Option<Duration>,
) -> Result<WakeLoop, RpcError> {
    let runtime =
        tokio::runtime::Handle::try_current().map_err(|e| RpcError::internal(format!("the wake loop needs a Tokio runtime: {e}")))?;
    let frames = Frames::open(source, pace)?;
    Ok(WakeLoop { task: runtime.spawn(run(frames, detector, paused, out)) })
}

enum Frames {
    Wav {
        frames: std::vec::IntoIter<Vec<i16>>,
        pace: Option<tokio::time::Interval>,
    },
    #[cfg(any(windows, target_os = "macos"))]
    Microphone(mic::Microphone),
}

impl Frames {
    fn open(source: Source, pace: Option<Duration>) -> Result<Self, RpcError> {
        match source {
            Source::Wav(path) => {
                let frames = wav::frames(&path)
                    .map_err(|e| invalid_config("WAKE_WAV_INVALID", format!("cannot read wake_wav {}: {e}", path.display())))?;
                // Bursts catch up after a stall, so the file keeps real time.
                let pace = pace.map(tokio::time::interval);
                Ok(Frames::Wav { frames: frames.into_iter(), pace })
            }
            #[cfg(any(windows, target_os = "macos"))]
            Source::Microphone(device) => Ok(Frames::Microphone(mic::Microphone::open(device.as_deref())?)),
            #[cfg(not(any(windows, target_os = "macos")))]
            Source::Microphone(_) => Err(crate::settings::typed(
                portos_jsonrpc::error_codes::UNAVAILABLE,
                "MICROPHONE_UNAVAILABLE",
                "the wake word cannot use a microphone on this platform; set wake_wav",
            )),
        }
    }

    async fn next(&mut self) -> Option<Vec<i16>> {
        match self {
            Frames::Wav { frames, pace } => {
                match pace {
                    Some(interval) => {
                        interval.tick().await;
                    }
                    None => tokio::task::yield_now().await,
                }
                frames.next()
            }
            #[cfg(any(windows, target_os = "macos"))]
            Frames::Microphone(mic) => mic.next_frame().await,
        }
    }
}

async fn run(mut frames: Frames, mut detector: Box<dyn Detector>, paused: watch::Receiver<bool>, out: mpsc::Sender<()>) {
    let mut was_paused = false;
    while let Some(frame) = frames.next().await {
        if out.is_closed() {
            return;
        }
        let pause = *paused.borrow();
        if pause != was_paused {
            detector.reset();
            was_paused = pause;
        }
        if pause {
            continue;
        }
        if detector.feed(&frame) {
            match out.try_send(()) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(())) => {}
                Err(mpsc::error::TrySendError::Closed(())) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use portos_jsonrpc::error_codes;

    use super::tone::tests::sine;
    use super::*;

    /// Plays `audio` through a tone detector; the wakes reported.
    async fn wakes(audio: &[i16], paused: bool) -> usize {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wake.wav");
        wav::write(&path, SAMPLE_RATE, audio).unwrap();
        let (_pause_tx, pause_rx) = watch::channel(paused);
        let (tx, mut rx) = mpsc::channel(8);
        let _wake = spawn_paced(Source::Wav(path), Box::new(ToneDetector::new()), pause_rx, tx, None).unwrap();
        // The loop ends with the file and drops its sender.
        let mut n = 0;
        while rx.recv().await.is_some() {
            n += 1;
        }
        n
    }

    #[tokio::test]
    async fn loop_reports_one_wake_per_tone_and_none_while_paused() {
        let mut audio = vec![0i16; 8_000];
        audio.extend(sine(1000.0, 0.4, 1.0));
        audio.extend(vec![0; 8_000]);
        assert_eq!(wakes(&audio, true).await, 0);
        assert_eq!(wakes(&audio, false).await, 1);
        // Two bursts, two wakes.
        let twice: Vec<i16> = audio.iter().chain(&audio).copied().collect();
        assert_eq!(wakes(&twice, false).await, 2);
    }

    #[tokio::test]
    async fn loop_paces_a_wav_file_in_real_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.wav");
        wav::write(&path, SAMPLE_RATE, &vec![0; FRAME * 5]).unwrap();
        let (_pause_tx, pause_rx) = watch::channel(false);
        let (tx, mut rx) = mpsc::channel(1);
        let started = tokio::time::Instant::now();
        let _wake = spawn_wake_loop(Source::Wav(path), Box::new(ToneDetector::new()), pause_rx, tx).unwrap();
        assert!(rx.recv().await.is_none());
        // Five frames at 30 ms: the first plays at once.
        assert!(started.elapsed() >= Duration::from_millis(115), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn bad_sources_are_typed() {
        let reason = |e: RpcError| (e.code, e.data.and_then(|d| d.get("reason").cloned()).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let (_pause_tx, pause_rx) = watch::channel(false);
        let (tx, _rx) = mpsc::channel(1);
        let e = spawn_wake_loop(Source::Wav(dir.path().join("missing.wav")), Box::new(ToneDetector::new()), pause_rx, tx).err().unwrap();
        assert_eq!(reason(e), (error_codes::INVALID_CONFIG, "WAKE_WAV_INVALID".into()));
    }

    #[test]
    fn settings_pick_the_detector_and_source() {
        let settings = |config: serde_json::Value| Settings::from_config(&config).unwrap();
        assert!(detector(&settings(serde_json::json!({"wake_engine": "off"}))).unwrap().is_none());
        assert!(detector(&settings(serde_json::json!({"wake_engine": "tone"}))).unwrap().is_some());
        let e = detector(&settings(serde_json::json!({"wake_model": "no/such/model.json"}))).err().unwrap();
        assert_eq!(e.data.and_then(|d| d.get("reason").cloned()).unwrap(), "WAKE_MODEL_INVALID");
        assert_eq!(source(&settings(serde_json::json!({"wake_engine": "off", "wake_wav": "a.wav"}))), Source::Wav("a.wav".into()));
        assert_eq!(
            source(&settings(serde_json::json!({"wake_engine": "off", "microphone_device": "USB"}))),
            Source::Microphone(Some("USB".into()))
        );
    }
}
