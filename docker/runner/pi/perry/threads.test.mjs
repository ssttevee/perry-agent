// Test of the read_thread tool without pi. Run:
// node --test docker/runner/pi/perry/threads.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import { formatList, formatPage, readThread, readThreadsConfig } from "./threads.ts";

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

const cfg = (url) => ({ baseUrl: url, token: "tok" });

test("the config needs the loopback", () => {
  assert.ok(readThreadsConfig({ PERRY_DELEGATE_URL: "http://x/", PERRY_DELEGATE_TOKEN: "t" }));
  assert.equal(readThreadsConfig({ PERRY_DELEGATE_URL: "http://x" }), null);
});

test("list mode calls /threads and names the relations", async () => {
  const answer = {
    threads: [
      { id: "p-1", title: "Main", kind: "main", status: "idle", relation: "parent", archived: false },
      { id: "l-1", title: "Linked", kind: "side_chat", status: "stopped", relation: "linked", archived: true },
      { id: "lp-1", title: "Its parent", kind: "main", status: "idle", relation: "linked_parent", archived: false },
    ],
  };
  const { s, calls, url } = await server(() => [200, answer]);
  const result = await readThread(cfg(url), {});
  s.close();
  assert.equal(calls[0].url, "/threads");
  assert.equal(calls[0].auth, "Bearer tok");
  const text = result.content[0].text;
  assert.match(text, /p-1: "Main" \(parent, main, idle\)/);
  assert.match(text, /l-1: "Linked" \(linked by the user, side_chat, stopped, archived\)/);
  assert.match(text, /lp-1: .*parent of a linked side chat/);
  assert.match(formatList({ threads: [] }), /No other thread/);
});

test("read mode passes the thread and the paging, and the page has the thread", async () => {
  const page = {
    thread: { id: "t-1", title: "A thread" },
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
  const result = await readThread(cfg(url), { thread: "t-1", before: 7, limit: 2, max_chars_per_item: 50 });
  assert.equal(calls[0].url, "/threads/t-1/entries?before=7&limit=2&max_chars_per_item=50");
  const text = result.content[0].text;
  assert.match(text, /Thread "A thread" \(t-1\): running a turn now/);
  assert.match(text, /\[6\] assistant: done/);
  assert.match(text, /\[5\] tool_result bash: ok/);
  assert.match(text, /thread=t-1 and before=5/);
  assert.deepEqual(result.details, page);
  // The parent word is encoded as a path part and not changed.
  await readThread(cfg(url), { thread: "parent" });
  assert.equal(calls[1].url, "/threads/parent/entries");
  // A thread id is never a path: slashes are encoded.
  await readThread(cfg(url), { thread: "../x" });
  assert.equal(calls[2].url, "/threads/..%2Fx/entries");
  s.close();
});

test("a thread outside the set is an error result with the reason", async () => {
  const { s, url } = await server(() => [403, { message: "this session cannot read that thread" }]);
  const result = await readThread(cfg(url), { thread: "other" });
  s.close();
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, /cannot read that thread/);
});

test("a dead runner is an error result, and a stopped thread is named", async () => {
  const result = await readThread(cfg("http://127.0.0.1:1"), {});
  assert.equal(result.isError, true);
  const text = formatPage({ status: "idle", live: false, total: 0, items: [], next_before: null, no_transcript: true });
  assert.match(text, /saved transcript/);
  assert.match(text, /no transcript yet/);
});
