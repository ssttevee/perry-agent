// Perry pi extension, part 9: the `perry_session` tool (design-v10 section 6, WI-159).
//
// The tool lets an agent list, read, create, change, compact, fork, stop and delete the sessions
// of its own workspace. The tool only sends `{tool, action, args}` to the runner loopback
// (`POST /agent-actions`). The server finds the user, checks the level, asks for a confirmation
// when it needs one, and does the action with the code of the REST route. The runner adds the
// session id from the token. The model cannot choose it.
//
// A confirmation waits for a person to answer in the app. This can take minutes (at most 10).
// So the `fetch` must not use the 30 second limit of the other parts. It waits 11 minutes, as
// long as the route of the runner.
//
// The code uses only syntax that Node can run without a build step, and no import.

export const SESSION_ACTIONS = [
  "list",
  "get",
  "create",
  "update",
  "compact",
  "fork",
  "side_chat",
  "abort",
  "delete",
] as const;

/** The longest wait for the server: the confirmation (10 minutes) and one more minute. */
export const ACTION_TIMEOUT_MS = 11 * 60 * 1000;

type Env = Record<string, string | undefined>;

export interface SessionToolConfig {
  baseUrl: string;
  token: string;
  /** For the test: how long the call waits. */
  timeoutMs?: number;
}

export const SESSION_PARAMETERS = {
  type: "object",
  properties: {
    action: { type: "string", enum: SESSION_ACTIONS, description: "What to do. See the tool text." },
    session: {
      type: "string",
      description:
        "The id of the target session. Leave it out for your own session. For create and list it is not used.",
    },
    project: {
      type: "string",
      description: "create: the id of the project for the new session. Leave it out for a chat (no project).",
    },
    mode: {
      type: "string",
      enum: ["checkout", "worktree"],
      description: "create, with project: run in the main checkout, or in a new git worktree (the default).",
    },
    base_branch: { type: "string", description: "create, with project and worktree: the branch to start from." },
    title: { type: "string", description: "create, update: the title." },
    model: { type: "string", description: "create: the model id." },
    thinking: {
      type: "string",
      description: "create, or update with provider and model_id: the thinking level (for example low, medium, high).",
    },
    prompt: {
      type: "string",
      description: "create, side_chat: the first prompt. The new session starts to work on it. Say all the context.",
    },
    links: {
      type: "array",
      items: { type: "string" },
      description: "create: the ids of sessions whose threads the first prompt links.",
    },
    provider: { type: "string", description: "update: the provider of the new model. Give it with model_id." },
    model_id: { type: "string", description: "update: the id of the new model. Give it with provider." },
    archived: {
      type: "boolean",
      description: "update: true archives the session (it cannot be undone). list: true lists archived sessions only.",
    },
    instructions: { type: "string", description: "compact: what the summary must keep." },
    entry_id: { type: "string", description: "fork: the id of the user message in the transcript where the new session ends." },
    client_request_id: { type: "string", description: "side_chat: a unique id that makes a repeated call safe." },
    status: { type: "string", description: "list: only sessions with this status." },
    trigger: { type: "string", description: "list: only sessions with this trigger." },
    parent: { type: "string", description: "list: only the children (delegates and side chats) of this session." },
    include_delegates: { type: "boolean", description: "list: also list delegate sessions." },
  },
  required: ["action"],
  additionalProperties: false,
} as const;

export const SESSION_DESCRIPTION =
  "Manage the sessions of your own workspace: " +
  "list (filter with project, status, trigger, archived, parent), get (one session), " +
  "create (a session in a project, or a chat when you give no project; prompt starts it), " +
  "update (title, model with provider and model_id, thinking level, archived), " +
  "compact (shrink the context), fork (a new session from a user message, entry_id), " +
  "side_chat (a side chat of a session), abort (stop the current turn) and delete. " +
  "Without session, an action works on your own session. " +
  "A session that you create from a private session is private. " +
  "In a private session you cannot fork or side-chat a shared session. " +
  "In a shared session you cannot see private sessions, also not those of the same person. " +
  "delete needs a confirmation from the person in the app when you run in a shared session. " +
  "The call waits for the answer, and this can take minutes (at most 10). " +
  "If the person says no, or does not answer, nothing changes and you get an error. " +
  "delete archives the session first and cannot be undone. " +
  "You cannot delete your own session or its parent. " +
  "Do not use abort on your own session unless you want to end your turn. " +
  "All other actions run at once.";

