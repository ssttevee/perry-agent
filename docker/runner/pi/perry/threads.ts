// Perry pi extension, part 4: the `read_thread` tool (design-v5 section 7.2, WI-072; design-v9
// section 9, WI-146).
//
// One tool for all Perry sessions, with four modes:
//
// - No `thread` and no `query`: list the threads that are related to this session.
// - `thread` (an id, or "parent"): read one thread. Any session of this workspace can be read,
//   and a thread of a linked workspace too (WI-151, WI-146): the server checks the right of
//   the user at each read. A related thread (list mode) is read by the runner from its live
//   process, without a new check (design-v9 section 9.6).
// - `query`: search the transcripts of this workspace and of the linked workspaces (`workspace`
//   limits it to one, `thread` to one thread). The answer has hits, with positions that the
//   read mode accepts.
// - `path` (WI-154, design-v9 section 12.1): read a file or list a directory in the worktree of
//   a thread (`thread`) or in the main checkout of a project (`project`), in this workspace or
//   in a linked workspace. With `query` too, search the files under `path`. Read only. The
//   server names the root: the model gives only the relative path.
//
// The model cannot choose the user. The server decides from the user of the last prompt.
//
// The code uses only syntax that Node can run without a build step, and no import.

type Env = Record<string, string | undefined>;

export interface ThreadsConfig {
  baseUrl: string;
  token: string;
}

export const THREAD_PARAMETERS = {
  type: "object",
  properties: {
    thread: {
      type: "string",
      description:
        'The id of the thread to read, or "parent" for the thread that this one belongs to. ' +
        "With query: search only this thread. Leave it out (and query too) to list the related threads.",
    },
    query: {
      type: "string",
      description:
        "Search instead of read. Words (each must be in the item; no case, no accents) or a phrase in double quotes. " +
        "Searches your workspace and the linked workspaces, user and assistant messages, tool calls and tool results. " +
        "No regular expressions.",
    },
    workspace: {
      type: "string",
      description:
        'With query: search only this workspace (an id, a slug, a name, or "own"). The default is all. ' +
        "With project: the workspace that has the project (to tell two projects of the same name apart).",
    },
    path: {
      type: "string",
      description:
        "Read files instead of transcripts. A path relative to the root: the worktree of `thread`, or the main " +
        'checkout of `project`. "" or "." is the root. A directory gives a list, a file gives its lines. ' +
        "With query: search the files under this path. No .. and no absolute path. Read only.",
    },
    project: {
      type: "string",
      description:
        "With path: read the main checkout of this project (an id, or a name; add workspace if the name is not unique). " +
        "Use it instead of thread.",
    },
    offset: {
      type: "integer",
      minimum: 1,
      description: "With path (a file): the first line to read. The default is 1. Use next_offset of the last answer.",
    },
    before: {
      type: "integer",
      minimum: 0,
      description:
        "Return items with a position lower than this one. Use `next_before` of the last answer, " +
        "or the position of a hit plus one to read around it. Not for query.",
    },
    limit: {
      type: "integer",
      minimum: 1,
      maximum: 100,
      description:
        "How many items. The default is 20. With query: how many hits (the default is 20, at most 50). " +
        "With path: how many lines of a file (the default is 400, at most 2000), or how many hits of a file search " +
        "(the default is 50, at most 200).",
    },
    max_chars_per_item: {
      type: "integer",
      minimum: 1,
      maximum: 20000,
      description: "Cut each item after this many characters. The default is 2000. Not for query.",
    },
  },
  additionalProperties: false,
} as const;

/** Read the settings from the environment. `null` means: no runner loopback. */
export function readThreadsConfig(env: Env): ThreadsConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

async function get(config: ThreadsConfig, path: string, signal?: AbortSignal): Promise<any> {
  const response = await fetch(`${config.baseUrl}${path}`, {
    headers: { authorization: `Bearer ${config.token}` },
    signal,
  });
  const text = await response.text();
  let json: any = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    // Keep the raw text for the error message.
  }
  if (!response.ok) throw new Error(json?.message ?? (text || response.statusText));
  return json;
}

function oneLine(value: unknown): string {
  return String(value ?? "Untitled").replace(/\s+/g, " ").slice(0, 120);
}

const RELATIONS: Record<string, string> = {
  parent: "parent",
  ancestor: "ancestor",
  child: "child",
  linked: "linked by the user",
  linked_parent: "parent of a linked side chat",
};

/** The text of the list for the model. */
export function formatList(answer: any): string {
  const threads: any[] = Array.isArray(answer?.threads) ? answer.threads : [];
  const hint =
    "You can read any session of this workspace by its id (read_thread with thread=<id>). " +
    "Search (read_thread with query=...) finds sessions.";
  if (threads.length === 0) return `No thread is related to this session. ${hint}`;
  const lines = [`Threads related to this session (${hint}):`];
  for (const t of threads) {
    const parts = [RELATIONS[t.relation] ?? t.relation, t.kind, t.status, t.archived ? "archived" : null];
    lines.push(`- ${t.id}: "${String(t.title ?? "Untitled").replace(/\s+/g, " ").slice(0, 120)}" (${parts.filter(Boolean).join(", ")})`);
  }
  return lines.join("\n");
}

