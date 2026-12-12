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
// - The last line stays until the droid talks again. When the call ends,
//   lines due within 2.5 s still show, then the strip empties.
// - A barge-in cuts the reply that was playing: its later lines, and any of
//   its words that still arrive, never show. What is on screen stays.
//
// Also the bubble's notice for a microphone that does not open (micNotice).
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

  // Where a streamed reply's unfinished sentence (`chars`) can be cut
  // before its end: after a clause mark and a space, with at least
  // MIN_CLAUSE characters before it; or, past a full line, where a long
  // sentence would be cut. 0: not yet.
  const MIN_CLAUSE = 24;
  function streamedCut(chars) {
    if (chars.length > LINE_CHARS) return cutAt(chars);
    for (let i = MIN_CLAUSE; i < chars.length; i++) {
      if (/[,;:，；：、]/.test(chars[i - 1]) && /\s/.test(chars[i])) return i;
    }
    return 0;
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
    let shown = null; // { text, at, r }: r is the reply it came from
    let clearAt = null; // the call ended: when the strip empties
    let due = null; // when the next line is due, if one is waiting
    let endedAt = null; // the call ended: lines due after this never show
    let anon = 0; // replies with no id: a cut, a done or a new start begins the next one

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
        r = {
          key: keyOf(id),
          received: "",
          rest: "",
          said: 0,
          lines: [],
          next: 0,
          started: null,
          stopped: false,
          cut: false,
          done: false,
          streamed: false,
        };
        replies.push(r);
        if (replies.length > MAX_REPLIES) replies = replies.slice(-MAX_REPLIES);
      }
      return r;
    }

    // A streamed reply's line is heard as it arrives; another's, its
    // earlier words' speaking time after the reply's audio starts.
    function addLine(r, line) {
      r.lines.push({ text: line, offset: r.said, at: r.streamed ? now() : null });
      r.said += length(line) + 1;
    }

    // Adds text to a reply and cuts what is whole into lines. A streamed
    // reply's words arrive as they are said, so its unfinished sentence is
    // also cut at a clause mark, or at a full line, rather than waiting for
    // the sentence's end: a line then shows at most a clause late.
    function take(r, text, final) {
      if (r.cut || r.done) return;
      r.received += text;
      const { done, rest } = sentences(r.rest + text, final);
      r.rest = rest;
      for (const sentence of done) {
        for (const line of chunk(sentence)) addLine(r, line);
      }
      if (r.streamed && !final) {
        for (;;) {
          const chars = Array.from(r.rest.replace(/^\s+/, ""));
          const at = streamedCut(chars);
          if (at <= 0) break;
          addLine(r, chars.slice(0, at).join("").trim());
          r.rest = chars.slice(at).join("");
        }
      }
      if (final) {
        r.done = true;
        if (r.key === keyOf(null)) anon += 1;
      }
    }

    // Shows every line that is due by `t`. After the call ended, lines due
    // within the linger still show, each for its reading time.
    function advance(t) {
      due = null;
      if (clearAt !== null && t >= clearAt) {
        shown = null;
        clearAt = null;
        endedAt = null;
        replies = [];
        return;
      }
      for (;;) {
        const r = replies.find((x) => !x.cut && x.next < x.lines.length);
        if (!r || r.started === null) return;
        const line = r.lines[r.next];
        let at = line.at !== null ? line.at : r.started + line.offset * SAY_MS_PER_CHAR;
        // A line stays its reading time before the next replaces it, unless
        // its reply was cut: the voice that follows is already speaking.
        if (shown && !shown.r.cut) at = Math.max(at, shown.at + hold(shown.text));
        if (endedAt !== null && at > endedAt) {
          replies = [];
          return;
        }
        if (at > t) {
          due = at;
          return;
        }
        // Shown now: a line whose time passed (its words came late) still
        // stays its whole reading time.
        shown = { text: line.text, at: t, r };
        if (clearAt !== null) clearAt = Math.max(clearAt, t + hold(line.text));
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

    // A reply's audio is heard from now.
    function start(id) {
      const t = now();
      clearAt = null;
      endedAt = null;
      const r = id ? reply(id) : replies.find((x) => x.started === null && !x.cut) || reply(null);
      if (r.started === null) r.started = t;
      // Replies before it that never started were never heard: drop them.
      replies = replies.filter((x) => x === r || x.started !== null || replies.indexOf(x) > replies.indexOf(r));
      return r;
    }

    return {
      // An assistant transcript delta (`response.output_audio_transcript.delta`).
      delta(id, text) {
        if (typeof text === "string" && text) take(reply(id), text, false);
      },
      // A piece of a reply whose words arrive as they are said (GPT-Live's
      // `output_transcript.added`): the reply is heard from its first piece.
      spoken(id, text) {
        if (typeof text !== "string" || !text) return;
        const known = find(id);
        if (known && (known.cut || known.done)) return;
        const r = start(id);
        r.streamed = true;
        take(r, text, false);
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
        // With no id, a start after the current reply's own start is the
        // next reply's (unless one is already waiting to be heard).
        if (!id) {
          const current = find(null);
          const waiting = replies.some((x) => x.started === null && !x.cut);
          if (current && current.started !== null && !waiting) anon += 1;
        }
        start(id);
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
      // The call ended: lines already heard and due within the linger still
      // show; then the strip empties.
      ended() {
        const t = now();
        advance(t);
        endedAt = t + LINGER_MS;
        clearAt = endedAt;
        if (shown) clearAt = Math.max(clearAt, shown.at + hold(shown.text));
      },
      // Empty at once, and forget every reply.
      reset() {
        replies = [];
        shown = null;
        clearAt = null;
        endedAt = null;
        due = null;
      },
      // What to show now, and when to ask again (null: only on the next event).
      view() {
        const t = now();
        advance(t);
        const next = clearAt !== null && due !== null ? Math.min(clearAt, due) : clearAt !== null ? clearAt : due;
        return { text: shown ? shown.text : "", next };
      },
    };
  }

  // The bubble's notice when the microphone does not open, from the
  // getUserMedia error's name: blocked (by the user or the system), missing,
  // held by another app, or anything else.
  const MIC_NOTICES = {
    NotAllowedError: "Microphone blocked",
    NotFoundError: "No microphone",
    NotReadableError: "Microphone in use by another app",
  };
  function micNotice(name) {
    return Object.prototype.hasOwnProperty.call(MIC_NOTICES, name) ? MIC_NOTICES[name] : "Microphone unavailable";
  }

  root.DroidCaptions = { create, chunk, sentences, hold, micNotice, LINE_CHARS, SAY_MS_PER_CHAR, LINGER_MS };
})(typeof globalThis !== "undefined" ? globalThis : window);
