# WI-140: A provider without a key has no models in pi

- Status: done
- Wave: 45
- Depends on: 139
- Path: `ui/perry-ui/src/views/settings/providers.rs`, `ui/perry-ui/src/model/providers.rs`, the runner code that writes `auth.json` and `models.json` (`crates/perry-layers`, `crates/perry-runner`), `docs/design.md` section 10
- Branch: `ssttevee/provider-without-key`

## Goal

The live check of WI-139 (2026-12-03, dev.8): the user added a custom OpenAI-compatible provider with no key on the Model providers page. The file reached pi (`$PI_CODING_AGENT_DIR/models.json`), `auth.json` was `{}`, and `pi --list-models` said "No models available". With `"apiKey": "none"` in a copy of the file, pi listed the model. So pi 1.7 shows a model only when its provider has a key (pi docs: "For a keyless server like Ollama, a dummy key still makes the model available"). The page let the user save a provider that pi can not use, with no warning.

## Scope

1. The page has a clear choice for the key: "The server needs a key" (the secret `provider.<id>`, as now) or "No key needed". For "No key needed", Perry makes sure pi gets a placeholder key. Choose where: a placeholder `apiKey` in the `models.json` entry, or a placeholder in `auth.json` from the runner. Write the reason. Do not overwrite an `apiKey` that the user wrote in the raw editor.
2. Existing providers with no key and no `apiKey` (like the one of the live check): the page shows a warning ("pi shows no models for this provider until it has a key") with a one-click fix.
3. After a save, show which models pi will offer, or at least say that a running session needs a restart to see them, if that is true. Check when pi reloads `models.json` and `auth.json` (pi docs: `/model` reloads the file).
4. Tests: the form state for both choices, the file or `auth.json` content, the warning for an old entry, no change to a hand-written `apiKey`.
5. (Added after the live check of dev.8.) A running pi does not see a new key. The pi of a session started at 21:57:20. The runner wrote the new `auth.json` at about 21:58. A prompt failed with 409 `agent_rejected`: "No API key found for the selected model". A new `pi --list-models` in the container listed the model. So pi reads `auth.json` at start. After a push that changes `auth.json` or `models.json`, an idle pi must get the new values before its next prompt. A running turn must not be cut. A failed push must be retried, or the runner must get the config when it connects again (the server logged `cannot push the config to the runner ... the client is shut down` once, while the runner restarted).
6. (Added after the live check of dev.8.) The layers of `models.json` did not merge. A provider that the user added on the Instance page (global `models.json` and a global secret) did not reach a workspace that has its own `models.json`. The runner must join the `providers` of both files (the workspace entry wins for the same id). Global secrets `provider.<id>` must reach `auth.json`. The pages and `docs/design.md` section 10 must say where a provider comes from.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a provider with "No key needed" shows its models in a session.

## Log

