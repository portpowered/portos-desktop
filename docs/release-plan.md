# PortOS Desktop — release and distribution plan

**Status:** Proposed · 2 December 2026
**Companions:** [Architecture](architecture-plan.md) · [Test plan](test-plan.md) (§8 installation, §9 release engineering) · [Docs plan](docs-plan.md) · [Computer-use contract](computer-use-contract.md)

This plan covers what we release, in which order, through which channels, and what must be true before each release. Mechanics such as signing, the evidence manifest and promotion of exact artifacts are specified in the [test plan](test-plan.md) §9 and are not repeated here.

## 1. What is released

| Component | Versioned as | Shipped in | Notes |
|---|---|---|---|
| `portos` binary (runtime, CLI, embedded app-server, local MCP) | Product semver `v0.x.y` | Every distribution | One binary per target. Run modes in [architecture §11a](architecture-plan.md). |
| Desktop app (Tauri UI + user-session helper) | Same product version | MSI / PKG | Requires the matching `portos` binary. Never shipped separately. |
| Bundled native plugins (`computer-use`) | Plugin semver | Inside product packages | Upgraded with the product. Signed manifest (architecture §7). |
| Catalog plugins (`philips-hue`, later others) | Plugin semver, independent | Signed plugin catalog | Can be released without a product release if compatible with the product's plugin protocol range. |
| Managed Python runtime builds | Runtime build id | Signed catalog (downloaded on first need) | Release 2 onwards. |
| Plugin protocol | Integer (`1`) | Declared by host and manifests | Host supports N and N-1 once N=2 exists. |
| Shared Rust crates (`portos-rs`: types, auth, device, jsonrpc) | Crate semver | Git tags (registry later) | Consumed by Echo and Desktop at pinned revisions. Breaking changes need a migration in both consumers. |
| Python SDK (`portos-sdk`) | SDK semver | Wheel inside catalog plugins; public index when the SDK goes public | Locked per plugin. |
| Port OS backend changes | Monolith deploys | Port OS cloud | Always released **before** the Desktop release that needs them (§4). |

## 2. Release trains

### Release 1 — Computer Use + Connect

- **GUI targets:** Windows x64 (MSI) and macOS arm64 (PKG). Others are advertised only after their gates pass.
- **CLI:** the `portos` binary ships inside both installers. Standalone CLI archives for Windows x64, macOS arm64 and Linux amd64/arm64 are published on the **beta** channel only, labelled preview. Linux has nothing useful to control headless until Release 2.
- **Prerequisite backend changes:**
  - the desktop OAuth client
  - generic device-declared routes
  - device → cloud WebSocket messages with acks
  - the `computer-use` capability interface
  - MCP image handling for `observe`
- **Docs:** see the [docs plan](docs-plan.md) Release 1 set.

### Release 2 — Philips Hue + headless CLI GA

- **Hue:** `philips-hue` catalog plugin and managed Python runtime.
- **Standalone CLI:** archives go GA on all targets whose install tests pass, including Linux arm64 (Raspberry Pi class hardware).
- **Package managers:** winget, Homebrew tap and a signed APT repository, each once its install test passes.
- **AI tools:** `portos mcp` local MCP documented for Codex and Claude Code.
- **Upgrades:** Release 1 → Release 2 upgrade path for both installer and archive users.

### Later trains (not committed)

- Additional catalog plugins (system telemetry, Sonos, MQTT).
- A public plugin SDK.
- An optional container image for Linux home servers. Distribution only: the runtime never requires Docker.

## 3. Channels and updates

| Channel | Audience | Source | Cadence | Update behaviour |
|---|---|---|---|---|
| `dev` | Engineering | Every green `main` build (unsigned or test-signed, isolated test trust) | Continuous | Manual install in test VMs only. Never on customer machines. |
| `beta` | Opt-in customers, internal dogfood | Release candidates | Per RC | Desktop app prompts. CLI: `portos update check` reports. Package managers use a pre-release track where supported. |
| `stable` | Everyone | Promoted beta digests (no rebuild) | Per release | Desktop app prompts and installs the signed update. Package managers update normally. Archive users run `portos update` (verifies signature, swaps the binary atomically, restarts the service if one is registered). |

