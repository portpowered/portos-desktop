//! A fake `OpenAI` realtime peer, for the droid's voice page.
//!
//! The droid's page makes a WebRTC offer with the microphone and an
//! `oai-events` data channel; the real realtime server answers it, then
//! talks over that channel. [`FakePeer`] answers the same offer on loopback
//! with `str0m`, accepts the channel, sends a scripted sequence of server
//! events ([`barge_in_script`]) and appends every message the page sends to
//! a file, one JSON message a line. It sends no audio: the page drives the
//! subtitles, the speaking flag and barge-in from the events alone.
//!
//! `portos-fake-codex` answers `thread/realtime/start` with it, so the whole
//! path (page, worker, Codex, realtime peer) runs in tests.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::change::SdpOffer;
use str0m::channel::ChannelId;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

/// The file in `CODEX_HOME` the fake Codex's peer appends the page's
/// messages to.
pub const RECEIVED_FILE: &str = "realtime-received.jsonl";

/// The longest a fake call lasts.
const LIFETIME: Duration = Duration::from_mins(3);
/// The longest the peer waits for the socket before it looks at the script
/// and the stop flag again.
const PUMP: Duration = Duration::from_millis(5);

/// One scripted server event, `at` after the data channel opened.
#[derive(Debug, Clone)]
pub struct Step {
    pub at: Duration,
    pub event: Value,
}

/// The words and times of [`barge_in_script`], for the tests that check
/// what the page made of it.
pub mod script {
    /// The droid's first reply, `resp_1`: three lines, cut after the second.
    pub const FIRST: &str = "Hello there, I am the droid.";
    pub const SECOND: &str = "I can see you now.";
    /// Due 3.2 s into the reply's audio; the barge-in comes at 2.6 s.
    pub const CUT: &str = "This third line belongs to the cut reply.";
    /// `resp_1` text that arrives after the cut: it never shows.
    pub const AFTER_CUT: &str = "Words after the cut never show.";
    /// The second reply, `resp_2`, with the older event names.
    pub const NEXT: &str = "Okay, I stopped.";
    /// When `resp_1`'s audio starts, after the channel opens.
    pub const STARTED_MS: u64 = 500;
    /// When the user starts speaking over it.
    pub const BARGE_IN_MS: u64 = STARTED_MS + 2600;
    /// When `resp_2`'s audio starts and stops.
    pub const NEXT_MS: u64 = BARGE_IN_MS + 2000;
    pub const END_MS: u64 = NEXT_MS + 1500;
}

/// The droid starts a reply of three lines, the user talks over it after
/// the second (`speech_started`, then the server clears its audio), more of
/// the cut reply's words arrive late, and a second reply follows.
#[must_use]
pub fn barge_in_script() -> Vec<Step> {
    use script::{AFTER_CUT, BARGE_IN_MS, CUT, END_MS, FIRST, NEXT, NEXT_MS, SECOND, STARTED_MS};
    let at = |ms: u64, event: Value| Step { at: Duration::from_millis(ms), event };
    let delta = |id: &str, item: &str, text: &str| {
        json!({"type": "response.output_audio_transcript.delta", "response_id": id, "item_id": item,
            "output_index": 0, "content_index": 0, "delta": text})
    };
    vec![
        at(STARTED_MS, json!({"type": "output_audio_buffer.started", "response_id": "resp_1"})),
        at(STARTED_MS, delta("resp_1", "item_1", &format!("{FIRST} "))),
        at(STARTED_MS, delta("resp_1", "item_1", &format!("{SECOND} "))),
        at(STARTED_MS + 50, delta("resp_1", "item_1", &format!("{CUT} "))),
        at(BARGE_IN_MS, json!({"type": "input_audio_buffer.speech_started", "audio_start_ms": BARGE_IN_MS, "item_id": "item_u1"})),
        at(BARGE_IN_MS + 50, json!({"type": "output_audio_buffer.cleared", "response_id": "resp_1"})),
        at(BARGE_IN_MS + 150, delta("resp_1", "item_1", AFTER_CUT)),
        at(
            BARGE_IN_MS + 200,
            json!({"type": "response.output_audio_transcript.done", "response_id": "resp_1", "item_id": "item_1",
                "transcript": format!("{FIRST} {SECOND} {CUT} {AFTER_CUT}")}),
        ),
        at(
            BARGE_IN_MS + 600,
            json!({"type": "input_audio_buffer.speech_stopped", "audio_end_ms": BARGE_IN_MS + 600, "item_id": "item_u1"}),
        ),
        at(NEXT_MS, json!({"type": "output_audio_buffer.started", "response_id": "resp_2"})),
        at(NEXT_MS, json!({"type": "response.audio_transcript.delta", "response_id": "resp_2", "item_id": "item_2", "delta": NEXT})),
        at(
            NEXT_MS + 50,
            json!({"type": "response.audio_transcript.done", "response_id": "resp_2", "item_id": "item_2", "transcript": NEXT}),
        ),
        at(END_MS, json!({"type": "output_audio_buffer.stopped", "response_id": "resp_2"})),
    ]
}

