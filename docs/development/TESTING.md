# Testing

The test strategy, levels and acceptance matrix are in [the test plan](../test-plan.md). This page explains how to run and add tests in this repository today.

## Run everything

```sh
cargo build --workspace          # integration tests start the real worker binaries
cargo test --workspace
python -m unittest discover -s sdk/python/tests
python -m unittest discover -s tests/python
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

CI ([`.github/workflows/ci.yml`](../../.github/workflows/ci.yml)) runs these steps on Linux, Windows and macOS. A change is not done until all of them pass locally.

Why build first: tests that spawn processes find binaries next to the test executable with `portos_testkit::workspace_bin`. They panic with a "run `cargo build --workspace` first" message if a binary is missing.

## What exists, by level

| Level | Where | What it covers |
|---|---|---|
| L0 unit | `src/**/tests.rs` in each crate | Framing, peer correlation and limits, config loading and the reconcile planner, names and messages, policy, computer-use encoding |
| L1 functional | `crates/portos-runtime/src/runtime/tests.rs` | The real runtime with in-memory workers (`InMemorySpawner`): reconcile, replace/disable/remove, degraded starts, crash → `OUTCOME_UNKNOWN` → backoff, ambiguous names, origin policy, IPC, config watcher |
| L1 functional | `crates/portos-runtime/src/broker.rs` | The computer-use broker on its daemon IPC endpoint: a fake-backed observe → click round trip (worker → endpoint → broker → helper backend) with scripted peer identities, the transport's uid/pid on Unix, unidentified peers closed unread, and the full process chain: a `portos-computer-use-worker` process (`PORTOS_COMPUTER_USE_BROKER`/`_SESSION`) driven over the plugin protocol reaches a `portos-computer-use-helper --connect` process through the endpoint |
| L1 functional | `crates/portos-computer-use/src/tests.rs` | The production computer-use engine with `FakeBackend`: observe → act → observe, stale observations, allowlist, input validation, session expiry and limits, display capture policy. The same suite (`tests/engine_suite.rs`) runs twice: in-process, and across the helper protocol (`RemoteBackend` ↔ `serve_backend`), plus helper-protocol error, version and connection-loss tests, and the user-session broker (`broker.rs`): the engine through the broker, identity refusals, one worker per helper, helper replacement, single-use attachments and a bounded, versioned handshake |
| L0 unit | `crates/portos-media/src/tests.rs`, `media_requests_are_bound_to_the_instance` | The media store: only PNG, JPEG and WebP up to the size limit; a commit is checked for owner, size, SHA-256, leading bytes and a replaced (linked) file, and a failed one is deleted; quotas per instance; expiry and stale destinations without sleeps; IDs that are not media IDs never reach the file system; the plugin host binds `media/create` and `media/commit` to the worker's instance |
| L2 process | `crates/portos-testkit/tests/worker_process.rs` | A real worker subprocess over stdio |
| L2 process | `crates/portos/tests/run_modes.rs` | The `portos` binary: one-shot, exit codes, config and plugin commands, daemon ownership, concurrent daemons, app-server, MCP |
| L2 process | `crates/portos/tests/computer_use.rs` | MCP → daemon runtime → computer-use worker process, including image content and the MCP opt-in |
| L2 process | `crates/portos-computer-use/tests/helper_process.rs` | The production engine drives `portos-computer-use-helper --backend fake` over its stdio: observe → act → observe, a dead helper makes the computer unavailable and ends its sessions (`SESSION_UNAVAILABLE`), clean exit on disconnect, the backend must be named, and a helper process (`--session`) registering with the broker, serving the attached worker and exiting when the attachment ends (or exit 1 when refused) |
| L2 process | `crates/portos/tests/python_plugin.rs` | The Python plugin path: `portos` runs the Python mock light with the system Python; control, persisted state, crash → `OUTCOME_UNKNOWN`, the opt-in, no bytecode in the plugin directory |
| L2 process | `crates/portos/tests/hue_plugin.rs` | The Philips Hue plugin through the real `portos` binary against the fake bridge process: `portos secrets set`, list, control by name, attributes, a missing or wrong application key, two bridges as independent instances, `portos doctor` |
| L3 Philips Hue | `tests/python/test_philips_hue.py` | The Hue worker against the in-process fake bridge: canonical interfaces and attributes, every message, clamping, typed errors with nothing sent for bad requests, a bridge that hangs up mid-command → `OUTCOME_UNKNOWN`, an unreachable bridge → `UNAVAILABLE`, polling, `pair.py`, and mDNS discovery against a fake responder (`tests/fixtures/hue-bridge/fake_mdns.py`): compressed replies, duplicates and junk, malformed packets, zero, one or several bridges |
| Install (archive) | `tests/python/test_package.py` | `scripts/package.py` builds the standalone CLI archive: layout, `SHA256SUMS` and `--verify` (changed, missing, unlisted or duplicated files), reproducible bytes; then `portos` from the extracted archive inits a home, installs the bundled plugin and controls it. Needs `cargo build --workspace` first, so CI runs `tests/python` after the build |
| Install (Debian package) | `tests/python/test_package_deb.py` | `scripts/package_deb.py` from a fake build directory, so it runs on every host: ar member order, control fields and maintainer checks, `md5sums` against the data, modes and root ownership, the systemd unit, Debian versions for pre-releases, `SHA256SUMS` and reproducible bytes; `dpkg-deb --info/--contents` where installed. Installing it on a clean VM (I17, I18) is not automated yet |
| Release | `tests/python/test_release.py` | `scripts/release.py`: a tag must match the workspace version and have a `CHANGELOG.md` section with a `Security and privacy` part; release notes are that section; per-target archives merge into one `SHA256SUMS` and a changed archive is refused; the evidence manifest lists every archive and gate per target and fails on a skipped, failed or missing gate or a missing target, with unshipped features named instead of passed. Needs no cargo build |
| Manual | `tests/python/test_philips_hue_physical.py` | Physical-bridge smoke test, skipped unless `PORTOS_HUE_BRIDGE` and `PORTOS_HUE_KEY` are set: every light is a valid route with readable attributes; with `PORTOS_HUE_LIGHT`, switches that light and restores it |
| L1 Python SDK | `sdk/python/tests/test_media.py` | `ctx.store_media` creates, writes and commits with the right hash; no store means `UNSUPPORTED` and no request; host refusals stay typed; `hostCapabilities.media` reaches the context |
| L3 Python SDK | `sdk/python/tests/test_protocol.py` | The SDK over real pipes: handshake, binding, typed errors, malformed and oversized frames, shutdown and EOF, the minimum Python version |
| L2 process | `crates/portos/tests/no_orphans.rs` | F23: no worker outlives `portos stop`, a hard-killed daemon, or a one-shot command (the mock worker writes `worker.pid` in its data directory) |
| Docs | `crates/portos/tests/docs.rs` | Every subcommand and exit code is in the CLI guide; `docs/reference/cli.md` matches `--help` (regenerate with `PORTOS_UPDATE_DOCS=1`); relative Markdown links and their `#anchors` resolve; every error `data.type` and `data.reason` has an entry in `docs/reference/errors.md` (DOC06); every TOML example in the user docs passes `portos config validate` and every JSON example parses (DOC04); tagged guide walkthroughs run (DOC03, see below) |
| Docs | `crates/portos-config/tests/reference_docs.rs` | Every key of the config model, plugin manifest and computer-use settings is in `docs/reference/config.md` |

