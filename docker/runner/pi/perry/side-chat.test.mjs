// Test of the side chat part of the extension without pi. Run:
// node --test docker/runner/pi/perry/side-chat.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import register from "./index.ts";
import { contextMessage, formatPage, readMainSession, readSideChatConfig } from "./side-chat.ts";

function server(handler) {
  return new Promise((resolve) => {
    const calls = [];
    const s = http.createServer((req, res) => {
      calls.push({ url: req.url, auth: req.headers.authorization });
      const [status, json] = handler(req.url, calls);
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(json));
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

const cfg = (url) => ({ baseUrl: url, token: "tok", sessionId: "side-1", parentId: "parent-1" });

const sideEnv = {
  PERRY_DELEGATE_URL: "http://x",
  PERRY_DELEGATE_TOKEN: "t",
  PERRY_SESSION_ID: "s",
  PERRY_SESSION_KIND: "side_chat",
  PERRY_PARENT_SESSION_ID: "p",
  PERRY_DELEGATE_DEPTH: "1",
};

function withEnv(env, run) {
  const saved = { ...process.env };
  for (const k of Object.keys(sideEnv)) delete process.env[k];
  Object.assign(process.env, env);
  try {
    return run();
  } finally {
    for (const k of Object.keys(sideEnv)) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  }
}

test("only a side chat gets the hook and the tool", () => {
  assert.ok(readSideChatConfig(sideEnv));
  assert.equal(readSideChatConfig({ ...sideEnv, PERRY_SESSION_KIND: undefined }), null);
  assert.equal(readSideChatConfig({ ...sideEnv, PERRY_PARENT_SESSION_ID: undefined }), null);

  const seen = { tools: [], hooks: [] };
  const pi = { registerTool: (t) => seen.tools.push(t.name), on: (name) => seen.hooks.push(name) };
  withEnv({ ...sideEnv, PERRY_SESSION_KIND: undefined }, () => register(pi));
  // A session that is not a side chat has the links hook, the read tool and the runner tools.
  assert.deepEqual(seen, { tools: ["read_thread", "list_runners", "run_on", "perry_update", "perry_load_images", "list_linked_sessions", "message_session", "perry_session", "perry_config", "perry_schedule"], hooks: ["before_agent_start", "agent_settled"] });
  seen.tools.length = 0;
  seen.hooks.length = 0;
  withEnv(sideEnv, () => register(pi));
  // A side chat has depth 1, so it has no delegate tool. It has the alias and read_thread once.
  assert.deepEqual(seen, {
    tools: ["read_main_session", "read_thread", "list_runners", "run_on", "perry_update", "perry_load_images", "list_linked_sessions", "message_session", "perry_session", "perry_config", "perry_schedule"],
    hooks: ["before_agent_start", "before_agent_start", "agent_settled"],
  });
});

test("the hook returns the context as a custom message with the cursor", async () => {
  const { s, calls, url } = await server(() => [200, { text: "CTX", through_entry_id: "e9" }]);
  const message = await contextMessage(cfg(url));
  s.close();
  assert.equal(calls[0].url, "/side-chat/context");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(message, {
    customType: "perry-side-chat-context",
    content: "CTX",
    display: true,
    details: { through_entry_id: "e9", parent_session_id: "parent-1" },
  });
});

test("no text, an error or a dead runner adds no message", async () => {
  const none = await server(() => [200, { text: null, through_entry_id: "e1" }]);
  assert.equal(await contextMessage(cfg(none.url)), null);
  none.s.close();
  const bad = await server(() => [500, { message: "boom" }]);
  assert.equal(await contextMessage(cfg(bad.url)), null);
  bad.s.close();
  assert.equal(await contextMessage(cfg("http://127.0.0.1:1")), null);
});

test("the hook skips a run that an extension message starts", async () => {
  const { s, calls, url } = await server(() => [200, { text: "CTX", through_entry_id: null }]);
  const hooks = {};
  // The side chat hook registers first. The links hook comes after it (it has its own test).
  const pi = { registerTool() {}, on: (name, fn) => (hooks[name] ??= fn) };
  withEnv({ ...sideEnv, PERRY_DELEGATE_URL: url }, () => register(pi));
  assert.equal(await hooks.before_agent_start({ messageType: "custom" }), undefined);
  assert.equal(calls.length, 0);
  const result = await hooks.before_agent_start({ messageType: "user", prompt: "hi" });
  s.close();
  assert.equal(result.message.customType, "perry-side-chat-context");
  assert.equal(result.message.details.through_entry_id, null);
});

test("the read tool sends the paging values and formats the page", async () => {
  const page = {
    status: "running",
    live: true,
    total: 7,
    items: [
      { position: 6, id: "a", role: "assistant", text: "done" },
      { position: 5, id: "b", role: "tool_result", tool: "bash", text: "ok" },
    ],
    next_before: 5,
  };
  const { s, calls, url } = await server(() => [200, page]);
  const result = await readMainSession(cfg(url), { before: 7, limit: 2, max_chars_per_item: 50 });
  s.close();
  assert.equal(calls[0].url, "/side-chat/parent/entries?before=7&limit=2&max_chars_per_item=50");
  const text = result.content[0].text;
  assert.match(text, /running a turn now/);
  assert.match(text, /\[6\] assistant: done/);
  assert.match(text, /\[5\] tool_result bash: ok/);
  assert.match(text, /before=5/);
  assert.deepEqual(result.details, page);
});

test("a failed read is an error result", async () => {
  const { s, url } = await server(() => [403, { message: "this session is not a side chat" }]);
  const result = await readMainSession(cfg(url), {});
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /not a side chat/);
});

test("a stopped parent is named in the page text", () => {
  const text = formatPage({ status: "idle", live: false, total: 0, items: [], next_before: null });
  assert.match(text, /saved transcript/);
  assert.match(text, /No items/);
});
