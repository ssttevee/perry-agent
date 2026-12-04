# WI-142: Metadata of discovered models from the pi catalog

- Status: done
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

- Research result (pi 1.7.0, real code in a temporary folder). The WI-141 decision was wrong: an extension can read the pi catalog.
  - `docs/extensions.md` of pi ("Available Imports") lists `@earendil-works/pi-ai/providers/all` as a package that pi maps for extensions. `dist/providers/all.d.ts` exports `getBuiltinProviders`, `getBuiltinModels(provider)` (chat, about 1700 models in 43 providers), `getBuiltinImageModels`, `getBuiltinClassifierModels` and `getBuiltinModelDataGeneratedAt`. A probe extension with `await import("@earendil-works/pi-ai/providers/all")` in the async factory worked with `pi --extension x.mjs --list-models`, also from a folder with no `node_modules`.
  - The catalog has `gpt-6.1-terra`, `gpt-5.1`, `claude-sonnet-4-5`, `o3` and `gemini-2.5-pro` as chat models. Image models (`type: "image"`, 74) are only in `getBuiltinImageModels`; `gpt-image-1` is not a chat model.
  - The pi.dev overlay: `dist/core/remote-catalog-provider.js` (`withRemoteCatalog`) saves it per built-in provider in `<agent dir>/models-store.json` (`dist/core/models-store.js`, `{ "<provider>": { models, lastModified, checkedAt, etag } }`), uses an entry only when `lastModified` is newer than `getBuiltinModelDataGeneratedAt()`, and merges it over the built-in list by type and id. This file format is internal to pi. Perry reads it with the same rule, best effort.
  - `ExtensionContext.modelRegistry` (`dist/core/model-registry.d.ts`: `getAll`, `getAvailable`, `find`, `getModelsOfType`, `getProvider`) is only on events and commands, and shows the merged catalog. The factory gets no `ctx`, and the provider must register in the factory. So the extension uses the import, not the registry.
- What I did (code: `docker/runner/pi/perry/discovery.ts`, tests: `discovery.test.mjs`; page: `ui/perry-ui/src/model/discovery.rs`, `views/settings/providers.rs`, `providers_tests.rs`; docs: `docs/design.md` section 10, `docs/dev-with-perry.md`):
  - A catalog loader: one dynamic import, then the overlay. A failed import gives an empty catalog and one warning. Perry reads the overlay again at each refresh.
  - A matcher: the same id (also `vendor/model`), then the id without one suffix (`-xhigh`, `-high`, `-medium`, `-low`, `-minimal`, `-max`, `-thinking` mark reasoning; `-fast` is a variant). Provider tie: the provider that the id names, else the first by name.
  - Source order: override, endpoint, catalog, provider defaults, fallback. The catalog also gives the name (with the suffix, for example `Claude Sonnet 5.5 (high)`), `input` and `cost`.
  - New default excludes: `*image*`, `*realtime*`, `*audio*`, `*transcribe*`, and ids that the catalog knows only as image or classifier models (also behind a vendor prefix).
  - Offline tests with a fixture catalog (67 extension tests pass). A smoke test with real pi 1.7.0 and a fake endpoint: `gpt-6.1-terra` 272K, `claude-sonnet-5-5-high` 1M, `gemini-4-neon-xhigh` 1.0M with reasoning, `o3-mini-high` 200K; `gpt-image-2` and the embedding id were not listed; an unknown id got the defaults.
  - Checks: `scripts/check-all.sh` on macOS, all 10 steps ok.
- Decisions:
  - The page wrote the WI-141 default list into existing files. A list that equals the old or the new default (any order) counts as the default and gets the new list. Any other list is the choice of the user and is the only rule. This makes the existing live providers get the new excludes with no change of the files.
  - An include that names one id (no `*`, no `?`) keeps the id against the default list and the catalog rule. A wildcard include (`gpt-*`) does not, because it would bring the image models back. The work item said "include wins"; this is the narrow form of it.
  - No `*search*` pattern: search variants are chat models.
  - The cache is unchanged (endpoint data only). The catalog applies when the models are built, so an old runner and an old server are not affected.
  - Not every catalog name suffix is a reasoning level: `-fast` gives no reasoning mark. Dates and `-preview` are not suffixes.
- Not done:
  - The live check on a real server (acceptance criterion 2) and the Linux and Windows checks. The orchestrator does them after the merge. Check that the proxy models show real context windows, that `gpt-image-*` is not in the list, and that a newer pi.dev overlay (`pi update --models`) changes the data.
  - The page preview does not use the catalog (it cannot see it), so it shows an image-only id that has no excluded word in its name as kept.
- Codex (`gpt-6.1-terra`, high): the plan was sound and I used it (my change: an include with a wildcard does not override the excludes, and the old default list counts as the default). The review had one finding: a vendor-prefixed id of an image-only catalog model (`openai/paint-pro`) was kept. Fixed in `78e421d5`, with a test.

### Live check (2026-12-04, `0.0.2-dev.12`)

- The workspace model list went from 31 to 22 models: the 9 image models of the proxy are out.
- 17 of the 21 proxy models matched the pi catalog. Examples from `pi --extension ... --list-models` in the workspace container: `claude-sonnet-5-5-high` 1M context, 128K output, reasoning, images; `gemini-4-neon-xhigh` 1.0M, 65.5K; `gpt-6.1-terra` 272K, 128K. The names come from the catalog ("Claude Sonnet 5.5 (high)").
- 4 proxy ids have no catalog match and keep the defaults: `codex-auto-review`, `gemini-3-flash`, `gemini-3.8-flash-tiered`, `gpt-6-chat-thinking`. The local server model also keeps the defaults (its endpoint gives only the id).
- Checks: Linux (11 steps) and Windows (10 steps) passed on the merge commit; macOS passed on the branch (the same code); `node --test` now uses `--test-reporter=tap` (`859b119e`), checked on Windows (Node 24) and macOS.

- Later live finding (dev.12): the user added models to the proxy. The model list (a short pi process) showed them at once, but `set_model` in a running session failed with 409 `agent_rejected` "Model not found: cpa/claude-opus-5-5": the session pi registered the provider at its start, and pi does not call `refreshModels` for an RPC `set_model`. Fix (orchestrator): when `set_model` fails with "Model not found", the runner marks that session stale (`SessionSupervisor::mark_config_stale`) and sends the command one more time; an idle process restarts first and discovers the models again. Test: `set_model_restarts_an_idle_process_that_does_not_know_the_model` (it fails without the fix).
- The user confirmed on dev.13: selecting the new proxy model works.

## Follow-ups

- Use `ctx.modelRegistry` at `session_start` to refresh the catalog data of running sessions, if pi gives the factory access to it.
- Give the page preview the catalog data (the runner answer needs the fields), so that it shows the real metadata and the image-only ids.
- Let the page show the "default list" as a state, not as a text that the user can edit into a different list by accident.
- A cost field in the overrides, if users need it (the catalog gives the cost of known models).
