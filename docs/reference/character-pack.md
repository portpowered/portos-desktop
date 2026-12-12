# Character packs

A character pack is a character the droid draws in its window instead of a VRM model or its eyes: a folder with a manifest, `character.json`, and the files the manifest lists. Claudia, the droid's default character on Windows and macOS, is one (`agents/claudia` beside the tray). Install your own with `portos agent avatar` (see [Use your own character](../guides/agent-avatar.md#3-use-your-own-character)).

This page is the format: format 1, renderer interface 1.

## The folder

```text
my-character/
  character.json      the manifest
  character.js        the entry: a script that draws the character
  art.png             any other files the manifest lists
  poster.png          optional: the character's still (below)
```

Only the files the manifest lists are installed and served; anything else in the folder is ignored. Archives are not read: unpack one first.

## `character.json`

```json
{
  "format": 1,
  "name": "Claudia",
  "kind": "script",
  "entry": "character.js",
  "assets": [
    { "path": "character.js", "bytes": 229742, "sha256": "34f98a5f…" },
    { "path": "portrait.png", "bytes": 2006615, "sha256": "e6aa71df…" },
    { "path": "poster.png", "bytes": 3306537, "sha256": "25f151a8…" }
  ],
  "frame": {
    "width": 1122, "height": 1402,
    "crop": { "x": 180, "y": 20, "width": 760, "height": 1013 },
    "framing": { "chin": 0.48, "bottom": 1.0 }
  },
  "states": { "idle": "Idling", "asleep": "Sleeping", "waking": "Waking", "listening": "Listening", "thinking": "Thinking", "speaking": "Speaking", "error": "Broken" },
  "gestures": { "wave": "Wave", "nod": "Nod", "happy": "Celebrating" },
  "voice": "ember",
  "lines": ["Hi, I'm Claudia."]
}
```

