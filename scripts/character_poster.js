// In a page with the droid's characters.js: draws a character pack's still,
// its `poster.png`, with the pack's own renderer. scripts/character_poster.mjs
// runs it on a pack's real files; the setup page's tests run it on a
// stand-in for the art.
//
// `portosPoster({files, state, scale})`: `files` maps each of the pack's
// paths (character.json, its entry, its art) to a URL. The pack is drawn in
// `state` (a droid state), its first frame, as a page first shows it, on a
// stage the shape of its crop (`frame.crop`, else the whole art) at `scale`
// pixels to one of the art's: the loader frames it as the page does, the
// crop filling the stage. Resolves with the frame as a PNG data URL, its
// background transparent. Run it with reduced motion, so nothing moves.
"use strict";
window.portosPoster = async ({ files, state, scale }) => {
  const manifest = await (await fetch(files["character.json"])).json();
  const frame = manifest.frame;
  const crop = frame.crop || { x: 0, y: 0, width: frame.width, height: frame.height };
  const stage = document.createElement("div");
  stage.style.cssText = `position:absolute;left:0;top:0;width:${crop.width * scale}px;height:${crop.height * scale}px`;
  document.body.append(stage);
  let handle;
  try {
    await new Promise((ready, failed) => {
      window.portosCharacters
        .load({ stage, file: (path) => files[path], ready, failed })
        .then((h) => {
          handle = h;
          h.state(state);
        }, failed);
    });
    return stage.querySelector("canvas").toDataURL("image/png");
  } finally {
    handle?.dispose();
    stage.remove();
  }
};
