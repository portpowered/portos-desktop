//! Gestures the droid's voice says it makes.
//!
//! The voice model on a call (GPT-Live above all) answers "can you wave?"
//! in words ("Hi there!", "Waving back", "Sure, nodding along") and seldom
//! hands the movement to the brain, whose `gesture` tool would play it; it
//! has no tools of its own. So the worker reads the call's transcript as it
//! is said and plays what the droid says it does, through the same
//! [`Gestures`](crate::avatar::Gestures) as the tool:
//!
//! - The droid's own words name the movement: `wave`, `waves`, `waving`;
//!   `nod`, `nods`, `nodding`; `shake my head`, `shaking my head`;
//!   `thumbs up`. Not in a clause that says it cannot (`can't`, `cannot`,
//!   `won't`, `don't`, `unable`).
//! - Or the user asked for one of those (`wave`, `nod`, `shake your head`,
//!   `thumbs up`) and the droid's next reply starts without refusing: it
//!   plays when the reply's first clause ends ("Hi there!", "Mm-hmm.").
//!
//! Each gesture plays at most once a reply. The map is small on purpose:
//! words that name a movement, nothing guessed from the mood.

/// A gesture's words: what the droid says when it makes it, and what the
/// user says to ask for it.
struct Words {
    gesture: &'static str,
    said: &'static [&'static str],
    asked: &'static [&'static str],
}

const MAP: [Words; 4] = [
    Words { gesture: "wave", said: &["wave", "waves", "waving"], asked: &["wave", "waving"] },
    Words { gesture: "nod", said: &["nod", "nods", "nodding"], asked: &["nod", "nodding"] },
    Words {
        gesture: "shake_head",
        said: &["shake my head", "shakes her head", "shakes his head", "shaking my head", "shaking her head"],
        asked: &["shake your head", "shake ur head"],
    },
    Words { gesture: "thumbs_up", said: &["thumbs up", "thumbs-up"], asked: &["thumbs up", "thumbs-up"] },
];

/// Words that make a clause a refusal.
const NOT: [&str; 7] = ["can't", "cannot", "can not", "won't", "don't", "unable", "not able"];

/// What ends a clause: the droid's words are read a clause at a time.
const CLAUSE_END: [char; 8] = ['.', '!', '?', ',', ';', ':', '\u{2014}', '*'];

/// Who is talking, as Codex's transcript notifications name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Droid,
}

impl Role {
    /// The role a `thread/realtime/transcript/*` notification names.
    #[must_use]
    pub fn from_codex(role: &str) -> Option<Role> {
        match role {
            "user" => Some(Role::User),
            "assistant" => Some(Role::Droid),
            _ => None,
        }
    }
}

/// Reads a call's transcript as it comes and says which gestures to play.
#[derive(Debug, Default)]
pub struct Said {
    /// The user's words since the droid's last reply ended.
    user: String,
    /// The droid's current reply so far, lower case.
    reply: String,
    /// How much of `reply` was read.
    read: usize,
    /// The gesture the user asked for, until a reply answers it.
    asked: Option<&'static str>,
    /// The gestures played this reply.
    played: Vec<&'static str>,
}

impl Said {
    /// More of `role`'s words (a transcript delta). Returns the gestures to
    /// play now, in order.
    pub fn delta(&mut self, role: Role, text: &str) -> Vec<&'static str> {
        match role {
            Role::User => {
                self.user.push_str(text);
                self.read_request();
                Vec::new()
            }
            Role::Droid => {
                self.reply.push_str(&text.to_lowercase());
                self.read_reply(false)
            }
        }
    }

    /// `role` finished a part (a transcript `done`): for the droid, its
    /// reply ends. Returns the gestures to play now.
    pub fn done(&mut self, role: Role, text: &str) -> Vec<&'static str> {
        match role {
            Role::User => {
                // The whole of what the user said, in case its deltas were
                // missed. It may come while the droid already answers (on
                // GPT-Live it often does): that reply is the answer, so it
                // goes on, and a request in it plays there.
                if self.user.trim().is_empty() {
                    text.clone_into(&mut self.user);
                    self.read_request();
                }
                Vec::new()
            }
            Role::Droid => {
                if self.reply.is_empty() {
                    self.reply = text.to_lowercase();
                }
                let play = self.read_reply(true);
                self.end_reply();
                play
            }
        }
    }

    /// What the user asked for, if they asked for a gesture this reply has
    /// not played.
    fn read_request(&mut self) {
        let user = self.user.to_lowercase();
        if let Some(w) = MAP.iter().find(|w| w.asked.iter().any(|a| has_phrase(&user, a)))
            && !self.played.contains(&w.gesture)
        {
            self.asked = Some(w.gesture);
        }
    }

    fn end_reply(&mut self) {
        self.reply.clear();
        self.read = 0;
        self.played.clear();
        self.user.clear();
        self.asked = None;
    }

    /// Reads the reply's finished clauses (or all of it, at its end).
    fn read_reply(&mut self, all: bool) -> Vec<&'static str> {
        let mut play = Vec::new();
        loop {
            let rest = &self.reply[self.read..];
            let end = match rest.char_indices().find(|(_, c)| CLAUSE_END.contains(c)) {
                Some((i, c)) => i + c.len_utf8(),
                None if all && !rest.trim().is_empty() => rest.len(),
                None => break,
            };
            let clause = rest[..end].to_owned();
            self.read += end;
            if clause.trim_matches(|c: char| !c.is_alphanumeric()).is_empty() {
                continue;
            }
            let refused = NOT.iter().any(|n| has_phrase(&clause, n));
            if refused {
                // "I can't wave": no wave, and the request is answered.
                self.asked = None;
                continue;
            }
            for w in &MAP {
                if w.said.iter().any(|s| has_phrase(&clause, s)) && !self.played.contains(&w.gesture) {
                    self.played.push(w.gesture);
                    play.push(w.gesture);
                }
            }
            if let Some(asked) = self.asked.take()
                && !self.played.contains(&asked)
            {
                self.played.push(asked);
                play.push(asked);
            }
        }
        play
    }
}

