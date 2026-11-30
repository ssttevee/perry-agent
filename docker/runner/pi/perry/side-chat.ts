// Perry pi extension, part 2: side chats (design-v4 sections 5.1 and 5.2).
//
// - Hook `before_agent_start`: asks the runner for the context of the main session and returns
//   it as the custom message `perry-side-chat-context`. The message has
//   `details.through_entry_id`. The runner finds the cursor in that field, so no other state
//   exists. A failed call adds no context and does not stop the turn.
// - Tool `read_main_session`: an alias of `read_thread` with thread="parent" (WI-072). It reads
//   the transcript of the main session through the runner. The runner knows the parent of the
//   side chat. The tool cannot name another session.
//
// The code uses only syntax that Node can run without a build step, and no import.

export const CONTEXT_TYPE = "perry-side-chat-context";
const HOOK_TIMEOUT_MS = 10_000;

type Env = Record<string, string | undefined>;

export interface SideChatConfig {
  baseUrl: string;
  token: string;
  sessionId: string;
  parentId: string;
}

export const READ_PARAMETERS = {
  type: "object",
  properties: {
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

/** Read the settings from the environment. `null` means: this is not a side chat. */
export function readSideChatConfig(env: Env): SideChatConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  const sessionId = env.PERRY_SESSION_ID;
  const parentId = env.PERRY_PARENT_SESSION_ID;
  if (env.PERRY_SESSION_KIND !== "side_chat" || !baseUrl || !token || !sessionId || !parentId) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token, sessionId, parentId };
}

async function get(config: SideChatConfig, path: string, signal?: AbortSignal): Promise<any> {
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

/**
 * The message for the next turn, or `null` when there is nothing to add. Exported for the
 * test.
 */
export async function contextMessage(config: SideChatConfig, signal?: AbortSignal) {
  let answer: any;
  try {
    answer = await get(config, "/side-chat/context", signal);
  } catch {
    return null;
  }
  if (!answer || typeof answer.text !== "string" || answer.text.length === 0) return null;
  return {
    customType: CONTEXT_TYPE,
    content: answer.text,
    display: true,
    details: {
      through_entry_id: answer.through_entry_id ?? null,
      parent_session_id: config.parentId,
    },
  };
}

/** Make the text of one page of the main session for the model. */
export function formatPage(page: any): string {
  const items: any[] = Array.isArray(page?.items) ? page.items : [];
  const state = page?.status === "running" ? "running a turn now" : "idle";
  const lines = [
    `Main session: ${state}${page?.live ? "" : " (its process is stopped; this is the saved transcript)"}. ` +
      `${page?.total ?? 0} items in total, newest first.`,
  ];
  if (items.length === 0) lines.push("No items.");
  for (const item of items) {
    const label = item.tool ? `${item.role} ${item.tool}` : item.role;
    lines.push(`[${item.position}] ${label}: ${item.text}`);
  }
  if (typeof page?.next_before === "number") {
    lines.push(`Older items exist. Call read_main_session with before=${page.next_before}.`);
  }
  return lines.join("\n");
}

/** Run one call of the tool. Exported for the test. */
export async function readMainSession(
  config: SideChatConfig,
  params: { before?: number; limit?: number; max_chars_per_item?: number },
  signal?: AbortSignal,
) {
  const query = new URLSearchParams();
  for (const key of ["before", "limit", "max_chars_per_item"] as const) {
    const value = params?.[key];
    if (value !== undefined && value !== null) query.set(key, String(value));
  }
  const suffix = query.size > 0 ? `?${query}` : "";
  try {
    const page = await get(config, `/side-chat/parent/entries${suffix}`, signal);
    return { content: [{ type: "text", text: formatPage(page) }], details: page };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return {
      content: [{ type: "text", text: `cannot read the main session: ${message}` }],
      details: { status: "failed" },
      isError: true,
    };
  }
}

export function registerSideChat(pi: any) {
  const config = readSideChatConfig(process.env);
  if (!config) return;
  pi.on("before_agent_start", async (event: any) => {
    // An extension message that starts a run has no user prompt. Add nothing then.
    if (event?.messageType === "custom") return undefined;
    const message = await contextMessage(config, AbortSignal.timeout(HOOK_TIMEOUT_MS));
    return message ? { message } : undefined;
  });
  pi.registerTool({
    name: "read_main_session",
    label: "Read main session",
    description:
      "Read the transcript of the main session that this side chat belongs to, newest items first. " +
      "This is the same as read_thread with thread=\"parent\"; it stays for old transcripts. " +
      "Use it when the user asks about the main session or its latest changes. " +
      "It shows what the main session does now, also while its turn runs.",
    parameters: READ_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return readMainSession(config, params ?? {}, signal);
    },
  });
}
