// Perry pi extension, part 5: the `list_runners` and `run_on` tools (design-v6 section 5, WI-090).
//
// The agent runs here, in the workspace container (the home runner). A *runner* in these tools is
// another machine that only runs commands. `run_on` sends a snapshot of the working directory
// to it, runs a shell command there and returns the output. The runner of this container does
// the work (snapshot, bundle, merge). The extension calls its loopback API, like `delegate`
// does:
//
// - `GET /runners` lists the runners.
// - `POST /exec` starts a command and returns an id. `GET /exec/<id>/result` is a long poll.
//   `POST /exec/<id>/abort` cancels the command on the runner.
//
// The code uses only syntax that Node can run without a build step, and no import.

type Env = Record<string, string | undefined>;

export interface RunnersConfig {
  baseUrl: string;
  token: string;
}

const POLL_RETRY_LIMIT = 5;
/** How long a call waits for the end of a command after an abort (ms). */
const ABORT_WAIT_MS = 30_000;

export const RUN_ON_PARAMETERS = {
  type: "object",
  properties: {
    target: {
      type: "string",
      description:
        "The executor to use: its name (see list_runners), or a label selector such as os=macos " +
        "or os=linux,arch=arm64. A selector picks the first online executor that matches.",
    },
    command: { type: "string", description: "The shell command line to run on the executor." },
    timeout_s: {
      type: "integer",
      minimum: 1,
      maximum: 7200,
      description: "Stop the command after this many seconds. The default is 600, the maximum is 7200.",
    },
    sync_back: {
      type: "boolean",
      description:
        "Set it to true when the command changes files that you want in your working directory " +
        "(a formatter, a code generator, a lock file update). The changes come back after the " +
        "command and merge into your files. The default is false.",
    },
    include: {
      type: "array",
      items: { type: "string" },
      description:
        "Gitignore-style patterns of ignored files to send too, for example .env or config/local.*. " +
        "Git ignores these files, so they stay here by default. At most 10 MiB go this way.",
    },
    exclude: {
      type: "array",
      items: { type: "string" },
      description: "Gitignore-style patterns of files not to send, for example data/ or *.mov.",
    },
  },
  required: ["target", "command"],
  additionalProperties: false,
} as const;

export const LIST_RUNNERS_PARAMETERS = {
  type: "object",
  properties: {},
  additionalProperties: false,
} as const;

/** Read the settings from the environment. `null` means: do not register the tools. */
export function readRunnersConfig(env: Env): RunnersConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

class HttpError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

async function call(
  config: RunnersConfig,
  method: string,
  path: string,
  body?: unknown,
  signal?: AbortSignal,
): Promise<any> {
  const response = await fetch(`${config.baseUrl}${path}`, {
    method,
    headers: {
      authorization: `Bearer ${config.token}`,
      ...(body === undefined ? {} : { "content-type": "application/json" }),
    },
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
  if (!response.ok) throw new HttpError(response.status, json?.message ?? (text || response.statusText));
  return json;
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal?.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });
}

function failure(text: string, details: Record<string, unknown> = { status: "failed" }) {
  return { content: [{ type: "text", text }], details, isError: true };
}

/** The text of the runner list for the model. */
export function formatRunners(answer: any): string {
  const runners: any[] = Array.isArray(answer?.runners) ? answer.runners : [];
  if (runners.length === 0) {
    return "No executor is available for this workspace. Ask the user to add one in Settings > Instance > Executors.";
  }
  const lines = ["Executors for this workspace. Call run_on with target=<name> or a selector such as os=<os>:"];
  for (const r of runners) {
    const labels = Object.entries(r.labels ?? {})
      .map(([k, v]) => `${k}=${v}`)
      .join(", ");
    lines.push(`- ${r.name} (${r.status}): ${labels || "no labels"}`);
  }
  return lines.join("\n");
}

