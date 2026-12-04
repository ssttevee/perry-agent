// Test of the read_thread tool without pi. Run:
// node --test docker/runner/pi/perry/threads.test.mjs
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import { THREAD_PARAMETERS, formatFiles, formatList, formatPage, formatSearch, readThread, readThreadsConfig } from "./threads.ts";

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

test("the tool has the four modes and no second tool", () => {
  assert.deepEqual(Object.keys(THREAD_PARAMETERS.properties), [
    "thread",
    "query",
    "workspace",
    "path",
    "project",
    "offset",
    "before",
    "limit",
    "max_chars_per_item",
  ]);
  assert.equal(THREAD_PARAMETERS.required, undefined);
});

const source = {
  workspace: { id: "w-2", name: "Fabrum", slug: "fabrum" },
  source: { kind: "worktree", thread: { id: "t-9", title: "Button work" } },
};

test("files mode calls /threads/files, keeps an empty path and passes the selectors", async () => {
  const { s, calls, url } = await server(() => [200, { kind: "dir", path: "", entries: [], ...source }]);
  await readThread(cfg(url), { thread: "t-9", path: "" });
  await readThread(cfg(url), { project: "My App", workspace: "fabrum", path: "src/a b.rs", offset: 11, limit: 5 });
  await readThread(cfg(url), { thread: "t-9", path: ".", query: "two words", limit: 9 });
  // before and max_chars_per_item belong to the transcript read: they are not sent.
  await readThread(cfg(url), { thread: "t-9", path: "x", before: 3, max_chars_per_item: 9 });
  s.close();
  assert.equal(calls[0].url, "/threads/files?thread=t-9&path=");
  assert.equal(calls[1].url, "/threads/files?project=My+App&workspace=fabrum&path=src%2Fa+b.rs&offset=11&limit=5");
  assert.equal(calls[2].url, "/threads/files?thread=t-9&path=.&query=two+words&limit=9");
  assert.equal(calls[3].url, "/threads/files?thread=t-9&path=x");
});

test("bad file calls fail before the runner, and the other modes are not changed", async () => {
  const { s, calls, url } = await server(() => [200, { threads: [] }]);
  for (const params of [
    { path: "a" },
    { project: "p" },
    { thread: "t", project: "p", path: "" },
    { thread: "t", path: "", workspace: "own" },
    { thread: "t", path: "a", query: "x", offset: 2 },
    { thread: "t", offset: 2 },
    { path: "a", query: "  " },
  ]) {
    const result = await readThread(cfg(url), params);
    assert.equal(result.isError, true, JSON.stringify(params));
  }
  assert.equal(calls.length, 0);
  // Without path, the modes work as before.
  await readThread(cfg(url), {});
  await readThread(cfg(url), { thread: "t-1", limit: 2 });
  await readThread(cfg(url), { query: "x", workspace: "own" });
  s.close();
  assert.deepEqual(
    calls.map((c) => c.url),
    ["/threads", "/threads/t-1/entries?limit=2", "/threads/search?query=x&workspace=own"],
  );
});

test("a directory, a file page, a binary file and a search are shown for the model", () => {
  const dir = formatFiles({
    kind: "dir",
    path: "src",
    total_entries: 3,
    truncated: true,
    entries: [
      { name: "a.rs", kind: "file", size: 12 },
      { name: "util", kind: "dir" },
      { name: "cur", kind: "link" },
    ],
    ...source,
  });
  assert.match(dir, /^Directory "src" of the worktree of thread "Button work" \(t-9\) in workspace "Fabrum" \(fabrum\): 3 entries\./);
  assert.match(dir, /- a\.rs \(12 bytes\)\n- util\/\n- cur@/);
  assert.match(dir, /Only the first 3 entries/);
  const file = formatFiles({
    kind: "file",
    path: "src/a.rs",
    offset: 10,
    lines: ["fn a() {}", "fn b() {}"],
    total_lines: 50,
    next_offset: 12,
    ...source,
  });
  assert.match(file, /10: fn a\(\) \{\}\n11: fn b\(\) \{\}/);
  assert.match(file, /50 lines in total/);
  assert.match(file, /thread=t-9, path="src\/a\.rs" and offset=12/);
  assert.match(formatFiles({ kind: "file", path: "a", offset: 90, lines: [], total_lines: 5, ...source }), /No line from line 90/);
  const checkout = { workspace: source.workspace, source: { kind: "checkout", project: { id: "p-1", name: "App" } } };
  assert.match(formatFiles({ kind: "binary", path: "a.png", size: 99, ...checkout }), /main checkout of project "App".*binary file \(99 bytes\)/);
  const found = formatFiles({
    kind: "search",
    path: "",
    hits: [{ path: "src/a.rs", line: 4, text: "needle here" }],
    incomplete: true,
    limit_reached: true,
    skipped_large: 2,
    ...checkout,
  });
  assert.match(found, /^1 hit in the files under the root of the main checkout of project "App"/);
  assert.match(found, /- src\/a\.rs:4: needle here/);
  assert.match(found, /time limit/);
  assert.match(found, /more hits/);
  assert.match(found, /2 file\(s\) over 1 MiB/);
  assert.match(formatFiles({ kind: "search", path: "src", hits: [], ...checkout }), /^No hit in the files under "src"/);
});

test("a failure of a file read is an error result with the reason", async () => {
  for (const [status, message] of [
    [409, "no_worktree: this thread has no worktree"],
    [400, "the path leads outside the root"],
    [403, "user ann cannot view workspace Fabrum"],
    [501, 'the runner of workspace "Old" is too old for this request; that workspace must update'],
  ]) {
    const { s, url } = await server(() => [status, { message }]);
    const result = await readThread(cfg(url), { thread: "t", path: "" });
    s.close();
    assert.equal(result.isError, true);
    assert.equal(result.content[0].text, `cannot read the thread: ${message}`);
  }
});
