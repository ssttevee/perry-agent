// Test of the perry_config part without pi. Run:
// node --test docker/runner/pi/perry/config-tool.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import {
  AREAS,
  DESCRIPTION,
  PARAMETERS,
  WAIT_MS,
  actionArgs,
  actionKey,
  perryConfig,
  readConfigToolConfig,
  registerConfigTool,
} from "./config-tool.ts";

function server(handler) {
  return new Promise((resolve) => {
    const calls = [];
    const s = http.createServer((req, res) => {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const call = { method: req.method, url: req.url, auth: req.headers.authorization, body: body ? JSON.parse(body) : null };
        calls.push(call);
        handler(call, res);
      });
    });
    s.listen(0, "127.0.0.1", () => resolve({ s, calls, url: `http://127.0.0.1:${s.address().port}` }));
  });
}

const reply = (status, json) => (_call, res) => {
  res.writeHead(status, { "content-type": "application/json" });
  res.end(JSON.stringify(json));
};

const cfg = (url) => ({ baseUrl: url, token: "tok" });

test("the config needs the loopback", () => {
  assert.ok(readConfigToolConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readConfigToolConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
});

test("the wait is at least the 11 minutes of the route", () => {
  assert.ok(WAIT_MS >= 11 * 60 * 1000);
});

test("the key joins scope, area and action, and bad combinations fail", () => {
  assert.deepEqual(actionKey({ scope: "workspace", area: "env", action: "set" }), { key: "workspace.env.set" });
  assert.deepEqual(actionKey({ scope: "instance", area: "files", action: "list" }), { key: "instance.files.list" });
  assert.match(actionKey({ scope: "instance", area: "projects", action: "list" }).error, /no instance scope/);
  assert.match(actionKey({ scope: "workspace", area: "env", action: "read" }).error, /actions: get, set, unset/);
  assert.match(actionKey({ scope: "workspace", area: "nope", action: "x" }).error, /area must be one of/);
  assert.match(actionKey({ scope: "global", area: "env", action: "get" }).error, /scope must be/);
  // A secret value cannot be read.
  assert.ok(!AREAS.secrets.actions.includes("get"));
  assert.ok(!AREAS.secrets.actions.includes("read"));
});

test("the arguments keep the known fields only", () => {
  assert.deepEqual(
    actionArgs({ scope: "workspace", area: "env", action: "set", name: "A", value: "1", session_id: "x", confirmed: true }),
    { name: "A", value: "1" },
  );
  // A value that is `null` is kept: it removes a pi setting.
  assert.deepEqual(actionArgs({ key: "theme", value: null }), { key: "theme", value: null });
});

test("the schema requires scope, area and action and has no extra field", () => {
  assert.deepEqual(PARAMETERS.required, ["scope", "area", "action"]);
  assert.equal(PARAMETERS.additionalProperties, false);
  assert.ok(!("session" in PARAMETERS.properties));
  assert.ok(!("confirmed" in PARAMETERS.properties));
});

test("the tool text says which actions need a confirmation, the wait and the transcript", () => {
  assert.match(DESCRIPTION, /needs a confirmation/);
  assert.match(DESCRIPTION, /can take minutes/);
  assert.match(DESCRIPTION, /stays in the transcript/);
  assert.match(DESCRIPTION, /never read back/);
  assert.match(DESCRIPTION, /private session/);
});

test("a call posts the key and the arguments with the token and shows the result", async () => {
  const { s, calls, url } = await server(reply(200, { result: { files: [{ path: "AGENTS.md", revision: 3 }] } }));
  const out = await perryConfig(cfg(url), { scope: "workspace", area: "files", action: "list" });
  s.close();
  assert.equal(calls[0].method, "POST");
  assert.equal(calls[0].url, "/agent-actions");
  assert.equal(calls[0].auth, "Bearer tok");
  assert.deepEqual(calls[0].body, { tool: "perry_config", action: "workspace.files.list", args: {} });
  assert.ok(!out.isError);
  assert.match(out.content[0].text, /AGENTS\.md/);
  assert.deepEqual(out.details, { files: [{ path: "AGENTS.md", revision: 3 }] });
});

test("the body has no session and no confirmation field", async () => {
  const { s, calls, url } = await server(reply(200, { result: {} }));
  await perryConfig(cfg(url), { scope: "workspace", area: "secrets", action: "set", name: "provider.x", value: "v", session_id: "s", confirmed: true });
  s.close();
  assert.deepEqual(Object.keys(calls[0].body).sort(), ["action", "args", "tool"]);
  assert.deepEqual(calls[0].body.args, { name: "provider.x", value: "v" });
});

test("an error of the server shows its message, and denied says that nothing changed", async () => {
  const { s, url } = await server(reply(403, { code: "denied", message: "the user said no. Nothing changed." }));
  const out = await perryConfig(cfg(url), { scope: "workspace", area: "env", action: "unset", name: "A" });
  s.close();
  assert.equal(out.isError, true);
  assert.match(out.content[0].text, /perry_config failed: .*said no/);
  assert.match(out.content[0].text, /Nothing changed/);
});

test("a conflict and a timeout code have a hint", async () => {
  const a = await server(reply(409, { code: "conflict", message: "the target changed after the plan." }));
  const out = await perryConfig(cfg(a.url), { scope: "workspace", area: "files", action: "delete", path: "x.md" });
  a.s.close();
  assert.match(out.content[0].text, /Read it again/);
  const b = await server(reply(408, { code: "confirm_timeout", message: "the user did not answer in time. Nothing changed." }));
  const out2 = await perryConfig(cfg(b.url), { scope: "workspace", area: "files", action: "delete", path: "x.md" });
  b.s.close();
  assert.match(out2.content[0].text, /did not answer/);
});

test("a bad combination does not call the server", async () => {
  const { s, calls, url } = await server(reply(200, { result: {} }));
  const out = await perryConfig(cfg(url), { scope: "instance", area: "links", action: "list" });
  s.close();
  assert.equal(out.isError, true);
  assert.equal(calls.length, 0);
});

test("a slow answer is waited for (no 30 second limit, no headers timeout of the client)", async () => {
  const { s, url } = await server((_call, res) => {
    setTimeout(() => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ result: { done: true } }));
    }, 300);
  });
  const out = await perryConfig(cfg(url), { scope: "workspace", area: "env", action: "get" });
  s.close();
  assert.ok(!out.isError);
  assert.deepEqual(out.details, { done: true });
});

