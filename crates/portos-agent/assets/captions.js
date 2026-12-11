// The droid's subtitles: what it says, cut into short lines and shown in
// time with its voice, as Echo's caption strip does (Echo's design
// "Captions of the agent's speech", section 1.2). Plain ES2020, no build
// step, no DOM: events in, the line to show out. The clock is injected, so
// tests drive it.
//
// - Only the droid's words. The user's are never shown.
// - Cut at sentence ends, then at clause marks, words and characters, so a
//   line is at most two rows of 42 characters. Nothing is left out.
// - A line shows when its words are heard: its reply's audio start plus the
//   time its earlier words take to say. It stays at least its reading time,
//   chars / 17 s, from 0.833 to 7 s. The next line replaces it whole.
// - The last line stays until the droid talks again, or 2.5 s after the
//   call ends.
// - A barge-in cuts the reply that was playing: its later lines, and any of
//   its words that still arrive, never show. What is on screen stays.
"use strict";
(function (root) {
  const ROW_CHARS = 42;
  const LINE_CHARS = 2 * ROW_CHARS;
  const READ_CPS = 17;
  const MIN_HOLD_MS = 833;
  const MAX_HOLD_MS = 7000;
  // How long a character takes to say, for placing a line within its
  // reply's audio (Echo's default for Latin script).
  const SAY_MS_PER_CHAR = 67;
  const LINGER_MS = 2500;
  // Replies kept at once; older ones are over.
  const MAX_REPLIES = 8;

  const length = (text) => Array.from(text).length;

  // How long a line stays at least: its reading time.
  function hold(text) {
    return Math.min(MAX_HOLD_MS, Math.max(MIN_HOLD_MS, (length(text) / READ_CPS) * 1000));
  }

  // A sentence ends at . ! ? or an ellipsis followed by a space (with any
  // closing quote or bracket), at CJK full stops, or at a line break.
  const SENTENCE_END = /[.!?…]+["'”’)\]]*(?=\s)|[。！？]+["'”’」』)\]]*|\n/g;

  // Splits `text` into whole sentences and the unfinished rest. With
  // `final`, the rest is a sentence too.
  function sentences(text, final) {
    const out = [];
    let start = 0;
    SENTENCE_END.lastIndex = 0;
    let m;
    while ((m = SENTENCE_END.exec(text)) !== null) {
      const end = m.index + m[0].length;
      out.push(text.slice(start, end));
      start = end;
    }
    let rest = text.slice(start);
    if (final) {
      out.push(rest);
      rest = "";
    }
    return { done: out.map((s) => s.replace(/\s+/g, " ").trim()).filter(Boolean), rest };
  }

  // Where to cut `chars` (an array of characters, longer than a line): the
  // last clause mark that fits, else the last space, else a full line.
  function cutAt(chars) {
    let clause = -1;
    let space = -1;
    for (let i = 1; i <= LINE_CHARS && i < chars.length; i++) {
      const c = chars[i - 1];
      if (/[,;:，；：、]/.test(c) && chars[i] === " ") clause = i;
      else if (/[–—]/.test(chars[i]) && c === " ") clause = i;
      else if (/[，；：、]/.test(c)) clause = i;
      if (chars[i] === " ") space = i;
    }
    if (clause > 0) return clause;
    if (space > 0) return space;
    return LINE_CHARS;
  }

  // One sentence as lines of at most LINE_CHARS characters.
  function chunk(sentence) {
    let chars = Array.from(sentence);
    const out = [];
    while (chars.length > LINE_CHARS) {
      const at = cutAt(chars);
      out.push(chars.slice(0, at).join("").trim());
      chars = chars.slice(at);
      while (chars[0] === " ") chars.shift();
    }
    const last = chars.join("").trim();
    if (last) out.push(last);
    return out.filter(Boolean);
  }

  function create(options) {
    const now = (options && options.now) || (() => performance.now());
    let replies = []; // in the order they began
    let shown = null; // { text, at }
    let clearAt = null; // the call ended: when the strip empties
    let due = null; // when the next line is due, if one is waiting
    let anon = 0; // replies with no id: a cut starts a new one

    function keyOf(id) {
      return id ? String(id) : `anon-${anon}`;
    }

    function find(id) {
      const key = keyOf(id);
      return replies.find((r) => r.key === key);
    }

    function reply(id) {
      let r = find(id);
      if (!r) {
        r = { key: keyOf(id), received: "", rest: "", said: 0, lines: [], next: 0, started: null, stopped: false, cut: false, done: false };
        replies.push(r);
        if (replies.length > MAX_REPLIES) replies = replies.slice(-MAX_REPLIES);
      }
      return r;
    }

    // Adds text to a reply and cuts what is whole into lines.
    function take(r, text, final) {
      if (r.cut || r.done) return;
      r.received += text;
      const { done, rest } = sentences(r.rest + text, final);
      r.rest = rest;
      for (const sentence of done) {
        for (const line of chunk(sentence)) {
          r.lines.push({ text: line, offset: r.said });
          r.said += length(line) + 1;
        }
      }
      if (final) r.done = true;
    }

    // Shows every line that is due by `t`.
    function advance(t) {
      due = null;
      if (clearAt !== null) {
        if (t >= clearAt) {
          shown = null;
          clearAt = null;
        }
        return;
      }
      for (;;) {
        const r = replies.find((x) => !x.cut && x.next < x.lines.length);
        if (!r || r.started === null) return;
        const line = r.lines[r.next];
        let at = r.started + line.offset * SAY_MS_PER_CHAR;
        if (shown) at = Math.max(at, shown.at + hold(shown.text));
        if (at > t) {
          due = at;
          return;
        }
        // Shown now: a line whose time passed (its words came late) still
        // stays its whole reading time.
        shown = { text: line.text, at: t };
        r.next += 1;
      }
    }

    function cut(r) {
      if (!r || r.cut) return;
      r.cut = true;
      r.next = r.lines.length;
      r.rest = "";
      if (r.key === keyOf(null)) anon += 1;
    }

    // The reply whose audio is playing: the newest that started and did not stop.
    function playing() {
      for (let i = replies.length - 1; i >= 0; i--) {
        const r = replies[i];
        if (r.started !== null && !r.stopped && !r.cut) return r;
      }
      return null;
    }

    return {
      // An assistant transcript delta (`response.output_audio_transcript.delta`).
      delta(id, text) {
        if (typeof text === "string" && text) take(reply(id), text, false);
      },
      // The reply's whole transcript (`...transcript.done`): finishes its last sentence.
      done(id, text) {
        const r = reply(id);
        if (r.cut || r.done) return;
        const whole = typeof text === "string" ? text : "";
        // The deltas may have missed some: the whole text wins where it extends them.
        const more = whole.startsWith(r.received) ? whole.slice(r.received.length) : r.received ? "" : whole;
        take(r, more, true);
      },
      // `output_audio_buffer.started`: this reply's audio is heard from now.
      started(id) {
        const t = now();
        clearAt = null;
        let r = id ? reply(id) : replies.find((x) => x.started === null && !x.cut) || reply(null);
        if (r.started === null) r.started = t;
        // Replies before it that never started were never heard: drop them.
        replies = replies.filter((x) => x === r || x.started !== null || replies.indexOf(x) > replies.indexOf(r));
      },
      // `output_audio_buffer.stopped`: its audio finished; its lines still show.
      stopped(id) {
        const r = id ? find(id) : playing();
        if (r) r.stopped = true;
      },
      // A barge-in: the reply that was playing (or `id`) is cut.
      cut(id) {
        // Lines already due were heard: they show (and stay) first.
        advance(now());
        cut(id ? find(id) : playing());
      },
      // The call ended: the strip empties after a moment.
      ended() {
        replies = [];
        if (shown) clearAt = now() + LINGER_MS;
      },
      // Empty at once, and forget every reply.
      reset() {
        replies = [];
        shown = null;
        clearAt = null;
        due = null;
      },
      // What to show now, and when to ask again (null: only on the next event).
      view() {
        const t = now();
        advance(t);
        const next = clearAt !== null ? clearAt : due;
        return { text: shown ? shown.text : "", next };
      },
    };
  }

  root.DroidCaptions = { create, chunk, sentences, hold, LINE_CHARS, SAY_MS_PER_CHAR, LINGER_MS };
})(typeof globalThis !== "undefined" ? globalThis : window);