- **Updates never grant permissions.** Computer-use consent, cloud sharing and local MCP opt-ins carry over unchanged (test plan I08, R05).
- **Plugins update separately.** Catalog plugins update through signed catalog metadata (TUF or equivalent), independently of the product, and only within the host's supported plugin-protocol range.
- **Downgrades** are allowed only to a signed, still-supported version, through the documented rollback path (test plan §9).
- **Archive updates (implemented).** `portos update --from <dir>` verifies `release.json` (product, version, `expires`, and each platform's archive name and SHA-256, written by `scripts/release.py metadata`) against its Ed25519 signature `release.json.sig` and the keys built into the binary at compile time (`PORTOS_RELEASE_PUBLIC_KEYS`). It refuses expired metadata and older versions, checks the archive hash, unpacks it beside the binary with the system `tar` (bsdtar reads `.zip` on Windows), swaps the binary (renaming the running one on Windows; an atomic rename elsewhere), keeps the previous one as `portos.old`, and restarts a registered per-user service. Development builds have no release key and trust only `PORTOS_UPDATE_TEST_PUBLIC_KEY`, the `dev` channel's isolated test trust. `portos update --url <url>` (or `[update] url`) takes the same files from a release channel over HTTPS (plain HTTP only on loopback, redirects held to the same rule, size caps per file): it verifies the signed metadata before downloading the archive beside the binary, checks the archive's signed hash, and removes the download afterwards. `portos update check` downloads and verifies only the metadata and reports whether it is newer. An older release on the channel is reported but never installed. `portos update --rollback` swaps `portos.old` back in (keeping the newer binary as `.old`) and restarts the service: the documented rollback path for archive installs. Not done: the release key and signing step, the hosted `beta` and `stable` channels and their URLs (none is built in, so `[update] url` has no default), signed rollback metadata, and updating the archive's bundled plugin.
- **Support window:** the current stable release and the previous minor release. Older versions are told to upgrade by `portos doctor` and the app.

## 4. Ordering with the Port OS backend

Desktop depends on monolith changes (see the plan validation). Each release follows this order:

1. **Ship backend changes first, compatible.** Every backend change ships behind compatibility rules: new capability interfaces and device-protocol features are additive, existing Echo, Android TV, CLI and MCP clients are unaffected, and device features are negotiated at connect.
2. **Deploy to staging.** Run the staging contract and E2E suites (test plan L5) against the RC.
3. **Deploy to production.** Confirm the production prerequisites (§5 checklist) before the Desktop beta goes out.
4. **Promote Desktop.** Desktop beta, then stable.
5. **Backend rollback must not strand Desktop.** Desktop handles a missing feature with a typed "cloud feature unavailable" state and keeps local control working.

## 5. Release checklist (per release)

Tracked as an issue template in the repo (`.github/ISSUE_TEMPLATE/release.md`), owned by the release owner for that train.

- [ ] **Scope frozen.** Release notes drafted, and the supported-platform and capability matrix updated.
- [ ] **Backend prerequisites in production** (§4). Desktop OAuth client present, capability schema digests match the pinned fixture pack.
- [ ] **Single tagged build.** RC built once per target, signed and notarized, with SBOM, provenance and checksums (test plan §9).
- [ ] **Required gates pass on the exact artifacts.** Test plan §10: Core, Cloud, Desktop, Install, Run modes, Docs, Release, plus Hue/Python for Release 2.
- [ ] **Docs ready.** Docs for the release merged and versioned. Docs-driven install tests pass (test plan §8a).
- [ ] **Beta soak complete.** Defined soak period on beta with crash, setup-failure, gateway-error and unauthorized-action rates within thresholds (numbers set after Release 1 baseline).
- [ ] **Human approval.** Recorded in the evidence manifest.
- [ ] **Promotion.** Stable promotion of the same digests; website download page and package-manager manifests updated.
- [ ] **Post-release smoke.** Fresh public install on clean VMs following the published guide (test plan R07). Evidence manifest archived.
- [ ] **Announcement.** Changelog and announcement published. Support runbook updated for new failure modes.

## 6. Artifacts per release

| Artifact | Release 1 | Release 2 |
|---|---|---|
| Windows x64 MSI (app + service + `portos` on PATH) | stable | stable |
| macOS arm64 PKG (app + LaunchDaemon/Agent + `portos`) | stable | stable |
| `portos` archives: windows-x64 `.zip`, macos-arm64 `.tar.gz`, linux-amd64/arm64 `.tar.gz` (built by `scripts/package.py`, unsigned so far; see below) | beta (preview) | stable for passing targets |
| Linux `.deb` (built by `scripts/package_deb.py`, unsigned; see below) + signed APT repo | — | stable for passing targets |
| winget / Homebrew manifests | — | stable once install tests pass |
| Signed plugin catalog (`computer-use` metadata; `philips-hue`, runtime builds in Release 2) | yes | yes |
| `SHA256SUMS`, signatures, SBOM, provenance, evidence manifest | yes | yes |
| Release notes, upgrade notes, versioned docs snapshot | yes | yes |

**Archive layout (implemented, unsigned).** `scripts/package.py` builds `portos-<version>-<platform>.{zip,tar.gz}` from a cargo build on the target system. It contains one top-level directory holding:

- `portos`, and on Windows `portosw.exe`, which the logon task from `portos service install` runs the daemon through without a console window;
- `plugins/computer-use/` (manifest, schema and `bin/portos-computer-use-worker`), for `portos plugin install --from`;
- `README.md` and any `LICENSE*` file.

It also adds the archive's line to `SHA256SUMS`, and `--verify <dir>` checks a release directory against it: every listed file present and matching, every archive listed. Entries are sorted and stamped with `SOURCE_DATE_EPOCH`, so rebuilding the same binaries gives the same bytes. `tests/python/test_package.py` checks the layout, the checksum and reproducibility, then installs from the extracted archive and controls the plugin on each CI OS. **Release workflow (implemented, unsigned, not yet run on GitHub).** A pushed `v*` tag runs `.github/workflows/release.yml`: `scripts/release.py check-tag` checks the tag against the workspace version and requires a `CHANGELOG.md` section with a `Security and privacy` part (§7); each target builds, runs the Rust and Python tests and packages the archive, recording each result (`pass`, `fail` or `skip`) instead of stopping; `release.py collect` merges the archives and their `SHA256SUMS`; `release.py manifest` writes `evidence.json` (commit, archive digests, gate results per target, and the features not shipped yet, from `scripts/release-gates.json`) and fails on any skipped, failed or missing required gate (test plan R08); and the workflow creates a **draft** pre-release with the changelog section as notes. A person publishes the draft after the checklist in `.github/ISSUE_TEMPLATE/release.md`, so promotion is of the same bytes (R02). Still to do: signing and notarization, SBOM, provenance, the desktop helper once it is native, installers, and stable promotion to package managers.

**Debian package (implemented, unsigned, not yet published).** `scripts/package_deb.py` builds `portos_<version>_<arch>.deb` (amd64, arm64) from a Linux cargo build with the standard library only, and adds its `SHA256SUMS` line. It installs `/usr/bin/portos`, the computer-use plugin under `/usr/lib/portos/plugins/`, and `portos.service`, which runs the daemon as the `portos` system user on `/var/lib/portos`. The maintainer scripts in `packaging/debian` create that user and home, run `portos init`, and start the service; `remove` keeps the home and `purge` deletes it. A pre-release `1.2.3-rc.1` becomes Debian version `1.2.3~rc.1`, so it sorts before `1.2.3`. It needs `--maintainer "Name <address>"` (or `PORTOS_DEB_MAINTAINER`); no address is assumed. The release workflow builds it on Linux only when the `PORTOS_DEB_MAINTAINER` repository variable is set. The evidence manifest records it with `"kind": "deb"`, it does not stand in for the target's archive, and `release.json` leaves it out, since APT updates a package install. `tests/python/test_package_deb.py` reads the package back (member order, control fields, `md5sums`, modes and owners, the unit) and checks reproducibility, with `dpkg-deb` where installed. **Differs from the architecture plan §5**, which puts Linux configuration in `/etc/portos` and cache in `/var/cache/portos`: the runtime's home is one directory (`config/`, `state/`, `cache/` and `private/` inside it), so the package keeps all of them under `/var/lib/portos`. Splitting them needs the home to accept separate roots first. Still to do: the signed APT repository and the install tests I17 and I18 on a clean VM.

## 7. Versioning and compatibility rules

- **Product semver.** The product is pre-1.0 until the local API and config schema are declared stable. Until then, minor versions may change the local API or config with an automatic migration and release-note entry. Config `schema_version` migrations are never silent: `portos config migrate --dry-run` shows the change.
- **Local API (embedded app-server).** Versioned through the `initialize` handshake. A host app built against API version N keeps working for the support window.
- **Release notes call out:**
  - every change to permissions, data retention, network behaviour or cloud sharing
  - every new advertised capability
  - every dropped platform

## 8. Rollback and incident response

- **Rollback procedure.** Defined in test plan §9 (rollback drills are a release gate). Product rollback re-promotes the previous stable digests. Plugin rollback is a signed catalog update. Neither re-enables remote control or widens permissions.
- **Kill switches.**
  - Revoke a bad plugin release in the catalog.
  - Disable the desktop OAuth client's new device authorizations in the backend. Existing links keep working unless revoked.
  - Feature-flag device protocol features on the backend.
- **Security issues:** stop distribution, publish an advisory and fixed version through `SECURITY.md` process, and never auto-downgrade to an insecure version.

## 9. Ownership

| Area | Owner (to assign) |
|---|---|
| Release owner per train (checklist, approval request) | Desktop team |
| Signing keys, notarization, catalog root keys | Release engineering (protected environment) |
| Backend prerequisites and their production deploy | Monolith owners |
| Docs readiness | Docs owner per [docs plan](docs-plan.md) |
| Shared `portos-rs` crate releases | Shared-crates owner, with Echo and Desktop sign-off |