/** Run one call of `list_runners`. Exported for the test. */
export async function listRunners(config: RunnersConfig, signal?: AbortSignal) {
  try {
    const answer = await call(config, "GET", "/runners", undefined, signal);
    return { content: [{ type: "text", text: formatRunners(answer) }], details: answer };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return failure(`cannot list the executors: ${message}`);
  }
}

function seconds(ms: unknown): string {
  return typeof ms === "number" ? `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s` : "?";
}

/** The text of a result of `run_on` for the model. */
export function formatRun(outcome: any): { text: string; isError: boolean } {
  if (outcome?.status === "cancelled") return { text: "the command was cancelled", isError: true };
  if (outcome?.status === "failed") {
    return { text: `run_on failed (${outcome.code}): ${outcome.message}`, isError: true };
  }
  const lines: string[] = [];
  let isError = false;
  const exit = outcome?.exit_code;
  if (outcome?.error === "timeout") {
    lines.push(`The command on ${outcome.target} hit its time limit and was stopped after ${seconds(outcome.duration_ms)}.`);
    isError = true;
  } else if (outcome?.error) {
    lines.push(`The command on ${outcome.target} failed: ${outcome.error} (${seconds(outcome.duration_ms)}).`);
    isError = true;
  } else if (exit === 0) {
    lines.push(`The command on ${outcome.target} ended with exit code 0 in ${seconds(outcome.duration_ms)}.`);
  } else {
    lines.push(`The command on ${outcome?.target} ended with exit code ${exit ?? "none (a signal)"} in ${seconds(outcome?.duration_ms)}.`);
    isError = true;
  }
  const output = typeof outcome?.output === "string" ? outcome.output : "";
  if (outcome?.output_truncated) lines.push("The output is cut. These are the last characters.");
  lines.push(output.length > 0 ? `Output (stdout and stderr together):\n${output}` : "The command printed nothing.");
  const sync = outcome?.sync_back;
  if (sync) {
    const written: string[] = sync.written ?? [];
    const deleted: string[] = sync.deleted ?? [];
    const conflicts: any[] = sync.conflicts ?? [];
    if (written.length > 0) lines.push(`Files that came back into your working directory: ${written.join(", ")}.`);
    if (deleted.length > 0) lines.push(`Files that the command deleted (removed here too): ${deleted.join(", ")}.`);
    if (conflicts.length > 0) {
      lines.push("Files that were NOT changed here, because of a conflict:");
      for (const c of conflicts) lines.push(`- ${c.path}: ${c.reason}`);
      if (sync.result_ref) {
        lines.push(`Read the version of the executor with: git show ${sync.result_ref}:<path>`);
      }
    }
    if (written.length + deleted.length + conflicts.length === 0) {
      lines.push(sync.note ? `sync_back: ${sync.note}.` : "sync_back: no file came back.");
    } else if (sync.note) {
      lines.push(`sync_back: ${sync.note}.`);
    }
  }
  return { text: lines.join("\n"), isError };
}

