// Test of the merge back part of the extension without pi. Run:
// node --test docker/runner/pi/perry/merge.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import register from "./index.ts";
import { mergeMessage, readMergeConfig } from "./merge.ts";

function server(handler) {
  return new Promise((resolve) => {
    const calls = [];
    const s = http.createServer((req, res) => {
      calls.push({ url: req.url, auth: req.headers.authorization });
      const [status, json] = handler(calls);
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(json));
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

const merge = { merge_id: "m1", side_chat_id: "side-1", text: "Context from side chat" };
const mainEnv = { PERRY_DELEGATE_URL: "http://x", PERRY_DELEGATE_TOKEN: "t", PERRY_DELEGATE_DEPTH: "0" };
const keys = ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN", "PERRY_DELEGATE_DEPTH", "PERRY_SESSION_KIND", "PERRY_SESSION_ID", "PERRY_PARENT_SESSION_ID"];

function withEnv(env, run) {
  const saved = { ...process.env };
  for (const k of keys) delete process.env[k];
  Object.assign(process.env, env);
  try {
    return run();
  } finally {
    for (const k of keys) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  }
}

test("only a main session gets the merge part", () => {
  assert.ok(readMergeConfig(mainEnv));
  assert.equal(readMergeConfig({ ...mainEnv, PERRY_SESSION_KIND: "side_chat" }), null);
  assert.equal(readMergeConfig({ ...mainEnv, PERRY_DELEGATE_DEPTH: "1" }), null);
  assert.equal(readMergeConfig({ PERRY_DELEGATE_DEPTH: "0" }), null);
  const hooks = [];
  const pi = { registerTool() {}, on: (name) => hooks.push(name) };
  withEnv({ ...mainEnv, PERRY_DELEGATE_DEPTH: "1" }, () => register(pi));
  assert.deepEqual(hooks, []);
  withEnv(mainEnv, () => register(pi));
  assert.ok(hooks.includes("before_agent_start") && hooks.includes("agent_settled"));
});

test("the message has the merge id and goes once for each id", async () => {
  const { s, calls, url } = await server(() => [200, { merge }]);
  const config = { baseUrl: url, token: "tok" };
  const state = { sent: null };
  const first = await mergeMessage(config, state);
  assert.equal(calls[0].url, "/context/pending");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(first, {
    customType: "perry-merge-back",
    content: "Context from side chat",
    display: true,
    details: { merge_id: "m1", side_chat_id: "side-1" },
  });
  // The hook runs again in the same turn: the runner gives the same text, and nothing goes.
  assert.equal(await mergeMessage(config, state), null);
  // Another merge id goes.
  merge.merge_id = "m2";
  assert.equal((await mergeMessage(config, state)).details.merge_id, "m2");
  merge.merge_id = "m1";
  s.close();
});

test("no merge, an error or a dead runner adds no message", async () => {
  const none = await server(() => [200, { merge: null }]);
  assert.equal(await mergeMessage({ baseUrl: none.url, token: "t" }, { sent: null }), null);
  none.s.close();
  const bad = await server(() => [401, { message: "no" }]);
  assert.equal(await mergeMessage({ baseUrl: bad.url, token: "t" }, { sent: null }), null);
  bad.s.close();
  assert.equal(await mergeMessage({ baseUrl: "http://127.0.0.1:1", token: "t" }, { sent: null }), null);
});

test("the hook skips an extension run, and a settled run allows the same id again", async () => {
  const { s, calls, url } = await server(() => [200, { merge }]);
  const hooks = {};
  const pi = { registerTool() {}, on: (name, fn) => (hooks[name] = fn) };
  withEnv({ ...mainEnv, PERRY_DELEGATE_URL: url }, () => register(pi));
  assert.equal(await hooks.before_agent_start({ messageType: "custom" }), undefined);
  assert.equal(calls.length, 0);
  const first = await hooks.before_agent_start({ messageType: "user", prompt: "hi" });
  assert.equal(first.message.details.merge_id, "m1");
  assert.equal(await hooks.before_agent_start({ messageType: "user", prompt: "hi" }), undefined);
  // The run settled and the merge is still pending (the message did not reach the transcript).
  await hooks.agent_settled({});
  const again = await hooks.before_agent_start({ messageType: "user", prompt: "next" });
  s.close();
  assert.equal(again.message.details.merge_id, "m1");
});
