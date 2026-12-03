// Perry pi extension, part 6: the `perry_update` tool (design-v8 section 7, WI-114).
//
// The tool starts a self-update of the Perry stack. It calls the loopback API of the runner
// (`POST /update`, like `delegate` does). The runner asks the server, and the server checks
// that this session belongs to an instance admin. Other sessions get an error.
//
// The server gets the images, swaps itself, checks the new server and rolls back when the
// check fails. The server then moves the workspaces to the new image, and the workspace
// container of this session is created again. So the agent must end its turn at once. The
// server sends the result to this session as a message that starts with "[Perry]".
//
// The code uses only syntax that Node can run without a build step, and no import.

type Env = Record<string, string | undefined>;

export interface UpdateConfig {
  baseUrl: string;
  token: string;
}

export const PERRY_UPDATE_PARAMETERS = {
  type: "object",
  properties: {
    tag: {
      type: "string",
      description:
        "A tag or a full server image name. A tag, for example dev-1a2b3c4 (a dev build in the " +
        "local registry) or 0.0.2 (a release): Perry pulls the images perry-server, " +
        "perry-workspace and perry-executor with this tag from the registry. A full server image " +
        "name (it has a / or a :), for example ghcr.io/example/perry-server:dev1: Perry uses the " +
        "image from the local Docker (for example loaded with docker load) and pulls it only when " +
        "it is missing. It finds the workspace and executor images with the same name pattern " +
        "and the same tag, and they must exist too.",
    },
  },
  required: ["tag"],
  additionalProperties: false,
} as const;

/** Read the settings from the environment. `null` means: do not register the tool. */
export function readUpdateConfig(env: Env): UpdateConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

function failure(text: string) {
  return { content: [{ type: "text", text }], details: { status: "failed" }, isError: true };
}

/** The text that tells the model what happens next. */
export function formatStarted(updateId: string, tag: string): string {
  return (
    `The update to ${tag} started (update id ${updateId}). ` +
    "Perry gets the new images, swaps the server and moves the workspaces. " +
    "This workspace container will be created again. " +
    "End your turn now: do not call more tools, and do not wait. " +
    "Perry sends the result to this session as a message that starts with [Perry]."
  );
}

/** Run one call of `perry_update`. Exported for the test. */
export async function perryUpdate(config: UpdateConfig, params: any, signal?: AbortSignal) {
  const tag = typeof params?.tag === "string" ? params.tag.trim() : "";
  if (!tag) {
    return failure("tag is required: a tag, for example dev-1a2b3c4, or a full server image name.");
  }
  try {
    const response = await fetch(`${config.baseUrl}/update`, {
      method: "POST",
      headers: { authorization: `Bearer ${config.token}`, "content-type": "application/json" },
      body: JSON.stringify({ tag }),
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
      const message = json?.message ?? (text || response.statusText);
      if (response.status === 409) return failure(`Another update runs already. ${message}`);
      if (response.status === 403) {
        return failure("Only the sessions of an instance admin can update Perry.");
      }
      return failure(`The update did not start: ${message}`);
    }
    const id = String(json?.update_id ?? "");
    return {
      content: [{ type: "text", text: formatStarted(id, tag) }],
      details: { status: "started", update_id: id, tag },
    };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return failure(`The update did not start: ${message}`);
  }
}

export function registerUpdate(pi: any) {
  const config = readUpdateConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: "perry_update",
    label: "Update Perry",
    description:
      "Update the Perry stack that you run in (the server, the workspace image and the Linux executor) " +
      "to the images with the given tag, or to the images of a full server image name. " +
      "Only the sessions of an instance admin can use it. " +
      "Build and push the images first (scripts/dev/images.sh --push), and then call this tool with the tag. " +
      "For a dev build that is only in the local Docker, give the full server image name. " +
      "Perry gets the images, swaps the server, checks it and rolls back when the check fails. " +
      "It refuses an image that the server runs already. " +
      "Your workspace container is created again after the update, so end your turn right after this call. " +
      "Perry tells you the result in a new message that starts with [Perry].",
    parameters: PERRY_UPDATE_PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return perryUpdate(config, params ?? {}, signal);
    },
  });
}