/** Run one call of `run_on`. Exported for the test. */
export async function runOn(
  config: RunnersConfig,
  params: {
    target: string;
    command: string;
    timeout_s?: number;
    sync_back?: boolean;
    include?: string[];
    exclude?: string[];
  },
  signal: AbortSignal | undefined,
  onUpdate: ((partial: any) => void) | undefined,
  retryDelayMs = 500,
) {
  if (signal?.aborted) return failure("the run_on call was aborted before it started", { status: "cancelled" });
  let execId: string;
  try {
    // The POST does not use the abort signal: the runner can start the command while we stop
    // to wait, and we must then cancel it. It does not retry: a second POST would run twice.
    const started = await call(config, "POST", "/exec", {
      target: params.target,
      command: params.command,
      timeout_s: params.timeout_s,
      sync_back: params.sync_back,
      include: params.include,
      exclude: params.exclude,
    });
    execId = started.exec_id;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return failure(`cannot start the command: ${message}`);
  }
  onUpdate?.({
    content: [{ type: "text", text: `running on ${params.target}` }],
    details: { status: "running", target: params.target },
  });

  let abortSent = false;
  let abortedAt = 0;
  const sendAbort = async () => {
    if (abortSent) return;
    abortSent = true;
    abortedAt = Date.now();
    try {
      await call(config, "POST", `/exec/${execId}/abort`, {});
    } catch {
      // The command may have ended already.
    }
  };
  const onAbort = () => void sendAbort();
  signal?.addEventListener("abort", onAbort, { once: true });
  if (signal?.aborted) onAbort();

  try {
    let errors = 0;
    for (;;) {
      if (abortSent && Date.now() - abortedAt > ABORT_WAIT_MS) {
        return failure("the command was aborted", { status: "cancelled", target: params.target });
      }
      let outcome: any;
      try {
        outcome = await call(config, "GET", `/exec/${execId}/result`);
        errors = 0;
      } catch (error) {
        errors += 1;
        const message = error instanceof Error ? error.message : String(error);
        if ((error instanceof HttpError && error.status < 500) || errors >= POLL_RETRY_LIMIT) {
          return failure(`cannot read the result of the command: ${message}`);
        }
        await sleep(retryDelayMs * errors);
        continue;
      }
      if (outcome?.status === "running") continue;
      const { text, isError } = formatRun(outcome);
      return {
        content: [{ type: "text", text }],
        details: outcome,
        ...(isError ? { isError: true } : {}),
      };
    }
  } finally {
    signal?.removeEventListener("abort", onAbort);
  }
}

export function registerRunners(pi: any) {
  const config = readRunnersConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "list_runners",
    label: "List executors",
    description:
      "List the executors that this workspace can use: other machines that run commands for you, " +
      "with their name, whether they are online, and their labels (os, arch, and others). " +
      "You run in a Linux container. An executor is the way to use macOS (xcodebuild, swift, Apple tools), " +
      "another operating system or CPU, or a machine with more power. " +
      "Call it before run_on when you do not know which executor you need.",
    parameters: LIST_RUNNERS_PARAMETERS,
    async execute(_toolCallId: string, _params: any, signal: AbortSignal | undefined) {
      return listRunners(config, signal);
    },
  });
  pi.registerTool({
    name: "run_on",
    label: "Run on executor",
    description:
      "Run a shell command on an executor (another machine) and wait for the result. " +
      "Use it when the command cannot run in your container: macOS tools, another operating system or CPU, " +
      "or a heavy build. Run normal commands with your own shell tool.\n\n" +
      "How it works: Perry sends a snapshot of your working directory to the executor. The snapshot has your " +
      "uncommitted changes and new files, but not the files that git ignores. The executor keeps one checkout " +
      "for this session, so build output (target/, node_modules/) stays there between calls and later calls " +
      "are fast. The command runs in the root of the checkout with the login shell. " +
      "The result has the exit code and the output (stdout and stderr together, the last 50,000 characters).\n\n" +
      "target: an executor name from list_runners, or a selector such as os=macos or os=linux,arch=arm64.\n" +
      "sync_back: by default, changes that the command makes stay on the executor. Set sync_back=true when you " +
      "want them here (a formatter, a code generator, a lock file). Changed and new files (not ignored by git) come back and merge into your " +
      "working directory. A file that changed here and on the executor is not overwritten: the result lists it " +
      "as a conflict.\n" +
      "include: ignored files that the command needs, such as .env or config/local.*. They go to the executor " +
      "with mode 0600 and are never committed. Use it only for files that the command needs.\n" +
      "exclude: files that the executor does not need, such as big data folders.\n\n" +
      "You can call run_on more than once in one turn to run on different executors at the same time. " +
      "Do not put secrets in the command line.",
    parameters: RUN_ON_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined, onUpdate: any) {
      return runOn(config, params ?? {}, signal, onUpdate);
    },
  });
}