- Done (macOS checks pass; Linux and Windows are for the orchestrator). Code: `ui/perry-ui/src/model/providers.rs`, `ui/perry-ui/src/views/settings/providers.rs`, `crates/perry-layers/src/models.rs` and `plan.rs`, `crates/perry-runner/src/supervisor.rs`, `daemon/conn.rs` and `daemon/layer_ops.rs`, `docs/design.md` section 10, `docs/dev-with-perry.md` section 1.2, `ui/README.md`.
  - Scope 1: the form has the choice "The server needs a key" and "No key needed" (`KeyChoice`). "No key needed" writes the placeholder `"apiKey": "none"` into `providers.<id>` of `models.json`. The page owns an `apiKey` only when it is exactly the string `none` (`FileApiKey::Placeholder`). Any other value stays for both choices; then the page hides the choice. "The server needs a key" removes the placeholder only. Choosing "No key needed" clears a typed key and does not delete a stored secret.
  - Scope 2: a provider with no `apiKey` and no secret in the layer shows the warning "Pi shows no models for this provider until it has a key" in the list and in the form. The list has the button "Use no key" (one conditional write with `If-Match`). The fix adds only the placeholder (`ModelsFile::add_placeholder_key`). It does not rewrite the other fields. The button is hidden while a form is open. A user without the secret right does not know the secrets, so the page shows no warning for them.
  - Scope 3: the message after a save says when the change applies (`APPLY_NOTE`). Pi reads `auth.json` only at start (checked in the pi 1.7 package: the credential store loads the file in its constructor). RPC has no reload command.
  - Scope 5 (idle restart): when a push changes `auth.json` or `models.json` of the agent dir, the runner calls `SessionSupervisor::config_changed`. Each session gets a stale mark. The next command that needs a process stops a stale process that is idle (no turn, no command in flight, no dialog) and starts a new one on the same session file, under the lock of the process. A running turn is never cut: the mark stays until a later command finds the process idle. A push that changes no startup file restarts nothing. A missing `auth.json` counts as `{}`. A failed push: the server already pushes the full state at each runner connect (`RunnerConnectHook`), so no code change was needed. The warning of the live server came from a push on a connection that shut down; the next connection pushed again.
  - Scope 6 (merge): `perry-layers` joins the `providers` of the global and workspace `models.json` by id. The workspace entry replaces the global entry as a whole. Other top-level keys: the workspace wins. One layer only: the bytes stay. A file that does not parse: no merge, the workspace file wins as before. Global secrets already reached `auth.json`: the server merges global and workspace secrets by name before it sends them (workspace wins). A test in `perry-layers` shows both. The workspace page shows the Instance providers in a read-only block "From the Instance" (admins only, because the server lets only admins read the Instance files). The page texts say where a provider comes from.
  - Tests: model (placeholder rules, hand-written keys, the fix), page (both choices, warning and fix, hand-written key, removal of the placeholder, editor without the secret right, no fix with an open form, Instance providers), `perry-layers` (merge and the global key), supervisor (idle restart, busy process not cut), daemon (new key and `models.json` restart pi, a context-file push does not).
  - Codex plan (`gpt-6.1-terra`, high): sound. It agreed with the placeholder in the file. It added the exact-`none` rule, the hidden choice for a hand-written key, the unknown-secret case, and the false-alarm note for global secrets. Codex review of the first commits found three real issues; all fixed: (1) the fix closed an open form and dropped its edits: the fix now needs a closed form and the button is hidden; (2) the fix rewrote the whole provider through the form and could drop a model without an `id` or change a non-string header: it now adds only the placeholder; (3) the fix advanced the base revision of another open form: with no open form this can not happen.
- Decisions:
  - The placeholder is in `models.json`, not in `auth.json`. No runner or wire change is needed for scope 1, an old runner works, the raw editor shows it, and a secret still wins because pi reads `auth.json` first. A user who writes `"none"` in the raw editor looks the same as the page: switching to "The server needs a key" removes it.
  - The restart is lazy (at the next command), not at once. An idle process that is never used again stays alive with old values, and this costs nothing.
  - The wire stays the same. A runner of the previous version does not merge `models.json` and does not restart pi. Both then behave as before.
- Not done:
  - The live check on a real server (acceptance criterion 2). The orchestrator does it after the merge. Check also: a prompt in a session that was open before a key change; an Instance provider with a global key in a workspace that has its own `models.json`.
  - Linux and Windows checks.
  - The second review: the runner and layers changes of scopes 5 and 6 came after the Codex review and have no review of their own (the task allowed two Codex calls).

### Orchestrator review and fix after the merge

- Codex (`gpt-6.1-terra`, high) reviewed `817145c4` (items A and B). One finding: `start_live` cleared `config_stale` after the start, so a config push that came while pi started (after pi read the old files) was lost. Fix: a `config_gen` counter. `config_changed` raises it, `start_live` reads it before the args hook and the start, and clears the stale mark only when the counter did not change. Test: `a_config_change_during_the_start_keeps_the_new_process_stale` (it fails without the fix).
- Checks: the merge commit passed `scripts/check-all.sh` on Linux (10 steps) and Windows (9 steps). The fix commit passed on Linux (10 steps) and macOS (9 steps). The runner and layers crates do not run on Windows.

## Follow-ups

- Let a workspace hide or turn off an Instance provider (today a workspace can only replace it by id).
- Show the key state of an Instance provider on the workspace page (a read-only list of the global secret names for non-admins).
- Restart all idle processes after any config change, not only `auth.json` and `models.json` (settings, extensions, `AGENTS.md`). Today these still need `/reload` or a restart.
- A `/perry-reload` bridge extension would reload a busy session without a restart (design: `docs/research/pi-1.7-parity.md`).
- Show on a session that its pi process is stale.
