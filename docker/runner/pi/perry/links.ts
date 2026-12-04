// Perry pi extension, part 3: thread links (design-v5 section 7.1, WI-072).
//
// A prompt can link other threads of the same workspace, or of a linked workspace (WI-147). The server sends the links and a
// delivery id with the prompt. The runner keeps them for the session until the prompt ends. This
// part runs in the pi process of any Perry session:
//
// - Hook `before_agent_start`: asks the runner for the links of the prompt (`GET /context/links`)
//   and returns them as the custom message `perry-thread-links` with `details.delivery_id` and
//   `details.links`. The server marks the links delivered when it sees that message in the
//   event stream.
// - The hook can run again in the same turn, and the runner gives the same links each time. The
//   part sends one message for each delivery id. It forgets the id when the run has settled
//   (`agent_settled`), so a next prompt with the same delivery id (the first message did not
//   reach the transcript) sends the links again.
// - A failed call adds no message and does not stop the turn.
//
// The code uses only syntax that Node can run without a build step, and no import.

export const LINKS_TYPE = "perry-thread-links";
const HOOK_TIMEOUT_MS = 10_000;
const TITLE_MAX = 120;

type Env = Record<string, string | undefined>;

export interface LinksConfig {
  baseUrl: string;
  token: string;
}

/** Read the settings from the environment. `null` means: this session gets no links. */
export function readLinksConfig(env: Env): LinksConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

/** Ask the runner for the links of the prompt. Returns `null` for none, and for any failure. */
async function pending(config: LinksConfig, signal?: AbortSignal): Promise<any> {
  try {
    const response = await fetch(`${config.baseUrl}/context/links`, {
      headers: { authorization: `Bearer ${config.token}` },
      signal,
    });
    if (!response.ok) return null;
    const json: any = await response.json();
    const links = json?.links;
    if (!links || typeof links.delivery_id !== "string" || !Array.isArray(links.links) || links.links.length === 0) {
      return null;
    }
    return links;
  } catch {
    return null;
  }
}

/** The text of the message. It names the threads and the tool. */
export function linksText(links: any[]): string {
  const lines = ["The user linked these threads. Use the read_thread tool to read them."];
  for (const link of links) {
    const title = String(link.title ?? "Untitled").replace(/\s+/g, " ").slice(0, TITLE_MAX);
    const parts = [link.kind, link.status, link.archived ? "archived" : null].filter(Boolean);
    const workspace =
      typeof link.workspace_name === "string" && link.workspace_name
        ? String(link.workspace_name).replace(/\s+/g, " ").slice(0, TITLE_MAX)
        : null;
    if (workspace) {
      // A thread of a linked workspace (WI-147). The name tells the model where it lives.
      lines.push(
        `- "${title}" in the linked workspace "${workspace}" (thread id ${link.id}; ${parts.join(", ")}). Use the read_thread tool with thread="${link.id}"`,
      );
    } else {
      lines.push(`- "${title}" (thread id ${link.id}; ${parts.join(", ")})`);
    }
  }
  return lines.join("\n");
}

export interface LinksState {
  /** The delivery id that this process has sent in the current run. */
  sent: string | null;
}

/** The message for the next run, or `null` when there is nothing to add. Exported for the test. */
export async function linksMessage(config: LinksConfig, state: LinksState, signal?: AbortSignal) {
  const links = await pending(config, signal);
  if (!links || links.delivery_id === state.sent) return null;
  state.sent = links.delivery_id;
  return {
    customType: LINKS_TYPE,
    content: linksText(links.links),
    display: true,
    details: { delivery_id: links.delivery_id, links: links.links },
  };
}

export function registerLinks(pi: any) {
  const config = readLinksConfig(process.env);
  if (!config) return;
  const state: LinksState = { sent: null };
  pi.on("before_agent_start", async (event: any) => {
    // An extension message that starts a run has no user prompt. The links wait for a prompt.
    if (event?.messageType === "custom") return undefined;
    const message = await linksMessage(config, state, AbortSignal.timeout(HOOK_TIMEOUT_MS));
    return message ? { message } : undefined;
  });
  pi.on("agent_settled", async () => {
    state.sent = null;
  });
}
