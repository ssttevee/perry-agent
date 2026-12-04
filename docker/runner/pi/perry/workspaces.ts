// Perry pi extension, part 8: linked workspaces (design-v9, WI-143).
//
// Two workspaces can be linked by a person. A session in one workspace can then list the sessions
// of the linked workspaces and send a message to one of them:
//
// - Tool `list_linked_sessions`: the linked workspaces and their sessions (no transcript).
// - Tool `message_session`: a message to a session of a linked workspace, or (with `project` and
//   no `session`, WI-155) the start of a new session in a project of a linked workspace.
// - Command `perry-workspace-message`: the server sends a message to this session as a prompt
//   `/perry-workspace-message <delivery id>`. The command reads the message from the runner
//   (`GET /context/workspace-message`) and makes the custom message `perry-workspace-message`
//   with `pi.sendMessage`. It works for an idle session and for one that runs (`deliverAs`).
//
// The runner adds the sender session from the token. The model cannot choose the sender.
//
// The code uses only syntax that Node can run without a build step, and no import.

export const WORKSPACE_MESSAGE_TYPE = "perry-workspace-message";
export const WORKSPACE_MESSAGE_COMMAND = "perry-workspace-message";
const HOOK_TIMEOUT_MS = 10_000;
const TITLE_MAX = 120;

type Env = Record<string, string | undefined>;

export interface WorkspacesConfig {
  baseUrl: string;
  token: string;
}

export const LIST_PARAMETERS = {
  type: "object",
  properties: {
    workspace: {
      type: "string",
      description: "Only this linked workspace (its id, slug or name). Leave it out for all linked workspaces.",
    },
    limit: {
      type: "integer",
      minimum: 1,
      maximum: 100,
      description: "How many sessions for each workspace. The default is 30.",
    },
  },
  additionalProperties: false,
} as const;

export const MESSAGE_PARAMETERS = {
  type: "object",
  properties: {
    session: {
      type: "string",
      description: "The id of the target session, from list_linked_sessions. Leave it out when you give a project.",
    },
    project: {
      type: "string",
      description:
        "Start a NEW session in this project, with text as its first prompt. Give the project id, or its name with workspace. " +
        "The project is in a linked workspace, or in your own workspace. Do not give session then.",
    },
    workspace: {
      type: "string",
      description: "With project: the workspace of the project (its id, slug or name). Needed when the project name is in more than one workspace.",
    },
    title: { type: "string", description: "With project: the title of the new session. Optional." },
    text: { type: "string", description: "The message. Say what you need, and give the context. The target cannot see your transcript." },
    mode: {
      type: "string",
      enum: ["auto", "follow_up", "steer"],
      description:
        "auto (default): a normal prompt when the target is idle, a follow-up when it runs. " +
        "follow_up: the same. steer: a steering message when the target runs, else a normal prompt.",
    },
  },
  required: ["text"],
  additionalProperties: false,
} as const;

/** Read the settings from the environment. `null` means: no runner loopback. */
export function readWorkspacesConfig(env: Env): WorkspacesConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