/// Whether `text` has `phrase` as whole words.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '\'' || c == '\u{2019}';
    text.match_indices(phrase).any(|(i, _)| {
        let before = text[..i].chars().next_back().is_none_or(|c| !word(c));
        let after = text[i + phrase.len()..].chars().next().is_none_or(|c| !word(c));
        before && after
    })
}

#[cfg(test)]
mod tests {
    use super::{Role, Said};

    fn reply(said: &mut Said, words: &[&str]) -> Vec<&'static str> {
        words.iter().flat_map(|w| said.delta(Role::Droid, w)).collect()
    }

    #[test]
    fn the_droid_says_it_waves_or_nods() {
        let mut s = Said::default();
        assert_eq!(reply(&mut s, &["Sure", "\u{2014}waving ", "back."]), ["wave"]);
        assert_eq!(s.done(Role::Droid, "Sure\u{2014}waving back."), Vec::<&str>::new());
        assert_eq!(reply(&mut s, &["*nods* ", "Got it."]), ["nod"]);
        s.done(Role::Droid, "");
        assert_eq!(reply(&mut s, &["Hello. Waving back. Like this? A slow nod, up and down."]), ["wave", "nod"]);
    }

    #[test]
    fn a_request_and_a_reply_that_does_not_refuse() {
        let mut s = Said::default();
        s.delta(Role::User, "Can you ");
        s.delta(Role::User, "wave at me?");
        assert_eq!(reply(&mut s, &["Hi ", "there"]), Vec::<&str>::new(), "not before its first clause ends");
        assert_eq!(reply(&mut s, &["! How are you?"]), ["wave"]);
        s.done(Role::Droid, "");
        // Asked once: the next reply plays nothing.
        assert_eq!(reply(&mut s, &["Fine, thanks."]), Vec::<&str>::new());
        s.done(Role::Droid, "");

        s.done(Role::User, "Nod if you agree.");
        assert_eq!(reply(&mut s, &["Mm-hmm."]), ["nod"]);
        s.done(Role::Droid, "");
        s.delta(Role::User, "Can you nod?");
        assert_eq!(reply(&mut s, &["Sure, nodding along."]), ["nod"], "once a reply");
    }

    #[test]
    fn not_when_it_cannot_or_only_mentions_another_word() {
        let mut s = Said::default();
        s.delta(Role::User, "wave please");
        assert_eq!(reply(&mut s, &["I can't wave, sorry. "]), Vec::<&str>::new());
        s.done(Role::Droid, "");
        assert_eq!(reply(&mut s, &["The microwave? I nodded off, sorry."]), Vec::<&str>::new());
        s.done(Role::Droid, "");
        assert_eq!(reply(&mut s, &["I'll give you a thumbs up and shake my head."]), ["shake_head", "thumbs_up"]);
    }

    /// GPT-Live's order: the user's words, the droid's answer starting,
    /// then the user's whole line, then the rest of the answer.
    #[test]
    fn the_users_line_done_while_the_droid_answers() {
        let mut s = Said::default();
        for w in ["Please", " nod", " your", " head", " for"] {
            s.delta(Role::User, w);
        }
        assert_eq!(reply(&mut s, &[" Sure", ","]), ["nod"]);
        s.delta(Role::User, " me");
        assert_eq!(s.done(Role::User, "Please nod your head for me"), Vec::<&str>::new());
        assert_eq!(reply(&mut s, &[" nodding", " now", "."]), Vec::<&str>::new(), "once a reply");
        assert_eq!(s.done(Role::Droid, " Sure, nodding now."), Vec::<&str>::new());
        // The request was answered: the next reply plays nothing.
        assert_eq!(reply(&mut s, &["Anything else?"]), Vec::<&str>::new());
        s.done(Role::Droid, "");

        // Only the whole line, while the droid already answers.
        s.done(Role::User, "Wave at me.");
        assert_eq!(reply(&mut s, &["Hello!"]), ["wave"]);
    }

    #[test]
    fn a_reply_only_known_at_its_end() {
        let mut s = Said::default();
        s.delta(Role::User, "wave");
        assert_eq!(s.done(Role::Droid, "Hi there"), ["wave"]);
    }
}
