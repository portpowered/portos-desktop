//! The instance's `[config]` (`plugin/config.schema.json`).

use std::path::PathBuf;
use std::time::Duration;

use portos_jsonrpc::{ErrorCode, RpcError, error_codes};
use serde_json::{Value, json};

/// A typed error: `data.type` from the code, and `data.reason`.
pub(crate) fn typed(code: ErrorCode, reason: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(code, message).with_data("reason", json!(reason))
}

pub(crate) fn invalid_config(reason: &str, message: impl Into<String>) -> RpcError {
    typed(error_codes::INVALID_CONFIG, reason, message)
}

/// How the droid talks back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    /// `GPT-Live` (realtime v3) in the `ChatGPT` account's voice.
    Live,
    /// The Realtime API (v2); needs the patched Codex.
    Realtime,
    /// No voice call: text turns and captions only.
    Off,
}

/// The wake-word engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeEngine {
    /// The enrolled wake word (`portos agent wake-enroll`): a template matcher.
    Template,
    /// Fires on a sustained 1 kHz tone: tests and demos.
    Tone,
    Off,
}

/// Whether the worker opens the avatar window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarMode {
    Window,
    /// The avatar server only: tests, or another screen showing the page.
    None,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub name: String,
    pub codex_path: Option<PathBuf>,
    pub portos_path: Option<PathBuf>,
    pub model: Option<String>,
    pub voice: Voice,
    /// The voice the droid speaks in (`voice_name`), such as `juniper`;
    /// `None` keeps GPT-Live's account voice (and the Realtime API's `marin`).
    pub voice_name: Option<String>,
    pub wake_engine: WakeEngine,
    pub wake_model: Option<PathBuf>,
    pub wake_threshold: f32,
    /// Read wake audio from this WAV file instead of the microphone.
    pub wake_wav: Option<PathBuf>,
    pub microphone_device: Option<String>,
    pub avatar: AvatarMode,
    /// The avatar server's port; 0 picks a free one.
    pub avatar_port: u16,
    pub vrm: Option<PathBuf>,
    /// A character pack's folder ([`crate::character`]); it comes before
    /// `vrm`.
    pub character: Option<PathBuf>,
    pub session_idle: Duration,
    /// Safeguards off: Codex runs with full access and no approvals.
    pub unattended: bool,
    /// The voice call also opens the camera, and the brain gets the `camera`
    /// tool, which returns what it sees now. On a Realtime API call
    /// (`voice = "realtime"`) the page also shows the model a frame when the
    /// user starts speaking. Off by default. See [`Settings::sees`].
    pub camera: bool,
    /// The droid's window plays short sounds as a call starts, connects
    /// and ends (`sounds`, on by default).
    pub sounds: bool,
}

