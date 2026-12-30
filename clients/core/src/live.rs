//! Live mode's parts with no device in them: a conversation in which the
//! microphone and the screen stream to one model until the user stops it.
//! The session (`Client::start_live`) opens the microphone only once the brain
//! says Live is on, and only for the company the user accepted.

use std::collections::VecDeque;

use crate::protocol::{LiveTranscript, Speaker};

/// Both ways: PCM16, mono.
pub const RATE: u32 = 24_000;
pub const CHUNK_MS: u64 = 40;
/// Bytes in one chunk.
pub const CHUNK: usize = (RATE as usize * CHUNK_MS as usize / 1000) * 2;
/// The microphone waits at most this long for the session (a slow capture);
/// then the oldest sound goes, so the model never hears the past.
const MAX_WAITING: usize = 5000 / CHUNK_MS as usize;

#[derive(Debug, Clone, PartialEq)]
pub enum Live {
    Off,
    /// live.start is out, the microphone still closed.
    Asked {
        provider: String,
        speak: bool,
    },
    On {
        /// Frames a second the model wants.
        fps: f64,
        speak: bool,
    },
}

/// Cuts microphone packets of any size into chunks.
#[derive(Default)]
pub struct Chunker {
    pending: Vec<u8>,
    ready: VecDeque<Vec<u8>>,
}

impl Chunker {
    pub fn push(&mut self, pcm: &[u8]) {
        self.pending.extend_from_slice(pcm);
        let whole = self.pending.len() / CHUNK * CHUNK;
        self.ready
            .extend(self.pending[..whole].chunks_exact(CHUNK).map(<[u8]>::to_vec));
        self.pending.drain(..whole);
        let late = self.ready.len().saturating_sub(MAX_WAITING);
        self.ready.drain(..late);
    }

    pub fn take(&mut self) -> Vec<Vec<u8>> {
        self.ready.drain(..).collect()
    }
}

/// The agent's voice on its way to the speaker.
#[derive(Default)]
pub struct Playback {
    queue: VecDeque<u8>,
    flushed: bool,
}

impl Playback {
    pub fn push(&mut self, pcm: &[u8]) {
        // Whole samples only: half a one would turn the rest into noise.
        self.queue.extend(&pcm[..pcm.len() / 2 * 2]);
    }

    /// At most `bytes` of it.
    pub fn take(&mut self, bytes: usize) -> Vec<u8> {
        let n = (bytes / 2 * 2).min(self.queue.len());
        self.queue.drain(..n).collect()
    }

    /// The user spoke over it.
    pub fn flush(&mut self) {
        self.queue.clear();
        self.flushed = true;
    }

    /// Whether the device must drop what it holds too; asked once per flush.
    pub fn take_flush(&mut self) -> bool {
        std::mem::take(&mut self.flushed)
    }
}

/// The transcript as lines: the brain sends the words so far again and again,
/// so a turn is one line, once it is over.
#[derive(Default)]
pub struct Transcript {
    turn: Option<(Speaker, String)>,
}

impl Transcript {
    pub fn push(&mut self, t: &LiveTranscript) -> Vec<String> {
        let mut out = Vec::new();
        if self.turn.as_ref().is_some_and(|(who, _)| *who != t.role) {
            out.extend(self.end());
        }
        self.turn = Some((t.role, t.text.clone()));
        if t.is_final == Some(true) {
            out.extend(self.end());
        }
        out
    }

    /// The turn that is still open, when the conversation ends.
    pub fn end(&mut self) -> Option<String> {
        let (who, text) = self.turn.take()?;
        let text = text.trim();
        let who = match who {
            Speaker::User => "you",
            Speaker::Agent => "agent",
        };
        (!text.is_empty()).then(|| format!("{who}: {text}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_packets_become_chunks_and_a_stall_keeps_the_newest() {
        let mut c = Chunker::default();
        c.push(&[1; 1000]);
        assert!(c.take().is_empty());
        c.push(&[2; CHUNK]);
        let got = c.take();
        assert_eq!((got.len(), got[0].len(), got[0][999], got[0][1000]), (1, 1920, 1, 2));
        for n in 0..=MAX_WAITING {
            c.push(&[n as u8; CHUNK]);
        }
        let got = c.take();
        assert_eq!(got.len(), MAX_WAITING);
        assert_eq!(got.last().unwrap()[CHUNK - 1], MAX_WAITING as u8);
    }

    #[test]
    fn speaking_over_the_agent_drops_what_is_queued() {
        let mut p = Playback::default();
        p.push(&[1, 2, 3, 4, 5]);
        p.push(&[6, 7]);
        assert_eq!(p.take(3), [1, 2]);
        assert_eq!(p.take(100), [3, 4, 6, 7]);
        p.push(&[8, 9]);
        assert!(!p.take_flush());
        p.flush();
        p.push(&[1, 1]);
        assert!(p.take_flush() && !p.take_flush());
        assert_eq!(p.take(100), [1, 1], "what came after the flush still plays");
    }

    #[test]
    fn a_turn_is_one_line() {
        let say = |role, text: &str, end| LiveTranscript {
            role,
            text: text.into(),
            is_final: Some(end),
        };
        let mut t = Transcript::default();
        assert!(t.push(&say(Speaker::User, "open", false)).is_empty());
        assert_eq!(t.push(&say(Speaker::User, "open notes", true)), ["you: open notes"]);
        assert!(t.push(&say(Speaker::Agent, "Opening", false)).is_empty());
        // Cut short by the user: no final one came.
        assert_eq!(t.push(&say(Speaker::User, "no", false)), ["agent: Opening"]);
        assert_eq!(t.end().as_deref(), Some("you: no"));
        assert_eq!(t.end(), None);
    }
}
