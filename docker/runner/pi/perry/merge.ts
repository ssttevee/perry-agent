// Perry pi extension, part 3: merge back delivery (design-v4 section 5.3, WI-066).
//
// A side chat can add its text to the next prompt of its parent. The server sends the text and
// a merge id with the prompt. The runner keeps them for the session until the prompt ends. This
// part runs in the pi process of the parent (a session that is not a side chat or a delegate):
//
// - Hook `before_agent_start`: asks the runner for the pending context (`GET /context/pending`)
//   and returns it as the custom message `perry-merge-back` with `details.merge_id`. The
//   server marks the merge delivered when it sees that message in the event stream.
// - The hook can run again in the same turn, and the runner gives the same text each time. The
//   part sends one message for each merge id. It forgets the id when the run has settled
//   (`agent_settled`), so the next prompt with the same merge id (the first one did not reach
//   the transcript) sends the text again.
// - A failed call adds no context and does not stop the turn. The merge stays pending.
//
// The code uses only syntax that Node can run without a build step, and no import.

export const MERGE_TYPE = "perry-merge-back";
const HOOK_TIMEOUT_MS = 10_000;

type Env = Record<string, string | undefined>;

export interface MergeConfig {
  baseUrl: string;
  token: string;
}

/** Read the settings from the environment. `null` means: this session gets no merge back. */
export function readMergeConfig(env: Env): MergeConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  // Only a main session takes a merge back (depth 0, not a side chat).
  if (!baseUrl || !token || env.PERRY_SESSION_KIND === "side_chat" || (env.PERRY_DELEGATE_DEPTH ?? "0") !== "0") {
    return null;
  }
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

/** Ask the runner for the pending merge. Returns `null` for none, and for any failure. */
async function pending(config: MergeConfig, signal?: AbortSignal): Promise<any> {
  try {
    const response = await fetch(`${config.baseUrl}/context/pending`, {
      headers: { authorization: `Bearer ${config.token}` },
      signal,
    });
    if (!response.ok) return null;
    const json: any = await response.json();
    const merge = json?.merge;
    if (!merge || typeof merge.merge_id !== "string" || typeof merge.text !== "string" || merge.text.length === 0) {
      return null;
    }
    return merge;
  } catch {
    return null;
  }
}

export interface MergeState {
  /** The merge id that this process has sent in the current run. */
  sent: string | null;
}

/**
 * The message for the next run, or `null` when there is nothing to add. Exported for the test.
 */
export async function mergeMessage(config: MergeConfig, state: MergeState, signal?: AbortSignal) {
  const merge = await pending(config, signal);
  if (!merge || merge.merge_id === state.sent) return null;
  state.sent = merge.merge_id;
  return {
    customType: MERGE_TYPE,
    content: merge.text,
    display: true,
    details: { merge_id: merge.merge_id, side_chat_id: merge.side_chat_id ?? null },
  };
}

export function registerMerge(pi: any) {
  const config = readMergeConfig(process.env);
  if (!config) return;
  const state: MergeState = { sent: null };
  pi.on("before_agent_start", async (event: any) => {
    // An extension message that starts a run has no user prompt. The merge waits for a prompt.
    if (event?.messageType === "custom") return undefined;
    const message = await mergeMessage(config, state, AbortSignal.timeout(HOOK_TIMEOUT_MS));
    return message ? { message } : undefined;
  });
  pi.on("agent_settled", async () => {
    state.sent = null;
  });
}
