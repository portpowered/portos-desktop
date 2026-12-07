//! The bundled RTC receiver plugin.
//!
//! It gives this computer an endpoint with the `rtc-session` 1.0 interface,
//! so a caller can connect to it the way it connects to a camera:
//! `initiate-session-with-offer` carries a full SDP offer (every ICE
//! candidate included), and the response `answer-generated-for-session`
//! carries the answer. The worker then holds the WebRTC session itself:
//! media goes straight between the caller and this worker over UDP, never
//! through plugin stdio or the runtime (architecture plan §10).
//!
//! What the computer does with a session: it receives H.264 video and shows
//! it in a window, plays the caller's Opus audio on the speaker and, when
//! the `microphone` setting is on, sends the microphone back (Windows and
//! macOS; Linux negotiates the audio stream but plays and captures nothing). A session ends when its
//! `sessionDuration` runs out, on `disconnect-session`, when the caller
//! goes away, or when the window is closed; the worker then reports
//! `session-disconnected` (only delivered when the instance is published to
//! Port OS).

#[cfg(any(windows, target_os = "macos"))]
mod audio;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "audio_none.rs"]
mod audio;
#[cfg(windows)]
#[allow(unsafe_code)]
mod dpi;
#[cfg(windows)]
#[allow(unsafe_code)]
mod mf;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
mod resample;
mod session;
mod video;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod vt;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
mod wav;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use portos_domain::protocol::{AttributesQueryParams, DispatchParams, DispatchResult, InstanceStartParams, Outcome, RoutesEnumerateResult};
use portos_domain::{Availability, CAPABILITY_PREFIX, InterfaceRef, Message, MessageHeader, WorkerRoute};
use portos_jsonrpc::{RpcError, error_codes};
use portos_plugin_sdk::{Context, Plugin};
use serde_json::{Map, Value, json};

pub use session::{Offer, Options, SessionEnd, accept_offer};
#[cfg(target_os = "macos")]
pub use video::run_windows;
pub use video::{Decoder, FrameSink, NullSink, Picture};

/// The one route this plugin offers.
pub const ROUTE_ID: &str = "receiver";
/// The longest session a caller may ask for, as in the `rtc-session` schema.
pub const MAX_SESSION_SECONDS: u64 = 3600;
/// The session length when the offer names none, as in the `rtc-session` schema.
pub const DEFAULT_SESSION_SECONDS: u64 = 60;

fn ns(interface: &str) -> String {
    format!("{CAPABILITY_PREFIX}{interface}")
}

fn invalid(reason: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(error_codes::INVALID_PARAMS, message).with_data("type", json!("INVALID_PARAMS")).with_data("reason", json!(reason))
}

/// The instance's settings (`config.schema.json`).
#[derive(Debug, Clone)]
pub struct Settings {
    pub name: String,
    /// Show received video in a window. Off: frames are decoded and counted only.
    pub show_window: bool,
    /// The address the worker offers as its ICE host candidate. Default: the
    /// address of the interface with the default route.
    pub host_address: Option<IpAddr>,
    /// Debugging: write each session's received H.264 (Annex B) to
    /// `<session id>.h264` in this directory, the received audio to
    /// `<session id>.received.wav` and the microphone's to
    /// `<session id>.microphone.wav`.
    pub debug_dump_dir: Option<std::path::PathBuf>,
    /// How sessions use the speaker and the microphone.
    pub audio: AudioSetup,
}

/// How sessions use this computer's speaker and microphone.
#[derive(Debug, Clone, Default)]
pub struct AudioSetup {
    /// Play the caller's audio on the speaker.
    pub speaker: bool,
    /// Send the microphone to the caller. Off unless set: a camera plays it
    /// on its own speaker.
    pub microphone: bool,
    /// The speaker to use: the first whose name contains this (any case).
    /// `None`: the system's default.
    pub speaker_device: Option<String>,
    /// The microphone to use, matched the same way.
    pub microphone_device: Option<String>,
}