test("the timer ends a call that gets no answer", async () => {
  const { s, url } = await server(() => {});
  const out = await perryConfig(cfg(url), { scope: "workspace", area: "env", action: "get" }, undefined, { timeoutMs: 100 });
  s.closeAllConnections();
  s.close();
  assert.equal(out.isError, true);
  assert.match(out.content[0].text, /did not answer in time/);
});

test("a cancel ends the call", async () => {
  const { s, url } = await server(() => {});
  const controller = new AbortController();
  const pending = perryConfig(cfg(url), { scope: "workspace", area: "env", action: "get" }, controller.signal);
  setTimeout(() => controller.abort(), 50);
  const out = await pending;
  s.closeAllConnections();
  s.close();
  assert.equal(out.isError, true);
  assert.match(out.content[0].text, /cancelled/);
  const early = await perryConfig(cfg(url), { scope: "workspace", area: "env", action: "get" }, AbortSignal.abort());
  assert.match(early.content[0].text, /cancelled/);
});

test("a long answer is cut", async () => {
  const { s, url } = await server(reply(200, { result: { content: "x".repeat(100_000) } }));
  const out = await perryConfig(cfg(url), { scope: "workspace", area: "files", action: "read", path: "big.md" });
  s.close();
  assert.match(out.content[0].text, /the answer is cut at 60000 characters/);
  assert.equal(out.details.content.length, 100_000);
});

test("register adds the tool only with the loopback", () => {
  const tools = [];
  const pi = { registerTool: (t) => tools.push(t) };
  const saved = { url: process.env.PERRY_DELEGATE_URL, token: process.env.PERRY_DELEGATE_TOKEN };
  delete process.env.PERRY_DELEGATE_URL;
  delete process.env.PERRY_DELEGATE_TOKEN;
  registerConfigTool(pi);
  assert.equal(tools.length, 0);
  process.env.PERRY_DELEGATE_URL = "http://127.0.0.1:1";
  process.env.PERRY_DELEGATE_TOKEN = "t";
  registerConfigTool(pi);
  assert.equal(tools.length, 1);
  assert.equal(tools[0].name, "perry_config");
  assert.equal(tools[0].parameters, PARAMETERS);
  for (const [name, value] of [["PERRY_DELEGATE_URL", saved.url], ["PERRY_DELEGATE_TOKEN", saved.token]]) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});