| Field | Required | Meaning |
|---|---|---|
| `format` | yes | The manifest format: `1`. A larger number is refused as newer than this droid ([`CHARACTER_UNSUPPORTED`](errors.md#character_unsupported)). |
| `name` | yes | The character's name, 1 to 64 characters, no control characters. |
| `kind` | yes | How it is drawn. `"script"`: the entry script draws it (below). `"layered"` and `"live2d"` are reserved for later renderers and refused for now ([`CHARACTER_UNSUPPORTED`](errors.md#character_unsupported)). |
| `entry` | for `script` | The script, a `.js` file listed in `assets`. |
| `assets` | yes | Every file of the pack except the manifest, 1 to 64: `path` (relative, `/`-separated, no `.`, `..` or empty parts, no `\` or `:`; unique ignoring case), `bytes` (its size) and `sha256` (64 lowercase hex digits). Together at most 48 MiB ([`CHARACTER_TOO_LARGE`](errors.md#character_too_large)). |
| `frame` | yes | The art's `width` and `height` (1 to 8192), and optionally `crop`, the rectangle (`x`, `y`, `width`, `height`, inside the art) the window shows by default, and `framing` (below). The window is 360 × 480 by default; the crop's width fills the window's width, and its top stays at the window's top. |
| `states` | yes | The animation to play in each droid state, by the renderer's own animation names. `idle` is required; the others fall back to it. |
| `gestures` | no | The animation to play for each gesture (see [Gestures](../guides/agent-avatar.md#gestures)). A gesture the pack does not map plays nothing. |
| `voice` | no | The voice the tray's Choose agent... sets with this character: 1 to 32 lowercase letters. |
| `lines` | no | Up to 3 sample lines (1 to 200 characters each) the tray shows for the character. |

### Framing

The droid's window can be resized ([Resizing the window](../guides/agent-avatar.md#resizing-the-window)): its width sets the character's scale (the crop's width fills it), and its height how much of the body shows, cropped from the bottom, with the crop's top always at the window's top (put the headroom you want above the head in the crop). `frame.framing` says where on the art that stops, as fractions of `frame.height` from the art's top:

| Field | Default | Meaning |
|---|---|---|
| `chin` | halfway down the crop | The lowest line every framing shows: put it just below the chin, so the face and its expressions are always in view. A window shorter than that scales the character down to keep it, and the window does not get shorter than it. |
| `bottom` | `1` (the art's bottom) | Where the figure ends: the window gets no taller than it. |

Both are optional, each more than the crop's top (`crop.y / height`) and at most 1, and the chin no lower than the bottom. Claudia's are `chin` 0.48 and `bottom` 1: at the window's shortest it shows her head down to her chin, and at its tallest down to her waist, where her art ends. A pack without `framing` gets the defaults.

The page works this out and gives it to the renderer as `options.fit` ([below](#the-script-interface)).

Animation names are 1 to 64 letters, digits, `-`, `_` or spaces. Unknown fields are refused, so a typo is not silently ignored.

### Poster

The tray's Choose agent... shows a pack's still at once, then its live character once the script has drawn its first frame (a pack's first drawing can take a second). The still is the pack's poster: an asset listed as `poster.png`, a frame drawn by the pack's own renderer in the state the window rests the character in (Claudia's is `listening`), with a transparent background. It covers the crop (`frame.crop`, else the whole art), at any size of the crop's shape (at least twice the size the window shows it at, for sharp screens), and the window places it as it places the crop, so the live character takes over where the poster stands. A pack without a poster shows its first PNG, WebP or JPEG asset, as its art, placed by `frame`. For the switch not to show, the renderer's first frame must be the poster: start in the state you are given rather than moving into it from another, and draw the same at any scale.

`scripts/character_poster.mjs` draws Claudia's poster (`node scripts/character_poster.mjs --agent claudia`) with her renderer and updates the sizes and SHA-256s in her manifest and the catalog; run it when her script or art changes. The poster is a file, not a manifest field: list it after the art, and an older Port OS, which shows a pack's first image, keeps showing the art.

### States

| State | When |
|---|---|
| `idle` | Awake, no conversation. |
| `asleep` | Idle for a while; the window says **Sleeping**. |
| `waking` | Played once on the way out of `asleep` (to anything but `speaking`), then the new state's animation. |
| `listening` | In a call, hearing you. |
| `thinking` | Working on an answer. |
| `speaking` | Talking; the mouth follows the voice (`setMouth`). |
| `error` | Something failed. |
| `setup` | Not set up yet (signed out). |

## Validation

`portos agent avatar` checks a pack before installing it, and the droid checks it again each time it starts. A pack is refused when:

- there is no readable `character.json` in the folder ([`CHARACTER_NOT_FOUND`](errors.md#character_not_found));
- the manifest breaks a rule above, or an asset is missing, not a plain file (a link is refused), or not the size or SHA-256 the manifest names ([`CHARACTER_INVALID`](errors.md#character_invalid));
- its assets are over 48 MiB ([`CHARACTER_TOO_LARGE`](errors.md#character_too_large));
- its format is newer, or its kind is reserved or unknown ([`CHARACTER_UNSUPPORTED`](errors.md#character_unsupported));
- it is a `script` pack and `--trust` was not given ([`CHARACTER_UNTRUSTED`](errors.md#character_untrusted)).

When the configured pack cannot be loaded later (its files changed or went missing), the droid starts with its eyes, `portos instances list` shows it degraded with the reason, and the window falls back to the eyes. If the pack's script fails in the window, the window falls back too: to the VRM model if one is set, else the eyes.

## Trust

A `script` pack's entry is code: it runs in the droid's window, a webview, with everything the window's page can do (it sees the droid's states and voice level, and can use the window's menu and the page's connection to the droid). So the droid loads a pack only from two places:

- the agents installed with Port OS (`agents/<id>` beside `portos`), which are part of the release;
- its own data folder, `<home>/instances/agent/data/character`, where `portos agent avatar --trust` copies a pack.

Setting `character` to any other folder by hand does not load it: the droid reports why and shows its eyes. Pass `--trust` only for a pack whose source you trust, as you would before running a program from it.

## The script interface

The page loads the entry as a classic script. It must call, once:

```js
window.portosCharacter.define({ interface: 1, mount });
```

`mount(options)` runs once, with:

| Option | Meaning |
|---|---|
| `stage` | The element to draw into. It fills the window; it is empty. |
| `manifest` | The parsed `character.json`. |
| `asset(path)` | The URL of one of the pack's listed files. Other URLs are not served. |
| `reducedMotion` | Whether the system asks for reduced motion. |
| `cpu` | `true` when the page asks for no GPU (draw on a 2D canvas, for example). |
| `fit(width, height)` | Where to draw the art in a stage of `width` × `height` (any unit, such as the canvas's pixels): `{ scale, x, y, shows }`, the art's scale and where its top-left goes, following the [framing](#framing); `shows` is how far down the art the stage reaches, 0 to 1. Call it in `resize()`. |
| `ready()` | Call once the first frame is drawn: the page then hides its eyes. |
| `failed(reason)` | Call if the character cannot run: the page removes it and falls back. |

It returns the character, an object with:

| Method | Called |
|---|---|
| `setState(animation, { via })` | With the animation for the droid's new state (from `states`). `via`, when given, is an animation to play once first (`waking`). |
| `setMouth(level)` | With how open the mouth is, 0 (closed) to 1, as often as the voice is measured while it speaks. |
| `gesture(animation)` | With a gesture's animation (from `gestures`), to play once over the current state, then return to it; a new one replaces it. `null` stops the one playing. Return `true` if it plays. |
| `resize()` | When the window changes size, or moves to a monitor with another pixel ratio (`devicePixelRatio`): size the canvas again and redraw with `fit`, before it returns: setting a canvas's size clears it, and the window shows it blank until the next frame is drawn. |
| `setReducedMotion(on)` | When the system's reduced-motion setting changes: keep to small, slow movement while it is on. |
| `destroy()` | When the page takes the character down. Remove what it added to `stage` and stop its timers. |

`resize`, `setReducedMotion` and `destroy` are optional. A method that throws makes the page treat the character as failed. The page's server serves only the pack's listed files, but the script is not otherwise sandboxed within the window (hence [trust](#trust)): a pack should load nothing from elsewhere and send nothing anywhere.

## Versions

`format` is the manifest's version and `interface` the script interface's. A change either way that an older droid would misread gets a new number; a droid refuses a number it does not know rather than guess. New optional fields may be added to a format without a new number only when an older droid can ignore them or refuses them outright rather than misreading them. `frame.framing` was added to format 1 this way: Port OS 0.6 and earlier refuse a manifest that has it ([`CHARACTER_INVALID`](errors.md#character_invalid), as an unknown field), so leave it out of a pack meant for those. `options.fit` is new in interface 1 too; a renderer that does not find it should fit the crop to the stage as before.
