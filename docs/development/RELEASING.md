# Releasing Port OS Desktop

The runbook for one release. It carries out the checklist in the [release plan](../release-plan.md#5-release-checklist-per-release); open a "Release" issue from `.github/ISSUE_TEMPLATE/release.md` and tick it as you go. What is not set up yet is marked **Not set up**, and the release cannot be published to customers until it is.

Every step below runs locally as well as in CI. The scripts need Python 3.9 or later and the standard library only.

## 1. Prepare the version

1. Set the version in `[workspace.package]` in `Cargo.toml`, and let cargo update `Cargo.lock` (`cargo build --workspace`). Never edit `Cargo.lock` by hand.
2. In `CHANGELOG.md`, rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and start a new empty `## [Unreleased]` above it. The section needs:
   - `### Security and privacy`: every change to permissions, data retention, network behaviour or cloud sharing (release plan §7);
   - `### Upgrade notes`: what someone upgrading from the previous release must know or do. The first release has none.
3. Check the docs inventory: `scripts/release-gates.json` lists, under `docs.notWritten`, every document the train needs that is not written yet. Remove an entry once its document exists, and agree the rest with the docs owner.
4. Check the tag before you push it:

   ```sh
   python scripts/release.py check-tag vX.Y.Z
   python scripts/release.py notes X.Y.Z
   ```

5. Merge the change to `main` with the usual review, and wait for its `ci` run on `main` to pass: the release takes its test gates from that run (step 2).

## 2. Tag and build

Push an annotated tag on the merged commit:

```sh
git tag -a vX.Y.Z -m "Port OS Desktop X.Y.Z"
git push origin vX.Y.Z
```

The tag starts `.github/workflows/release.yml`, once. Do not re-run it for the same tag; fix the problem and release a new version instead. It:

1. checks the tag and the changelog;
2. records each target's `rust-tests` and `python-tests` gates from `ci.yml`'s `test (<os>)` job for the tagged commit, `main`'s push run, instead of running the tests again (`python scripts/release.py ci-tests`). A target passes only when its job concluded success; the gate files and `evidence.json` (`gateEvidence`) carry the run and job URLs. The `tests` job waits up to 12 minutes for that run to finish; a tag on a commit with no `ci` run on `main`, or one that failed or was cancelled, fails the release (re-run `ci` for the commit, or tag a commit that passed);
3. on Windows, macOS and Linux runners, side by side, builds the release archive, the macOS `.pkg`, the `.deb` (when the `PORTOS_DEB_MAINTAINER` repository variable is set) and one CycloneDX SBOM per target, and records each `package` gate's result;
4. merges the targets' files and `SHA256SUMS`, writes the docs snapshot (`portos-X.Y.Z-docs.tar.gz`) and the unsigned build provenance (`provenance.intoto.json`);
5. writes `evidence.json`, which fails the run on a missing, skipped or failed gate, a missing archive, SBOM or provenance, or incomplete release docs;
6. writes `release.json`, the update metadata, and the Homebrew and winget manifests (winget only when `PORTOS_WINGET_IDENTIFIER` and `PORTOS_WINGET_PUBLISHER` are set);
7. creates a **draft** pre-release with the changelog section as its notes.

Nothing is published by the workflow.

The whole run takes under 10 minutes, runner queueing included. A pull request that changes the workflow, `scripts/release.py`, `scripts/package*.py` or `scripts/sbom.py` runs it as a dry run against the workspace version: every step except the draft release, with the test gates from the pull request's own `ci` run for its head commit.

The Windows `package` job builds the MSI: it installs the WiX toolset 5.0.2 (`dotnet tool install --global wix`; WiX 6 and later need a maintenance-fee EULA accepted first), runs `python scripts/package_msi.py --profile release --manufacturer <name> --out dist`, which adds its line to `dist/SHA256SUMS`, and then installs it silently for the runner's user, checks it, runs the installed `portos-tray --check` in a test home, upgrades it with a second MSI built from the same build (start at sign-in, turned off, stays off) and uninstalls it (`PORTOS_MSI_INSTALL_TEST=1 PORTOS_MSI=<the msi> python -m unittest tests/python/test_package_msi.py`). The publisher is the repository variable `PORTOS_MSI_MANUFACTURER`, or `Port OS` when it is unset. The MSI is per user: it installs to `%LOCALAPPDATA%\Programs\PortOS` with no administrator rights, adds that folder to the user's `PATH`, a **Port OS** Start-menu shortcut to `portos-tray.exe` and the tray's start at sign-in, and starts the tray after an interactive install (`LAUNCH=1` starts it after a silent one, `LAUNCH=0` never). Uninstalling quits the tray, stops the daemon and removes all of it; the home in `%LOCALAPPDATA%\PortOS` is kept. Never set `PORTOS_MSI_INSTALL_TEST` on a computer whose Port OS you use.

## 3. Review the evidence

Download the `evidence` artifact from the workflow run and check:

- `"passed": true`, and `problems` is empty;
- every target has its archive and SBOM, and `provenance` names the commit you tagged;
- `gateEvidence` names, for every target's `rust-tests` and `python-tests`, a `ci.yml` run and job for the commit you tagged that concluded `success`;
- every entry under `notShipped` is something this release does not advertise (test plan R08);
- `docs` has `releaseNotes`, `upgradeNotes` and `snapshot`, and you accept each `notWritten` entry for this release.

To reproduce a check locally, download the draft's files into a directory and run:

```sh
python scripts/package.py --verify <dir>
python scripts/release.py manifest <dir> --gates <gates-dir> --commit <sha> --version X.Y.Z
```

## 4. Sign

**Not set up.** No release signing key, code-signing certificate or notarization account exists yet. When they do, in the protected signing environment and never on a developer machine or a pull-request runner:

- sign the archives and installers, and notarize the macOS package;
- sign the exact bytes of `release.json` with the release key into `release.json.sig`, and attach both; `portos update --from <dir>` on the previous release's binary must accept them;
- sign the SBOMs and `provenance.intoto.json` with the other artifacts.

Until then, release builds cannot update themselves (`portos update` trusts only signed metadata) and the draft must stay a pre-release.

## 5. Approve and publish

1. Record the approver in the release issue and in the archived evidence.
2. Publish the draft. Publishing promotes the same files; never rebuild for promotion.
3. Open the Homebrew tap and winget-pkgs pull requests from the `package-manager-manifests` artifact once the install tests pass. **Not set up:** the tap repository, the registered winget publisher identity and the signed APT repository.
4. Update the website download page.

## 6. After the release

- Run the post-release smoke test: a fresh install on clean VMs following the published install guide (test plan R07).
- Archive `evidence.json` with the release.
- Announce it, and update the support runbook for any new failure modes.

## The agents' models and voice samples

The tray's Choose agent… lists the agents in `assets/agents/agents.json`. Each agent with a model has `assets/agents/<id>/model.vrm`, in Git LFS (run `git lfs pull` before packaging; only the release workflow's Windows and macOS package jobs fetch LFS files). `scripts/package.py` and `package_msi.py` refuse a model that is an LFS pointer or not the size and SHA-256 the catalog names. Licences and sources are in `assets/agents/NOTICE.md`, which ships beside the models.

Every agent has three sample lines, recorded once in its voice and committed as `assets/agents/<id>/line-<n>.webm` (Opus, mono, about 10 KB each); the tray builds them in. When the lines or the voices change, record them again with

```sh
node scripts/voice_samples.mjs [--only <id>]
```

It needs Node 22, Codex signed in to ChatGPT, Chrome or Edge, and ffmpeg. It talks to OpenAI through Codex, using a copy of your Codex sign-in in a temporary Codex home that it deletes at the end, and checks each recording against the call's transcript. Commit the clips with the catalog change.

Adding an agent: its entry in `agents.json` (with the model's size and SHA-256), its model and clips, its clips in `CLIPS` in `crates/portos-tray/src/agents.rs`, a folder and a component in `packaging/windows/portos.wxs`, and a row in `NOTICE.md`.

## Rolling back

Archive installs go back with `portos update --rollback` (see the [upgrade guide](../guides/upgrade.md)). A bad release is withdrawn by re-promoting the previous stable files, never by rebuilding them; see the [release plan](../release-plan.md#8-rollback-and-incident-response). Neither re-enables remote control or widens permissions.
