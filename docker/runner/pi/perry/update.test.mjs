// Test of the perry_update tool without pi. Run:
// node --test docker/runner/pi/perry/update.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import {
  PERRY_LOAD_IMAGES_PARAMETERS,
  PERRY_UPDATE_PARAMETERS,
  formatLoaded,
  formatStarted,
  perryLoadImages,
  perryUpdate,
  readUpdateConfig,
  registerUpdate,
} from "./update.ts";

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
  assert.deepEqual(tools.map((t) => t.name), ["perry_update", "perry_load_images"]);
  assert.deepEqual(tools[0].parameters.required, ["tag"]);
  assert.deepEqual(tools[1].parameters.required, ["images"]);
  assert.equal(tools[1].parameters, PERRY_LOAD_IMAGES_PARAMETERS);
});

test("the load posts the image names and tells the agent to call the update", async () => {
  const images = [
    { name: "perry-server:dev-1", id: "sha256:aa" },
    { name: "perry-workspace:dev-1", id: "sha256:bb" },
  ];
  const { s, calls, url } = await server(200, { images });
  const result = await perryLoadImages({ baseUrl: url, token: "tok" }, { images: [" perry-server:dev-1 ", "perry-workspace:dev-1"] });
  s.close();
  assert.equal(calls[0].method, "POST");
  assert.equal(calls[0].url, "/load-images");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(JSON.parse(calls[0].body), { images: ["perry-server:dev-1", "perry-workspace:dev-1"] });
  assert.equal(result.isError, undefined);
  assert.deepEqual(result.details.images, images);
  assert.match(result.content[0].text, /perry_update with the tag "perry-server:dev-1"/);
  assert.match(formatLoaded([{ name: "perry-executor:t", id: "x" }]), /load the image perry-server too/);
});

test("the load maps the status codes to clear errors", async () => {
  const cases = [
    [403, /instance admin/],
    [404, /not in the Docker of this workspace/],
    [507, /no space/],
    [502, /did not finish: boom/],
  ];
  for (const [status, pattern] of cases) {
    const { s, url } = await server(status, { message: "boom" });
    const result = await perryLoadImages({ baseUrl: url, token: "t" }, { images: ["a"] });
    s.close();
    assert.equal(result.isError, true, String(status));
    assert.match(result.content[0].text, pattern);
  }
});

test("the load needs a list of names, and reports a down server", async () => {
  for (const params of [{}, { images: [] }, { images: [" "] }, { images: "a" }]) {
    const result = await perryLoadImages({ baseUrl: "http://127.0.0.1:1", token: "t" }, params);
    assert.equal(result.isError, true);
    assert.match(result.content[0].text, /images is required/);
  }
  const down = await perryLoadImages({ baseUrl: "http://127.0.0.1:1", token: "t" }, { images: ["a"] });
  assert.equal(down.isError, true);
  assert.match(down.content[0].text, /did not finish/);
});

test("a call that waits too long stops with a clear error", async () => {
  const s = http.createServer(() => {});
  await new Promise((resolve) => s.listen(0, "127.0.0.1", resolve));
  const url = `http://127.0.0.1:${s.address().port}`;
  const result = await perryLoadImages({ baseUrl: url, token: "t" }, { images: ["a"] }, undefined, 50);
  s.closeAllConnections();
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /did not answer in time/);
});