Tests named `mNN_…` cover the run-mode scenarios M01–M06 in the architecture plan. When you implement an `Fxx` row from the test plan, put the ID in the test name or a comment, and add the test to the table below, so the matrix can be traced.

### Test plan coverage

Rows of the [test plan](../test-plan.md) that have tests so far. *Partly* means the tests cover the local half of the row; the rest waits for the milestone named. Rows not listed have no tests yet. A docs test checks that every test named here exists, in Rust or in Python.

| Row | Tests | Coverage |
|---|---|---|
| F01 | `f01_empty_config_is_ready_without_workers` | Partly: no runtime download or network check until M6 |
| F02 | `reconcile_start_dispatch_and_attributes`, `m05_one_shot_without_daemon_uses_a_temporary_runtime`, `hue_lights_are_controlled_from_the_cli` | Mock light and Hue fake bridge |
| F03 | `f03_instances_of_one_plugin_are_isolated`, `two_bridges_are_independent_instances` | Partly: shared managed environment arrives with M6 |
| F04 | `invalid_config_keeps_last_accepted_state`, `f04_bad_edits_keep_the_last_good_state_and_a_good_one_replaces_once`, `reports_every_problem` | |
| F05 | `config_changes_replace_disable_and_remove`, `f05_reenabled_instance_keeps_route_ids_and_data` | |
| F06 | `planner_converges`, `config_watcher_applies_changes`, `f06_an_edit_burst_starts_one_worker_with_the_final_config` | |
| F08 | `f08_a_restart_keeps_identity_routes_and_state`, `installation_id_is_stable` | Partly: no reboot or offline package check until M6 |
| F09 | `f09_upgrades_keep_data_and_fail_explicitly` | Partly: no data migrations or signed-update verification until M6 |
| F10 | `f10_link_runs_the_device_code_flow_with_dpop_and_stores_the_grant`, `f10_a_declined_or_expired_link_stores_nothing`, `f10_an_unreachable_cloud_is_a_typed_error`, `the_thumbprint_matches_rfc_8037` | Partly, against a scripted token service: the desktop client ID, scopes and resource; a verified DPoP proof with a fresh `jti` on every request, all from the authorized key; polling intervals and `slow_down`; a private, persisted grant. WSS registration and the real HTTP transport with the rest of M3 |
| F11 | `f11_a_remote_command_is_dispatched_and_answered_with_its_correlation`, `f15_remote_commands_follow_local_policy`, `command_frames_become_remote_commands_and_others_are_dropped`, `replies_and_events_use_the_uplink_envelope`, `a_session_takes_commands_keeps_alive_posts_replies_and_reports_the_close`, `m03_the_daemon_holds_the_gateway_connection_and_answers_commands` | Partly: the command reaches the local dispatcher by its opaque route ID and the reply carries its correlation; over a real WebSocket to a loopback gateway (`portos_testkit::FakeGateway`), the `portos daemon` binary connects with the access token to the percent-encoded auth link, keeps alive with `ping`, runs a command frame through the local policy and posts the reply to `/messages` with an idempotency key. The reply and event envelopes are provisional until the backend's device-route path exists; not run against the real gateway |
| F12 | `f12_local_and_remote_commands_to_one_route_are_serialized`, `f15_remote_commands_follow_local_policy` | One lane per route for both origins, and one policy check in the runtime |
| F13 | `f13_reconnect_backs_off_with_jitter_and_expired_commands_never_run`, `f13_a_cycled_connection_reconnects_at_once_and_a_lost_one_backs_off`, `gateway_close_codes_decide_what_happens_next` | Partly, against a fake gateway: a gateway cycle (close 4000) reconnects at once, a lost connection backs off, exponential backoff with jitter up to a minute, an expired command is refused with `COMMAND_EXPIRED` and never dispatched, queued events go out on connect (F17). Route reconciliation frames with the backend's device-route path |
| F14 | `f14_concurrent_401s_refresh_once`, `f14_a_token_about_to_expire_is_refreshed_before_use`, `f14_a_failed_refresh_keeps_the_grant_and_a_revoked_one_is_cleared`, `f14_a_401_from_the_gateway_refreshes_once_and_reconnects`, `f14_a_gateway_that_keeps_refusing_tokens_is_backed_off`, `f14_an_unauthorized_close_refreshes_and_reconnects_but_not_forever`, `the_upgrade_status_decides_retry_refresh_or_stop`, `secrets_stay_out_of_debug_output` | Against a scripted token service and a fake gateway: one refresh owner, rotation persisted, a network failure keeps the grant, `invalid_grant` removes it, a gateway 401 refreshes once and then backs off, no tokens in logs or status; a 401 at the WebSocket upgrade or a 4401 close refreshes, three in a row stop. Not run against the real gateway |
| F15 | `f15_a_revoked_link_stops_the_client_and_keeps_nothing`, `f15_a_replaced_or_refused_connection_stops_the_client`, `m03_the_daemon_holds_the_gateway_connection_and_answers_commands`, `f15_unlink_closes_the_connection_and_refuses_remote_commands`, `f15_remote_commands_follow_local_policy`, `desktop_plugins_are_gated_by_origin`, `the_stored_link_can_be_read_and_forgotten`, `cloud_status_and_unlink_use_the_stored_link`, `f15_unpublishing_takes_effect_before_the_call_returns`, `cloud_publish_edits_the_instance_file`, `publication_is_set_and_comments_are_kept` | A revoked or removed link ends the connection and refuses remote commands; an unpublished instance, a turned-off device client (`[device_client] enabled`) and remote desktop control without `[desktop] remote_control` are denied while local control works. `portos cloud unlink` revokes the link at the token service (RFC 7009, without DPoP), then removes it and its queued events without a daemon, also when the service answers 503 (I12). A replaced (4409) or forbidden (4403) connection stops; a running daemon closes the connection on unlink and when `[device_client] enabled` is turned off, and reconnects when it is turned on |
| F16 | `f16_a_duplicate_command_is_applied_once`, `f16_a_command_interrupted_by_a_crash_is_outcome_unknown`, `remote_close_fails_pending_calls`, `crash_mid_command_is_outcome_unknown`, `crash_is_outcome_unknown_then_restarts_with_backoff` | A command with an identity is recorded on disk before it runs: a duplicate gets the recorded result, and one that was running when the daemon stopped gets `OUTCOME_UNKNOWN`. Commands without an identity run as sent |
| F17 | `f17_events_wait_while_offline_and_go_out_on_connect`, `f17_the_outbox_is_bounded_coalesces_and_survives_a_restart` | Persisted, bounded by count and bytes; attribute values coalesce and go first when full; important events are never dropped (`OUTBOX_FULL`). Disk quota beyond the byte bound is not tested |
| F18 | `responses_correlate_out_of_order` | |
| F19 | `reverse_request_does_not_deadlock` | |
| F20 | `rejects_oversized_frame`, `rejects_invalid_utf8`, `raw_protocol_errors_get_replies_and_oversized_frame_closes` | |
| F21 | `crash_is_outcome_unknown_then_restarts_with_backoff`, `state_survives_a_new_generation`, `f21_events_from_an_old_generation_are_ignored` | |
| F22 | `incoming_capacity_is_bounded`, `a_request_flood_gets_one_reply_each_and_does_not_block_replies`, `f22_a_slow_worker_does_not_block_others` | |
| F23 | `f22_a_slow_worker_does_not_block_others`, `f23_stopping_the_daemon_stops_its_workers`, `f23_killing_the_daemon_outright_still_ends_its_workers`, `f23_one_shot_commands_leave_no_workers` | |
| F24 | `f24_secret_requests_are_bound_to_the_instance_and_manifest`, `an_unidentified_peer_is_closed_unread`, `identity_comes_from_the_transport` | Partly: secret binding and the broker's peer check; OS user checks with M2 |
| F26 | `attaching_without_a_helper_is_unavailable`, `a_dead_helper_makes_the_computer_unavailable_and_ends_its_sessions` | Fake backend |
| F27 | `stale_observations_are_rejected_and_nothing_is_applied`, `targets_outside_the_allowlist_are_denied` | Fake backend |
| F28 | `initialize_tolerates_unknown_fields`, `initialize_negotiates_a_supported_version` | |
| F29 | `f29_a_corrupt_installation_id_is_an_error_not_a_new_identity`, `f29_a_corrupt_identity_is_reported_and_kept` | Partly: the installation identity; full disk and the state database with M3 |
| F30 | `f30_deadlines_use_the_monotonic_clock` | Partly: deadlines use the monotonic clock (a source check). The daemon holds the gateway connection (M3), but reconnect after sleep is not tested yet. UI status with the GUI |
| F31 | `f31_a_queued_command_never_reaches_a_replaced_worker`, `remote_close_fails_pending_calls` | Partly: local commands; cloud route inventory with M3 |
| F32 | `f32_a_tampered_plugin_never_runs_and_the_known_good_one_keeps_serving`, `f32_a_crash_never_restarts_a_tampered_plugin`, `rejects_escaping_executable_and_bad_digest`, `any_change_to_the_package_breaks_the_signature`, `signed_plugins_load_only_from_trusted_keys` | Partly: archives and lock files with M6 |
| I07 | `i07_without_a_network_local_control_works_and_the_cloud_degrades`, `doctor_checks_the_cloud_link_offline` | Partly, with the CLI archive: with the token service unreachable, local control works, `portos cloud link` fails with `CLOUD_UNREACHABLE` and stores nothing, `portos cloud unlink` still forgets the link and reports `revokedAtServer: false`, and `portos doctor` checks the link without a network. Reconnecting when the network returns waits for the device gateway; the installed service waits for the installers |
| I12 | `the_stored_link_can_be_read_and_forgotten`, `cloud_status_and_unlink_use_the_stored_link`, `unlink_revokes_at_the_server_and_forgets_the_grant`, `unlink_home_revokes_the_stored_grant` | Partly: `portos cloud unlink` revokes the refresh token at the server and removes the stored grant and queued events, an unreadable grant too; an unreachable or failing server still removes it locally and reports `revokedAtServer: false`; no token is printed. Purging other data waits for the installer |
| R01 | `test_layout_checksum_and_reproducibility`, `test_a_changed_archive_fails`, `test_missing_unlisted_and_duplicate_files_fail`, `test_collect_merges_checksums_and_refuses_a_bad_archive` | Partly: checksums, also after merging the per-target archives in the release workflow; signatures, SBOM and provenance are not set up |
| I19 | `i19_a_signed_release_replaces_the_binary_and_keeps_the_previous_one`, `the_running_version_is_already_up_to_date`, `test_update_metadata_names_every_archive_by_platform` | Partly: `portos update --from` on a copy of the built binary with a test key: verified, swapped (renaming the running binary on Windows) and the previous binary kept; no staging left. Restarting a registered service and the desktop app's prompted update are not tested |
| R09 | `r09_an_untrusted_expired_older_or_tampered_release_changes_nothing`, `versions_order_like_semver` | Partly: no key, another key, edited metadata, expired metadata, a downgrade, a wrong archive hash and a missing platform each refuse with a typed reason and leave the binary untouched. Channels (`beta`, `stable`) and `portos update check` need a download source and are not built |
| R08 | `test_the_manifest_records_every_artifact_and_gate`, `test_a_skipped_failed_or_missing_gate_fails_the_release` | Partly: `scripts/release.py manifest` writes `evidence.json` (commit, archive digests, gate results per target, unshipped features) and fails the release on a skipped, failed or missing gate. Installer signature identity, SBOM, provenance, staging results and the approval are empty until those exist. The `release` workflow has not run on GitHub yet |
| M01, M04, M06 | `m01_m04_m06_daemon_serves_one_shots_and_owns_the_home`, `m06_concurrent_daemons_have_one_owner`, `daemon_stop_always_replies_before_the_server_ends` | |
| M02, M03 | `m02_m03_app_server_speaks_the_local_api_on_stdio` | |
| M05 | `m05_one_shot_without_daemon_uses_a_temporary_runtime` | |
| M07 | `mcp_controls_devices_for_an_mcp_client`, `mcp_observe_act_observe_with_image_blocks` | |
| M08 | `mcp_is_refused_desktop_control_without_local_opt_in`, `desktop_plugins_are_gated_by_origin` | |
| M09 | `m09_the_default_home_is_per_user`, `m09_the_default_home_is_per_user_and_works`, `m09_the_default_home_on_windows_is_in_local_app_data` | Partly: the per-user default home and local control from it on macOS and Linux; on Windows, that the binary's home is `%LOCALAPPDATA%\PortOS` without writing to the profile (the shell reports that folder, so a test cannot redirect it). The signed archive on a non-admin account with the release workflow |
| M10 | `m10_service_install_shows_the_definition_without_changing_anything`, `the_systemd_user_unit_runs_this_binary_on_this_home`, `the_launch_agent_loads_in_the_users_gui_domain`, `paths_are_quoted_so_they_stay_one_argument`, `unsupported_platforms_and_unsafe_paths_are_refused`, `the_windows_task_runs_portosw_at_logon_for_this_user`, `windows_arguments_are_quoted_like_argv`, `portosw_runs_portos_with_its_output_in_the_log_and_its_exit_code` | Partly: per-user definitions (systemd user unit, launchd LaunchAgent, Windows logon task through `portosw`) for this binary and home, with paths quoted as one argument and control characters refused; `--dry-run` writes nothing; `portosw` logs and passes the exit code on. The task XML has not been registered with Task Scheduler in a test. Registering and starting a real service, boot start and leaving no process after uninstall are L4, on Linux and macOS runners; the system service shares its definition with the installers (M4) |
| M11 | `m11_the_foreground_daemon_hosts_computer_use` | Fake backend: the foreground daemon hosts the worker with no helper broker; consent, stale observation, session end and `portos stop`. The native backends in a logged-in session arrive with packaging |
| M13 | `m13_cloud_link_runs_the_device_code_flow`, `f10_link_runs_the_device_code_flow_with_dpop_and_stores_the_grant`, `m13_the_runtime_links_in_the_background_for_a_local_client`, `m13_a_declined_or_abandoned_runtime_link_stores_nothing` | Partly. From a local client: `cloud/link` returns the code at once, the runtime polls in the background, a second call returns the same code, `cloud/status` shows `linking` and then the link (or `lastLinkError` when declined), `cloud/unlink` abandons a waiting link so nothing is stored, and a link can be retried. Headless CLI: `portos cloud link` runs against a token service on loopback, prints the code and address on stderr and the link state on stdout, sends DPoP proofs, stores the grant, prints no token, and refuses a second link with exit 7. The browser opens only for an `https://` address, at a terminal, on a desktop and without `--no-browser`, through the OS opener with the address as one argument and no shell (`opens_only_https_for_a_person_at_a_desktop`, `the_opener_takes_the_url_as_one_argument_without_a_shell`); that a real browser appears is checked by hand. A running daemon picking up the link waits for the device gateway |
| C01 | `m11_the_foreground_daemon_hosts_computer_use`, `mcp_observe_act_observe_with_image_blocks` | Partly: the computer is one local route that declares both interfaces, its backend and supported operations; cloud registration and REST discovery with M3 |
| C02 | `display_snapshot_is_off_by_default_and_base64_only`, `mcp_observe_act_observe_with_image_blocks`, `url_snapshots_are_stored_by_the_host_and_read_with_media_get` | Fake backend, local only: inline base64 to MCP, and `URL` snapshots through the host's media store (`media/create`, `media/commit`, `media/get`); the cloud relay waits for the backend |
| C04 | `observe_click_observe_loop`, `the_engine_runs_observe_act_observe_through_a_helper_process` | Fake backend |
| C05 | `c05_every_baseline_operation_reaches_the_backend`, `c05_an_unsupported_operation_is_a_typed_error`, `bad_input_is_rejected_before_reaching_the_backend`, `wait_does_not_hold_the_session` | Fake backend, in-process and over the helper protocol; modifiers and native OS mapping with the native backends |
| C06 | `observe_click_observe_loop`, `targets_outside_the_allowlist_are_denied`, `c05_every_baseline_operation_reaches_the_backend`, `c06_launch_and_focus_only_approved_targets` | Fake backend: only allowed apps are listed, launched or focused, and element actions and set-value are checked against the observation; native accessibility trees with the native backends |
| C07 | `stale_observations_are_rejected_and_nothing_is_applied` | Fake backend |
| C08 | `c08_two_sessions_never_inject_at_once`, `wait_does_not_hold_the_session`, `reverse_request_does_not_deadlock` | Partly, fake backend: one writer per computer across sessions; local against cloud input with M3 |
| C09 | `targets_outside_the_allowlist_are_denied`, `sessions_end_expire_and_are_bounded` | Fake backend |
| C10, C11 | `a_lost_helper_is_outcome_unknown_for_input`, `a_dead_helper_makes_the_computer_unavailable_and_ends_its_sessions`, `f16_a_duplicate_command_is_applied_once`, `f16_a_command_interrupted_by_a_crash_is_outcome_unknown` | Fake backend. A duplicated remote command is not replayed, and one interrupted by a crash is `OUTCOME_UNKNOWN`, against a fake gateway; network loss over the real transport with M3 |
| C12 | `mcp_observe_act_observe_with_image_blocks` | Deferred: batches are not exposed, which the contract allows; the test checks no batch operation is advertised |
| C13 | `mcp_observe_act_observe_with_image_blocks`, `c05_an_unsupported_operation_is_a_typed_error` | Partly: `endpoint_query` finds the computer by its interface, `control` drives it and only supported operations are advertised; the Echo/TV snapshot and tap fixtures run against the backend with M3 |
| DOC01 | `cli_reference_matches_the_binary`, `every_error_type_and_reason_is_in_the_error_reference`, `every_portos_toml_key_is_documented` | Partly: CLI, config and errors; the protocol references are not generated yet |
| DOC02 | `relative_markdown_links_resolve` | Partly: internal links only |
| DOC03 | `guide_walkthroughs_run` | |
| DOC04 | `toml_examples_in_the_docs_are_valid`, `json_examples_in_the_docs_parse` | |
| DOC05 | `cli_reference_matches_the_binary`, `every_subcommand_is_in_the_cli_guide` | |
| DOC06 | `every_error_type_and_reason_is_in_the_error_reference` | |
| DOC08 | `the_changelog_is_well_formed` | Partly: the format, not release notes |

