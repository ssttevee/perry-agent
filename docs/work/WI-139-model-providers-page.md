# WI-139: A settings page for model providers (custom endpoints)

- Status: review
- Wave: 45
- Depends on: –
- Path: `ui/perry-ui/src/views/settings/` (a new page), `ui/perry-ui/src/views/settings/config.rs` and `secrets.rs` (reuse), the config layer API of the server (`docs/design.md` section 10), `crates/perry-client-core`
- Branch: `ssttevee/model-providers-page`

## Goal

The user wants to use a custom OpenAI-compatible endpoint (for example a local model server) as the model provider. Today this needs the raw `models.json` editor in Settings > Config files, and an API key needs a secret on the Secrets page. The user did not find a way to add a provider in the settings. Add one page where a user adds, changes and removes a custom provider and its models.

Pi format (pi 1.7, `docs/models.md` and `docs/models-configuration.md` of `@earendil-works/pi-coding-agent`, schema `https://pi.dev/schemas/models.schema.json`): `models.json` has `providers.<name>` with `baseUrl`, `api` (for example `openai-completions`, `openai-responses`, `anthropic-messages`), `apiKey` (a literal, `$NAME`/`${NAME}`, or `!command`), `headers`, `compat`, `models` (an array: `id`, `name`, `reasoning`, `input`, `contextWindow`, `maxTokens`, `cost` and more) and `modelOverrides`. Read the pi docs in the installed package of the workspace image, or from the npm package, for the full field list. Do not guess fields.

## Scope

1. A page "Model providers" in the workspace group (and in the global group for an admin), next to Pi settings. Show the providers of the `models.json` of that layer.
2. A form for one provider: name, base URL, API type (a list of the values pi accepts), the key, headers (optional), and the models (id, display name, context window, max tokens, reasoning, image input). Add and remove models.
3. The key: store it as the secret `provider.<name>` (design section 10: `auth.json` comes from the secrets), if pi uses `auth.json` for a provider of `models.json`. Check this in the pi code. If pi does not, write a reference such as `${...}` in `apiKey` and give the value to pi from a secret. Never show a stored key again; show only that it is set.
4. "List models": ask the endpoint for `GET <baseUrl>/models` through the runner (the workspace container can reach hosts that the browser cannot), and let the user pick model ids from the answer. If the endpoint does not answer, the user types the ids.
5. The page writes only the `providers.<name>` entries that it changed. It keeps all other content of `models.json` (other providers, `modelOverrides`, unknown fields). The raw editor in Config files stays.
6. After a save, the model picker of a session shows the new models (pi reloads `models.json`; check when).
7. Tests: the parse and write of `models.json` that keeps unknown fields, the form, the secret for the key, the model list call with a fake runner.
8. Docs: `docs/dev-with-perry.md` section 1.2 (a model provider), and the user docs of the settings.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, the user adds a custom endpoint on the page and a session uses one of its models.

## Log

- Done (macOS checks pass; Linux and Windows are for the orchestrator):
  - A page "Model providers" in the workspace group (needs the config edit right) and in the Instance group (admins). It edits `providers.<id>` of the `models.json` of the layer: id, name, base URL, API type, headers, and models (id, name, context window, max tokens, reasoning, images). It adds and removes models and providers. It keeps all other content of the file, including the key order. Code: `ui/perry-ui/src/model/providers.rs` (no GPUI) and `views/settings/providers.rs`.
  - The key: pi 1.7.0 uses a credential of `auth.json` before the `apiKey` of `models.json` (docs `models.md`, and `auth-storage` in the pi code). Thus the key is the secret `provider.<id>` of the layer. Perry already writes these secrets to `auth.json`. The page writes no `apiKey`, never removes one, and shows only "key set". A save with a typed key writes the file first and the secret second, and it reports each result.
  - "List models": new runner request `list_provider_models` (`GET <base>/models` from the runner, no redirect, no proxy, 10 s, 1 MiB, OpenAI `data[].id`). New route `POST /workspaces/{ws}/pi/provider-models` (config edit right; 501 for an old runner; 502 for an endpoint error). The client sends a key only when the user typed one and turned on "Send the key I typed". A stored key is never used.
  - New admin API `GET /config/global/secrets` and `PUT|DELETE /config/global/secrets/{name}`, because the Instance page needs a place for a global key. The secret rules are the same as for workspace secrets.
  - Docs: `docs/design.md` section 10 and the API outline, `crates/perry-protocol/README.md`, `docs/dev-with-perry.md` section 1.2 step 5, `ui/README.md`.
  - Tests: model module (16), page tests with the fixture (14), runner handler with a local fake HTTP server (9), server routes with the fake runner, wire tests.
  - Codex review (`gpt-6.1-terra`, high) found four real issues. All are fixed: (1) a form from an older file could overwrite a newer file after a reload: the form now keeps its base revision and a save is refused when it differs; (2) a changed model id dropped the other fields of the model: a model keeps its `source_id`; (3) `Debug` of the runner message showed the key: the key is now a type that prints `<redacted>`; (4) a list answer could reach another form: answers carry an epoch.
- Decisions:
  - The API type list is fixed in the UI (6 values of pi 1.7). The pi schema has no enum for `api`. A value that the file has and the list does not have stays and shows as a text.
  - The provider id is also the secret name, so it must use lower case letters, digits, `-`, `.` and `_`. The page does not rename a provider (remove it and add it again).
  - Removing a provider does not delete its key secret. The flash says so.
  - `perry-ui` now uses `serde_json` with `preserve_order`, to keep the key order of `models.json`.
  - `perry-runner` now depends on `reqwest` (rustls, same as the server).
  - The runner request can reach private hosts. This is on purpose (local model servers). Only users with the config edit right can use it.
- Not done:
  - The live check on a real server (acceptance criterion 2). The orchestrator does it after the merge.
  - A workspace page does not show a global key that an admin set. It shows only the keys of its own layer.
  - Changes in `perry-client-core/src/http.rs` and `store.rs` are additive (new methods at two places). WI-137 also edits these files, so a small merge conflict is possible.

### Orchestrator checks after the merge

- Merge commit with WI-137 and WI-139 together.
- `scripts/check-all.sh` on Linux (a dev executor): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok.
- `scripts/check-all.sh` on macOS: all 9 steps ok.
- Live check (dev.8): the page saved a provider with no key. Pi showed no models, because pi needs a key for each provider. Fix: WI-140.

## Follow-ups

- Show on the workspace page if the Instance layer has a key with the same name (needs a read-only list of names for non-admins).
- Edit `modelOverrides` and `compat` in the page (today the raw editor does this).
- Let the user rename a provider (move the file entry and the secret together).
