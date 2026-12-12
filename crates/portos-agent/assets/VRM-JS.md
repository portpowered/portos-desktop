# vrm.js (vendored)

`vrm.js` is Echo's VRM character runtime, built from portos-echo and checked in here so the
desktop avatar page needs no build step. It sets `window.echoVrm = { mount(options) }`; the
contract is `web/screen/src/vrm/api.ts` in portos-echo.

| | |
|---|---|
| Source | portos-echo `web/screen/src/vrm/runtime.ts` |
| portos-echo commit | `67d50c5477c40f13b0743cffaedb363b7c9ed7e1` |
| three | 0.187.0 |
| @pixiv/three-vrm | 3.6.1 |
| esbuild | 0.27.7 |

## Rebuild

From a copy of portos-echo `web/screen` (or the checkout itself), with Node 24:

```sh
npm ci
npx esbuild src/vrm/runtime.ts --bundle --format=iife --target=es2020 --minify \
  --legal-comments=eof --outfile=<portos-desktop>/crates/portos-agent/assets/vrm.js
```

These are the options `web/screen/tools/build.mjs` uses for `dist/vrm.js`. Update the commit and
versions above when you rebuild.

## Licenses

- three.js: MIT (Copyright 2010-2026 three.js authors)
- @pixiv/three-vrm: MIT (Copyright 2019-2026 pixiv Inc.)
- portos-echo VRM runtime: Apache-2.0

The bundle keeps the libraries' license comments at the end of the file (`--legal-comments=eof`).

## The hover outline

`outline.js` (the droid's window and the tray's Choose agent) turns the character's MToon outline
and rim off until the pointer is over it. The runtime's API does not expose its scene, so it finds
it through three.js's devtools hook (`window.__THREE_DEVTOOLS__`, an `observe` event for each
`THREE.Scene`). Check that a rebuilt bundle still announces its scene there.