L3 covers the Python SDK with the system Python; the locked `uv` environment arrives with M6. L4–L7 (packages, staging, hardware, release) are not built yet. They arrive with their milestones.

## Fixtures (`portos-testkit`)

- **`TestHome`:** a temporary home with `init` done and `allow_unsigned = true`. `install_mock_light(worker)` installs the mock-light plugin, and `add_mock_instance(id, extra_toml)` writes an instance file.
- **`MockLight`:** a deterministic light plugin (power on/off with attributes). It runs in-process for L1, or as the `portos-mock-light-worker` binary for L2.
- **`install_python_mock_light()`:** installs `tests/fixtures/plugins/mock-light-python` with `sdk/python/portos_sdk` vendored beside it, and sets `allow_system_python`. The Python mock light behaves like `MockLight` and takes the same config.
- **`install_philips_hue()` / `install_python_plugin(dir, id, version)`:** install `plugins/philips-hue`, or any Python plugin directory in the repository, the same way.
- **`tests/fixtures/hue-bridge/fake_bridge.py`:** a fake Philips Hue bridge (a CLIP v1 subset) with the bridge's own error replies. Python tests import `FakeBridge`; Rust tests run the file, which prints `127.0.0.1:<port>` and serves until stdin closes. `drop_puts` applies a change and then hangs up without answering.
- **`InMemorySpawner`:** runs every worker as an in-process `MockLight` over duplex pipes instead of spawning a process. The runtime, host and protocol are the real ones. It counts spawns, so tests can assert that nothing restarted.
- **`FakeBackend`** (in `portos-computer-use`, not testkit): a fixture app with a button and a text field. It renders its state into the PNG it returns and records every input in `effects`. `move_window()` makes earlier observations stale.

