# WI-140: A provider without a key has no models in pi

- Status: in-progress
- Wave: 45
- Depends on: 139
- Path: `ui/perry-ui/src/views/settings/providers.rs`, `ui/perry-ui/src/model/providers.rs`, the runner code that writes `auth.json` and `models.json`, `docs/design.md` section 10
- Branch: `ssttevee/provider-without-key`

## Goal

The live check of WI-139 (2026-12-03, dev.8): the user added a custom OpenAI-compatible provider with no key on the Model providers page. The file reached pi (`$PI_CODING_AGENT_DIR/models.json`), `auth.json` was `{}`, and `pi --list-models` said "No models available". With `"apiKey": "none"` in a copy of the file, pi listed the model. So pi 1.7 shows a model only when its provider has a key (pi docs: "For a keyless server like Ollama, a dummy key still makes the model available"). The page let the user save a provider that pi can not use, with no warning.

## Scope

1. The page has a clear choice for the key: "The server needs a key" (the secret `provider.<id>`, as now) or "No key needed". For "No key needed", Perry makes sure pi gets a placeholder key. Choose where: a placeholder `apiKey` in the `models.json` entry, or a placeholder in `auth.json` from the runner. Write the reason. Do not overwrite an `apiKey` that the user wrote in the raw editor.
2. Existing providers with no key and no `apiKey` (like the one of the live check): the page shows a warning ("pi shows no models for this provider until it has a key") with a one-click fix.
3. After a save, show which models pi will offer, or at least say that a running session needs a restart to see them, if that is true. Check when pi reloads `models.json` and `auth.json` (pi docs: `/model` reloads the file).
4. Tests: the form state for both choices, the file or `auth.json` content, the warning for an old entry, no change to a hand-written `apiKey`.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a provider with "No key needed" shows its models in a session.

## Log