/** The text of one page of a thread for the model. */
export function formatPage(page: any): string {
  const items: any[] = Array.isArray(page?.items) ? page.items : [];
  const thread = page?.thread;
  const state = page?.status === "running" ? "running a turn now" : "idle";
  const where = thread?.workspace ? ` of workspace "${oneLine(thread.workspace.name)}" (${thread.workspace.slug})` : "";
  const name = thread ? `Thread "${oneLine(thread.title)}" (${thread.id})${where}` : "Thread";
  const saved = page?.live
    ? ""
    : page?.status === "running"
      ? " (read from the saved transcript; the newest items can be missing)"
      : " (its process is stopped; this is the saved transcript)";
  const lines = [`${name}: ${state}${saved}. ${page?.total ?? 0} items in total, newest first.`];
  if (items.length === 0) lines.push(page?.no_transcript ? "This thread has no transcript yet." : "No items.");
  for (const item of items) {
    const label = item.tool ? `${item.role} ${item.tool}` : item.role;
    lines.push(`[${item.position}] ${label}: ${item.text}`);
  }
  if (typeof page?.next_before === "number") {
    lines.push(`Older items exist. Call read_thread with thread=${thread?.id ?? "<id>"} and before=${page.next_before}.`);
  }
  return lines.join("\n");
}

/** The text of the hits of a search for the model. */
export function formatSearch(answer: any, query: string): string {
  const hits: any[] = Array.isArray(answer?.hits) ? answer.hits : [];
  const notes: any[] = Array.isArray(answer?.notes) ? answer.notes : [];
  const lines: string[] = [];
  if (hits.length === 0) {
    lines.push(`No hit for ${JSON.stringify(query)}.`);
  } else {
    lines.push(
      `${hits.length} hit${hits.length === 1 ? "" : "s"} for ${JSON.stringify(query)}, newest first. ` +
        "Read around a hit with read_thread thread=<id> and before=<position + 1>.",
    );
  }
  for (const hit of hits) {
    const ws = hit.workspace ? `workspace "${oneLine(hit.workspace.name)}" (${hit.workspace.slug}), ` : "";
    const when = hit.timestamp ? `, ${hit.timestamp}` : "";
    lines.push(
      `- ${ws}thread "${oneLine(hit.thread?.title)}" (${hit.thread?.id}), position ${hit.position}, ${hit.role}${when}: ${hit.snippet}`,
    );
  }
  if (notes.length > 0) {
    lines.push("Not complete:");
    for (const note of notes) lines.push(`- ${note.message}`);
  }
  return lines.join("\n");
}

/** The words that say where a files answer comes from, and the arguments that select it again. */
function filesSource(answer: any): { label: string; select: string } {
  const source = answer?.source;
  const ws = answer?.workspace;
  const where = ws ? ` in workspace "${oneLine(ws.name)}" (${ws.slug})` : "";
  if (source?.kind === "checkout") {
    const p = source.project;
    return { label: `the main checkout of project "${oneLine(p?.name)}"${where}`, select: `project=${p?.id ?? "<id>"}` };
  }
  const t = source?.thread;
  return { label: `the worktree of thread "${oneLine(t?.title)}" (${t?.id})${where}`, select: `thread=${t?.id ?? "<id>"}` };
}

/** The text of the answer of a file read, a directory list or a file search for the model. */
export function formatFiles(answer: any): string {
  const { label, select } = filesSource(answer);
  const at = answer?.path ? `"${answer.path}"` : "the root";
  if (answer?.kind === "dir") {
    const entries: any[] = Array.isArray(answer.entries) ? answer.entries : [];
    const lines = [`Directory ${at} of ${label}: ${answer.total_entries ?? entries.length} entries.`];
    for (const e of entries) {
      const mark = e.kind === "dir" ? "/" : e.kind === "link" ? "@" : "";
      const size = typeof e.size === "number" ? ` (${e.size} bytes)` : "";
      lines.push(`- ${e.name}${mark}${size}`);
    }
    if (answer.truncated) lines.push(`Only the first ${entries.length} entries are shown. Read a subdirectory, or search with query.`);
    return lines.join("\n");
  }
  if (answer?.kind === "binary") {
    return `File ${at} of ${label} is a binary file (${answer.size} bytes). Its content is not shown.`;
  }
  if (answer?.kind === "file") {
    const lines: string[] = Array.isArray(answer.lines) ? answer.lines : [];
    const first = answer.offset ?? 1;
    const total = typeof answer.total_lines === "number" ? `${answer.total_lines} lines in total` : "more lines than the runner counted";
    const out = [`File ${at} of ${label}: ${total}.`];
    if (lines.length === 0) out.push(`No line from line ${first}.`);
    lines.forEach((text, i) => out.push(`${first + i}: ${text}`));
    if (typeof answer.next_offset === "number") {
      out.push(`More lines follow. Call read_thread with ${select}, path=${JSON.stringify(answer.path)} and offset=${answer.next_offset}.`);
    }
    return out.join("\n");
  }
  if (answer?.kind === "search") {
    const hits: any[] = Array.isArray(answer.hits) ? answer.hits : [];
    const out = [
      hits.length === 0
        ? `No hit in the files under ${at} of ${label}.`
        : `${hits.length} hit${hits.length === 1 ? "" : "s"} in the files under ${at} of ${label}.`,
    ];
    for (const h of hits) out.push(`- ${h.path}:${h.line}: ${h.text}`);
    if (answer.incomplete) out.push("Not complete: the search stopped at its time limit. Search a smaller path.");
    if (answer.limit_reached) out.push("Not complete: there are more hits. Raise limit, or search a smaller path.");
    if (answer.skipped_large) out.push(`${answer.skipped_large} file(s) over 1 MiB were not searched.`);
    return out.join("\n");
  }
  return `Unknown answer from ${label}.`;
}

