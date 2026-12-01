// Test of the list_runners and run_on tools without pi. Run:
// node --test docker/runner/pi/perry/runners.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import register from "./index.ts";
import { formatRun, formatRunners, listRunners, readRunnersConfig, runOn } from "./runners.ts";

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

test("the tools need the loopback and are registered with good descriptions", () => {
  assert.ok(readRunnersConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readRunnersConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
  const saved = { ...process.env };
  Object.assign(process.env, { PERRY_DELEGATE_URL: "http://x", PERRY_DELEGATE_TOKEN: "t", PERRY_SESSION_ID: "s", PERRY_DELEGATE_DEPTH: "1" });
  const tools = [];
  register({ registerTool: (t) => tools.push(t), on() {} });
  for (const k of ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN", "PERRY_SESSION_ID", "PERRY_DELEGATE_DEPTH"]) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  const run = tools.find((t) => t.name === "run_on");
  assert.deepEqual(run.parameters.required, ["target", "command"]);
  assert.deepEqual(Object.keys(run.parameters.properties), ["target", "command", "timeout_s", "sync_back", "include", "exclude"]);
  for (const word of ["os=macos", "sync_back", "include", ".env", "parallel|at the same time", "50,000"]) {
    assert.match(run.description, new RegExp(word), word);
  }
  assert.match(tools.find((t) => t.name === "list_runners").description, /online/);
});

test("list_runners formats the executors", async () => {
  const answer = {
    runners: [
      { name: "mac", id: "1", status: "online", labels: { os: "macos", arch: "arm64" } },
      { name: "box", id: "2", status: "offline", labels: {} },
    ],
  };
  const { s, calls, url } = await server(() => [200, answer]);
  const r = await listRunners(cfg(url));
  s.close();
  assert.equal(calls[0].url, "/runners");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.match(r.content[0].text, /- mac \(online\): os=macos, arch=arm64/);
  assert.match(r.content[0].text, /- box \(offline\): no labels/);
  assert.match(formatRunners({ runners: [] }), /No executor is available/);
  const down = await listRunners(cfg("http://127.0.0.1:1"));
  assert.equal(down.isError, true);
});

test("run_on starts the command, polls, and formats the result", async () => {
  let polls = 0;
  const { s, calls, url } = await server((c) => {
    if (c.method === "POST" && c.url === "/exec") return [200, { exec_id: "x1" }];
    polls += 1;
    if (polls < 3) return [200, { status: "running" }];
    return [
      200,
      { status: "done", target: "mac", exit_code: 2, duration_ms: 1500, output: "boom\n", output_truncated: false },
    ];
  });
  const updates = [];
  const r = await runOn(cfg(url), { target: "os=macos", command: "make", sync_back: true, include: [".env"] }, undefined, (u) => updates.push(u));
  s.close();
  assert.deepEqual(calls[0].body, { target: "os=macos", command: "make", sync_back: true, include: [".env"] });
  assert.ok(calls.slice(1).every((c) => c.url === "/exec/x1/result"));
  assert.equal(r.isError, true, "a non-zero exit is an error result");
  assert.match(r.content[0].text, /exit code 2 in 1\.5 s/);
  assert.match(r.content[0].text, /boom/);
  assert.equal(r.details.exit_code, 2);
  assert.equal(updates[0].details.status, "running");
});

test("a result with files and conflicts says what came back", () => {
  const { text, isError } = formatRun({
    status: "done",
    target: "mac",
    exit_code: 0,
    duration_ms: 20000,
    output: "",
    output_truncated: true,
    sync_back: {
      written: ["a.txt"],
      deleted: ["old.txt"],
      conflicts: [{ path: "b.txt", reason: "both the worktree and the executor changed it" }],
      result_ref: "refs/perry/results/s/last",
    },
  });
  assert.equal(isError, false);
  assert.match(text, /exit code 0 in 20 s/);
  assert.match(text, /The output is cut/);
  assert.match(text, /The command printed nothing/);
  assert.match(text, /came back into your working directory: a\.txt/);
  assert.match(text, /deleted .*old\.txt/);
  assert.match(text, /- b\.txt: both the worktree/);
  assert.match(text, /git show refs\/perry\/results\/s\/last:<path>/);
  assert.match(formatRun({ status: "done", target: "m", exit_code: null, error: "timeout", duration_ms: 5000, output: "x" }).text, /time limit/);
  assert.match(formatRun({ status: "failed", code: "no_match", message: "no executor" }).text, /no_match.*no executor/);
});

test("a failed start is an error and is not retried", async () => {
  const { s, calls, url } = await server(() => [404, { message: "no executor has the name nope" }]);
  const r = await runOn(cfg(url), { target: "nope", command: "true" }, undefined, undefined, 1);
  s.close();
  assert.equal(r.isError, true);
  assert.match(r.content[0].text, /cannot start the command: no executor has the name nope/);
  assert.equal(calls.length, 1);
});

test("an abort sends the abort to the executor and returns its cancelled result", async () => {
  const ctl = new AbortController();
  let aborted = false;
  const { s, calls, url } = await server((c) => {
    if (c.method === "POST" && c.url === "/exec") return [200, { exec_id: "x2" }];
    if (c.url === "/exec/x2/abort") {
      aborted = true;
      return [200, { status: "aborting" }];
    }
    return aborted ? [200, { status: "cancelled" }] : [200, { status: "running" }];
  });
  const result = runOn(cfg(url), { target: "mac", command: "sleep 100" }, ctl.signal, () => ctl.abort());
  const r = await result;
  s.close();
  assert.ok(calls.some((c) => c.method === "POST" && c.url === "/exec/x2/abort"));
  assert.equal(r.isError, true);
  assert.equal(r.details.status, "cancelled");
  assert.match(r.content[0].text, /cancelled/);
});

test("an abort before the call starts does not call the executor", async () => {
  const ctl = new AbortController();
  ctl.abort();
  const { s, calls, url } = await server(() => [200, {}]);
  const r = await runOn(cfg(url), { target: "mac", command: "true" }, ctl.signal, undefined);
  s.close();
  assert.equal(calls.length, 0);
  assert.equal(r.details.status, "cancelled");
});

test("two calls run at the same time", async () => {
  const gate = [];
  const { s, url } = await server((c) => {
    if (c.method === "POST") return [200, { exec_id: `x${gate.push(1)}` }];
    return gate.length === 2 ? [200, { status: "done", target: c.url, exit_code: 0, duration_ms: 1, output: "ok" }] : [200, { status: "running" }];
  });
  const [a, b] = await Promise.all([
    runOn(cfg(url), { target: "a", command: "true" }),
    runOn(cfg(url), { target: "b", command: "true" }),
  ]);
  s.close();
  assert.notEqual(a.details.target, b.details.target);
  assert.equal(a.isError, undefined);
});
