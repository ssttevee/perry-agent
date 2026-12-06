// Test of the delegate part of the extension without pi. Run: node --test docker/runner/pi/perry
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import register, { readConfig, runDelegate } from "./index.ts";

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

const cfg = (url) => ({ baseUrl: url, token: "tok", sessionId: "parent-1" });

test("the tool is not registered at depth 1 or without the env", () => {
  const base = { PERRY_DELEGATE_URL: "http://x", PERRY_DELEGATE_TOKEN: "t", PERRY_SESSION_ID: "s" };
  assert.ok(readConfig({ ...base, PERRY_DELEGATE_DEPTH: "0" }));
  assert.equal(readConfig({ ...base, PERRY_DELEGATE_DEPTH: "1" }), null);
  assert.equal(readConfig({ PERRY_DELEGATE_DEPTH: "0" }), null);
  const tools = [];
  const saved = { ...process.env };
  Object.assign(process.env, base, { PERRY_DELEGATE_DEPTH: "1" });
  register({ registerTool: (t) => tools.push(t), on() {} });
  assert.deepEqual(
    tools.map((t) => t.name),
    ["read_thread", "list_runners", "run_on", "perry_update", "perry_load_images", "list_linked_sessions", "message_session", "perry_session", "perry_config", "perry_schedule"],
    "no delegate tool at depth 1",
  );
  tools.length = 0;
  process.env.PERRY_DELEGATE_DEPTH = "0";
  register({ registerTool: (t) => tools.push(t), on() {} });
  assert.deepEqual(tools.map((t) => t.name), ["delegate", "read_thread", "list_runners", "run_on", "perry_update", "perry_load_images", "list_linked_sessions", "message_session", "perry_session", "perry_config", "perry_schedule"]);
  assert.deepEqual(tools[0].parameters.required, ["task"]);
  for (const k of Object.keys(base).concat("PERRY_DELEGATE_DEPTH")) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
});

test("create, update, long poll twice, result", async () => {
  let polls = 0;
  const { s, calls, url } = await server((c) => {
    if (c.method === "POST" && c.url === "/delegates") return [200, { session_id: "child-1" }];
    if (c.url === "/delegates/child-1/result") {
      polls += 1;
      return polls < 3 ? [200, { status: "running" }] : [200, { status: "done", text: "hello", usage: { cost_usd: 0.1 } }];
    }
    return [404, { message: "no" }];
  });
  const updates = [];
  const r = await runDelegate(cfg(url), "call-9", { task: "t", title: "T" }, undefined, (u) => updates.push(u));
  s.close();
  assert.equal(r.isError, undefined);
  assert.equal(r.content[0].text, "hello");
  assert.deepEqual(r.details, { session_id: "child-1", status: "done", usage: { cost_usd: 0.1 } });
  assert.deepEqual(updates[0].details, { session_id: "child-1", status: "running" });
  assert.equal(calls[0].auth, "Bearer tok");
  assert.equal(calls[0].body.tool_call_id, "call-9");
  assert.equal(calls[0].body.parent_session_id, "parent-1");
});

test("a failed delegate is an error result", async () => {
  const { s, url } = await server((c) =>
    c.method === "POST" ? [200, { session_id: "c" }] : [200, { status: "failed", text: "boom" }],
  );
  const r = await runDelegate(cfg(url), "k", { task: "t" }, undefined, undefined);
  s.close();
  assert.equal(r.isError, true);
  assert.equal(r.details.status, "failed");
  assert.equal(r.content[0].text, "boom");
});

test("a 4xx answer to create is final, a 5xx answer is retried with the same key", async () => {
  let n = 0;
  let a = await server(() => [409, { message: "parent is archived" }]);
  let r = await runDelegate(cfg(a.url), "k", { task: "t" }, undefined, undefined, 1);
  a.s.close();
  assert.equal(r.isError, true);
  assert.match(r.content[0].text, /parent is archived/);
  assert.equal(a.calls.length, 1);

  const b = await server((c) => {
    if (c.method === "POST") return ++n < 2 ? [503, { message: "later" }] : [200, { session_id: "c" }];
    return [200, { status: "done", text: "ok" }];
  });
  r = await runDelegate(cfg(b.url), "same", { task: "t" }, undefined, undefined, 1);
  b.s.close();
  assert.equal(r.isError, undefined);
  const posts = b.calls.filter((c) => c.method === "POST");
  assert.equal(posts.length, 2);
  assert.equal(posts[0].body.tool_call_id, posts[1].body.tool_call_id);
});

test("the abort signal sends an abort to the runner and ends the call", async () => {
  const ctl = new AbortController();
  const { s, calls, url } = await server((c) => {
    if (c.method === "POST" && c.url === "/delegates") return [200, { session_id: "c" }];
    return [200, { status: "done", text: "late" }];
  });
  const r = await runDelegate(cfg(url), "k", { task: "t" }, ctl.signal, () => ctl.abort());
  s.close();
  assert.equal(r.details.status, "aborted");
  assert.equal(r.isError, true);
  assert.ok(calls.some((c) => c.method === "POST" && c.url === "/delegates/c/abort"));
});

test("a runner that is down gives an error after the retries", async () => {
  const r = await runDelegate(cfg("http://127.0.0.1:1"), "k", { task: "t" }, undefined, undefined, 1);
  assert.equal(r.isError, true);
  assert.match(r.content[0].text, /cannot start the delegate/);
});

test("a queued answer makes the call ask again with the same key", async () => {
  let posts = 0;
  const { s, calls, url } = await server((c) => {
    if (c.method === "POST") return ++posts < 3 ? [202, { status: "queued" }] : [200, { session_id: "c" }];
    return [200, { status: "done", text: "ok" }];
  });
  const updates = [];
  const r = await runDelegate(cfg(url), "k", { task: "t" }, undefined, (u) => updates.push(u), 1);
  s.close();
  assert.equal(r.isError, undefined);
  assert.equal(calls.filter((c) => c.method === "POST").length, 3);
  assert.equal(updates[0].details.status, "queued");
  assert.equal(updates[1].details.status, "running");
});

test("an abort while the create call is open aborts the delegate when it appears", async () => {
  const ctl = new AbortController();
  const { s, calls, url } = await server((c) => {
    if (c.method === "POST" && c.url === "/delegates") return [200, { session_id: "late-1" }];
    return [200, { status: "done", text: "x" }];
  });
  // The server answers the create call late.
  const slow = http.createServer((req, res) => {
    let body = "";
    req.on("data", (d) => (body += d));
    req.on("end", () => {
      calls.push({ method: req.method, url: req.url });
      setTimeout(() => {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(req.url === "/delegates" ? { session_id: "late-1" } : { status: "aborted" }));
      }, req.url === "/delegates" ? 150 : 0);
    });
  });
  await new Promise((resolve) => slow.listen(0, "127.0.0.1", resolve));
  const slowUrl = `http://127.0.0.1:${slow.address().port}`;
  setTimeout(() => ctl.abort(), 30);
  const started = Date.now();
  const r = await runDelegate(cfg(slowUrl), "k", { task: "t" }, ctl.signal, undefined, 1);
  assert.ok(Date.now() - started < 140, "the call ends at the abort, not after the answer");
  assert.equal(r.details.status, "aborted");
  assert.equal(r.isError, true);
  // The answer comes later. The extension then aborts that delegate.
  for (let i = 0; i < 40 && !calls.some((c) => c.url === "/delegates/late-1/abort"); i++) {
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  assert.ok(calls.some((c) => c.method === "POST" && c.url === "/delegates/late-1/abort"));
  slow.close();
  s.close();
});