test("the discovery providers are an area with list, set, delete and refresh, in both scopes", () => {
  assert.deepEqual(AREAS.discovery_providers.actions, ["list", "set", "delete", "refresh"]);
  assert.equal(AREAS.discovery_providers.instance, true);
  assert.deepEqual(actionKey({ scope: "workspace", area: "discovery_providers", action: "refresh" }), {
    key: "workspace.discovery_providers.refresh",
  });
  assert.deepEqual(actionKey({ scope: "instance", area: "discovery_providers", action: "set" }), {
    key: "instance.discovery_providers.set",
  });
  assert.match(actionKey({ scope: "workspace", area: "discovery_providers", action: "discover" }).error, /actions: list, set, delete, refresh/);
  assert.ok(PARAMETERS.properties.area.enum.includes("discovery_providers"));
  assert.ok(PARAMETERS.properties.action.enum.includes("refresh"));
});

test("the tool text shows how to add an OpenAI-compatible endpoint with discovery in one call", () => {
  assert.match(DESCRIPTION, /discovery_providers: list, set/);
  assert.match(DESCRIPTION, /openai-completions/);
  assert.match(DESCRIPTION, /baseUrl/);
  assert.match(DESCRIPTION, /never into the file/);
});

test("a discovery set posts the entry and the key to the server only", async () => {
  const { s, calls, url } = await server(reply(200, { result: { key_secret: "provider.lab" } }));
  const provider = { baseUrl: "https://example.org/v1", api: "openai-completions" };
  const out = await perryConfig(cfg(url), {
    scope: "workspace",
    area: "discovery_providers",
    action: "set",
    id: "lab",
    provider,
    api_key: "sk-synthetic",
  });
  s.close();
  assert.deepEqual(calls[0].body, {
    tool: "perry_config",
    action: "workspace.discovery_providers.set",
    args: { id: "lab", provider, api_key: "sk-synthetic" },
  });
  assert.ok(!out.isError);
  assert.ok(!out.content[0].text.includes("sk-synthetic"));
});

test("ssh_keys and dotfiles are areas, and the scope user is for ssh_keys only (WI-168)", () => {
  assert.deepEqual(AREAS.ssh_keys.actions, ["list", "generate", "delete"]);
  assert.deepEqual(AREAS.dotfiles.actions, ["list", "read", "write", "delete"]);
  assert.deepEqual(actionKey({ scope: "user", area: "ssh_keys", action: "generate" }), { key: "user.ssh_keys.generate" });
  assert.deepEqual(actionKey({ scope: "workspace", area: "ssh_keys", action: "list" }), { key: "workspace.ssh_keys.list" });
  assert.deepEqual(actionKey({ scope: "instance", area: "dotfiles", action: "write" }), { key: "instance.dotfiles.write" });
  assert.match(actionKey({ scope: "user", area: "dotfiles", action: "list" }).error, /ssh_keys only/);
  assert.match(actionKey({ scope: "user", area: "files", action: "list" }).error, /ssh_keys only/);
  assert.match(actionKey({ scope: "global", area: "ssh_keys", action: "list" }).error, /workspace, instance or user/);
  assert.deepEqual(PARAMETERS.properties.scope.enum, ["workspace", "instance", "user"]);
});

test("a private key and a passphrase have no action and no argument (WI-168)", () => {
  // No import action, and no passphrase or private key field in the schema.
  assert.ok(!AREAS.ssh_keys.actions.includes("import"));
  assert.match(actionKey({ scope: "workspace", area: "ssh_keys", action: "import" }).error, /actions: list, generate, delete/);
  assert.ok(!("passphrase" in PARAMETERS.properties));
  assert.ok(!("private_key" in PARAMETERS.properties));
  // The extension does not forward them if the model sends them anyway.
  assert.deepEqual(
    actionArgs({ scope: "user", area: "ssh_keys", action: "generate", name: "k", passphrase: "p", private_key: "x" }),
    { name: "k" },
  );
  assert.match(DESCRIPTION, /never go through this tool/);
});

test("the tool text names the dotfile rules and the user scope (WI-168)", () => {
  assert.match(DESCRIPTION, /- ssh_keys: list, generate \(name\), delete \(name\)/);
  assert.match(DESCRIPTION, /- dotfiles: list, read \(path\), write \(path, content\), delete \(path\)/);
  assert.match(DESCRIPTION, /private session of that user/);
  assert.match(DESCRIPTION, /\.npmrc/);
});

test("a dotfile call goes to the server with its key and fields (WI-168)", async () => {
  const { s, calls, url } = await server(reply(200, { result: { files: [] } }));
  const out = await perryConfig(cfg(url), { scope: "workspace", area: "dotfiles", action: "write", path: ".gitconfig", content: "x\n", session_id: "s" });
  s.close();
  assert.ok(!out.isError);
  assert.equal(calls[0].body.tool, "perry_config");
  assert.equal(calls[0].body.action, "workspace.dotfiles.write");
  assert.deepEqual(calls[0].body.args, { path: ".gitconfig", content: "x\n" });
});
