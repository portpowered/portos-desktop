// Tests for window.js, run in headless Chrome by tests/window_frame.rs (no
// Node needed). Evaluated after the page's stage, a recording `window.ipc`
// and window.js; the value of the last expression is the list of failures,
// empty when all pass.
(() => {
  const failures = [];
  const eq = (name, got, want) => {
    const g = JSON.stringify(got);
    const w = JSON.stringify(want);
    if (g !== w) failures.push(`${name}: got ${g}, want ${w}`);
  };
  const ok = (name, cond, detail) => {
    if (!cond) failures.push(`${name}${detail === undefined ? "" : `: ${JSON.stringify(detail)}`}`);
  };
  const sent = () => window.__sent.splice(0);
  const press = (el) => el.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 }));

  const strip = document.getElementById("droid-frame");
  ok("the frame is added", !!strip);
  if (!strip) return failures;
  const close = strip.querySelector("button.close");
  const minimize = strip.querySelector("button.minimize");
  const stage = document.getElementById("stage");

  // ---- Labelled and keyboard reachable -----------------------------------

  for (const [name, b, label] of [
    ["close", close, "Close the droid's window"],
    ["minimize", minimize, "Minimize the droid's window"],
  ]) {
    ok(`${name}: a button`, b instanceof HTMLButtonElement && b.type === "button");
    if (!b) continue;
    eq(`${name}: its accessible label`, b.getAttribute("aria-label"), label);
    ok(`${name}: in the tab order`, b.tabIndex === 0 && !b.disabled);
    eq(`${name}: the glyph is not read out`, b.firstElementChild && b.firstElementChild.getAttribute("aria-hidden"), "true");
  }
  if (!close || !minimize) return failures;
  eq("the strip is a labelled toolbar", [strip.getAttribute("role"), strip.getAttribute("aria-label")], ["toolbar", "Droid window"]);

  // Hidden until wanted, shown when a button has the keyboard's focus.
  eq("the buttons are faint until hovered or focused", getComputedStyle(close).opacity, "0");
  close.focus();
  eq("focus reaches the close button", document.activeElement === close, true);
  eq("a focused button shows", getComputedStyle(close).opacity, "1");
  close.blur();

  // ---- What it sends -----------------------------------------------------

  sent();
  close.click();
  eq("close closes the window", sent(), ["close"]);
  minimize.click();
  eq("minimize minimizes it", sent(), ["minimize"]);
  press(close);
  press(minimize);
  eq("pressing a button does not drag", sent(), []);
  press(strip);
  eq("pressing the strip drags", sent(), ["drag"]);
  strip.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 2 }));
  eq("only the left button drags", sent(), []);

  // ---- The click-to-talk area stays clear ---------------------------------

  let talked = 0;
  stage.addEventListener("click", () => talked++);
  close.click();
  strip.click();
  eq("clicks on the frame do not reach the stage", talked, 0);
  sent();
  const r = strip.getBoundingClientRect();
  eq("the strip is the top 22 px only", [r.top, r.height], [0, 22]);
  for (const b of [close, minimize]) {
    const br = b.getBoundingClientRect();
    ok("a button stays inside the strip", br.top >= 0 && br.bottom <= 22, br);
  }
  const below = document.elementFromPoint(innerWidth / 2, 23);
  eq("just below the strip is the stage", below && below.id, "stage");
  const middle = document.elementFromPoint(innerWidth / 2, innerHeight / 2);
  eq("the character's middle is the stage", middle && middle.id, "stage");

  // ---- Added once --------------------------------------------------------

  eq("one frame", document.querySelectorAll("#droid-frame").length, 1);

  return failures;
})();
