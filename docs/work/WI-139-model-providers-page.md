# WI-139: A settings page for model providers (custom endpoints)

- Status: in-progress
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