/** Run one call of the tool. Exported for the test. */
export async function readThread(
  config: ThreadsConfig,
  params: {
    thread?: string;
    query?: string;
    workspace?: string;
    path?: string;
    project?: string;
    offset?: number;
    before?: number;
    limit?: number;
    max_chars_per_item?: number;
  },
  signal?: AbortSignal,
) {
  try {
    const thread = typeof params?.thread === "string" ? params.thread.trim() : "";
    const query = typeof params?.query === "string" ? params.query.trim() : "";
    const workspace = typeof params?.workspace === "string" ? params.workspace.trim() : "";
    const project = typeof params?.project === "string" ? params.project.trim() : "";
    const hasPath = typeof params?.path === "string";
    if (params?.query !== undefined && params.query !== null && !query) throw new Error("query must not be empty");
    if (hasPath || project) {
      if (!hasPath) throw new Error("project needs path (use \"\" for the root)");
      if (thread && project) throw new Error("give thread or project with path, not both");
      if (!thread && !project) throw new Error("path needs thread or project");
      if (workspace && !project) throw new Error("workspace works with project, not with thread");
      if (query && params?.offset !== undefined && params.offset !== null) throw new Error("offset does not work with query");
      const search = new URLSearchParams();
      if (thread) search.set("thread", thread);
      if (project) search.set("project", project);
      if (workspace) search.set("workspace", workspace);
      search.set("path", params.path as string);
      if (query) search.set("query", query);
      for (const key of ["offset", "limit"] as const) {
        const value = params?.[key];
        if (value !== undefined && value !== null) search.set(key, String(value));
      }
      const answer = await get(config, `/threads/files?${search}`, signal);
      return { content: [{ type: "text", text: formatFiles(answer) }], details: answer };
    }
    if (params?.offset !== undefined && params.offset !== null) throw new Error("offset only works together with path");
    if (workspace && !query) throw new Error("workspace only works together with query or project");
    if (query) {
      const search = new URLSearchParams({ query });
      if (workspace) search.set("workspace", workspace);
      if (thread) search.set("thread", thread);
      if (params?.limit !== undefined && params.limit !== null) search.set("limit", String(params.limit));
      const answer = await get(config, `/threads/search?${search}`, signal);
      return { content: [{ type: "text", text: formatSearch(answer, query) }], details: answer };
    }
    if (!thread) {
      const answer = await get(config, "/threads", signal);
      return { content: [{ type: "text", text: formatList(answer) }], details: answer };
    }
    const paging = new URLSearchParams();
    for (const key of ["before", "limit", "max_chars_per_item"] as const) {
      const value = params?.[key];
      if (value !== undefined && value !== null) paging.set(key, String(value));
    }
    const suffix = paging.size > 0 ? `?${paging}` : "";
    const page = await get(config, `/threads/${encodeURIComponent(thread)}/entries${suffix}`, signal);
    return { content: [{ type: "text", text: formatPage(page) }], details: page };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return {
      content: [{ type: "text", text: `cannot read the thread: ${message}` }],
      details: { status: "failed" },
      isError: true,
    };
  }
}

export function registerThreads(pi: any) {
  const config = readThreadsConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "read_thread",
    label: "Read thread",
    description:
      "Read or search other threads, also in linked workspaces. Four modes. " +
      "List (no arguments): the threads related to this session (parent, children, links). " +
      "You can read any session of this workspace, or of a linked workspace, by its id. " +
      'Read (thread=<id> or "parent"): one thread, newest items first. ' +
      "Search (query=...): find passages in the transcripts of this workspace and the linked workspaces; " +
      "narrow it with workspace or thread. Use it when the user links a thread or asks about another thread or workspace. " +
      "Files (path=...): read a file or list a directory in the worktree of a thread (thread=<id>) or in the main " +
      "checkout of a project (project=<id or name>, with workspace if needed), also in a linked workspace; with " +
      "query too, search the files under path. Read only; it shows changes that are not committed. " +
      "For the files of your own worktree, use your normal file tools: they are faster and not limited.",
    parameters: THREAD_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return readThread(config, params ?? {}, signal);
    },
  });
}