async function call(
  config: WorkspacesConfig,
  method: "GET" | "POST",
  path: string,
  body?: unknown,
  signal?: AbortSignal,
): Promise<any> {
  const headers: Record<string, string> = { authorization: `Bearer ${config.token}` };
  if (body !== undefined) headers["content-type"] = "application/json";
  const response = await fetch(`${config.baseUrl}${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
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
  return String(value ?? "Untitled").replace(/\s+/g, " ").slice(0, TITLE_MAX);
}

/** The text of the list for the model. */
export function formatLinkedSessions(answer: any): string {
  const workspaces: any[] = Array.isArray(answer?.workspaces) ? answer.workspaces : [];
  if (workspaces.length === 0) {
    return (
      "No workspace is linked to this workspace. " +
      "A person can link workspaces in the settings of the workspace (Linked workspaces)."
    );
  }
  const lines = ["Sessions of the linked workspaces. Call message_session with session=<id> to send a message:"];
  for (const ws of workspaces) {
    lines.push(`Workspace "${oneLine(ws.name)}" (${ws.slug}):`);
    const sessions: any[] = Array.isArray(ws.sessions) ? ws.sessions : [];
    if (sessions.length === 0) lines.push("  (no sessions)");
    for (const s of sessions) {
      const parts = [s.kind, s.status, s.project ? `project ${oneLine(s.project)}` : null, `last activity ${s.last_activity_at}`];
      lines.push(`- ${s.id}: "${oneLine(s.title)}" (${parts.filter(Boolean).join(", ")})`);
    }
  }
  return lines.join("\n");
}

function failure(prefix: string, error: unknown) {
  const message = error instanceof Error ? error.message : String(error);
  return {
    content: [{ type: "text", text: `${prefix}: ${message}` }],
    details: { status: "failed" },
    isError: true,
  };
}

/** Run one call of `list_linked_sessions`. Exported for the test. */
export async function listLinkedSessions(
  config: WorkspacesConfig,
  params: { workspace?: string; limit?: number },
  signal?: AbortSignal,
) {
  try {
    const query = new URLSearchParams();
    if (typeof params?.workspace === "string" && params.workspace.trim()) query.set("workspace", params.workspace.trim());
    if (params?.limit !== undefined && params.limit !== null) query.set("limit", String(params.limit));
    const suffix = query.size > 0 ? `?${query}` : "";
    const answer = await call(config, "GET", `/workspaces/linked-sessions${suffix}`, undefined, signal);
    return { content: [{ type: "text", text: formatLinkedSessions(answer) }], details: answer };
  } catch (error) {
    return failure("cannot list the linked sessions", error);
  }
}

/** Run one call of `message_session`. Exported for the test. */
export async function messageSession(
  config: WorkspacesConfig,
  params: { session?: string; text?: string; mode?: string; project?: string; workspace?: string; title?: string },
  signal?: AbortSignal,
) {
  try {
    const trim = (value: unknown) => (typeof value === "string" ? value.trim() : "");
    const session = trim(params?.session);
    const project = trim(params?.project);
    const workspace = trim(params?.workspace);
    const title = trim(params?.title);
    const text = typeof params?.text === "string" ? params.text : "";
    if (session && project) throw new Error("give a session, or a project to start a new session, not both");
    if (!session && !project) throw new Error("session is required (or project, to start a new session)");
    if (session && (workspace || title)) throw new Error("workspace and title are only for a new session (with project)");
    if (!text.trim()) throw new Error("text is required");
    const body: Record<string, string> = { text };
    if (session) body.session = session;
    if (project) body.project = project;
    if (workspace) body.workspace = workspace;
    if (title) body.title = title;
    if (params?.mode !== undefined && params.mode !== null) {
      if (!["auto", "follow_up", "steer"].includes(params.mode)) throw new Error("mode must be auto, follow_up or steer");
      body.mode = params.mode;
    }
    const answer = await call(config, "POST", "/workspaces/message", body, signal);
    if (project) {
      if (typeof answer?.session !== "string" || !answer.session) {
        throw new Error("the server did not start a session. Update the server.");
      }
      return {
        content: [
          {
            type: "text",
            text: `New session started: ${answer.session}. Your message is its first prompt. Call message_session with session="${answer.session}" to send more, or read_thread to read it.`,
          },
        ],
        details: { delivered: answer?.delivered === true, session: answer.session, status: answer?.status },
      };
    }
    return {
      content: [{ type: "text", text: `Message delivered. The target was ${answer?.status ?? "idle"} before it.` }],
      details: { delivered: answer?.delivered === true, status: answer?.status },
    };
  } catch (error) {
    return failure("cannot send the message", error);
  }
}

/** Read the pending message with this delivery id. Returns `null` for none. Throws on a failure. */
export async function readPending(config: WorkspacesConfig, id: string, signal?: AbortSignal): Promise<any> {
  const answer = await call(config, "GET", `/context/workspace-message?id=${encodeURIComponent(id)}`, undefined, signal);
  const message = answer?.message;
  if (!message || typeof message.content !== "string" || typeof message.delivery_id !== "string") return null;
  return message;
}

/** Like [`readPending`], but returns `null` for any failure. */
export async function pendingMessage(config: WorkspacesConfig, id: string, signal?: AbortSignal): Promise<any> {
  try {
    return await readPending(config, id, signal);
  } catch {
    return null;
  }
}

/** Make the custom message of a pending message. Exported for the test. */
export function workspaceMessage(context: any) {
  const message = {
    customType: WORKSPACE_MESSAGE_TYPE,
    content: context.content,
    display: true,
    details: context.details,
  };
  const options: Record<string, unknown> = { triggerTurn: true };
  if (context.deliver_as === "steer") options.deliverAs = "steer";
  else if (context.deliver_as === "follow_up") options.deliverAs = "followUp";
  return { message, options };
}

export function registerWorkspaces(pi: any) {
  const config = readWorkspacesConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "list_linked_sessions",
    label: "List linked sessions",
    description:
      "List the sessions of the workspaces that are linked to this workspace (a person links them in the settings). " +
      "Each session has an id, a title, a kind, a status and its last activity. You cannot read their transcripts. " +
      "Use it to find the session that you want to send a message to with message_session.",
    parameters: LIST_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return listLinkedSessions(config, params ?? {}, signal);
    },
  });
  pi.registerTool({
    name: "message_session",
    label: "Message session",
    description:
      "Send a message to a session of a linked workspace, for example to ask for a change or to report a bug. " +
      "The message goes in as a prompt, and the target can answer with the same tool. " +
      "The target cannot see your transcript, so give all the context. Use list_linked_sessions to find the session id. " +
      "To start a NEW session instead, give project (and workspace for a name) and no session: " +
      "the new session works on a new worktree of the project, text is its first prompt, and the answer has its session id.",
    parameters: MESSAGE_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return messageSession(config, params ?? {}, signal);
    },
  });
  // A pi without extension commands cannot deliver a message. The tools still work.
  if (typeof pi.registerCommand !== "function") return;
  pi.registerCommand(WORKSPACE_MESSAGE_COMMAND, {
    description: "Perry internal: deliver a message from a linked workspace",
    async handler(args: string) {
      const id = String(args ?? "").trim();
      if (!id) return;
      // A failed read is tried again. If it still fails, the command throws, so that pi shows an
      // extension error. A message that the runner no longer has (read before) is not an error.
      let context: any = null;
      let lastError: unknown = null;
      for (let attempt = 0; attempt < 3 && !context; attempt++) {
        try {
          context = await readPending(config, id, AbortSignal.timeout(HOOK_TIMEOUT_MS));
          lastError = null;
          if (!context) break;
        } catch (error) {
          lastError = error;
        }
      }
      if (lastError) throw new Error(`cannot read the workspace message: ${lastError instanceof Error ? lastError.message : lastError}`);
      if (!context) return;
      const { message, options } = workspaceMessage(context);
      pi.sendMessage(message, options);
    },
  });
}
