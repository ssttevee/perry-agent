// Test of the discovery part without pi. Run: node --test docker/runner/pi/perry
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  cacheFileName,
  DEFAULT_EXCLUDE,
  PROVIDERS_FILE,
  buildCatalog,
  buildModel,
  buildModels,
  isDefaultExclude,
  keepIds,
  loadCatalog,
  matchCatalog,
  endpointMetadata,
  escapeKey,
  filterIds,
  globMatch,
  lmStudioMetadata,
  parseProviders,
  registerDiscovery,
} from "./discovery.ts";

// An empty pi catalog, because the tests have no pi.
const NO_CATALOG = { catalogImporter: async () => ({ getBuiltinProviders: () => [], getBuiltinModels: () => [] }) };

function server(routes) {
  return new Promise((resolve) => {
    const calls = [];
    const s = http.createServer((req, res) => {
      calls.push({ url: req.url, auth: req.headers.authorization, x: req.headers["x-test"] });
      const r = routes[req.url];
      const [status, body] = typeof r === "function" ? r(calls) : (r ?? [404, {}]);
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

function agentDir(providers, auth) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perry-disc-"));
  fs.writeFileSync(path.join(dir, PROVIDERS_FILE), JSON.stringify({ providers }));
  if (auth) fs.writeFileSync(path.join(dir, "auth.json"), JSON.stringify(auth));
  return dir;
}

function fakePi() {
  const registered = {};
  const handlers = {};
  return {
    registered,
    handlers,
    registerProvider: (name, config) => (registered[name] = config),
    on: (ev, fn) => (handlers[ev] = fn),
  };
}

const provider = (over = {}) => ({
  id: "p",
  baseUrl: "http://x/v1",
  api: "openai-completions",
  key: "none",
  headers: {},
  defaults: {},
  include: [],
  exclude: [],
  excludeIsDefault: false,
  overrides: {},
  ...over,
});

test("OpenRouter metadata", () => {
  const m = endpointMetadata({
    id: "vendor/model",
    name: "Vendor: Model",
    context_length: 200000,
    top_provider: { max_completion_tokens: 32000 },
    architecture: { input_modalities: ["text", "image"] },
    supported_parameters: ["tools", "reasoning"],
  });
  assert.deepEqual(m, {
    id: "vendor/model",
    name: "Vendor: Model",
    contextWindow: 200000,
    maxTokens: 32000,
    image: true,
    reasoning: true,
  });
});

test("vLLM metadata", () => {
  assert.deepEqual(endpointMetadata({ id: "m", object: "model", max_model_len: 32768 }), { id: "m", contextWindow: 32768 });
});

test("llama.cpp metadata", () => {
  const m = endpointMetadata({
    id: "gguf",
    meta: { n_ctx_train: 131072, n_vocab: 1 },
    architecture: { input_modalities: ["text"], output_modalities: ["text"] },
  });
  assert.deepEqual(m, { id: "gguf", contextWindow: 131072, image: false });
});

test("LM Studio metadata", () => {
  assert.deepEqual(lmStudioMetadata({ id: "a", type: "vlm", max_context_length: 32768 }), {
    id: "a",
    contextWindow: 32768,
    image: true,
  });
  assert.equal(lmStudioMetadata({ id: "e", type: "embeddings" }).notChat, true);
  assert.equal(endpointMetadata({ context_length: 5 }), null, "an entry needs an id");
  assert.equal(endpointMetadata({ id: "z", context_length: -3, max_model_len: "x" }).contextWindow, undefined);
});

test("the order of the sources: override, endpoint, defaults, fallback", () => {
  const p = provider({
    defaults: { contextWindow: 1000, maxTokens: 500, reasoning: true, imageInput: true },
    overrides: { b: { contextWindow: 9000, name: "Mine", reasoning: false } },
  });
  // The endpoint wins over the defaults.
  assert.equal(buildModel(p, { id: "a", contextWindow: 4000, image: false }).contextWindow, 4000);
  assert.equal(buildModel(p, { id: "a", contextWindow: 4000, image: false }).input.length, 1);
  // The defaults fill the gaps.
  const a = buildModel(p, { id: "a" });
  assert.deepEqual([a.contextWindow, a.maxTokens, a.reasoning, a.input], [1000, 500, true, ["text", "image"]]);
  // The override wins over the endpoint.
  const b = buildModel(p, { id: "b", contextWindow: 4000, name: "Endpoint", reasoning: true });
  assert.deepEqual([b.contextWindow, b.name, b.reasoning], [9000, "Mine", false]);
  // The fallback, and maxTokens never exceeds the window.
  const c = buildModel(provider(), { id: "c", contextWindow: 2048 });
  assert.deepEqual([c.name, c.contextWindow, c.maxTokens], ["c", 2048, 2048]);
  assert.equal(buildModel(provider(), { id: "d" }).contextWindow, 128000);
});

test("filters", () => {
  assert.equal(globMatch("*Embed*", "text-EMBEDDING-3"), true);
  assert.equal(globMatch("gpt-?", "gpt-4"), true);
  assert.equal(globMatch("a.b", "axb"), false, "a dot is a dot");
  const ids = ["gpt-4o", "text-embedding-3-small", "whisper-1", "tts-1", "dall-e-3", "omni-moderation", "llama"];
  assert.deepEqual(filterIds(ids, [], DEFAULT_EXCLUDE), ["gpt-4o", "llama"]);
  assert.deepEqual(filterIds(ids, ["gpt*", "llama"], []), ["gpt-4o", "llama"]);
  assert.deepEqual(filterIds(ids, ["gpt*", "llama"], ["llama"]), ["gpt-4o"]);
  const models = buildModels(provider({ exclude: DEFAULT_EXCLUDE }), [{ id: "a" }, { id: "x-embed" }, { id: "e", notChat: true }]);
  assert.deepEqual(models.map((m) => m.id), ["a"]);
});

test("the file: defaults, bad entries and no key", () => {
  const { providers, warnings } = parseProviders(
    JSON.stringify({
      providers: {
        a: { baseUrl: "http://x/v1/", key: "none", exclude: [] },
        b: { baseUrl: "http://y", api: "openai-responses", include: ["m*"], headers: { "x-test": "1", bad: 3 } },
        c: { name: "no url" },
      },
    }),
  );
  assert.equal(providers.length, 2);
  assert.equal(providers[0].baseUrl, "http://x/v1");
  assert.deepEqual(providers[0].exclude, [], "an empty list stays empty");
  assert.equal(providers[0].api, "openai-completions");
  assert.equal(providers[1].key, "secret");
  assert.deepEqual(providers[1].exclude, DEFAULT_EXCLUDE, "no list gives the default list");
  assert.deepEqual(providers[1].headers, { "x-test": "1" });
  assert.equal(warnings.length, 1);
  assert.equal(parseProviders("nope").providers.length, 0);
});

test("escape of a key for pi", () => {
  assert.equal(escapeKey("sk-1"), "sk-1");
  assert.equal(escapeKey("a$b"), "a$$b");
  assert.equal(escapeKey("!cmd"), "$!cmd");
});

test("a provider registers with the models of the endpoint, the key and the headers", async () => {
  const f = await server({
    "/v1/models": [200, { data: [{ id: "chat", context_length: 64000 }, { id: "text-embedding-x" }, { id: "vis", architecture: { input_modalities: ["image"] } }] }],
    "/api/v0/models": [404, {}],
  });
  const dir = agentDir(
    { srv: { baseUrl: `${f.url}/v1`, name: "Srv", key: "secret", headers: { "x-test": "h" }, defaults: { maxTokens: 1000 } } },
    { srv: { type: "api_key", key: "s3cret" } },
  );
  const pi = fakePi();
  const warnings = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  f.s.close();
  assert.deepEqual(warnings, []);
  const cfg = pi.registered.srv;
  assert.equal(cfg.name, "Srv");
  assert.equal(cfg.apiKey, "s3cret");
  assert.equal(cfg.api, "openai-completions");
  assert.deepEqual(cfg.models.map((m) => m.id), ["chat", "vis"], "the embedding id is left out by default");
  assert.equal(cfg.models[0].contextWindow, 64000);
  assert.equal(cfg.models[0].maxTokens, 1000);
  assert.deepEqual(cfg.models[1].input, ["text", "image"]);
  const first = f.calls[0];
  assert.equal(first.url, "/v1/models");
  assert.equal(first.auth, "Bearer s3cret");
  assert.equal(first.x, "h");
  const cache = fs.readFileSync(path.join(dir, cacheFileName("srv")), "utf8");
  assert.ok(!cache.includes("s3cret") && !cache.includes("x-test"), "the cache holds no key and no header");
});

test("a provider with no key sends no header and uses the placeholder", async () => {
  const f = await server({ "/v1/models": [200, { data: [{ id: "m" }] }], "/api/v0/models": [404, {}] });
  const dir = agentDir({ srv: { baseUrl: `${f.url}/v1`, key: "none" } });
  const pi = fakePi();
  await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  f.s.close();
  assert.equal(pi.registered.srv.apiKey, "none");
  assert.equal(f.calls[0].auth, undefined);
});

test("a provider that needs a key and has none is skipped with a warning", async () => {
  const dir = agentDir({ srv: { baseUrl: "http://127.0.0.1:9/v1" } });
  const pi = fakePi();
  const warnings = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  assert.equal(pi.registered.srv, undefined);
  assert.match(warnings[0], /provider\.srv/);
  const notes = [];
  await pi.handlers.session_start({}, { ui: { notify: (m, level) => notes.push([m, level]) } });
  assert.equal(notes[0][1], "warning");
});

test("LM Studio: the second request fills the context window and the image input", async () => {
  const f = await server({
    "/v1/models": [200, { data: [{ id: "qwen-vl" }, { id: "nomic-embed", } , { id: "chat" }] }],
    "/api/v0/models": [
      200,
      { data: [{ id: "qwen-vl", type: "vlm", max_context_length: 32768 }, { id: "nomic-embed", type: "embeddings", max_context_length: 2048 }, { id: "chat", type: "llm", max_context_length: 8192 }] },
    ],
  });
  const dir = agentDir({ lm: { baseUrl: `${f.url}/v1`, key: "none", exclude: [] } });
  const pi = fakePi();
  await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  f.s.close();
  const models = pi.registered.lm.models;
  assert.deepEqual(models.map((m) => [m.id, m.contextWindow, m.input.length]), [["qwen-vl", 32768, 2], ["chat", 8192, 1]]);
});

test("a failed fetch uses the last good list, else no models, and never throws", async () => {
  let fail = false;
  const f = await server({ "/v1/models": () => (fail ? [500, {}] : [200, { data: [{ id: "m1", max_model_len: 4096 }] }]), "/api/v0/models": [404, {}] });
  const dir = agentDir({ srv: { baseUrl: `${f.url}/v1`, key: "none" } });
  const first = fakePi();
  await registerDiscovery(first, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  assert.equal(first.registered.srv.models[0].contextWindow, 4096);
  fail = true;
  const second = fakePi();
  const w = await registerDiscovery(second, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  assert.deepEqual(second.registered.srv.models.map((m) => m.id), ["m1"]);
  assert.match(w[0], /last list/);
  // Another endpoint: the cache does not apply.
  fs.writeFileSync(path.join(dir, PROVIDERS_FILE), JSON.stringify({ providers: { srv: { baseUrl: `${f.url}/other`, key: "none" } } }));
  const third = fakePi();
  const w3 = await registerDiscovery(third, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  assert.deepEqual(third.registered.srv.models, []);
  assert.match(w3[0], /No models/);
  f.s.close();
  // No agent dir, or no file: nothing happens.
  assert.deepEqual(await registerDiscovery(fakePi(), {}), []);
  assert.deepEqual(await registerDiscovery(fakePi(), { PI_CODING_AGENT_DIR: path.join(dir, "none") }), []);
});

test("a refused connection warns and registers no models", async () => {
  const dir = agentDir({ srv: { baseUrl: "http://127.0.0.1:1/v1", key: "secret" } }, { srv: { type: "api_key", key: "k-1234" } });
  const pi = fakePi();
  const w = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  assert.deepEqual(pi.registered.srv.models, []);
  assert.ok(!w.join().includes("k-1234"));
});

test("refreshModels: at most once in five minutes, new models after that", async () => {
  let list = [{ id: "a" }];
  const f = await server({ "/v1/models": () => [200, { data: list }], "/api/v0/models": [404, {}] });
  const dir = agentDir({ srv: { baseUrl: `${f.url}/v1`, key: "none" } });
  const pi = fakePi();
  let t = 1_000_000;
  await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, { ...NO_CATALOG, now: () => t });
  const count = () => f.calls.filter((c) => c.url === "/v1/models").length;
  assert.equal(count(), 1);
  list = [{ id: "a" }, { id: "b" }];
  const signal = new AbortController().signal;
  assert.deepEqual((await pi.registered.srv.refreshModels({ signal })).map((m) => m.id), ["a"]);
  assert.equal(count(), 1, "too early: no request");
  t += 5 * 60 * 1000 + 1;
  const [x, y] = await Promise.all([pi.registered.srv.refreshModels({ signal }), pi.registered.srv.refreshModels({ signal })]);
  assert.deepEqual(x.map((m) => m.id), ["a", "b"]);
  assert.deepEqual(y.map((m) => m.id), ["a", "b"]);
  assert.equal(count(), 2, "two calls at once share one request");
  // A failure keeps the last list, and a failed request also waits five minutes.
  list = null;
  f.s.close();
  t += 6 * 60 * 1000;
  assert.deepEqual((await pi.registered.srv.refreshModels({ signal })).map((m) => m.id), ["a", "b"]);
  const failedAt = t;
  t += 60 * 1000;
  assert.deepEqual((await pi.registered.srv.refreshModels({ signal })).map((m) => m.id), ["a", "b"]);
  assert.ok(t > failedAt);
});

test("each provider has its own cache file", async () => {
  const f = await server({ "/a/models": [200, { data: [{ id: "ma" }] }], "/b/models": [200, { data: [{ id: "mb" }] }], "/api/v0/models": [404, {}] });
  const dir = agentDir({ pa: { baseUrl: `${f.url}/a`, key: "none" }, pb: { baseUrl: `${f.url}/b`, key: "none" } });
  await registerDiscovery(fakePi(), { PI_CODING_AGENT_DIR: dir }, NO_CATALOG);
  f.s.close();
  assert.notEqual(cacheFileName("pa"), cacheFileName("pb"));
  assert.match(fs.readFileSync(path.join(dir, cacheFileName("pa")), "utf8"), /ma/);
  assert.match(fs.readFileSync(path.join(dir, cacheFileName("pb")), "utf8"), /mb/);
});

// ---- the pi catalog (WI-142). The fixture is made here: no pi and no network.

const cm = (provider, id, over = {}) => ({
  id,
  name: `${id} name`,
  provider,
  reasoning: false,
  input: ["text"],
  cost: { input: 1, output: 2, cacheRead: 0.5, cacheWrite: 0 },
  contextWindow: 200000,
  maxTokens: 32000,
  ...over,
});

/** The module of `@earendil-works/pi-ai/providers/all`, with fixture data. */
function fixtureModule(extra = {}) {
  const chat = {
    openai: [
      cm("openai", "gpt-6.1-terra", { name: "GPT-6.1 Terra", reasoning: true, input: ["text", "image"], contextWindow: 400000, maxTokens: 128000 }),
      cm("openai", "o3-mini", { name: "o3-mini", reasoning: true }),
      cm("openai", "shared-id", { name: "Shared OpenAI", contextWindow: 1111 }),
      cm("openai", "gpt-5-fast", { name: "GPT-5 Fast", contextWindow: 5000 }),
      cm("openai", "gpt-5", { name: "GPT-5", contextWindow: 7000 }),
    ],
    anthropic: [cm("anthropic", "claude-sonnet-5-5", { name: "Claude Sonnet 5.5", reasoning: true, input: ["text", "image"] }), cm("anthropic", "shared-id", { name: "Shared Anthropic", contextWindow: 2222 })],
    google: [cm("google", "gemini-4-neon", { name: "Gemini 4 Neon", reasoning: true })],
    azure: [cm("azure", "shared-id", { name: "Shared Azure", contextWindow: 3333 }), cm("azure", "only-azure", { name: "Only Azure" })],
    openrouter: [cm("openrouter", "vendor/thing", { name: "Vendor Thing", contextWindow: 4444 })],
  };
  const image = { openai: [{ ...cm("openai", "gpt-image-2"), type: "image" }, { ...cm("openai", "gpt-5-image"), type: "image" }] };
  return {
    getBuiltinProviders: () => ["openai", "anthropic", "google", "azure", "openrouter"],
    getBuiltinModels: (p) => chat[p] ?? [],
    getBuiltinImageModels: (p) => image[p] ?? [],
    getBuiltinClassifierModels: () => [],
    getBuiltinModelDataGeneratedAt: () => 1000,
    ...extra,
  };
}

const fixtureCatalog = (agentDirPath, extra) => buildCatalog(fixtureModule(extra), agentDirPath);

test("catalog match: the same id", () => {
  const c = fixtureCatalog();
  const m = matchCatalog(c, "gpt-6.1-terra");
  assert.equal(m.model.provider, "openai");
  assert.equal(m.suffix, undefined);
  assert.equal(matchCatalog(c, "unknown-model"), undefined);
  assert.equal(matchCatalog(c, "gpt-image-2"), undefined, "an image model is not a chat model");
});

test("catalog match: a reasoning suffix is out of the match and marks reasoning", () => {
  const c = fixtureCatalog();
  for (const [id, base, suffix] of [
    ["claude-sonnet-5-5-high", "claude-sonnet-5-5", "high"],
    ["gemini-4-neon-xhigh", "gemini-4-neon", "xhigh"],
    ["o3-mini-high", "o3-mini", "high"],
    ["gpt-6.1-terra-LOW", "gpt-6.1-terra", "LOW"],
    ["gpt-6.1-terra-thinking", "gpt-6.1-terra", "thinking"],
  ]) {
    const m = matchCatalog(c, id);
    assert.equal(m?.model.id, base, id);
    assert.equal(m.suffix.toLowerCase(), suffix.toLowerCase());
    assert.equal(m.reasoning, true);
  }
  // A suffix that no catalog model has stays unmatched. A date is not a suffix.
  assert.equal(matchCatalog(c, "nothing-high"), undefined);
  assert.equal(matchCatalog(c, "claude-sonnet-5-5-20260101"), undefined);
});

test("catalog match: -fast is a variant, and a real id that ends in -fast stays itself", () => {
  const c = fixtureCatalog();
  const real = matchCatalog(c, "gpt-5-fast");
  assert.equal(real.model.contextWindow, 5000, "the exact id wins");
  assert.equal(real.suffix, undefined);
  const variant = matchCatalog(c, "gpt-6.1-terra-fast");
  assert.equal(variant.model.id, "gpt-6.1-terra");
  assert.equal(variant.reasoning, false, "fast is not a reasoning level");
});

test("catalog match: the provider that the id names, then the first by name", () => {
  const c = fixtureCatalog();
  assert.equal(matchCatalog(c, "shared-id").model.provider, "anthropic", "first by name among anthropic, azure, openai");
  assert.equal(matchCatalog(c, "only-azure").model.provider, "azure");
  // OpenRouter style ids.
  assert.equal(matchCatalog(c, "vendor/thing").model.provider, "openrouter");
  assert.equal(matchCatalog(c, "openai/gpt-6.1-terra").model.id, "gpt-6.1-terra");
  assert.equal(matchCatalog(c, "azure/shared-id").model.provider, "azure", "the named vendor wins");
  assert.equal(matchCatalog(c, "unknown/gpt-5").model.provider, "openai");
});

test("the model gets the catalog data, and the sources keep their order", () => {
  const c = fixtureCatalog();
  const p = provider({ defaults: { contextWindow: 10, maxTokens: 5, reasoning: false, imageInput: false } });
  const a = buildModel(p, { id: "claude-sonnet-5-5-high" }, c);
  assert.equal(a.name, "Claude Sonnet 5.5 (high)");
  assert.deepEqual([a.contextWindow, a.maxTokens, a.reasoning, a.input], [200000, 32000, true, ["text", "image"]]);
  assert.deepEqual(a.cost, { input: 1, output: 2, cacheRead: 0.5, cacheWrite: 0 });
  // The endpoint wins over the catalog, also with a false value.
  const b = buildModel(p, { id: "gpt-6.1-terra", name: "Mine", contextWindow: 999, maxTokens: 99, reasoning: false, image: false }, c);
  assert.deepEqual([b.name, b.contextWindow, b.maxTokens, b.reasoning, b.input], ["Mine", 999, 99, false, ["text"]]);
  // The override of the user wins over all.
  const o = provider({ overrides: { "gpt-6.1-terra": { name: "Over", contextWindow: 77, maxTokens: 7, reasoning: false, imageInput: false } } });
  const d = buildModel(o, { id: "gpt-6.1-terra", contextWindow: 999, reasoning: true }, c);
  assert.deepEqual([d.name, d.contextWindow, d.maxTokens, d.reasoning, d.input], ["Over", 77, 7, false, ["text"]]);
  // The catalog wins over the defaults. No match: the defaults, then the fallback.
  const e = buildModel(p, { id: "unknown" }, c);
  assert.deepEqual([e.name, e.contextWindow, e.maxTokens, e.reasoning, e.input, e.cost.input], ["unknown", 10, 5, false, ["text"], 0]);
  assert.equal(buildModel(provider(), { id: "unknown" }, c).contextWindow, 128000);
  // The same model without a catalog is as before WI-142.
  assert.equal(buildModel(p, { id: "gpt-6.1-terra" }).contextWindow, 10);
});

test("default excludes: new patterns, image models of the catalog, and the include rule", () => {
  const c = fixtureCatalog();
  const p = provider({ exclude: DEFAULT_EXCLUDE, excludeIsDefault: true });
  const ids = ["gpt-6.1-terra", "gpt-image-2", "gpt-4o-realtime-x", "gpt-4o-audio-x", "whisper-1", "x-transcribe", "gpt-4o-search-preview", "tool-render", "llama", "claude-sonnet-5-5-high"];
  assert.deepEqual(keepIds(p, ids, c), ["gpt-6.1-terra", "gpt-4o-search-preview", "tool-render", "llama", "claude-sonnet-5-5-high"]);
  assert.ok(DEFAULT_EXCLUDE.includes("*image*") && !DEFAULT_EXCLUDE.some((x) => x.includes("search")));
  // An id that the catalog knows as an image model, with no image word in it.
  const c2 = buildCatalog(fixtureModule({ getBuiltinImageModels: () => [{ ...cm("openai", "paint-pro"), type: "image" }] }), undefined);
  assert.deepEqual(keepIds(p, ["paint-pro", "gpt-5"], c2), ["gpt-5"]);
  assert.deepEqual(keepIds(p, ["openai/paint-pro", "openai/gpt-5"], c2), ["openai/gpt-5"], "a vendor prefix does not hide an image model");
  // An id that is in the chat catalog too stays.
  const c3 = buildCatalog(fixtureModule({ getBuiltinImageModels: () => [{ ...cm("openai", "gpt-5"), type: "image" }] }), undefined);
  assert.deepEqual(keepIds(p, ["gpt-5"], c3), ["gpt-5"]);
  // Include wins for an exact id. A wildcard include does not.
  assert.deepEqual(keepIds({ ...p, include: ["gpt-image-2"] }, ids, c), ["gpt-image-2"]);
  assert.deepEqual(keepIds({ ...p, include: ["gpt-image-2", "llama"] }, ids, c), ["gpt-image-2", "llama"]);
  assert.deepEqual(keepIds({ ...p, include: ["gpt-*"] }, ids, c), ["gpt-6.1-terra", "gpt-4o-search-preview"]);
  // A list of the user is the only rule, and it has no catalog rule.
  const mine = provider({ exclude: ["llama"], excludeIsDefault: false });
  assert.deepEqual(keepIds(mine, ["llama", "gpt-image-2", "x"], c), ["gpt-image-2", "x"]);
  assert.deepEqual(keepIds({ ...mine, include: ["llama"] }, ["llama"], c), [], "the user exclude wins over the include");
});

test("the default list that the page wrote counts as the default", () => {
  const old = ["*embed*", "*tts*", "*whisper*", "*dall-e*", "*moderation*"];
  assert.equal(isDefaultExclude(old), true);
  assert.equal(isDefaultExclude([...DEFAULT_EXCLUDE].reverse()), true);
  assert.equal(isDefaultExclude(["*embed*"]), false);
  assert.equal(isDefaultExclude([]), false);
  const parse = (exclude) => parseProviders(JSON.stringify({ providers: { a: { baseUrl: "http://x", ...(exclude ? { exclude } : {}) } } })).providers[0];
  assert.deepEqual([parse(old).excludeIsDefault, parse(old).exclude], [true, DEFAULT_EXCLUDE], "the old default gets the new patterns");
  assert.equal(parse(undefined).excludeIsDefault, true);
  assert.deepEqual([parse(["llama"]).excludeIsDefault, parse(["llama"]).exclude], [false, ["llama"]]);
  assert.equal(parse([]).excludeIsDefault, false, "an empty list is a choice of the user");
});

test("the pi.dev overlay counts only when it is newer than the data of pi", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perry-store-"));
  const write = (v) => fs.writeFileSync(path.join(dir, "models-store.json"), typeof v === "string" ? v : JSON.stringify(v));
  const overlay = (lastModified) => ({
    openai: { lastModified, models: [cm("openai", "gpt-new", { name: "GPT New" }), cm("openai", "gpt-5", { name: "GPT-5 newer", contextWindow: 9999 })] },
  });
  write(overlay(2000));
  let c = buildCatalog(fixtureModule(), dir);
  assert.equal(matchCatalog(c, "gpt-new").model.name, "GPT New");
  assert.equal(matchCatalog(c, "gpt-5").model.contextWindow, 9999, "the overlay replaces the same id");
  assert.equal(matchCatalog(c, "o3-mini").model.provider, "openai", "other models stay");
  write(overlay(500));
  c = buildCatalog(fixtureModule(), dir);
  assert.equal(matchCatalog(c, "gpt-new"), undefined, "an older overlay is not used");
  assert.equal(matchCatalog(c, "gpt-5").model.contextWindow, 7000);
  for (const bad of ["not json", "[]", JSON.stringify({ openai: "x" }), JSON.stringify({ openai: { lastModified: 2000, models: "x" } })]) {
    write(bad);
    assert.equal(matchCatalog(buildCatalog(fixtureModule(), dir), "gpt-5").model.contextWindow, 7000, bad);
  }
  fs.rmSync(path.join(dir, "models-store.json"));
  assert.equal(matchCatalog(buildCatalog(fixtureModule(), dir), "gpt-5").model.contextWindow, 7000, "no file");
});

test("a failed import gives an empty catalog and a warning, never a throw", async () => {
  const r = await loadCatalog(undefined, async () => {
    throw new Error("Cannot find package");
  });
  assert.equal(r.catalog.chat.size, 0);
  assert.match(r.warning, /catalog is not available/);
  const r2 = await loadCatalog(undefined, async () => ({}));
  assert.match(r2.warning, /no model list/);
  const r3 = await loadCatalog(undefined, async () => fixtureModule());
  assert.equal(r3.warning, undefined);
  assert.ok(r3.catalog.chat.has("gpt-5"));
  // A module with a throwing getter still gives a catalog.
  const r4 = await loadCatalog(undefined, async () => fixtureModule({ getBuiltinModels: () => { throw new Error("x"); } }));
  assert.equal(r4.catalog.chat.size, 0);
});

test("registration: catalog data fills the proxy models, and the cache gets it too", async () => {
  const ids = ["gpt-6.1-terra", "claude-sonnet-5-5-high", "gemini-4-neon-xhigh", "gpt-image-2", "mystery"];
  const f = await server({ "/v1/models": [200, { data: ids.map((id) => ({ id })) }], "/api/v0/models": [404, {}] });
  const dir = agentDir({ srv: { baseUrl: `${f.url}/v1`, key: "none", exclude: ["*embed*", "*tts*", "*whisper*", "*dall-e*", "*moderation*"] } });
  const pi = fakePi();
  const importer = async () => fixtureModule();
  const warnings = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, { catalogImporter: importer });
  assert.deepEqual(warnings, []);
  const models = pi.registered.srv.models;
  assert.deepEqual(models.map((m) => m.id), ["gpt-6.1-terra", "claude-sonnet-5-5-high", "gemini-4-neon-xhigh", "mystery"]);
  assert.deepEqual([models[0].contextWindow, models[0].maxTokens, models[0].reasoning], [400000, 128000, true]);
  assert.equal(models[1].name, "Claude Sonnet 5.5 (high)");
  assert.equal(models[3].contextWindow, 128000, "no match: the fallback");
  // The cache holds only the endpoint data. A failed endpoint still gets the catalog data.
  const cache = JSON.parse(fs.readFileSync(path.join(dir, cacheFileName("srv")), "utf8"));
  assert.deepEqual(Object.keys(cache.models[0]), ["id"]);
  f.s.close();
  const pi2 = fakePi();
  const w2 = await registerDiscovery(pi2, { PI_CODING_AGENT_DIR: dir }, { catalogImporter: importer });
  assert.match(w2[0], /last list/);
  assert.equal(pi2.registered.srv.models[0].contextWindow, 400000);
  // No catalog: the same list with the defaults, and one warning.
  const pi3 = fakePi();
  const w3 = await registerDiscovery(pi3, { PI_CODING_AGENT_DIR: dir }, { catalogImporter: async () => { throw new Error("gone"); } });
  assert.ok(w3.some((w) => /catalog is not available/.test(w)));
  assert.equal(pi3.registered.srv.models[0].contextWindow, 128000);
});
