// Unit tests for captions.js, run in headless Chrome by tests/captions.rs
// (no Node needed). Evaluated after captions.js; the value of the last
// expression is the list of failures, empty when all pass.
(() => {
  const C = globalThis.DroidCaptions;
  const failures = [];
  const eq = (name, got, want) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  const ok = (name, cond, detail) => {
    if (!cond) failures.push(`${name}${detail === undefined ? "" : `: ${JSON.stringify(detail)}`}`);
  };
  const clock = () => {
    const c = { t: 1000 };
    c.now = () => c.t;
    return c;
  };
  // The text shown at each of `times`.
  const at = (clk, cap, times) =>
    times.map((t) => {
      clk.t = t;
      return cap.view().text;
    });

  // ---- Chunking ----------------------------------------------------------

  eq("sentences: whole ones and the rest", C.sentences("One. Two! Three? Fou", false), { done: ["One.", "Two!", "Three?"], rest: " Fou" });
  eq("sentences: a dot needs a space after it", C.sentences("Version 1.5 is out.", false), { done: [], rest: "Version 1.5 is out." });
  eq("sentences: final takes the rest", C.sentences("Done now", true), { done: ["Done now"], rest: "" });
  eq("chunk: short stays whole", C.chunk("Hello there."), ["Hello there."]);
  const long =
    "When you come home tonight, the lights in the kitchen, the hall and the living room will be on, and the heating will be at twenty-one degrees.";
  const lines = C.chunk(long);
  ok("chunk: every line fits two rows", lines.every((l) => Array.from(l).length <= C.LINE_CHARS), lines);
  eq("chunk: nothing is left out", lines.join(" "), long);
  ok("chunk: cut at a clause mark", lines[0].endsWith(","), lines);
  const noMarks = "word ".repeat(40).trim();
  const plain = C.chunk(noMarks);
  ok("chunk: else at a space", plain.every((l) => !l.startsWith(" ") && !l.endsWith(" ") && l.split(" ").every((w) => w === "word")), plain);
  const solid = "x".repeat(200);
  eq("chunk: else at a full line", C.chunk(solid).map((l) => l.length), [84, 84, 32]);

  // ---- Pacing ------------------------------------------------------------

  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    cap.delta("r1", "Hello there, I am the droid. ");
    cap.delta("r1", "I can see you now. ");
    // The second line is heard 29 characters after the first.
    const second = 1000 + 29 * C.SAY_MS_PER_CHAR;
    eq("pacing: lines in time with the voice", at(clk, cap, [1000, second - 1, second]), [
      "Hello there, I am the droid.",
      "Hello there, I am the droid.",
      "I can see you now.",
    ]);
  }
  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    // A short line, then another right after it: the first stays its reading time.
    cap.delta("r1", "Hi. Okay. ");
    clk.t = 1000;
    eq("pacing: first shown at once", cap.view().text, "Hi.");
    const v = cap.view();
    ok("pacing: a short line holds at least 0.833 s", v.next >= 1000 + 833, v);
    eq("pacing: then the next", at(clk, cap, [1000 + 832, 1000 + 833]), ["Hi.", "Okay."]);
  }
  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    eq("no lines before the audio starts", (cap.delta("r1", "Too early. "), cap.view().text), "");
    cap.started("r1");
    eq("shown once it starts", cap.view().text, "Too early.");
    // The last line stays until the droid talks again...
    clk.t = 60_000;
    eq("the last line stays", cap.view().text, "Too early.");
    // ...or until shortly after the call ends.
    cap.ended();
    eq("still there just after the end", cap.view().text, "Too early.");
    clk.t += C.LINGER_MS;
    eq("gone after the linger", cap.view().text, "");
  }

  // ---- Barge-in ----------------------------------------------------------

  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    cap.delta("r1", "Hello there, I am the droid. I can see you now. ");
    cap.delta("r1", "This third line belongs to the cut reply. ");
    eq("barge-in: the lines before the cut", at(clk, cap, [1000, 3000]), ["Hello there, I am the droid.", "I can see you now."]);
    clk.t = 1000 + 2600;
    cap.cut();
    cap.delta("r1", "Words after the cut never show.");
    cap.done("r1", "Hello there, I am the droid. I can see you now. This third line belongs to the cut reply. Words after the cut never show.");
    eq("barge-in: what is on screen stays, the rest never shows", at(clk, cap, [3600, 5000, 20_000]), [
      "I can see you now.",
      "I can see you now.",
      "I can see you now.",
    ]);
    eq("barge-in: nothing more is due", cap.view().next, null);
    cap.started("r2");
    cap.done("r2", "Okay, I stopped.");
    eq("barge-in: the next reply shows", cap.view().text, "Okay, I stopped.");
  }
  {
    // A line shown just before the cut does not hold back the next reply:
    // its voice is already speaking.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    cap.delta("r1", "Hello there, I am the droid. I can see you now. This third line belongs to the cut reply. ");
    at(clk, cap, [1000, 3000]);
    clk.t = 4300;
    eq("cut just after a line: it shows", cap.view().text, "This third line belongs to the cut reply.");
    cap.cut("r1");
    clk.t = 4400;
    cap.started("r2");
    cap.done("r2", "Okay, I stopped.");
    eq("cut just after a line: the next reply shows at once", cap.view().text, "Okay, I stopped.");
  }
  {
    // Without response ids: the cut ends the playing reply, and a line
    // already due when it came still shows.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started();
    cap.delta(undefined, "First words here. Second words come later. ");
    cap.cut();
    clk.t = 20_000;
    eq("barge-in without ids: the cut reply ends", cap.view().text, "First words here.");
    cap.started();
    cap.delta(undefined, "A new reply. ");
    eq("barge-in without ids: the next reply shows", cap.view().text, "A new reply.");
  }
  {
    // `done` fills in what the deltas missed.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    cap.delta("r1", "Only part");
    cap.done("r1", "Only part of it arrived.");
    eq("done: completes the reply", cap.view().text, "Only part of it arrived.");
  }
  {
    // A reply that never started is dropped when a later one starts.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.delta("r1", "Never heard. ");
    cap.started("r2");
    cap.delta("r2", "Heard instead. ");
    eq("an unheard reply never shows", cap.view().text, "Heard instead.");
  }

  // ---- Replies without ids -------------------------------------------------

  {
    // A finished reply is over: the next one without an id is a new reply.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started();
    cap.delta(undefined, "First reply. ");
    cap.done(undefined, "First reply.");
    eq("no ids: the first reply shows", cap.view().text, "First reply.");
    clk.t = 10_000;
    cap.delta(undefined, "Second reply. ");
    cap.started();
    cap.done(undefined, "Second reply.");
    eq("no ids: a reply after a done shows", cap.view().text, "Second reply.");
  }
  {
    // A new start while the current reply has started (its done never came)
    // is the next reply's.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started();
    cap.delta(undefined, "First reply. ");
    eq("no ids: the first start's reply", cap.view().text, "First reply.");
    clk.t = 10_000;
    cap.started();
    cap.delta(undefined, "Second reply. ");
    eq("no ids: a second start begins a new reply", cap.view().text, "Second reply.");
  }

  // ---- The call ending ---------------------------------------------------

  {
    // Lines already heard and due within the linger still show.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    cap.delta("r1", "First line here. Second line follows soon. ");
    eq("ended: the first line", cap.view().text, "First line here.");
    clk.t = 1500;
    cap.ended();
    const second = 1000 + 17 * C.SAY_MS_PER_CHAR;
    eq("ended: a waiting line still shows", at(clk, cap, [second - 1, second]), ["First line here.", "Second line follows soon."]);
    eq("ended: then the strip empties", at(clk, cap, [1500 + C.LINGER_MS - 1, 1500 + C.LINGER_MS]), ["Second line follows soon.", ""]);
  }
  {
    // A line due after the linger never shows.
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.started("r1");
    const first = `${"word ".repeat(15).trim()}.`;
    cap.delta("r1", `${first} Late. `);
    eq("ended: the long line", cap.view().text, first);
    cap.ended();
    clk.t = 1000 + 81 * C.SAY_MS_PER_CHAR;
    eq("ended: a line due after the linger never shows", cap.view().text, "");
    eq("ended: nothing is due", cap.view().next, null);
  }
  // ---- Streamed replies (GPT-Live: words arrive as they are said) -------

  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.spoken("t1", "Hello ");
    eq("streamed: nothing before a line is whole", cap.view().text, "");
    cap.spoken("t1", "there. ");
    eq("streamed: a sentence shows as it ends", cap.view().text, "Hello there.");
    clk.t = 1100;
    cap.spoken("t1", "When you come home tonight, ");
    eq("streamed: the next holds for the first's reading time", cap.view().text, "Hello there.");
    eq("streamed: then shows, cut at its clause", at(clk, cap, [1000 + 833]), ["When you come home tonight,"]);
    cap.spoken("t1", "the lights will be on");
    clk.t = 5000;
    eq("streamed: a short clause waits", cap.view().text, "When you come home tonight,");
    cap.done("t1", "Hello there. When you come home tonight, the lights will be on");
    eq("streamed: done finishes the last line", cap.view().text, "the lights will be on");
  }
  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    cap.spoken("t1", "I will turn it off now. ");
    cap.cut("t1");
    cap.spoken("t1", "And then something else. ");
    clk.t = 9000;
    eq("streamed: a cut reply's later words never show", cap.view().text, "I will turn it off now.");
    cap.spoken("t2", "Okay. ");
    eq("streamed: the next reply shows", cap.view().text, "Okay.");
  }
  {
    const clk = clock();
    const cap = C.create({ now: clk.now });
    const long = "word ".repeat(30);
    cap.spoken("t1", long);
    const v = cap.view();
    ok("streamed: past a full line, a line is cut between words", v.text.length > 0 && v.text.length <= C.LINE_CHARS && !v.text.includes("  "), v);
  }
  {
    eq("reading time: chars / 17 s, clamped", [C.hold("ab"), C.hold("x".repeat(34)), C.hold("x".repeat(500))], [833, 2000, 7000]);
  }

  // ---- The microphone's notice ----------------------------------------------

  eq(
    "microphone: says what happened",
    ["NotAllowedError", "NotFoundError", "NotReadableError", "AbortError", "OverconstrainedError", undefined, "toString"].map(C.micNotice),
    [
      "Microphone blocked",
      "No microphone",
      "Microphone in use by another app",
      "Microphone unavailable",
      "Microphone unavailable",
      "Microphone unavailable",
      "Microphone unavailable",
    ],
  );

  return failures;
})();