impl Settings {
    fn from_config(config: &Value) -> Result<Self, RpcError> {
        let host_address = match config.get("host_address").and_then(Value::as_str) {
            Some(s) => Some(
                s.parse().map_err(|_| RpcError::new(error_codes::INVALID_CONFIG, format!("host_address {s:?} is not an IP address")))?,
            ),
            None => None,
        };
        Ok(Self {
            name: config.get("name").and_then(Value::as_str).unwrap_or("This computer (live view)").to_owned(),
            show_window: config.get("show_window").and_then(Value::as_bool).unwrap_or(true),
            host_address,
            debug_dump_dir: config.get("debug_dump_dir").and_then(Value::as_str).map(std::path::PathBuf::from),
            audio: AudioSetup {
                speaker: config.get("play_audio").and_then(Value::as_bool).unwrap_or(true),
                microphone: config.get("microphone").and_then(Value::as_bool).unwrap_or(false),
                speaker_device: config.get("speaker_device").and_then(Value::as_str).map(str::to_owned),
                microphone_device: config.get("microphone_device").and_then(Value::as_str).map(str::to_owned),
            },
        })
    }
}

/// Counters a caller can read as attributes, to see that media arrives.
#[derive(Debug, Default)]
pub struct Stats {
    pub frames_decoded: AtomicU64,
    pub sessions_started: AtomicU64,
    pub audio_packets_received: AtomicU64,
    pub audio_packets_sent: AtomicU64,
}

struct Live {
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    ctx: Option<Context>,
    settings: Option<Settings>,
    sessions: HashMap<String, Live>,
}

/// The plugin. One worker serves one instance.
#[derive(Default)]
pub struct RtcReceiverPlugin {
    state: Arc<Mutex<State>>,
    stats: Arc<Stats>,
}

impl RtcReceiverPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn settings(&self) -> Result<Settings, RpcError> {
        self.lock().settings.clone().ok_or_else(|| RpcError::new(error_codes::UNAVAILABLE, "not started"))
    }

    fn attributes(&self) -> Map<String, Value> {
        let active = self.lock().sessions.len();
        let mut m = Map::new();
        m.insert("active-sessions".into(), json!({"value": active}));
        m.insert("frames-decoded".into(), json!({"value": self.stats.frames_decoded.load(Ordering::Relaxed)}));
        m.insert("audio-packets-received".into(), json!({"value": self.stats.audio_packets_received.load(Ordering::Relaxed)}));
        m.insert("audio-packets-sent".into(), json!({"value": self.stats.audio_packets_sent.load(Ordering::Relaxed)}));
        m
    }

    fn initiate(&self, body: &Value) -> Result<Value, RpcError> {
        let settings = self.settings()?;
        let offer = Offer::from_body(body)?;
        if self.lock().sessions.contains_key(&offer.session_id) {
            return Err(RpcError::new(error_codes::CONFLICT, format!("session {:?} is already live", offer.session_id))
                .with_data("type", json!("CONFLICT"))
                .with_data("reason", json!("SESSION_EXISTS")));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let sink: Box<dyn FnOnce() -> Box<dyn FrameSink> + Send> = if settings.show_window {
            let title = format!("{} - {}", settings.name, offer.session_id);
            Box::new(move || video::window_sink(title))
        } else {
            Box::new(|| Box::new(NullSink))
        };
        let session_id = offer.session_id.clone();
        let state = Arc::clone(&self.state);
        let handle = tokio::runtime::Handle::try_current().ok();
        let on_end = move |end: SessionEnd| {
            eprintln!("rtc-receiver: session {session_id} ended: {end:?}");
            let ctx = {
                let mut g = match state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                g.sessions.remove(&session_id);
                g.ctx.clone()
            };
            if let (Some(ctx), Some(handle)) = (ctx, handle) {
                handle.spawn(async move {
                    // Delivered only when the instance is published to Port OS; a
                    // local-only instance has nobody to tell.
                    if let Err(e) = ctx.publish_event(ROUTE_ID, "rtc-session/session-disconnected", json!({})).await {
                        eprintln!("rtc-receiver: session-disconnected not delivered: {}", e.message);
                    }
                });
            }
        };
        let options = Options {
            host: settings.host_address,
            dump: settings.debug_dump_dir.as_deref().map(|dir| dir.join(file_name(&offer.session_id))),
            audio: settings.audio.clone(),
        };
        let answer = accept_offer(&offer, options, Arc::clone(&stop), Arc::clone(&self.stats), sink, on_end)?;
        self.lock().sessions.insert(offer.session_id.clone(), Live { stop });
        self.stats.sessions_started.fetch_add(1, Ordering::Relaxed);
        Ok(json!({"answer": {"format": "SDP", "value": {"sdp": answer}}}))
    }

    fn disconnect(&self, body: &Value) -> Result<(), RpcError> {
        let id = body.get("sessionId").and_then(Value::as_str).ok_or_else(|| invalid("SESSION_ID_REQUIRED", "sessionId is required"))?;
        match self.lock().sessions.get(id) {
            Some(live) => {
                live.stop.store(true, Ordering::Relaxed);
                Ok(())
            }
            None => Err(RpcError::new(error_codes::NOT_FOUND, format!("no live session {id:?}"))
                .with_data("type", json!("NOT_FOUND"))
                .with_data("reason", json!("SESSION_NOT_FOUND"))),
        }
    }
}

