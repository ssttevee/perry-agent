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
  buildModel,
  buildModels,
  endpointMetadata,
  escapeKey,
  filterIds,
  globMatch,
  lmStudioMetadata,
  parseProviders,
  registerDiscovery,
} from "./discovery.ts";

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
  const warnings = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir });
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
  await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir });
  f.s.close();
  assert.equal(pi.registered.srv.apiKey, "none");
  assert.equal(f.calls[0].auth, undefined);
});

test("a provider that needs a key and has none is skipped with a warning", async () => {
  const dir = agentDir({ srv: { baseUrl: "http://127.0.0.1:9/v1" } });
  const pi = fakePi();
  const warnings = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir });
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
  await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir });
  f.s.close();
  const models = pi.registered.lm.models;
  assert.deepEqual(models.map((m) => [m.id, m.contextWindow, m.input.length]), [["qwen-vl", 32768, 2], ["chat", 8192, 1]]);
});

test("a failed fetch uses the last good list, else no models, and never throws", async () => {
  let fail = false;
  const f = await server({ "/v1/models": () => (fail ? [500, {}] : [200, { data: [{ id: "m1", max_model_len: 4096 }] }]), "/api/v0/models": [404, {}] });
  const dir = agentDir({ srv: { baseUrl: `${f.url}/v1`, key: "none" } });
  const first = fakePi();
  await registerDiscovery(first, { PI_CODING_AGENT_DIR: dir });
  assert.equal(first.registered.srv.models[0].contextWindow, 4096);
  fail = true;
  const second = fakePi();
  const w = await registerDiscovery(second, { PI_CODING_AGENT_DIR: dir });
  assert.deepEqual(second.registered.srv.models.map((m) => m.id), ["m1"]);
  assert.match(w[0], /last list/);
  // Another endpoint: the cache does not apply.
  fs.writeFileSync(path.join(dir, PROVIDERS_FILE), JSON.stringify({ providers: { srv: { baseUrl: `${f.url}/other`, key: "none" } } }));
  const third = fakePi();
  const w3 = await registerDiscovery(third, { PI_CODING_AGENT_DIR: dir });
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
  const w = await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir });
  assert.deepEqual(pi.registered.srv.models, []);
  assert.ok(!w.join().includes("k-1234"));
});

test("refreshModels: at most once in five minutes, new models after that", async () => {
  let list = [{ id: "a" }];
  const f = await server({ "/v1/models": () => [200, { data: list }], "/api/v0/models": [404, {}] });
  const dir = agentDir({ srv: { baseUrl: `${f.url}/v1`, key: "none" } });
  const pi = fakePi();
  let t = 1_000_000;
  await registerDiscovery(pi, { PI_CODING_AGENT_DIR: dir }, { now: () => t });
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
  await registerDiscovery(fakePi(), { PI_CODING_AGENT_DIR: dir });
  f.s.close();
  assert.notEqual(cacheFileName("pa"), cacheFileName("pb"));
  assert.match(fs.readFileSync(path.join(dir, cacheFileName("pa")), "utf8"), /ma/);
  assert.match(fs.readFileSync(path.join(dir, cacheFileName("pb")), "utf8"), /mb/);
});
