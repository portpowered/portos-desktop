//! Session audio where this build has none (Linux for now): the audio
//! stream is still negotiated, but nothing is played or captured.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::{AudioSetup, Stats};

/// Samples in one sent packet (20 ms); nothing is sent from this build.
pub const FRAME: usize = 960;

pub struct Audio {
    stats: Arc<Stats>,
}

impl Audio {
    pub fn open(setup: &AudioSetup, _dump: Option<&Path>, stats: Arc<Stats>) -> Self {
        if setup.speaker || setup.microphone {
            eprintln!("rtc-receiver: this build plays and captures no audio");
        }
        Self { stats }
    }

    /// Counts the packet (the `audio-packets-received` attribute) and drops it.
    pub fn play(&mut self, _packet: &[u8]) {
        self.stats.audio_packets_received.fetch_add(1, Ordering::Relaxed);
    }

    #[allow(clippy::unused_self)]
    pub fn next_packet(&mut self) -> Option<&[u8]> {
        None
    }

    #[allow(clippy::unused_self)]
    pub fn discard_captured(&mut self) {}
}