/// `id` with everything but letters, digits, `-` and `_` replaced, to name a file.
fn file_name(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// The `rtc-session` configuration this route declares: a full offer up
/// front, video the computer receives and audio both ways.
#[must_use]
pub fn rtc_configuration() -> Map<String, Value> {
    let v = json!({
        "iceMode": "FULL_OFFER",
        "sessionModes": ["SINGLE_PEER"],
        "supportedStreams": [
            {"id": "video", "mediaKind": "VIDEO", "direction": "RECVONLY", "codecs": ["video/H264"]},
            {"id": "audio", "mediaKind": "AUDIO", "direction": "SENDRECV", "codecs": ["audio/opus"]}
        ]
    });
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

impl Plugin for RtcReceiverPlugin {
    async fn validate_config(&self, config: &Value) -> Result<(), RpcError> {
        Settings::from_config(config).map(|_| ())
    }

    async fn start(&self, ctx: Context, params: InstanceStartParams) -> Result<(), RpcError> {
        let settings = Settings::from_config(&params.config)?;
        let mut g = self.lock();
        g.ctx = Some(ctx);
        g.settings = Some(settings);
        Ok(())
    }

    async fn routes(&self) -> Result<RoutesEnumerateResult, RpcError> {
        let settings = self.settings()?;
        Ok(RoutesEnumerateResult {
            revision: 1,
            routes: vec![WorkerRoute {
                native_id: ROUTE_ID.into(),
                display_name: settings.name,
                interfaces: vec![InterfaceRef {
                    name: ns("rtc-session"),
                    version: "1.0".into(),
                    messages: None,
                    configuration: Some(rtc_configuration()),
                }],
                availability: Availability::Ready,
                attributes: self.attributes(),
                ontological_types: vec!["COMPUTER".into()],
                manufacturer: None,
                model: None,
                mac_addresses: Vec::new(),
            }],
        })
    }

    async fn dispatch(&self, params: DispatchParams) -> Result<DispatchResult, RpcError> {
        if params.local_route_id != ROUTE_ID {
            return Err(RpcError::new(error_codes::NOT_FOUND, format!("no route {:?}", params.local_route_id)));
        }
        let h = &params.message.header;
        let body = &params.message.body;
        if h.namespace != ns("rtc-session") {
            return Err(RpcError::new(error_codes::UNSUPPORTED, format!("unsupported message {}/{}", h.namespace, h.name)));
        }
        let response = match h.name.as_str() {
            "initiate-session-with-offer" => Some(Message {
                header: MessageHeader {
                    namespace: h.namespace.clone(),
                    name: "answer-generated-for-session".into(),
                    version: h.version.clone(),
                },
                body: self.initiate(body)?,
            }),
            "disconnect-session" => {
                self.disconnect(body)?;
                None
            }
            other => return Err(RpcError::new(error_codes::UNSUPPORTED, format!("unsupported message rtc-session/{other}"))),
        };
        Ok(DispatchResult { outcome: Outcome::Completed, response })
    }

    async fn query_attributes(&self, _params: AttributesQueryParams) -> Result<Map<String, Value>, RpcError> {
        Ok(self.attributes())
    }

    async fn stop(&self) {
        for live in self.lock().sessions.values() {
            live.stop.store(true, Ordering::Relaxed);
        }
        // Session threads send their DTLS close and then leave the map; wait
        // for that, but not for long.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while !self.lock().sessions.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[cfg(test)]
mod tests;
