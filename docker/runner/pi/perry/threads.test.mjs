// Test of the read_thread tool without pi. Run:
// node --test docker/runner/pi/perry/threads.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import { THREAD_PARAMETERS, formatList, formatPage, formatSearch, readThread, readThreadsConfig } from "./threads.ts";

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
  assert.match(text, /any session of this workspace by its id/);
  assert.match(text, /Search .* finds sessions/);
  assert.match(formatList({ threads: [] }), /No thread is related.*any session of this workspace/);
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

const hitAnswer = {
  hits: [
    {
      workspace: { id: "w-2", name: "Fabrum", slug: "fabrum" },
      thread: { id: "t-9", title: "Button work" },
      position: 12,
      role: "assistant",
      timestamp: "2026-12-03T10:00:00.000Z",
      snippet: "...make the corner rounded...",
    },
    {
      workspace: { id: "w-1", name: "Perry", slug: "perry" },
      thread: { id: "t-2" },
      position: 0,
      role: "user",
      snippet: "rounded",
    },
  ],
  notes: [{ workspace: { id: "w-3", name: "Old", slug: "old" }, code: "unsupported", message: "the runner of workspace \"Old\" is too old; that workspace must update" }],
};

test("query mode calls /threads/search with the query, the scope and the limit", async () => {
  const { s, calls, url } = await server(() => [200, hitAnswer]);
  const result = await readThread(cfg(url), { query: '"rounded corner" button', workspace: "fabrum", thread: "t-9", limit: 5 });
  const search = new URL(`http://x${calls[0].url}`);
  assert.equal(search.pathname, "/threads/search");
  assert.equal(search.searchParams.get("query"), '"rounded corner" button');
  assert.equal(search.searchParams.get("workspace"), "fabrum");
  assert.equal(search.searchParams.get("thread"), "t-9");
  assert.equal(search.searchParams.get("limit"), "5");
  // The paging of the read mode does not apply to a search.
  await readThread(cfg(url), { query: "x", before: 4, max_chars_per_item: 10 });
  assert.equal(calls[1].url, "/threads/search?query=x");
  s.close();
  assert.deepEqual(result.details, hitAnswer);
  assert.equal(result.isError, undefined);
});

test("the hits name the workspace, the thread and the position, and the notes say what is missing", () => {
  const text = formatSearch(hitAnswer, "rounded");
  assert.match(text, /2 hits for "rounded", newest first/);
  assert.match(text, /before=<position \+ 1>/);
  assert.match(
    text,
    /- workspace "Fabrum" \(fabrum\), thread "Button work" \(t-9\), position 12, assistant, 2026-12-03T10:00:00.000Z: \.\.\.make the corner rounded\.\.\./,
  );
  assert.match(text, /- workspace "Perry" \(perry\), thread "Untitled" \(t-2\), position 0, user: rounded/);
  assert.match(text, /Not complete:\n- the runner of workspace "Old" is too old; that workspace must update/);
  assert.match(formatSearch({ hits: [] }, "none"), /^No hit for "none"\.$/);
  assert.match(formatSearch({ hits: [], notes: [{ message: "slow" }] }, "none"), /No hit for "none"\.\nNot complete:\n- slow/);
  assert.match(formatSearch({ hits: [hitAnswer.hits[1]] }, "q"), /^1 hit for "q"/);
});

test("a search has to have a query, and a workspace needs one", async () => {
  const { s, calls, url } = await server(() => [200, hitAnswer]);
  for (const params of [{ query: "   " }, { query: "" }, { workspace: "fabrum" }, { workspace: "own", thread: "t-1" }]) {
    const result = await readThread(cfg(url), params);
    assert.equal(result.isError, true, JSON.stringify(params));
    assert.match(result.content[0].text, /query|workspace only works together with query/);
  }
  s.close();
  assert.equal(calls.length, 0, "a bad call does not reach the runner");
});

test("a failure of the search is an error result with the reason", async () => {
  for (const [status, message] of [
    [429, "this session read or searched across workspaces too often (the limit is 30 in one minute)"],
    [403, "user ann cannot view workspace Fabrum"],
    [400, "the query has a double quote that is not closed"],
    [501, "the runner of workspace \"Old\" is too old for this request; that workspace must update"],
  ]) {
    const { s, url } = await server(() => [status, { message }]);
    const result = await readThread(cfg(url), { query: "x" });
    s.close();
    assert.equal(result.isError, true);
    assert.equal(result.content[0].text, `cannot read the thread: ${message}`);
  }
});

test("a page of a linked thread names its workspace", async () => {
  const page = {
    thread: { id: "t-9", title: "Button work", workspace: { id: "w-2", name: "Fabrum", slug: "fabrum" } },
    status: "idle",
    live: false,
    total: 1,
    items: [{ position: 0, id: "a", role: "user", text: "hello" }],
    next_before: null,
  };
  const { s, calls, url } = await server(() => [200, page]);
  const result = await readThread(cfg(url), { thread: "t-9", before: 13, limit: 5 });
  s.close();
  assert.equal(calls[0].url, "/threads/t-9/entries?before=13&limit=5");
  const text = result.content[0].text;
  assert.match(text, /Thread "Button work" \(t-9\) of workspace "Fabrum" \(fabrum\): idle/);
  assert.match(text, /saved transcript/);
  assert.match(text, /\[0\] user: hello/);
  // A running linked thread is read from its file: say that the newest items can be missing.
  const running = formatPage({ ...page, status: "running" });
  assert.match(running, /running a turn now \(read from the saved transcript; the newest items can be missing\)/);
  // A thread of this workspace shows no workspace.
  assert.doesNotMatch(formatPage({ ...page, thread: { id: "t-1", title: "Own" } }), / of workspace /);
});

test("the tool has the three modes and no second tool", () => {
  assert.deepEqual(Object.keys(THREAD_PARAMETERS.properties), [
    "thread",
    "query",
    "workspace",
    "before",
    "limit",
    "max_chars_per_item",
  ]);
  assert.equal(THREAD_PARAMETERS.required, undefined);
});
