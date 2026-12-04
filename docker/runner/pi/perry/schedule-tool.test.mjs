// Test of the perry_schedule part without pi. Run:
// node --test docker/runner/pi/perry/schedule-tool.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import {
  ACTION_TIMEOUT_MS,
  SCHEDULE_ACTIONS,
  SCHEDULE_DESCRIPTION,
  SCHEDULE_PARAMETERS,
  buildArgs,
  formatResult,
  perrySchedule,
  readScheduleToolConfig,
  registerScheduleTool,
} from "./schedule-tool.ts";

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
  assert.ok(readScheduleToolConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readScheduleToolConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
});

test("the wait is 11 minutes", () => {
  assert.equal(ACTION_TIMEOUT_MS, 11 * 60 * 1000);
});

test("the tool text names all actions, the project rule and the privacy rule", () => {
  for (const action of SCHEDULE_ACTIONS) assert.ok(SCHEDULE_DESCRIPTION.includes(action), action);
  assert.match(SCHEDULE_DESCRIPTION, /must have a project/);
  assert.match(SCHEDULE_DESCRIPTION, /private/);
  assert.match(SCHEDULE_DESCRIPTION, /can take minutes/);
  assert.match(SCHEDULE_DESCRIPTION, /cannot be undone/);
  assert.deepEqual(SCHEDULE_PARAMETERS.properties.action.enum, [...SCHEDULE_ACTIONS]);
  assert.deepEqual(SCHEDULE_PARAMETERS.required, ["action"]);
  // The model cannot choose the privacy.
  assert.equal(SCHEDULE_PARAMETERS.properties.private, undefined);
  assert.equal(SCHEDULE_PARAMETERS.additionalProperties, false);
});

test("the arguments drop empty values, and only update keeps a null of model and branch", () => {
  const params = { action: "update", schedule: "x", name: undefined, prompt: null, model: null, branch: null };
  assert.deepEqual(buildArgs("update", params), { schedule: "x", model: null, branch: null });
  assert.deepEqual(buildArgs("create", { action: "create", name: "n", model: null, branch: null }), { name: "n" });
});

test("the call sends the tool, the action and the arguments, and no session id of the sender", async () => {
  const { s, calls, url } = await server(() => [200, { result: { id: "sc-1", name: "Nightly" } }]);
  const result = await perrySchedule(cfg(url), { action: "get", schedule: "sc-1", name: undefined, prompt: null });
  s.close();
  assert.equal(calls[0].method, "POST");
  assert.equal(calls[0].url, "/agent-actions");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(calls[0].body, { tool: "perry_schedule", action: "get", args: { schedule: "sc-1" } });
  assert.equal(result.isError, undefined);
  assert.match(result.content[0].text, /"name": "Nightly"/);
  assert.deepEqual(result.details, { status: "done", action: "get", result: { id: "sc-1", name: "Nightly" } });
});

test("an update sends a null to clear the model", async () => {
  const { s, calls, url } = await server(() => [200, { result: {} }]);
  await perrySchedule(cfg(url), { action: "update", schedule: "sc-1", model: null, enabled: false });
  s.close();
  assert.deepEqual(calls[0].body, {
    tool: "perry_schedule",
    action: "update",
    args: { schedule: "sc-1", model: null, enabled: false },
  });
});

test("each action reaches the server with its own name", async () => {
  const { s, calls, url } = await server(() => [200, { result: {} }]);
  for (const action of SCHEDULE_ACTIONS) await perrySchedule(cfg(url), { action });
  s.close();
  assert.deepEqual(calls.map((c) => c.body.action), [...SCHEDULE_ACTIONS]);
});

test("an unknown action is refused without a call", async () => {
  const { s, calls, url } = await server(() => [200, { result: {} }]);
  const result = await perrySchedule(cfg(url), { action: "format_disk" });
  s.close();
  assert.equal(result.isError, true);
  assert.equal(calls.length, 0);
  assert.match(result.content[0].text, /action must be one of/);
});

