// Perry pi extension, part 10: the `perry_config` tool (design-v10 sections 4.1 and 6, WI-160).
//
// The tool changes the configuration of Perry: config files, pi settings, providers, the
// environment, secrets, SSH keys, dotfiles, projects and workspace links. It has the scopes
// `workspace` and `instance`. The area `ssh_keys` also has the scope `user` (WI-168).
//
// This part checks nothing that matters for safety. The server finds the user, checks the level and
// the right, asks the user in the app when it must, and writes the record. A call that goes around
// this part gets the same checks. This part only builds the request and shows the answer.
//
// The call goes to `POST /agent-actions` of the runner loopback with the body
// `{tool: "perry_config", action: "<scope>.<area>.<action>", args}`. The server can wait up to 10
// minutes for the user, so the route waits up to 11 minutes. The global `fetch` of Node stops after
// 5 minutes without response headers. So this part uses `node:http`, which has no such limit, and
// its own timer of 11 minutes and a little more.
//
// The code uses only syntax that Node can run without a build step.

import http from "node:http";
import https from "node:https";

export const TOOL_NAME = "perry_config";
/** The route waits at most 11 minutes. This part waits a little longer, so the route answers first. */
export const WAIT_MS = 11 * 60 * 1000 + 15_000;
const RESULT_MAX_CHARS = 60_000;

type Env = Record<string, string | undefined>;

export interface ConfigToolConfig {
  baseUrl: string;
  token: string;
}

/**
 * The actions of each area. The instance scope has no projects and no links. The scope `user` has
 * the area `ssh_keys` only. There is no `import` and no passphrase for an SSH key: a private key
 * never goes through a tool call.
 */
export const AREAS: Record<string, { actions: string[]; instance: boolean; user?: boolean }> = {
  files: { actions: ["list", "read", "write", "delete"], instance: true },
  pi_settings: { actions: ["schema", "get", "set"], instance: true },
  providers: { actions: ["list", "set", "delete", "discover"], instance: true },
  discovery_providers: { actions: ["list", "set", "delete", "refresh"], instance: true },
  env: { actions: ["get", "set", "unset"], instance: true },
  secrets: { actions: ["list", "set", "delete"], instance: true },
  ssh_keys: { actions: ["list", "generate", "delete"], instance: true, user: true },
  dotfiles: { actions: ["list", "read", "write", "delete"], instance: true },
  projects: { actions: ["list", "branches", "add", "update", "archive", "delete"], instance: false },
  links: { actions: ["list", "create", "remove"], instance: false },
};

const ALL_ACTIONS = [...new Set(Object.values(AREAS).flatMap((area) => area.actions))];

/** The names of the arguments of an action. All other fields of the tool call go to the server. */
const ARGUMENT_NAMES = [
  "path",
  "content",
  "key",
  "value",
  "id",
  "provider",
  "api_key",
  "base_url",
  "name",
  "project",
  "slug",
  "git_url",
  "default_branch",
  "q",
  "limit",
  "workspace",
  "link",
];

export const PARAMETERS = {
  type: "object",
  properties: {
    scope: { type: "string", enum: ["workspace", "instance", "user"], description: "workspace: this workspace. instance: all workspaces (admin, private session only). user: your own SSH keys (area ssh_keys, private session only)." },
    area: { type: "string", enum: Object.keys(AREAS), description: "What to change." },
    action: { type: "string", enum: ALL_ACTIONS, description: "What to do in the area. See the list in the tool text." },
    path: { type: "string", description: "files: the path of the config file, for example AGENTS.md or settings.json. dotfiles: the path under the home folder, for example .gitconfig." },
    content: { type: "string", description: "files write and dotfiles write: the whole new content of the file." },
    key: { type: "string", description: "pi_settings: the setting key (top-level key of settings.json)." },
    value: { description: "pi_settings set: the new JSON value (null removes the key). env set and secrets set: the text value." },
    id: { type: "string", description: "providers and discovery_providers: the provider id." },
    provider: { type: "object", description: "providers set: the entry of the provider for models.json (baseUrl, api, models, ...). discovery_providers set: the entry for perry-providers.json (baseUrl, api, name, include, exclude, defaults, overrides). No key in it." },
    api_key: { type: "string", description: "providers set and discovery_providers set: the API key. It goes to the secret provider.<id>. providers discover: a key for this call only." },
    base_url: { type: "string", description: "providers discover: the base URL of the endpoint." },
    name: { type: "string", description: "env and secrets: the name. ssh_keys generate and delete: the name of the key. projects add: the name of the project." },
    project: { type: "string", description: "projects: the id or the slug of the project." },
    slug: { type: "string", description: "projects add: the slug of the new project." },
    git_url: { type: "string", description: "projects add: the git URL to clone." },
    default_branch: { type: "string", description: "projects add and update: the default branch." },
    q: { type: "string", description: "projects branches: a text that the branch name has." },
    limit: { type: "integer", minimum: 1, maximum: 50, description: "projects branches: the most branches." },
    workspace: { type: "string", description: "links create: the id or slug of the other workspace." },
    link: { type: "string", description: "links remove: the id of the link (from links list)." },
  },
  required: ["scope", "area", "action"],
  additionalProperties: false,
} as const;

