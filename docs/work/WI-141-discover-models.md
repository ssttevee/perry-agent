# WI-141: Discover the models of a custom provider

- Status: done
- Wave: 46
- Depends on: 140
- Path: the Perry pi extension (`docker/runner/pi/perry/`), `ui/perry-ui/src/views/settings/providers.rs`, `ui/perry-ui/src/model/providers.rs`, the runner code that writes the config files, `docs/design.md` section 10
- Branch: `ssttevee/discover-models`

## Goal

The user does not want to list each model of an OpenAI-compatible endpoint by hand and track new models. Perry must use the models that the endpoint lists, with the display name, the context window, the max output tokens and the capabilities filled in.

Facts from pi 1.7 (`@earendil-works/pi-coding-agent`, `docs/models.md` and `docs/custom-provider.md`; read the real docs and code, do not guess):

- Built-in providers (for example `openai`, `anthropic`) get their models and metadata from the bundled pi catalog, with newer data from pi.dev (`pi update --models`). A key alone (`provider.<name>`) is enough. No model list is needed.
- `models.json` has no discovery option. A `models` entry lists models by hand. `modelOverrides` changes metadata of known models.
- An extension can call `pi.registerProvider(name, config)` from an async factory (pi waits for it, and the models show in `pi --list-models`). The config takes `baseUrl`, `apiKey`, `api`, `headers`, `models` (each: `id`, `name`, `input`, `cost`, and for chat models `contextWindow`, `maxTokens`, `reasoning`) and `refreshModels` (pi calls it for a live catalog). `pi.unregisterProvider()` removes it.

## Scope

1. A provider on the Model providers page gets a models mode: "Discover from the endpoint" (the default for a new provider) or "List by hand" (as now). Store the discovery providers where pi does not refuse unknown fields: a Perry config file in the layers (for example `perry-providers.json`) is safer than new fields in `models.json`. Check the pi schema behavior and decide. The layers merge as in WI-140 (by provider id, the workspace wins).
2. The Perry pi extension reads the discovery providers at load. For each one it fetches `GET <baseUrl>/models` with the key (the same key rules as WI-140: the secret `provider.<id>` in `auth.json`, or no key), with a short timeout, and registers the provider with `pi.registerProvider`. A failed fetch must not block or break pi: use the last good list from a cache file, else register no models and show a warning.
3. Metadata, in this order:
   - Fields that the endpoint gives. Support the common forms: OpenRouter (`context_length`, `top_provider.max_completion_tokens`, `architecture.input_modalities`, `supported_parameters` with `reasoning`, `name`), vLLM (`max_model_len`), llama.cpp server (`meta.n_ctx_train`, or `/props`), LM Studio (`/api/v0/models`: `max_context_length`, `type: vlm`), Ollama (`/api/show`, only if simple). Read the docs of each server; skip a form if you cannot confirm it.
   - The pi catalog, when the id (or the id without a provider prefix) matches a known model.
   - Defaults of the provider that the user sets on the page (context window, max output, reasoning, image input).
   - Per-model overrides that the user sets on the page (a small table of the discovered models).
4. Filters on the page: include and exclude patterns for the ids (default: leave out ids that are clearly not chat models, such as embedding, tts, whisper, dall-e, moderation). Show a preview of the discovered models with the filled metadata ("List models" from WI-139 can feed it).
5. `refreshModels`, so the model picker shows new models without a restart, at most once in a few minutes.
6. The extension is used by all sessions, and by an older runner only if it has the new extension (the extension ships in the workspace image). Keep "List by hand" working on an old runner.
7. Tests: the metadata mapping for each server form (fixtures made in the test), the order of the sources, the filters, the cache on a failed fetch, the page form and the file content, the layer merge.
8. Docs: `docs/design.md` section 10, the page text, and the user docs (a built-in provider needs only a key; a custom endpoint discovers its models).

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a custom endpoint in discovery mode shows its models with metadata in a session, and a prompt works.

## Log

