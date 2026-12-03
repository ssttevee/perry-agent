# WI-141: Discover the models of a custom provider

- Status: in-progress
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
