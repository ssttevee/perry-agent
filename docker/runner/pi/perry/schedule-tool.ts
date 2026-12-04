// Perry pi extension, part 10: the `perry_schedule` tool (design-v10 section 6, WI-161).
//
// The tool lets an agent list, read, create, change, delete and run the schedules of its own
// workspace, and read their runs. The tool only sends `{tool, action, args}` to the runner
// loopback (`POST /agent-actions`). The server finds the user, checks the level, and does the
// action with the code of the REST route. The runner adds the session id from the token. The
// model cannot choose it. The model cannot choose the privacy of a schedule either: the server
// makes a schedule of a private session private.
//
// All actions run at once, but the `fetch` must still not use the 30 second limit of the other
// parts. The route can wait for a confirmation (at most 10 minutes) if a later version of the
// server asks for one. So the `fetch` waits 11 minutes, as long as the route of the runner.
//
// The code uses only syntax that Node can run without a build step, and no import.

export const SCHEDULE_ACTIONS = ["list", "get", "create", "update", "delete", "run", "runs"] as const;

/** The longest wait for the server: the confirmation (10 minutes) and one more minute. */
export const ACTION_TIMEOUT_MS = 11 * 60 * 1000;

/** `update` can clear these fields with `null`. For all other fields and actions, `null` is dropped. */
const CLEARABLE = ["model", "branch"] as const;

type Env = Record<string, string | undefined>;

export interface ScheduleToolConfig {
  baseUrl: string;
  token: string;
  /** For the test: how long the call waits. */
  timeoutMs?: number;
}

export const SCHEDULE_PARAMETERS = {
  type: "object",
  properties: {
    action: { type: "string", enum: SCHEDULE_ACTIONS, description: "What to do. See the tool text." },
    schedule: {
      type: "string",
      description: "get, update, delete, run, runs: the id of the schedule. Use list to find it.",
    },
    name: { type: "string", description: "create (required), update: the name." },
    project: {
      type: "string",
      description:
        "create (required), update: the id of the project that the runs use. A schedule always has a project.",
    },
    cron: {
      type: "string",
      description: "create (required), update: the cron rule with five fields, for example 0 3 * * * for 03:00 each day.",
    },
    timezone: {
      type: "string",
      description: "create (required), update: the IANA time zone of the cron rule, for example Europe/Berlin or UTC.",
    },
    prompt: {
      type: "string",
      description: "create (required), update: the prompt that each run sends to a new session. Say all the context.",
    },
    model: {
      type: ["string", "null"],
      description: "create, update: the model id for the runs. null (update only) clears it: the runs use the default model.",
    },
    worktree_mode: {
      type: "string",
      enum: ["fresh_worktree", "fixed_branch", "checkout"],
      description:
        "create (default fresh_worktree), update: each run uses a new git worktree, a fixed branch (needs branch), or the main checkout.",
    },
    branch: {
      type: ["string", "null"],
      description: "create, update: the branch for fixed_branch. null (update only) clears it.",
    },
    overlap: {
      type: "string",
      enum: ["skip", "queue", "parallel"],
      description: "create (default skip), update: what happens when the last run is not finished.",
    },
    catch_up: {
      type: "string",
      enum: ["skip", "run_once"],
      description: "create (default skip), update: what happens to the runs that the server missed while it was down.",
    },
    enabled: {
      type: "boolean",
      description: "create (default true), update: false stops the planned runs. run still works.",
    },
  },
  required: ["action"],
  additionalProperties: false,
} as const;

export const SCHEDULE_DESCRIPTION =
  "Manage the schedules of your own workspace. A schedule is a cron rule that starts a new session in a project. " +
  "Actions: list; get (schedule); " +
  "create (name, project, cron, timezone and prompt are required; the other fields have defaults); " +
  "update (schedule, and the fields to change; model and branch can be set to null to clear them); " +
  "delete (schedule, it cannot be undone and it deletes the runs); " +
  "run (start a run now, schedule); runs (the last runs of a schedule, schedule). " +
  "A schedule must have a project. Use the session tool to find the project id of a session. " +
  "A schedule that you create from a private session is private: only its owner can see it, " +
  "and its runs are private sessions of the owner. A private schedule is not visible from a shared session, " +
  "also not to the same person. " +
  "A run follows the overlap rule: with skip or queue, run fails while the last run is not finished. " +
  "All actions run at once. If a confirmation is ever needed, the call waits for the person in the app, " +
  "and this can take minutes (at most 10). If the person says no, nothing changes and you get an error.";

/** Read the settings from the environment. `null` means: no runner loopback. */
export function readScheduleToolConfig(env: Env): ScheduleToolConfig | null {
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

function oneLine(value: unknown, max: number): string {
  return String(value ?? "").replace(/\s+/g, " ").slice(0, max);
}

/** The text of a result for the model. */
export function formatResult(action: string, result: any): string {
  if (action === "list") {
    const items: any[] = Array.isArray(result?.items) ? result.items : [];
    if (items.length === 0) return "No schedules.";
    const lines = [`${items.length} schedules:`];
    for (const s of items) {
      const parts = [
        `${s.cron} ${s.timezone}`,
        s.enabled === false ? "disabled" : "enabled",
        s.private ? "private" : null,
        s.next_run_at ? `next ${s.next_run_at}` : null,
      ];
      lines.push(`- ${s.id}: "${oneLine(s.name, 120)}" (${parts.filter(Boolean).join(", ")})`);
    }
    return lines.join("\n");
  }
  if (action === "runs") {
    const items: any[] = Array.isArray(result?.items) ? result.items : [];
    if (items.length === 0) return "No runs.";
    const lines = [`${items.length} runs:`];
    for (const r of items) {
      const parts = [r.outcome ?? "open", r.session_id ? `session ${r.session_id}` : null];
      lines.push(`- ${r.id}: planned ${r.planned_at} (${parts.filter(Boolean).join(", ")})`);
    }
    return lines.join("\n");
  }
  return JSON.stringify(result ?? {}, null, 2);
}

/** The arguments for the server. Empty values are dropped. Only `update` keeps a `null` of model and branch. */
export function buildArgs(action: string, params: any): Record<string, unknown> {
  const args: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(params ?? {})) {
    if (key === "action" || value === undefined) continue;
    if (value === null) {
      if (action === "update" && (CLEARABLE as readonly string[]).includes(key)) args[key] = null;
      continue;
    }
    args[key] = value;
  }
  return args;
}

/** Run one call of `perry_schedule`. Exported for the test. */
export async function perrySchedule(config: ScheduleToolConfig, params: any, signal?: AbortSignal) {
  const action = typeof params?.action === "string" ? params.action : "";
  if (!(SCHEDULE_ACTIONS as readonly string[]).includes(action)) {
    return failure(`action must be one of: ${SCHEDULE_ACTIONS.join(", ")}`);
  }
  const args = buildArgs(action, params);
  const timeout = AbortSignal.timeout(config.timeoutMs ?? ACTION_TIMEOUT_MS);
  const combined = signal ? AbortSignal.any([signal, timeout]) : timeout;
  try {
    const response = await fetch(`${config.baseUrl}/agent-actions`, {
      method: "POST",
      headers: { authorization: `Bearer ${config.token}`, "content-type": "application/json" },
      body: JSON.stringify({ tool: "perry_schedule", action, args }),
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

export function registerScheduleTool(pi: any) {
  const config = readScheduleToolConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "perry_schedule",
    label: "Perry schedule",
    description: SCHEDULE_DESCRIPTION,
    parameters: SCHEDULE_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return perrySchedule(config, params ?? {}, signal);
    },
  });
}