## Writing a test

- **Prefer the lowest level that proves the behaviour.** Policy and planning belong in L0/L1. Use a process test only when the process boundary is the point: framing, exit codes, stdio, locking.
- **Test real code with fake edges.** Tests use the production runtime, engine and config loader, and replace only the outside world: spawner, backend, network.
- **Wait on conditions, not sleeps.** Poll with a deadline, for example the `wait_exit` helper in `run_modes.rs`. When a test does need a fixed delay, it should be because the behaviour under test is time-based, such as a TTL.
- **Every test gets its own `TestHome`.** Tests run in parallel, so never touch the user's real home or a fixed path.
- **Process tests must not leak children.** Kill and wait on spawned processes, including on failure; the `Guard` in `run_modes.rs` does this.
- **Assert outcomes, not log text.** Exit codes, JSON fields and error `data.type` / `data.reason` are the contract.

## Testable docs

`crates/portos/tests/docs.rs` checks the user docs: the README files and everything under `docs/guides`, `docs/reference` and `docs/development`. The plans are left out because their examples are proposals.

- **TOML examples (DOC04).** Each ```` ```toml ```` block is checked by `portos config validate` in a fresh home:
  - an instance file (it has `[instance]`) is checked with its plugin installed;
  - a manifest fragment (`[runtime]`, `[permissions]` or `[plugin]`) is checked merged into the Python mock light's manifest;
  - anything else is checked merged into `portos.toml`.

  Blocks with `[mcp_servers]` belong to another program and are skipped. So are walkthrough files (`file=`), which their walkthrough checks. A documented `ed25519:...` placeholder is replaced with a real key. A guide that uses a new plugin needs a line in `install_plugin`.
- **Walkthroughs (DOC03).** Tag the blocks a reader follows in order:
  - ```` ```sh test ```` lines must exit 0. `portos` runs the real binary with `PORTOS_HOME` set to a fresh home. `mkdir <dir>` and `cp -r <src> <dest>` work in the working directory; `<src>/.` copies a directory's contents. End a line with `# -> text` to also require `text` in its output.
  - ```` ```<lang> file=<path> ```` blocks are the content of that file. `./path` is in the working directory, and any other path is in the home. A TOML block for a file that already exists is merged into it, for example ```` ```toml file=config/portos.toml ```` after `portos init`.

  The working directory looks like a checkout. It holds `sdk/python/portos_sdk` and `plugins/philips-hue`, and `./computer-use`, a release of the bundled plugin. Pipes, variables and other programs are refused. Leave untagged anything that needs a daemon, the network or hardware. The CLI quickstart, the [plugin-authoring guide](../guides/plugin-authoring.md) (which runs a Python worker) and the Hue guide's install step are tagged.

## Flaky tests

A flaky test is a bug. Do not retry it in CI or mark it `#[ignore]` without an issue that names the owner and the failing seed or log. Fix the race, usually by replacing a sleep with a condition. Do not lengthen timeouts.
