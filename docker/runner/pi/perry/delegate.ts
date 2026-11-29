// Perry pi extension, part 1: the `delegate` tool (design-v2 section 7.2).
//
// The tool asks the runner (loopback HTTP API) to start a delegate session. It then waits for
// the result of the first run of that session. The code uses only syntax that Node can run
// without a build step, and no import, so the test can load it without pi.

const POLL_RETRY_LIMIT = 5;
const CREATE_RETRY_LIMIT = 3;

type Env = Record<string, string | undefined>;

interface Config {
  baseUrl: string;
  token: string;
  sessionId: string;
}

interface Delegate {
  session_id: string;
}

interface Outcome {
  status: "done" | "failed" | "aborted" | "running";
  text?: string;
  usage?: unknown;
}

export const DELEGATE_PARAMETERS = {
  type: "object",
  properties: {
    task: {
      type: "string",
      description: "The full task for the delegate. The delegate has none of your context.",
    },
    title: { type: "string", description: "A short title for the delegate session." },
    model: { type: "string", description: "Model id for the delegate. The default is your model." },
  },
  required: ["task"],
  additionalProperties: false,
} as const;

/** Read the settings from the environment. `null` means: do not register the tool. */
export function readConfig(env: Env): Config | null {
  const depth = env.PERRY_DELEGATE_DEPTH ?? "0";
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  const sessionId = env.PERRY_SESSION_ID;
  if (depth !== "0" || !baseUrl || !token || !sessionId) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token, sessionId };
}

class HttpError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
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

async function call(
  config: Config,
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
  if (!response.ok) {
    throw new HttpError(response.status, json?.message ?? (text || response.statusText));
  }
  return json;
}

function failure(message: string, sessionId?: string) {
  return {
    content: [{ type: "text", text: message }],
    details: { session_id: sessionId, status: "failed" },
    isError: true,
  };
}

interface CreateOutcome {
  created?: Delegate;
  error: string;
}

/** Resolves when the signal fires. */
function abortion(signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) resolve();
    else signal.addEventListener("abort", () => resolve(), { once: true });
  });
}

async function abortSession(config: Config, sessionId: string): Promise<void> {
  try {
    await call(config, "POST", `/delegates/${sessionId}/abort`, {});
  } catch {
    // The runner cannot abort a delegate that has ended. This is fine.
  }
}

/**
 * Ask the runner for the delegate. A retry uses the same key, so the server makes one session.
 * The runner answers `queued` when the parent has too many open delegates. The call then asks
 * again with the same key, and it does not count as an error. The loop stops when the signal
 * has fired. An answer that is already on its way is still returned.
 */
async function createDelegate(
  config: Config,
  toolCallId: string,
  params: { task: string; title?: string; model?: string },
  signal: AbortSignal | undefined,
  onUpdate: ((partial: any) => void) | undefined,
  retryDelayMs: number,
): Promise<CreateOutcome> {
  let lastError = "";
  let queued = false;
  for (let attempt = 0; attempt < CREATE_RETRY_LIMIT; attempt++) {
    if (signal?.aborted) return { error: "the delegate call was aborted before it started" };
    try {
      const answer = await call(config, "POST", "/delegates", {
        parent_session_id: config.sessionId,
        tool_call_id: toolCallId,
        task: params.task,
        title: params.title,
        model: params.model,
      });
      if (answer?.status === "queued") {
        if (!queued) {
          queued = true;
          onUpdate?.({
            content: [{ type: "text", text: "waiting for a free delegate slot" }],
            details: { status: "queued" },
          });
        }
        attempt -= 1;
        continue;
      }
      return { created: answer, error: "" };
    } catch (error) {
      lastError = error instanceof Error ? error.message : String(error);
      // A 4xx answer is final. A network error or a 5xx answer can be retried.
      if (error instanceof HttpError && error.status < 500) break;
      await sleep(retryDelayMs * (attempt + 1), signal);
    }
  }
  return { error: `cannot start the delegate: ${lastError}` };
}

/** Run one delegate call. Exported for the test. */
export async function runDelegate(
  config: Config,
  toolCallId: string,
  params: { task: string; title?: string; model?: string },
  signal: AbortSignal | undefined,
  onUpdate: ((partial: any) => void) | undefined,
  retryDelayMs = 500,
) {
  // 1. Create the delegate. The POST does not use the abort signal: the server can make the
  // delegate while we stop to wait, and we must then abort it (see below).
  const creating = createDelegate(config, toolCallId, params, signal, onUpdate, retryDelayMs);
  let outcome: CreateOutcome | "aborted";
  if (signal) {
    outcome = await Promise.race([creating, abortion(signal).then(() => "aborted" as const)]);
  } else {
    outcome = await creating;
  }
  if (outcome === "aborted") {
    // The POST may still make a delegate. When its answer comes, abort that delegate.
    void creating.then((late) => (late.created ? abortSession(config, late.created.session_id) : undefined));
    return {
      content: [{ type: "text", text: "the delegate call was aborted" }],
      details: { status: "aborted" },
      isError: true,
    };
  }
  if (!outcome.created) return failure(outcome.error);
  const created = outcome.created;
  const sessionId = created.session_id;
  onUpdate?.({
    content: [{ type: "text", text: `delegate ${sessionId} runs` }],
    details: { session_id: sessionId, status: "running" },
  });

  // 2. Abort: ask the runner to abort the delegate run.
  let abortSent = false;
  const sendAbort = async () => {
    if (abortSent) return;
    abortSent = true;
    await abortSession(config, sessionId);
  };
  const onAbort = () => void sendAbort();
  signal?.addEventListener("abort", onAbort, { once: true });

  // 3. Wait for the result (long poll).
  try {
    let errors = 0;
    for (;;) {
      if (signal?.aborted) {
        await sendAbort();
        return {
          content: [{ type: "text", text: "the delegate was aborted" }],
          details: { session_id: sessionId, status: "aborted" },
          isError: true,
        };
      }
      let outcome: Outcome;
      try {
        outcome = await call(config, "GET", `/delegates/${sessionId}/result`, undefined, signal);
        errors = 0;
      } catch (error) {
        if (signal?.aborted) continue;
        errors += 1;
        const message = error instanceof Error ? error.message : String(error);
        if ((error instanceof HttpError && error.status < 500) || errors >= POLL_RETRY_LIMIT) {
          return failure(`cannot read the delegate result: ${message}`, sessionId);
        }
        await sleep(retryDelayMs * errors, signal);
        continue;
      }
      if (outcome.status === "running") continue;
      const text = outcome.text?.length ? outcome.text : `(the delegate ${outcome.status} with no text)`;
      return {
        content: [{ type: "text", text }],
        details: { session_id: sessionId, status: outcome.status, usage: outcome.usage },
        ...(outcome.status === "done" ? {} : { isError: true }),
      };
    }
  } finally {
    signal?.removeEventListener("abort", onAbort);
  }
}

export function registerDelegate(pi: any) {
  const config = readConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "delegate",
    label: "Delegate",
    description:
      "Start a delegate agent for a part of your task and wait for its result. " +
      "The delegate is a separate session in the same project directory. " +
      "It has none of your context, so write a complete task. " +
      "You can call this tool more than once in one turn to run delegates in parallel.",
    parameters: DELEGATE_PARAMETERS,
    async execute(toolCallId: string, params: any, signal: AbortSignal | undefined, onUpdate: any) {
      return runDelegate(config, toolCallId, params, signal, onUpdate);
    },
  });
}