fn text(config: &Value, key: &str) -> Option<String> {
    config.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn path(config: &Value, key: &str) -> Option<PathBuf> {
    text(config, key).map(PathBuf::from)
}

impl Settings {
    /// The call opens the camera and the brain has the `camera` tool:
    /// `camera` with a voice.
    #[must_use]
    pub fn sees(&self) -> bool {
        self.camera && self.voice != Voice::Off
    }

    /// The page also sends the realtime model camera stills when the user
    /// starts speaking: `camera` on a Realtime API call. GPT-Live
    /// (`voice = "live"`) takes no image items; one ends its call.
    #[must_use]
    pub fn stills(&self) -> bool {
        self.camera && self.voice == Voice::Realtime
    }

    pub fn from_config(config: &Value) -> Result<Self, RpcError> {
        let voice = match text(config, "voice").as_deref() {
            None | Some("live") => Voice::Live,
            Some("realtime") => Voice::Realtime,
            Some("off") => Voice::Off,
            Some(other) => return Err(invalid_config("VOICE_INVALID", format!("voice {other:?} is not live, realtime or off"))),
        };
        let voice_name = text(config, "voice_name");
        if let Some(name) = &voice_name
            && !(name.len() <= 32 && name.bytes().all(|b| b.is_ascii_lowercase()))
        {
            return Err(invalid_config(
                "VOICE_NAME_INVALID",
                format!("voice_name {name:?} is not a voice name (lowercase letters, such as juniper)"),
            ));
        }
        let wake_engine = match text(config, "wake_engine").as_deref() {
            None | Some("template") => WakeEngine::Template,
            Some("tone") => WakeEngine::Tone,
            Some("off") => WakeEngine::Off,
            Some(other) => {
                return Err(invalid_config("WAKE_ENGINE_INVALID", format!("wake_engine {other:?} is not template, tone or off")));
            }
        };
        let avatar = match text(config, "avatar").as_deref() {
            None | Some("window") => AvatarMode::Window,
            Some("none") => AvatarMode::None,
            Some(other) => return Err(invalid_config("AVATAR_INVALID", format!("avatar {other:?} is not window or none"))),
        };
        let wake_model = path(config, "wake_model");
        if wake_engine == WakeEngine::Template && wake_model.is_none() {
            return Err(invalid_config(
                "WAKE_MODEL_REQUIRED",
                "wake_engine \"template\" needs wake_model, a file from `portos agent wake-enroll`; or set wake_engine = \"off\"",
            ));
        }
        #[allow(clippy::cast_possible_truncation)]
        let wake_threshold = config.get("wake_threshold").and_then(Value::as_f64).unwrap_or(0.5) as f32;
        if !(0.0..=1.0).contains(&wake_threshold) {
            return Err(invalid_config("WAKE_THRESHOLD_INVALID", "wake_threshold must be from 0 to 1"));
        }
        let idle = config.get("session_idle_seconds").and_then(Value::as_u64).unwrap_or(30);
        if !(5..=3600).contains(&idle) {
            return Err(invalid_config("SESSION_IDLE_INVALID", "session_idle_seconds must be from 5 to 3600"));
        }
        let avatar_port = match config.get("avatar_port").and_then(Value::as_u64) {
            None => 0,
            Some(p) => u16::try_from(p).map_err(|_| invalid_config("AVATAR_PORT_INVALID", "avatar_port must be from 0 to 65535"))?,
        };
        Ok(Self {
            name: text(config, "name").unwrap_or_else(|| "Droid".to_owned()),
            codex_path: path(config, "codex_path"),
            portos_path: path(config, "portos_path"),
            model: text(config, "model"),
            voice,
            voice_name,
            wake_engine,
            wake_model,
            wake_threshold,
            wake_wav: path(config, "wake_wav"),
            microphone_device: text(config, "microphone_device"),
            avatar,
            avatar_port,
            vrm: path(config, "vrm"),
            character: path(config, "character"),
            session_idle: Duration::from_secs(idle),
            unattended: config.get("unattended").and_then(Value::as_bool).unwrap_or(true),
            camera: config.get("camera").and_then(Value::as_bool).unwrap_or(false),
            sounds: config.get("sounds").and_then(Value::as_bool).unwrap_or(true),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn reason(e: &RpcError) -> Value {
        e.data.as_ref().and_then(|d| d.get("reason")).cloned().unwrap_or(Value::Null)
    }

    #[test]
    fn settings_defaults() {
        let s = Settings::from_config(&json!({"wake_model": "computer.wake.json"})).unwrap();
        assert_eq!(s.name, "Droid");
        assert_eq!(s.voice, Voice::Live);
        assert_eq!(s.wake_engine, WakeEngine::Template);
        assert_eq!(s.avatar, AvatarMode::Window);
        assert_eq!(s.session_idle, Duration::from_secs(30));
        assert!(s.unattended);
        assert!(!s.camera);
        assert!(s.sounds);
        assert!(!Settings::from_config(&json!({"wake_engine": "off", "sounds": false})).unwrap().sounds);
        assert_eq!(s.voice_name, None, "GPT-Live's account voice");
        let named = Settings::from_config(&json!({"wake_engine": "off", "voice_name": "juniper"})).unwrap();
        assert_eq!(named.voice_name.as_deref(), Some("juniper"));
        let live = Settings::from_config(&json!({"wake_engine": "off", "camera": true})).unwrap();
        assert!(live.sees() && !live.stills(), "GPT-Live sees through the tool only");
        let realtime = Settings::from_config(&json!({"wake_engine": "off", "camera": true, "voice": "realtime"})).unwrap();
        assert!(realtime.sees() && realtime.stills());
        assert!(!Settings::from_config(&json!({"wake_engine": "off", "voice": "realtime"})).unwrap().sees());
        let mute = Settings::from_config(&json!({"wake_engine": "off", "camera": true, "voice": "off"})).unwrap();
        assert!(!mute.sees() && !mute.stills(), "no call, no camera");
        assert!((s.wake_threshold - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn template_needs_model() {
        let e = Settings::from_config(&json!({})).unwrap_err();
        assert_eq!(e.code, error_codes::INVALID_CONFIG);
        assert_eq!(reason(&e), json!("WAKE_MODEL_REQUIRED"));
        assert!(Settings::from_config(&json!({"wake_engine": "off"})).is_ok());
    }

    #[test]
    fn bad_values_are_typed() {
        for (config, why) in [
            (json!({"wake_engine": "off", "voice": "loud"}), "VOICE_INVALID"),
            (json!({"wake_engine": "off", "voice_name": "Juniper; rm"}), "VOICE_NAME_INVALID"),
            (json!({"wake_engine": "nope"}), "WAKE_ENGINE_INVALID"),
            (json!({"wake_engine": "off", "avatar": "huge"}), "AVATAR_INVALID"),
            (json!({"wake_engine": "off", "session_idle_seconds": 1}), "SESSION_IDLE_INVALID"),
            (json!({"wake_engine": "off", "wake_threshold": 2.0}), "WAKE_THRESHOLD_INVALID"),
        ] {
            assert_eq!(reason(&Settings::from_config(&config).unwrap_err()), json!(why));
        }
    }
}
