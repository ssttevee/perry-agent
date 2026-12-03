// Test of the perry_update tool without pi. Run:
// node --test docker/runner/pi/perry/update.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import { PERRY_UPDATE_PARAMETERS, formatStarted, perryUpdate, readUpdateConfig, registerUpdate } from "./update.ts";

function server(status, json) {
  return new Promise((resolve) => {
    const calls = [];
    const s = http.createServer((req, res) => {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        calls.push({ method: req.method, url: req.url, auth: req.headers.authorization, body });
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify(json));
      });
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

test("the config needs the loopback", () => {
  assert.ok(readUpdateConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readUpdateConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
});

test("the call posts the tag and tells the agent to end the turn", async () => {
  const { s, calls, url } = await server(200, { update_id: "u-1" });
  const result = await perryUpdate({ baseUrl: url, token: "tok" }, { tag: " dev-1 " });
  s.close();
  assert.equal(calls[0].method, "POST");
  assert.equal(calls[0].url, "/update");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(JSON.parse(calls[0].body), { tag: "dev-1" });
  assert.equal(result.isError, undefined);
  assert.equal(result.details.update_id, "u-1");
  assert.match(result.content[0].text, /End your turn now/);
  assert.match(result.content[0].text, /u-1/);
  assert.match(formatStarted("x", "t"), /\[Perry\]/);
});

test("a full image name is posted in the same field", async () => {
  const { s, calls, url } = await server(200, { update_id: "u-2" });
  const name = "ghcr.io/example/perry-server:dev1";
  const result = await perryUpdate({ baseUrl: url, token: "tok" }, { tag: name });
  s.close();
  assert.deepEqual(JSON.parse(calls[0].body), { tag: name });
  assert.equal(result.details.tag, name);
});

test("the tool says that it takes a tag or an image name", () => {
  assert.match(PERRY_UPDATE_PARAMETERS.properties.tag.description, /full server image name/);
});

test("a session of a user who is not an admin gets a clear error", async () => {
  const { s, url } = await server(403, { code: "server_error", message: "forbidden: only admins" });
  const result = await perryUpdate({ baseUrl: url, token: "tok" }, { tag: "t" });
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /instance admin/);
});

test("a second update gets the conflict text", async () => {
  const { s, url } = await server(409, { message: "conflict: another update is running" });
  const result = await perryUpdate({ baseUrl: url, token: "tok" }, { tag: "t" });
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /Another update runs already/);
});

test("a missing tag and a network error are errors", async () => {
  const empty = await perryUpdate({ baseUrl: "http://127.0.0.1:1", token: "t" }, {});
  assert.equal(empty.isError, true);
  assert.match(empty.content[0].text, /tag is required/);
  const down = await perryUpdate({ baseUrl: "http://127.0.0.1:1", token: "t" }, { tag: "t" });
  assert.equal(down.isError, true);
  assert.match(down.content[0].text, /did not start/);
});

test("the tool is registered only with the loopback", () => {
  const tools = [];
  const pi = { registerTool: (t) => tools.push(t) };
  const saved = { ...process.env };
  delete process.env.PERRY_DELEGATE_URL;
  delete process.env.PERRY_DELEGATE_TOKEN;
  registerUpdate(pi);
  assert.equal(tools.length, 0);
  process.env.PERRY_DELEGATE_URL = "http://127.0.0.1:1";
  process.env.PERRY_DELEGATE_TOKEN = "t";
  registerUpdate(pi);
  Object.assign(process.env, saved);
  assert.equal(tools.length, 1);
  assert.equal(tools[0].name, "perry_update");
  assert.deepEqual(tools[0].parameters.required, ["tag"]);
});