export const DESCRIPTION =
  "Read and change the configuration of Perry from this session. " +
  "Fields: scope (workspace or instance), area, action, and the arguments of the action.\n" +
  "Areas and actions:\n" +
  "- files: list, read (path), write (path, content), delete (path). Config files: AGENTS.md, prompts, skills, extensions, settings.json, models.json.\n" +
  "- pi_settings: schema (key optional), get (key optional), set (key, value). Use schema first to see the keys and their types.\n" +
  "- providers: list, set (id, provider, api_key optional), delete (id), discover (base_url, api_key optional). A provider is an entry of models.json. The key goes to a secret and never into the file. discover asks an endpoint for its model ids from the workspace container.\n" +
  "- discovery_providers: list, set (id, provider, api_key optional), delete (id), refresh (id). A provider that discovers its models from the endpoint (an entry of perry-providers.json). Use this for a custom OpenAI-compatible endpoint. One call adds it: area discovery_providers, action set, id \"lab\", provider {\"baseUrl\": \"https://example.org/v1\", \"api\": \"openai-completions\"}, api_key optional (omit it for a server that needs no key; the provider then has no key). The key goes to the secret provider.<id> and never into the file. baseUrl has no query, no fragment and no key in it. refresh asks the endpoint again and gives the models of the provider; a failed fetch can give the last good list. An id is in providers or in discovery_providers, not in both. A running session sees new models after a restart.\n" +
  "- env: get, set (name, value), unset (name).\n" +
  "- secrets: list (names only), set (name, value), delete (name). A secret value is never read back. Names: provider.<id> for an API key, git.<host> for a git credential.\n" +
  "- ssh_keys: list, generate (name), delete (name). Scopes: workspace, instance and user. generate makes an ed25519 key without a passphrase and gives you the public key, which the user can add to a git host. A private key and a passphrase never go through this tool, and there is no import: tell the user to import a key or to set a passphrase in the settings of the app. The user scope is for the keys of the user and works only in a private session of that user.\n" +
  "- dotfiles: list, read (path), write (path, content), delete (path). A dotfile is a file under the home folder of the container, for example .gitconfig. A workspace file replaces an instance file with the same path. Perry never shows the content of a file that can hold a token or a key (for example .npmrc, .netrc, .git-credentials, a private key): read gives the size only, and a write shows the sizes only in the dialog. Do not write back the text <redacted>.\n" +
  "- projects (workspace only): list, branches (project), add (slug, name, git_url), update (project, name or default_branch), archive (project), delete (project).\n" +
  "- links (workspace only): list, create (workspace), remove (link). A link lets two workspaces list and message the sessions of each other.\n" +
  "The scope instance is for config files, pi settings, providers, discovery providers, env, secrets, SSH keys and dotfiles of all workspaces. It works only for an admin in a private session.\n" +
  "Confirmation: in a shared session, each change needs a confirmation of the user in the app, except projects add, update and archive. " +
  "Reads never need one. In a private session, workspace changes and changes of the user keys need none, but each instance change needs one. " +
  "A confirmation can take minutes: the call waits for the user for up to 10 minutes. If the user says no or does not answer, nothing changes. Do not call again at once.\n" +
  "A file or dotfile change shows the user the path and a short diff. A secret change shows only the name. An SSH key change shows the name and the public data.\n" +
  "Secrets: a secret value that you pass here or that the user types in the chat stays in the transcript of this session. " +
  "Tell the user this before you ask for a value. If the user wants to keep a value out of the transcript, tell the user to set it in the settings of the app.";

/** Read the settings from the environment. `null` means: no runner loopback. */
export function readConfigToolConfig(env: Env): ConfigToolConfig | null {
  const baseUrl = env.PERRY_DELEGATE_URL;
  const token = env.PERRY_DELEGATE_TOKEN;
  if (!baseUrl || !token) return null;
  return { baseUrl: baseUrl.replace(/\/+$/, ""), token };
}

/** The server key of an action, or an error text for a combination that does not exist. */
export function actionKey(params: any): { key: string } | { error: string } {
  const scope = params?.scope;
  const area = params?.area;
  const action = params?.action;
  if (scope !== "workspace" && scope !== "instance" && scope !== "user") {
    return { error: "scope must be workspace, instance or user" };
  }
  const spec = typeof area === "string" ? AREAS[area] : undefined;
  if (!spec) return { error: `area must be one of: ${Object.keys(AREAS).join(", ")}` };
  if (scope === "instance" && !spec.instance) return { error: `the area ${area} has no instance scope` };
  if (scope === "user" && !spec.user) return { error: "the scope user has the area ssh_keys only" };
  if (typeof action !== "string" || !spec.actions.includes(action)) {
    return { error: `the area ${area} has these actions: ${spec.actions.join(", ")}` };
  }
  return { key: `${scope}.${area}.${action}` };
}