- Done (macOS checks pass; Linux and Windows are for the orchestrator). Code: `docker/runner/pi/perry/discovery.ts` (+ `index.ts`, tests in `discovery.test.mjs`), `crates/perry-layers/src/plan.rs` and `apply.rs`, `crates/perry-runner/src/daemon/layer_ops.rs`, `ui/perry-ui/src/model/discovery.rs`, `ui/perry-ui/src/views/settings/providers.rs`, `docs/design.md` section 10, `docs/dev-with-perry.md` step 4 and 5, `ui/README.md`.
  - Storage: a Perry file `perry-providers.json` in the layers, not `models.json`. Pi 1.7.0 does not refuse unknown fields (the TypeBox schema has no `additionalProperties: false`). But pi reads a `models.json` provider as its own provider and composes `models.json` above an extension provider, so the same entry would get two meanings. A Perry file is safe from pi changes, and an old runner and an old extension ignore it. The runner joins it by provider id with the same code as `models.json` (the workspace entry wins) and writes `.agent/perry-providers.json`. A change of it restarts an idle pi (`startup_files`).
  - Extension: for each provider it reads the key from `auth.json` (`provider.<id>`), or uses the placeholder `none`. It fetches `GET <baseUrl>/models` (10 s, no redirect, 4 MiB), maps the metadata, filters, and calls `pi.registerProvider` from an async factory. A failed fetch gives the last good list from a cache file for each provider (the same base URL), else no models. The extension warns on stderr and in the pi UI at `session_start`. `refreshModels` fetches at most once in five minutes, shares a request in flight, and keeps the last list on a failure. No key goes to a file, the cache or a log.
  - Server forms (field names checked in the docs of each server): OpenRouter (`name`, `context_length`, `top_provider.max_completion_tokens`, `architecture.input_modalities`, `supported_parameters` with `reasoning`), vLLM (`max_model_len`, confirmed only as a field name in the docs; the vLLM source file was not readable by the tool), llama.cpp server (`meta.n_ctx_train`, `architecture.input_modalities`), LM Studio (`/api/v0/models`: `max_context_length`, `type` `vlm` and `embeddings`).
  - Page: a new provider discovers its models by default; "List by hand" is a choice. A discovery provider has the key choice, defaults, include and exclude patterns (default exclude list for embedding, tts, whisper, dall-e, moderation), and an override table. "List models" feeds a preview of the ids that the filters keep. The page edits two files, each with its own revision.
  - Tests: extension (mapping of each form, source order, filters, key and header handling, cache on a failed fetch, one cache file for each provider, throttle and shared request, no key in the cache), layers (merge), runner daemon (restart on a change), model (`model/discovery.rs`, 6 tests), page (7 tests: default mode, mode change, id in both files, preview and removal, bad file, remove from the right file). A fake HTTP server serves the extension tests.
  - Codex plan (`gpt-6.1-terra`, high): sound, I used it. Codex review: three real findings, all fixed: (1) a failed fetch did not start the five minute wait; (2) two pi processes could erase each other's cache entry in one shared file: now one file for each provider; (3) "Remove" on a row used the discovery file when the same id was in both files: the row now gives the file. Review of the fixes: one finding (read the old shared cache file after an upgrade). Not done: that file never shipped, it existed only in this branch. A fix of mine while I fixed (1): a call during a request waits for it (the test caught it).
- Decisions:
  - A discovery provider is stored in a Perry file (see above). The mode of an existing provider does not change on the page: remove it and add it again.
  - The preview shows the filters and the overrides, not the metadata of the endpoint. The runner answer of "List models" has only ids. To show the metadata, the wire needs a change in about seven crates and a second copy of the mapping in Rust. The extension is the only place that maps the metadata.
  - An override box that is checked forces a capability on. An unchecked box leaves it to the endpoint (no way to force it off in the page).
- Not done:
  - The pi catalog as a source. The extension API gives no catalog to a provider extension (checked in the 1.7.0 types), so a known model id gets no data from it. Defaults and overrides cover this. llama.cpp `/props` and Ollama `/api/show` (one POST for each model) are not supported.
  - The Instance discovery providers do not show in the block "From the Instance" of a workspace page (only the `models.json` ones do).
  - The live check on a real server (acceptance criterion 2) and the Linux and Windows checks. The orchestrator does them after the merge. Check also: a discovery provider with and without a key, a failed endpoint (the last list), and the model picker after a new model appears.
  - The extension tests are not in `scripts/check-all.sh`. I ran them with `node --test docker/runner/pi/perry/*.test.mjs` (57 pass). The sandbox of Codex could not run them (no local listen), so its reviews did not run the fake server tests.

### Orchestrator checks after the merge

- `scripts/check-all.sh` now runs the extension tests (`pi extension: node test`, commit `463344ca`).
- Linux (a dev executor): all 11 steps ok. Windows: all 10 steps ok. macOS: all 10 steps ok.
- Live check (dev.10): two discovery providers on the Instance reached the workspace (`.agent/perry-providers.json`), and the extension filled the caches (`cpa` with about 30 models, `strata` with 1). `pi --extension /opt/perry/pi/perry/index.ts --list-models` listed them. But `GET /workspaces/{ws}/models` gave 0 models: the short pi process of the model list (`short_pi::with_session`) did not load the Perry extension. Fix (orchestrator): the short process of the model list and of the slash commands loads the bundled extension (`delegate_extension`), as the sessions do. Test: `the_short_model_process_loads_the_perry_extension` (it fails without the fix).
- After the fix (dev.11): `GET /workspaces/{ws}/models` lists 31 models (30 from the proxy, 1 from the local server).
- Seen in the live check: all discovered models got the defaults (128K context, 16.4K output, no reasoning, no images), because these endpoints give only ids and the pi catalog is not a source. The default excludes keep image models such as `gpt-image-*`.

## Follow-ups

- Run the extension tests in `scripts/check-all.sh` and in CI (`node --test docker/runner/pi/perry/*.test.mjs`).
- Show the endpoint metadata in the preview (the runner answer needs the fields; share the mapping).
- Show the Instance discovery providers on the workspace page, and let a workspace hide an Instance provider.
- Let the user change the mode of an existing provider, and force a capability off in an override (a three state box).
- Use the pi catalog for a known model id when pi gives extensions access to it, and support llama.cpp `/props` and Ollama `/api/show`.
- A user doc page for the settings (today only `docs/dev-with-perry.md` and the design describe the page).
