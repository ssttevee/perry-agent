// Test of the thread links part of the extension without pi. Run:
// node --test docker/runner/pi/perry/links.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import register from "./index.ts";
import { linksMessage, linksText, readLinksConfig } from "./links.ts";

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

const links = {
  delivery_id: "d1",
  links: [
    { id: "t-1", title: "Thread A", kind: "main", status: "idle", archived: false },
    { id: "t-2", title: "Old\nside", kind: "side_chat", status: "stopped", archived: true },
  ],
};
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

test("every session with a loopback gets the links part", () => {
  assert.ok(readLinksConfig(mainEnv));
  assert.ok(readLinksConfig({ ...mainEnv, PERRY_SESSION_KIND: "side_chat", PERRY_DELEGATE_DEPTH: "1" }));
  assert.equal(readLinksConfig({ PERRY_DELEGATE_DEPTH: "0" }), null);
  const hooks = [];
  const pi = { registerTool() {}, on: (name) => hooks.push(name) };
  withEnv({}, () => register(pi));
  assert.deepEqual(hooks, []);
  withEnv(mainEnv, () => register(pi));
  assert.ok(hooks.includes("before_agent_start") && hooks.includes("agent_settled"));
});

test("the text names the tool, the titles and the ids", () => {
  const text = linksText(links.links);
  assert.match(text, /Use the read_thread tool/);
  assert.match(text, /"Thread A" \(thread id t-1; main, idle\)/);
  assert.match(text, /"Old side" \(thread id t-2; side_chat, stopped, archived\)/);
});

test("a thread of a linked workspace names the workspace and keeps the read hint", () => {
  const text = linksText([
    { id: "t-9", title: "Remote", kind: "main", status: "idle", archived: false, workspace_id: "w-2", workspace_name: "Fabrum" },
    { id: "t-1", title: "Local", kind: "main", status: "idle", archived: false },
  ]);
  assert.match(text, /"Remote" in the linked workspace "Fabrum" \(thread id t-9; main, idle\)\. Use the read_thread tool with thread="t-9"/);
  assert.match(text, /- "Local" \(thread id t-1; main, idle\)\n?$/);
});

test("the message has the delivery id and goes once for each id", async () => {
  const { s, calls, url } = await server(() => [200, { links }]);
  const config = { baseUrl: url, token: "tok" };
  const state = { sent: null };
  const first = await linksMessage(config, state);
  assert.equal(calls[0].url, "/context/links");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.equal(first.customType, "perry-thread-links");
  assert.equal(first.display, true);
  assert.equal(first.details.delivery_id, "d1");
  assert.deepEqual(first.details.links, links.links);
  // The hook runs again in the same turn: the runner gives the same links, and nothing goes.
  assert.equal(await linksMessage(config, state), null);
  // Another delivery id goes.
  links.delivery_id = "d2";
  assert.equal((await linksMessage(config, state)).details.delivery_id, "d2");
  links.delivery_id = "d1";
  s.close();
});

test("no links, an error or a dead runner adds no message", async () => {
  const none = await server(() => [200, { links: null }]);
  assert.equal(await linksMessage({ baseUrl: none.url, token: "t" }, { sent: null }), null);
  none.s.close();
  const empty = await server(() => [200, { links: { delivery_id: "x", links: [] } }]);
  assert.equal(await linksMessage({ baseUrl: empty.url, token: "t" }, { sent: null }), null);
  empty.s.close();
  const bad = await server(() => [401, { message: "no" }]);
  assert.equal(await linksMessage({ baseUrl: bad.url, token: "t" }, { sent: null }), null);
  bad.s.close();
  assert.equal(await linksMessage({ baseUrl: "http://127.0.0.1:1", token: "t" }, { sent: null }), null);
});

test("the hook skips an extension run, and a settled run allows the same id again", async () => {
  const { s, calls, url } = await server(() => [200, { links }]);
  const hooks = {};
  const pi = { registerTool() {}, on: (name, fn) => (hooks[name] = fn) };
  withEnv({ ...mainEnv, PERRY_DELEGATE_URL: url }, () => register(pi));
  assert.equal(await hooks.before_agent_start({ messageType: "custom" }), undefined);
  assert.equal(calls.length, 0);
  const first = await hooks.before_agent_start({ messageType: "user", prompt: "hi" });
  assert.equal(first.message.details.delivery_id, "d1");
  assert.equal(await hooks.before_agent_start({ messageType: "user", prompt: "hi" }), undefined);
  // The run settled and the links are still in the slot (the message did not reach the transcript).
  await hooks.agent_settled({});
  const again = await hooks.before_agent_start({ messageType: "user", prompt: "next" });
  s.close();
  assert.equal(again.message.details.delivery_id, "d1");
});
