# WI-142: Metadata of discovered models from the pi catalog

- Status: in-progress
- Wave: 46
- Depends on: 141
- Path: `docker/runner/pi/perry/` (the discovery code, for example `discovery.ts`, and its tests), the Model providers page (`ui/perry-ui/src/views/settings/providers.rs`, `ui/perry-ui/src/model/providers.rs`) only if the defaults change, `docs/design.md` section 10
- Branch: `ssttevee/discovered-model-metadata`

## Goal

The live check of WI-141 (dev.10): a discovery provider for an OpenAI-compatible proxy listed about 30 models with ids such as `gpt-6.1-terra`, `claude-sonnet-5-5-high`, `gemini-4-neon-xhigh` and `gpt-image-2`. The endpoint gives only the ids. So every model got the provider defaults (128K context, 16.4K output, no reasoning, no images). The user wants the display name, the context window, the max output tokens and the capabilities filled in, without a list by hand. Also, the default excludes keep image models (`gpt-image-*`, `*-image*`), which are not chat models.

WI-141 decided that an extension cannot read the pi catalog. Check this again with the real code of pi 1.7 (`@earendil-works/pi-coding-agent` 1.7.0 and its dependency `@earendil-works/pi-ai`):

- `pi-ai` has the built-in models (`dist/models-store.js`, `dist/image-models.js`, and probably a generated model list and `getModels` / `getProviders` exports). Find out if an extension can import `@earendil-works/pi-ai` (pi docs: which packages an extension can import) and read the catalog, with the pi.dev overlay that pi caches (`pi update --models`).
- The extension context has `modelRegistry` (`dist/core/extensions/types.d.ts`). Find out what it can read (all models, find by provider and id) and when it is available (the factory, `refreshModels`, events).

## Scope

1. Find a supported way for the discovery code to read the metadata of known models from the pi catalog. Write what you found in the log, with file names. If no supported way exists, say so and stop at scope item 3.
2. Match a discovered id to a catalog model:
   - The same id in any built-in provider.
   - Then the id without a suffix that is a reasoning level or a variant, for example `-high`, `-xhigh`, `-low`, `-medium`, `-thinking`, `-fast` (the proxy adds these). Keep the reasoning level out of the match, but mark the model as reasoning.
   - Prefer the provider that the id names (`gpt-*` and `o*` to `openai`, `claude-*` to `anthropic`, `gemini-*` to `google`), when the same id is in more than one provider.
   - No match: the provider defaults, as now.
   Take the name, `contextWindow`, `maxTokens`, `reasoning`, `input` and `cost` from the match. The fields that the endpoint gives (WI-141 order) still win, and the user overrides win over all.
3. Default excludes: add patterns for image and other non-chat models (`*image*`, `*-tts*`, `*realtime*`, `*audio*`, `*embedding*`, `*transcribe*`, `*search*` only if it is not a chat model), and models that the catalog marks as image output. Do not exclude ids that a user includes on purpose (include wins).
4. Tests with fixture catalog data made in the test (no network): the exact match, the suffix match with the reasoning mark, the provider preference, no match, the order of the sources, the new excludes.
5. Docs: `docs/design.md` section 10 and the page text for the defaults.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows (it runs the extension tests).
- On the live server, the proxy models show their real context windows and capabilities, and image models are not in the list.

## Log
