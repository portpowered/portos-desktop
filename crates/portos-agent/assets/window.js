// The droid window's frame. `portos-avatar` adds this to the avatar page
// (a browser tab showing the page has none): the window has no title bar,
// so a strip along its top moves it, and two buttons at the strip's right
// minimize and close it. The strip shows a faint grip; hovering it, or
// focusing one of its buttons from the keyboard, shows the bar and buttons.
// It covers only the top 22 px, above the character: a click anywhere else
// still reaches the page (clicking the character wakes the droid).
//
// The window hears it through `window.ipc`: "drag" (the left button pressed
// on the strip), "minimize" and "close". Closing ends the window process
// only; the droid keeps running, and the tray's Open droid opens it again.
// Plain ES2020, no build step.
"use strict";
(() => {
  const STYLE = `
#droid-frame {
  position: fixed; top: 0; left: 0; right: 0; height: 22px; z-index: 2147483647;
  box-sizing: border-box; padding: 0 3px; display: flex; align-items: center; justify-content: flex-end; gap: 2px;
  cursor: move; -webkit-app-region: drag; background: transparent; user-select: none;
}
#droid-frame::before {
  content: ""; position: absolute; top: 9px; left: 50%; width: 36px; height: 4px; margin-left: -18px;
  border-radius: 2px; background: rgb(250 250 250 / 0.3); pointer-events: none;
}
#droid-frame:hover, #droid-frame:focus-within { background: rgb(9 9 11 / 0.65); }
#droid-frame button {
  -webkit-app-region: no-drag; cursor: default; width: 24px; height: 18px; padding: 0; border: 0; border-radius: 4px;
  background: transparent; color: #fafafa; font: 12px/18px system-ui, sans-serif; opacity: 0;
}
#droid-frame:hover button, #droid-frame:focus-within button { opacity: 1; }
#droid-frame button:hover { background: rgb(250 250 250 / 0.18); }
#droid-frame button.close:hover { background: #c42b1c; }
#droid-frame button:focus-visible { outline: 2px solid #ffda36; outline-offset: -2px; }
`;

  const send = (message) => {
    if (window.ipc) window.ipc.postMessage(message);
  };

  function button(message, label, glyph) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = message;
    b.title = label;
    b.setAttribute("aria-label", label);
    const g = document.createElement("span");
    g.setAttribute("aria-hidden", "true");
    g.textContent = glyph;
    b.appendChild(g);
    // A press on a button is not a drag.
    b.addEventListener("mousedown", (e) => e.stopPropagation());
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      send(message);
    });
    return b;
  }

  function frame() {
    if (document.getElementById("droid-frame")) return;
    const style = document.createElement("style");
    style.textContent = STYLE;
    document.head.appendChild(style);
    const strip = document.createElement("div");
    strip.id = "droid-frame";
    strip.setAttribute("role", "toolbar");
    strip.setAttribute("aria-label", "Droid window");
    strip.appendChild(button("minimize", "Minimize the droid's window", "–"));
    strip.appendChild(button("close", "Close the droid's window", "✕"));
    strip.addEventListener("mousedown", (e) => {
      if (e.button === 0) send("drag");
    });
    // Clicks on the strip are not clicks on the page below it.
    strip.addEventListener("click", (e) => e.stopPropagation());
    document.body.appendChild(strip);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", frame);
  else frame();
})();