test("the list and the runs are short text", () => {
  const text = formatResult("list", {
    items: [
      { id: "sc-1", name: "Nightly", cron: "0 3 * * *", timezone: "UTC", enabled: true, next_run_at: "2026-12-05T03:00:00Z" },
      { id: "sc-2", name: "Weekly\nreport", cron: "0 9 * * 1", timezone: "UTC", enabled: false, private: true },
    ],
  });
  assert.match(text, /^2 schedules:/);
  assert.match(text, /- sc-1: "Nightly" \(0 3 \* \* \* UTC, enabled, next 2026-12-05T03:00:00Z\)/);
  assert.match(text, /- sc-2: "Weekly report" \(0 9 \* \* 1 UTC, disabled, private\)/);
  assert.equal(formatResult("list", { items: [] }), "No schedules.");
  const runs = formatResult("runs", {
    items: [
      { id: "r-1", planned_at: "2026-12-04T03:00:00Z", outcome: "started", session_id: "s-9" },
      { id: "r-2", planned_at: "2026-12-03T03:00:00Z" },
    ],
  });
  assert.match(runs, /^2 runs:/);
  assert.match(runs, /- r-1: planned 2026-12-04T03:00:00Z \(started, session s-9\)/);
  assert.match(runs, /- r-2: planned 2026-12-03T03:00:00Z \(open\)/);
  assert.equal(formatResult("runs", { items: [] }), "No runs.");
});

test("server errors are tool errors with a clear text", async () => {
  const cases = [
    [403, "denied", /The person said no\. Nothing changed/],
    [408, "confirm_timeout", /did not answer in time\. Nothing changed/],
    [409, "cancelled", /turn ended before the person answered/],
    [403, "forbidden", /^Not allowed: /],
    [404, "not_found", /^not_found: /],
    [409, "conflict", /^conflict: /],
    [501, "unsupported", /Update the server/],
  ];
  for (const [status, code, pattern] of cases) {
    const { s, url } = await server(() => [status, { code, message: "m" }]);
    const result = await perrySchedule(cfg(url), { action: "delete", schedule: "sc-1" });
    s.close();
    assert.equal(result.isError, true, code);
    assert.match(result.content[0].text, pattern, code);
  }
});

test("a call to a dead loopback fails with a text", async () => {
  const result = await perrySchedule(cfg("http://127.0.0.1:1"), { action: "list" });
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /The call failed/);
});

test("a call without an answer ends at the configured timeout", async () => {
  // A short timeout in the config shows the path. The real value is checked above.
  const { s, url } = await server(() => [null, null]);
  const started = Date.now();
  const result = await perrySchedule(cfg(url, { timeoutMs: 100 }), { action: "run", schedule: "sc-1" });
  s.closeAllConnections();
  s.close();
  assert.ok(Date.now() - started >= 90);
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /did not answer in 11 minutes/);
});

test("the abort signal of the agent ends the wait", async () => {
  const { s, url } = await server(() => [null, null]);
  const controller = new AbortController();
  const pending = perrySchedule(cfg(url), { action: "run", schedule: "sc-1" }, controller.signal);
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
  registerScheduleTool({ registerTool: (t) => tools.push(t) });
  assert.equal(tools.length, 0);
  Object.assign(process.env, { PERRY_DELEGATE_URL: "http://x", PERRY_DELEGATE_TOKEN: "t" });
  registerScheduleTool({ registerTool: (t) => tools.push(t) });
  for (const k of ["PERRY_DELEGATE_URL", "PERRY_DELEGATE_TOKEN"]) {
    if (saved[k] === undefined) delete process.env[k];
    else process.env[k] = saved[k];
  }
  assert.equal(tools.length, 1);
  assert.equal(tools[0].name, "perry_schedule");
  assert.equal(tools[0].description, SCHEDULE_DESCRIPTION);
  assert.equal(typeof tools[0].execute, "function");
});