/** The arguments of the call: the known fields that the model gave. */
export function actionArgs(params: any): Record<string, unknown> {
  const args: Record<string, unknown> = {};
  for (const name of ARGUMENT_NAMES) {
    if (params && params[name] !== undefined) args[name] = params[name];
  }
  return args;
}

interface HttpAnswer {
  status: number;
  text: string;
}

/** One POST with `node:http`. It has no limit for the time to the response headers. */
export function postJson(
  config: ConfigToolConfig,
  path: string,
  body: unknown,
  signal: AbortSignal | undefined,
  timeoutMs: number,
): Promise<HttpAnswer> {
  return new Promise((resolve, reject) => {
    const url = new URL(`${config.baseUrl}${path}`);
    const transport = url.protocol === "https:" ? https : http;
    const payload = JSON.stringify(body);
    let timer: ReturnType<typeof setTimeout> | undefined;
    let done = false;
    const finish = (fn: () => void) => {
      if (done) return;
      done = true;
      if (timer) clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      fn();
    };
    const request = transport.request(
      url,
      {
        method: "POST",
        agent: false,
        headers: {
          authorization: `Bearer ${config.token}`,
          "content-type": "application/json",
          "content-length": Buffer.byteLength(payload),
        },
      },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk: Buffer) => chunks.push(chunk));
        response.on("end", () =>
          finish(() => resolve({ status: response.statusCode ?? 0, text: Buffer.concat(chunks).toString("utf8") })),
        );
        response.on("error", (error: Error) => finish(() => reject(error)));
      },
    );
    const onAbort = () => {
      request.destroy();
      finish(() => reject(new Error("the call was cancelled")));
    };
    request.on("error", (error: Error) => finish(() => reject(error)));
    timer = setTimeout(() => {
      request.destroy();
      finish(() => reject(new Error("the server did not answer in time")));
    }, timeoutMs);
    if (signal?.aborted) return onAbort();
    signal?.addEventListener("abort", onAbort, { once: true });
    request.end(payload);
  });
}

const CODE_TEXT: Record<string, string> = {
  denied: "The user said no. Nothing changed.",
  confirm_timeout: "The user did not answer in time. Nothing changed.",
  cancelled: "The session stopped before the user answered. Nothing changed.",
  conflict: "The target changed after the plan, or it exists already. Read it again and try again.",
  forbidden: "Not allowed.",
};

function failure(prefix: string, message: string) {
  return {
    content: [{ type: "text", text: `${prefix}: ${message}` }],
    details: { status: "failed" },
    isError: true,
  };
}

/** Run one call of `perry_config`. Exported for the test. */
export async function perryConfig(
  config: ConfigToolConfig,
  params: any,
  signal?: AbortSignal,
  options: { timeoutMs?: number } = {},
) {
  const prefix = "perry_config failed";
  const resolved = actionKey(params);
  if ("error" in resolved) return failure(prefix, resolved.error);
  try {
    const answer = await postJson(
      config,
      "/agent-actions",
      { tool: TOOL_NAME, action: resolved.key, args: actionArgs(params) },
      signal,
      options.timeoutMs ?? WAIT_MS,
    );
    let json: any = null;
    try {
      json = answer.text ? JSON.parse(answer.text) : null;
    } catch {
      // Keep the raw text for the error message.
    }
    if (answer.status < 200 || answer.status >= 300) {
      const known = typeof json?.code === "string" ? CODE_TEXT[json.code] : undefined;
      const message = json?.message ?? (answer.text || `HTTP ${answer.status}`);
      return failure(prefix, known && !String(message).includes(known) ? `${known} ${message}` : String(message));
    }
    const result = json?.result ?? null;
    let text = JSON.stringify(result, null, 2) ?? "null";
    if (text.length > RESULT_MAX_CHARS) {
      text = `${text.slice(0, RESULT_MAX_CHARS)}\n... (the answer is cut at ${RESULT_MAX_CHARS} characters)`;
    }
    return { content: [{ type: "text", text }], details: result };
  } catch (error) {
    return failure(prefix, error instanceof Error ? error.message : String(error));
  }
}

export function registerConfigTool(pi: any) {
  const config = readConfigToolConfig(process.env);
  if (!config) return;
  pi.registerTool({
    name: TOOL_NAME,
    label: "Perry config",
    description: DESCRIPTION,
    parameters: PARAMETERS,
    async execute(_toolCallId: string, params: any, signal: AbortSignal | undefined) {
      return perryConfig(config, params ?? {}, signal);
    },
  });
}
