// Test of the perry_session part without pi. Run:
// node --test docker/runner/pi/perry/session-tool.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import {
  ACTION_TIMEOUT_MS,
  SESSION_ACTIONS,
  SESSION_DESCRIPTION,
  SESSION_PARAMETERS,
  formatResult,
  perrySession,
  readSessionToolConfig,
  registerSessionTool,
} from "./session-tool.ts";

function server(handler) {
  return new Promise((resolve) => {
    const calls = [];
    const s = http.createServer((req, res) => {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const call = { method: req.method, url: req.url, auth: req.headers.authorization, body: body ? JSON.parse(body) : null };
        calls.push(call);
        const [status, json] = handler(call, calls);
        if (status === null) return; // never answer
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(json));
      });
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

const cfg = (url, extra = {}) => ({ baseUrl: url, token: "tok", ...extra });

test("the config needs the loopback", () => {
  assert.ok(readSessionToolConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readSessionToolConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
});

test("the wait is 11 minutes", () => {
  assert.equal(ACTION_TIMEOUT_MS, 11 * 60 * 1000);
});

test("the tool text names all actions and the confirmation", () => {
  for (const action of SESSION_ACTIONS) assert.ok(SESSION_DESCRIPTION.includes(action), action);
  assert.match(SESSION_DESCRIPTION, /delete needs a confirmation/);
  assert.match(SESSION_DESCRIPTION, /shared session/);
  assert.match(SESSION_DESCRIPTION, /can take minutes/);
  assert.match(SESSION_DESCRIPTION, /private/);
  assert.deepEqual(SESSION_PARAMETERS.properties.action.enum, [...SESSION_ACTIONS]);
  assert.deepEqual(SESSION_PARAMETERS.required, ["action"]);
});

test("the call sends the tool, the action and the arguments, and no session id of the sender", async () => {
  const { s, calls, url } = await server(() => [200, { result: { id: "s-1", title: "Work" } }]);
  const result = await perrySession(cfg(url), { action: "get", session: "s-1", title: undefined, prompt: null });
  s.close();
  assert.equal(calls[0].method, "POST");
  assert.equal(calls[0].url, "/agent-actions");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(calls[0].body, { tool: "perry_session", action: "get", args: { session: "s-1" } });
  assert.equal(result.isError, undefined);
  assert.match(result.content[0].text, /"title": "Work"/);
  assert.deepEqual(result.details, { status: "done", action: "get", result: { id: "s-1", title: "Work" } });
});

test("an unknown action is refused without a call", async () => {
  const { s, calls, url } = await server(() => [200, { result: {} }]);
  const result = await perrySession(cfg(url), { action: "format_disk" });
  s.close();
  assert.equal(result.isError, true);
  assert.equal(calls.length, 0);
  assert.match(result.content[0].text, /action must be one of/);
});

test("the list is short text", () => {
  const text = formatResult("list", {
    items: [
      { id: "s-1", title: "Alpha", status: "idle", model: "m1" },
      { id: "s-2", status: "stopped", private: true, archived_at: "2026-12-01T00:00:00Z" },
    ],
  });
  assert.match(text, /^2 sessions:/);
  assert.match(text, /- s-1: "Alpha" \(idle, m1\)/);
  assert.match(text, /- s-2: "Untitled" \(stopped, private, archived\)/);
  assert.equal(formatResult("list", { items: [] }), "No sessions.");
});

test("server errors are tool errors with a clear text", async () => {
  const cases = [
    [403, "denied", /The person said no\. Nothing changed/],
    [408, "confirm_timeout", /did not answer in time\. Nothing changed/],
    [409, "cancelled", /turn ended before the person answered/],
    [403, "forbidden", /^Not allowed: /],
    [404, "not_found", /^not_found: /],
    [501, "unsupported", /Update the server/],
  ];
  for (const [status, code, pattern] of cases) {
    const { s, url } = await server(() => [status, { code, message: "m" }]);
    const result = await perrySession(cfg(url), { action: "delete", session: "s-1" });
    s.close();
    assert.equal(result.isError, true, code);
    assert.match(result.content[0].text, pattern, code);
  }
});

test("a call to a dead loopback fails with a text", async () => {
  const result = await perrySession(cfg("http://127.0.0.1:1"), { action: "list" });
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /The call failed/);
});

test("a call without an answer ends at the configured timeout", async () => {
  // A short timeout in the config shows the path. The real value is checked above.
  const { s, url } = await server(() => [null, null]);
  const started = Date.now();
  const result = await perrySession(cfg(url, { timeoutMs: 100 }), { action: "delete", session: "s-1" });
  s.closeAllConnections();
  s.close();
  assert.ok(Date.now() - started >= 90);
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /did not answer in 11 minutes/);
});

test("a delayed answer after a short wait still arrives", async () => {
  const { s, url } = await server(() => [200, { result: { deleted: "s-1" } }]);
  const result = await perrySession(cfg(url, { timeoutMs: 5000 }), { action: "delete", session: "s-1" });
  s.close();
  assert.equal(result.isError, undefined);
  assert.match(result.content[0].text, /"deleted": "s-1"/);
});

test("the abort signal of the agent ends the wait", async () => {
  const { s, url } = await server(() => [null, null]);
  const controller = new AbortController();
  const pending = perrySession(cfg(url), { action: "delete", session: "s-1" }, controller.signal);
  setTimeout(() => controller.abort(), 50);
  const result = await pending;
  s.closeAllConnections();
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /cancelled/);
});

test("the tool is registered only with the loopback", async () => {
  const tools = [];
  const saved = { ...process.env };
  delete process.env.PERRY_DELEGATE_URL;
  delete process.env.PERRY_DELEGATE_TOKEN;
  registerSessionTool({ registerTool: (t) => tools.push(t) });
  assert.equal(tools.length, 0);
  Object.assign(process.env, { PERRY_DELEGATE_URL: "http://x", PERRY_DELEGATE_TOKEN: "t" });
  registerSessionTool({ registerTool: (t) => tools.push(t) });
  for (const k of ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN"]) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  assert.equal(tools.length, 1);
  assert.equal(tools[0].name, "perry_session");
  assert.equal(tools[0].description, SESSION_DESCRIPTION);
  assert.equal(typeof tools[0].execute, "function");
});
