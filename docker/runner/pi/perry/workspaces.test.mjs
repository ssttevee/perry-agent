// Test of the linked workspaces part without pi. Run:
// node --test docker/runner/pi/perry/workspaces.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import {
  formatLinkedSessions,
  listLinkedSessions,
  messageSession,
  pendingMessage,
  readWorkspacesConfig,
  registerWorkspaces,
  workspaceMessage,
} from "./workspaces.ts";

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
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(json));
      });
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

const cfg = (url) => ({ baseUrl: url, token: "tok" });

test("the config needs the loopback", () => {
  assert.ok(readWorkspacesConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readWorkspacesConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
});

test("list calls the loopback with the filter and the limit", async () => {
  const answer = {
    workspaces: [
      {
        id: "w-1",
        name: "Fabrum",
        slug: "fabrum",
        sessions: [
          { id: "s-1", title: "Buttons", kind: "session", status: "idle", last_activity_at: "2026-12-04T10:00:00.000Z", project: "ui" },
          { id: "s-2", kind: "chat", status: "stopped", last_activity_at: "2026-12-03T10:00:00.000Z" },
        ],
      },
    ],
  };
  const { s, calls, url } = await server(() => [200, answer]);
  const result = await listLinkedSessions(cfg(url), { workspace: "My Lib", limit: 5 });
  await listLinkedSessions(cfg(url), {});
  s.close();
  assert.equal(calls[0].method, "GET");
  assert.equal(calls[0].url, "/workspaces/linked-sessions?workspace=My+Lib&limit=5");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.equal(calls[1].url, "/workspaces/linked-sessions");
  const text = result.content[0].text;
  assert.match(text, /Workspace "Fabrum" \(fabrum\):/);
  assert.match(text, /s-1: "Buttons" \(session, idle, project ui, last activity 2026-12-04/);
  assert.match(text, /s-2: "Untitled" \(chat, stopped/);
  assert.deepEqual(result.details, answer);
});

test("no linked workspace tells the model that a person can link them", () => {
  assert.match(formatLinkedSessions({ workspaces: [] }), /A person can link workspaces in the settings/);
});

test("message sends the session, the text and the mode, and no sender", async () => {
  const { s, calls, url } = await server(() => [200, { delivered: true, status: "running" }]);
  const result = await messageSession(cfg(url), { session: "s-1", text: "please fix", mode: "steer" });
  await messageSession(cfg(url), { session: " s-2 ", text: "hi" });
  s.close();
  assert.equal(calls[0].method, "POST");
  assert.equal(calls[0].url, "/workspaces/message");
  assert.deepEqual(calls[0].body, { session: "s-1", text: "please fix", mode: "steer" });
  assert.deepEqual(calls[1].body, { session: "s-2", text: "hi" });
  assert.equal(result.isError, undefined);
  assert.match(result.content[0].text, /Message delivered/);
  assert.deepEqual(result.details, { delivered: true, status: "running" });
});

test("a refused message is an error result with the reason", async () => {
  const { s, url } = await server(() => [403, { message: "user Ann cannot use sessions in workspace Fabrum" }]);
  const result = await messageSession(cfg(url), { session: "s-1", text: "x" });
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /cannot send the message: user Ann cannot use sessions/);
});

test("bad input fails before any call", async () => {
  const { s, calls, url } = await server(() => [200, {}]);
  assert.equal((await messageSession(cfg(url), { text: "x" })).isError, true);
  assert.equal((await messageSession(cfg(url), { session: "s", project: "p", text: "x" })).isError, true);
  assert.equal((await messageSession(cfg(url), { session: "s", title: "t", text: "x" })).isError, true);
  assert.equal((await messageSession(cfg(url), { project: "p", text: " " })).isError, true);
  assert.equal((await messageSession(cfg(url), { session: "s", text: "  " })).isError, true);
  assert.equal((await messageSession(cfg(url), { session: "s", text: "x", mode: "now" })).isError, true);
  s.close();
  assert.equal(calls.length, 0);
});

test("a project without a session starts a new session and the answer has its id", async () => {
  const { s, calls, url } = await server(() => [200, { delivered: true, status: "idle", session: "new-1" }]);
  const result = await messageSession(cfg(url), { project: " ui ", workspace: "fabrum", title: " Fix ", text: "please fix" });
  s.close();
  assert.deepEqual(calls[0].body, { text: "please fix", project: "ui", workspace: "fabrum", title: "Fix" });
  assert.equal(result.isError, undefined);
  assert.match(result.content[0].text, /New session started: new-1/);
  assert.deepEqual(result.details, { delivered: true, session: "new-1", status: "idle" });
});

test("an answer of a start without a session id is an error that names the update", async () => {
  const { s, url } = await server(() => [200, { delivered: true, status: "idle" }]);
  const result = await messageSession(cfg(url), { project: "ui", text: "x" });
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /Update the server/);
});

test("a server that is down is an error result", async () => {
  const result = await listLinkedSessions(cfg("http://127.0.0.1:1"), {});
  assert.equal(result.isError, true);
});

test("the pending message is read by its delivery id", async () => {
  const context = { delivery_id: "d 1", content: "hello", details: { from_session_id: "s" } };
  const { s, calls, url } = await server((c) => (c.url.includes("d+1") || c.url.includes("d%201") ? [200, { message: context }] : [200, { message: null }]));
  assert.deepEqual(await pendingMessage(cfg(url), "d 1"), context);
  assert.equal(await pendingMessage(cfg(url), "other"), null);
  s.close();
  assert.equal(calls[0].url, "/context/workspace-message?id=d%201");
  assert.equal(await pendingMessage(cfg("http://127.0.0.1:1"), "x"), null);
});

test("the custom message has the type, the details and the delivery option", () => {
  const details = { from_workspace_id: "w", from_workspace_name: "Perry", from_session_id: "s", from_title: "T", sent_by: "u" };
  const idle = workspaceMessage({ content: "c", details });
  assert.deepEqual(idle.message, { customType: "perry-workspace-message", content: "c", display: true, details });
  assert.deepEqual(idle.options, { triggerTurn: true });
  assert.deepEqual(workspaceMessage({ content: "c", details, deliver_as: "steer" }).options, { triggerTurn: true, deliverAs: "steer" });
  assert.deepEqual(workspaceMessage({ content: "c", details, deliver_as: "follow_up" }).options, { triggerTurn: true, deliverAs: "followUp" });
});

test("the command sends the message with pi.sendMessage", async () => {
  const details = { from_session_id: "s" };
  const { s, url } = await server(() => [200, { message: { delivery_id: "d1", content: "hello", details, deliver_as: "follow_up" } }]);
  const saved = { ...process.env };
  Object.assign(process.env, { PERRY_DELEGATE_URL: url, PERRY_DELEGATE_TOKEN: "t" });
  const tools = [];
  const commands = {};
  const sent = [];
  registerWorkspaces({
    registerTool: (t) => tools.push(t.name),
    registerCommand: (name, o) => (commands[name] = o),
    sendMessage: (m, o) => sent.push([m, o]),
  });
  for (const k of ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN"]) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  assert.deepEqual(tools, ["list_linked_sessions", "message_session"]);
  await commands["perry-workspace-message"].handler(" d1 ");
  await commands["perry-workspace-message"].handler("");
  s.close();
  assert.equal(sent.length, 1);
  assert.equal(sent[0][0].customType, "perry-workspace-message");
  assert.equal(sent[0][0].content, "hello");
  assert.deepEqual(sent[0][1], { triggerTurn: true, deliverAs: "followUp" });
});

test("a command without a pending message sends nothing", async () => {
  const { s, url } = await server(() => [200, { message: null }]);
  const saved = { ...process.env };
  Object.assign(process.env, { PERRY_DELEGATE_URL: url, PERRY_DELEGATE_TOKEN: "t" });
  const commands = {};
  const sent = [];
  registerWorkspaces({ registerTool() {}, registerCommand: (n, o) => (commands[n] = o), sendMessage: (...a) => sent.push(a) });
  for (const k of ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN"]) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  await commands["perry-workspace-message"].handler("gone");
  s.close();
  assert.equal(sent.length, 0);
});

test("a failed read of the message makes the command throw after three tries", async () => {
  let calls = 0;
  const { s, url } = await server(() => (++calls < 10 ? [500, { message: "boom" }] : [200, { message: null }]));
  const saved = { ...process.env };
  Object.assign(process.env, { PERRY_DELEGATE_URL: url, PERRY_DELEGATE_TOKEN: "t" });
  const commands = {};
  const sent = [];
  registerWorkspaces({ registerTool() {}, registerCommand: (n, o) => (commands[n] = o), sendMessage: (...a) => sent.push(a) });
  for (const k of ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN"]) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  await assert.rejects(commands["perry-workspace-message"].handler("d1"), /cannot read the workspace message: boom/);
  s.close();
  assert.equal(calls, 3);
  assert.equal(sent.length, 0);
});
