// Perry pi extension, part 4: the `read_thread` tool (design-v5 section 7.2, WI-072).
//
// One tool for all Perry sessions. With no `thread` it lists the threads that this session can
// read. With `thread` (an id, or "parent") it reads one thread. The runner checks the target
// against the set that the server gives at each call. The tool cannot name a thread outside it,
// and the model cannot widen the set.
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
        "Leave it out to list the threads that you can read.",
    },
    before: {
      type: "integer",
      minimum: 0,
      description: "Return items with a position lower than this one. Use `next_before` of the last answer.",
    },
    limit: { type: "integer", minimum: 1, maximum: 100, description: "How many items. The default is 20." },
    max_chars_per_item: {
      type: "integer",
      minimum: 1,
      maximum: 20000,
      description: "Cut each item after this many characters. The default is 2000.",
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
  if (threads.length === 0) return "No other thread is readable from this session.";
  const lines = ["Threads that you can read. Call read_thread with thread=<id>:"];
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
  const name = thread ? `Thread "${String(thread.title ?? "Untitled").replace(/\s+/g, " ").slice(0, 120)}" (${thread.id})` : "Thread";
  const lines = [
    `${name}: ${state}${page?.live ? "" : " (its process is stopped; this is the saved transcript)"}. ` +
      `${page?.total ?? 0} items in total, newest first.`,
  ];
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

/** Run one call of the tool. Exported for the test. */
export async function readThread(
  config: ThreadsConfig,
  params: { thread?: string; before?: number; limit?: number; max_chars_per_item?: number },
  signal?: AbortSignal,
) {
  try {
    const thread = typeof params?.thread === "string" ? params.thread.trim() : "";
    if (!thread) {
      const answer = await get(config, "/threads", signal);
      return { content: [{ type: "text", text: formatList(answer) }], details: answer };
    }
    const query = new URLSearchParams();
    for (const key of ["before", "limit", "max_chars_per_item"] as const) {
      const value = params?.[key];
      if (value !== undefined && value !== null) query.set(key, String(value));
    }
    const suffix = query.size > 0 ? `?${query}` : "";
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
      "Read another thread of this workspace, newest items first. " +
      "Call it with no arguments to list the threads that you can read: your parent, your children, " +
      "the threads that the user linked, and the parents of linked side chats. " +
      'Call it with thread=<id> (or thread="parent") to read one of them. ' +
      "Use it when the user links a thread or asks about another thread.",
    parameters: THREAD_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return readThread(config, params ?? {}, signal);
    },
  });
}