/// A running fake call; dropping it hangs up.
pub struct FakePeer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakePeer {
    /// Answers `offer` (the page's SDP) on loopback and starts the call on
    /// its own thread. Returns the SDP answer. Each message the page sends
    /// on the data channel is appended to `record`, one a line.
    pub fn answer(offer: &str, script: Vec<Step>, record: &Path) -> Result<(String, FakePeer), String> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| format!("UDP socket: {e}"))?;
        let local = socket.local_addr().map_err(|e| format!("UDP socket address: {e}"))?;
        // ICE-lite: the page's browser runs the checks; this side answers them.
        let mut rtc = RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .set_ice_lite(true)
            .set_sctp_max_message_size(1 << 20)
            .build(Instant::now());
        let candidate = Candidate::host(local, "udp").map_err(|e| format!("host candidate: {e}"))?;
        rtc.add_local_candidate(candidate);
        let offer = SdpOffer::from_sdp_string(offer).map_err(|e| format!("not an SDP offer: {e}"))?;
        let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| format!("cannot answer the offer: {e}"))?.to_sdp_string();
        let out = OpenOptions::new().create(true).append(true).open(record).map_err(|e| format!("{}: {e}", record.display()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("fake-realtime".into())
            .spawn(move || {
                let mut call = Call { rtc, socket, local, script, next: 0, channel: None, out };
                call.run(&flag);
            })
            .map_err(|e| format!("start the call thread: {e}"))?;
        Ok((answer, FakePeer { stop, thread: Some(thread) }))
    }
}

impl Drop for FakePeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Call {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    script: Vec<Step>,
    next: usize,
    /// The `oai-events` channel, and when it opened.
    channel: Option<(ChannelId, Instant)>,
    out: File,
}

impl Call {
    fn run(&mut self, stop: &AtomicBool) {
        let started = Instant::now();
        let mut buf = vec![0u8; 2000];
        while !stop.load(Ordering::Relaxed) && started.elapsed() < LIFETIME {
            self.send_due();
            let timeout = loop {
                match self.rtc.poll_output() {
                    Err(_) => return,
                    Ok(Output::Timeout(t)) => break t,
                    Ok(Output::Transmit(t)) => {
                        let _ = self.socket.send_to(&t.contents, t.destination);
                    }
                    Ok(Output::Event(event)) => match event {
                        Event::ChannelOpen(id, label) if label == "oai-events" => self.channel = Some((id, Instant::now())),
                        Event::ChannelData(data) if !data.binary => {
                            let mut line = data.data;
                            line.push(b'\n');
                            let _ = self.out.write_all(&line);
                            let _ = self.out.flush();
                        }
                        Event::IceConnectionStateChange(IceConnectionState::Disconnected) => return,
                        _ => {}
                    },
                }
            };
            let wait = timeout.saturating_duration_since(Instant::now()).clamp(Duration::from_millis(1), PUMP);
            if self.socket.set_read_timeout(Some(wait)).is_err() {
                return;
            }
            let input = match self.socket.recv_from(&mut buf) {
                Ok((n, source)) => match buf[..n].try_into() {
                    Ok(contents) => {
                        Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: self.local, contents })
                    }
                    Err(_) => continue,
                },
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionReset) => {
                    Input::Timeout(Instant::now())
                }
                Err(_) => return,
            };
            if self.rtc.handle_input(input).is_err() {
                return;
            }
        }
        self.rtc.disconnect();
        while let Ok(Output::Transmit(t)) = self.rtc.poll_output() {
            let _ = self.socket.send_to(&t.contents, t.destination);
        }
    }

    /// Sends the script's events that are due.
    fn send_due(&mut self) {
        let Some((id, opened)) = self.channel else { return };
        while let Some(step) = self.script.get(self.next) {
            if opened.elapsed() < step.at {
                return;
            }
            let Some(mut channel) = self.rtc.channel(id) else { return };
            match channel.write(false, step.event.to_string().as_bytes()) {
                Ok(true) => self.next += 1,
                // The send buffer is full: try again on the next turn.
                _ => return,
            }
        }
    }
}