/** Read the settings from the environment. `null` means: no runner loopback. */
export function readSessionToolConfig(env: Env): SessionToolConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

function failure(message: string) {
  return {
    content: [{ type: "text", text: message }],
    details: { status: "failed" },
    isError: true,
  };
}

function explain(status: number, code: string | undefined, message: string): string {
  switch (code) {
    case "denied":
      return `The person said no. Nothing changed. ${message}`;
    case "confirm_timeout":
      return `The person did not answer in time. Nothing changed. ${message}`;
    case "cancelled":
      return `Your turn ended before the person answered. Nothing changed. ${message}`;
    case "forbidden":
      return `Not allowed: ${message}`;
    case "unsupported":
      return `The server does not support this action: ${message}. Update the server.`;
    default:
      return `${code ?? `HTTP ${status}`}: ${message}`;
  }
}

/** The text of a result for the model. */
export function formatResult(action: string, result: any): string {
  if (action === "list") {
    const items: any[] = Array.isArray(result?.items) ? result.items : [];
    if (items.length === 0) return "No sessions.";
    const lines = [`${items.length} sessions:`];
    for (const s of items) {
      const title = String(s.title ?? "Untitled").replace(/\s+/g, " ").slice(0, 120);
      const parts = [s.status, s.private ? "private" : null, s.archived_at ? "archived" : null, s.model];
      lines.push(`- ${s.id}: "${title}" (${parts.filter(Boolean).join(", ")})`);
    }
    return lines.join("\n");
  }
  return JSON.stringify(result ?? {}, null, 2);
}

/** Run one call of `perry_session`. Exported for the test. */
export async function perrySession(config: SessionToolConfig, params: any, signal?: AbortSignal) {
  const action = typeof params?.action === "string" ? params.action : "";
  if (!(SESSION_ACTIONS as readonly string[]).includes(action)) {
    return failure(`action must be one of: ${SESSION_ACTIONS.join(", ")}`);
  }
  const args: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(params ?? {})) {
    if (key !== "action" && value !== undefined && value !== null) args[key] = value;
  }
  const timeout = AbortSignal.timeout(config.timeoutMs ?? ACTION_TIMEOUT_MS);
  const combined = signal ? AbortSignal.any([signal, timeout]) : timeout;
  try {
    const response = await fetch(`${config.baseUrl}/agent-actions`, {
      method: "POST",
      headers: { authorization: `Bearer ${config.token}`, "content-type": "application/json" },
      body: JSON.stringify({ tool: "perry_session", action, args }),
      signal: combined,
    });
    const body = await response.text();
    let json: any = null;
    try {
      json = body ? JSON.parse(body) : null;
    } catch {
      // Keep the raw text for the error message.
    }
    if (!response.ok) {
      return failure(explain(response.status, json?.code, json?.message ?? (body || response.statusText)));
    }
    return {
      content: [{ type: "text", text: formatResult(action, json?.result) }],
      details: { status: "done", action, result: json?.result },
    };
  } catch (error) {
    if (timeout.aborted) return failure("The server did not answer in 11 minutes. The result is not known.");
    if (signal?.aborted) return failure("The call was cancelled. The result is not known.");
    return failure(`The call failed: ${error instanceof Error ? error.message : String(error)}`);
  }
}

export function registerSessionTool(pi: any) {
  const config = readSessionToolConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "perry_session",
    label: "Perry session",
    description: SESSION_DESCRIPTION,
    parameters: SESSION_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return perrySession(config, params ?? {}, signal);
    },
  });
}
