---
name: Release
about: Checklist for one Port OS Desktop release (release plan §5)
title: "Release vX.Y.Z"
labels: release
---

Release owner: <!-- one person, for this train -->
Train: <!-- Release 1 (Computer Use + Connect) / Release 2 (Hue + headless CLI) -->

- [ ] **Scope frozen.** `CHANGELOG.md` has a `## [X.Y.Z] - <date>` section with a `### Security and privacy` part; the supported-platform and capability matrix is updated. `python scripts/release.py check-tag vX.Y.Z` passes.
- [ ] **Backend prerequisites in production** (release plan §4, test plan R03): desktop OAuth client present; device-route and WebSocket features deployed; capability schema digests match the pinned fixture pack.
- [ ] **Single tagged build.** The `vX.Y.Z` tag ran the `release` workflow once; the draft release holds its archives and `SHA256SUMS`. One `.cdx.json` SBOM per target and `provenance.intoto.json`, both unsigned. Signing and notarization (`evidence.json` `signing` and `release`): <!-- signed, full release / not set up yet, pre-release -->
- [ ] **Update metadata signed.** `release.json` (written by the workflow from `SHA256SUMS`) is signed with the release key in the protected environment into `release.json.sig`, both attached, and `portos update --from` on the previous release's binary accepts it. <!-- not set up yet: no release key -->
- [ ] **Required gates pass on the exact artifacts.** `evidence.json` from the workflow has `"passed": true`, and every `notShipped` entry matches what this release does not advertise (test plan R08).
- [ ] **Docs ready.** Docs for the release merged; `evidence.json` `docs` has the notes, the upgrade notes and the docs snapshot, and every `notWritten` entry is accepted for this release; docs-driven install tests pass (test plan §8a).
- [ ] **Beta soak complete.** Crash, setup-failure, gateway-error and unauthorized-action rates within thresholds.
- [ ] **Human approval.** Approver: <!-- name --> — recorded in the evidence manifest.
- [ ] **Promotion.** Publish the draft (the same digests, no rebuild); update the website download page and package-manager manifests (test plan R02).
- [ ] **Post-release smoke.** Fresh public install on clean VMs following the published guide (test plan R07). Evidence manifest archived.
- [ ] **Announcement.** Changelog and announcement published; support runbook updated for new failure modes.
