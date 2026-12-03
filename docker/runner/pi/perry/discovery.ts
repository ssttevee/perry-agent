// Perry pi extension, part 7: the model discovery of custom providers (WI-141).
//
// A custom OpenAI-compatible endpoint lists its models. The user does not want to type each
// model. The file `<agent dir>/perry-providers.json` (made by Perry from the layers) names the
// providers that discover their models. For each provider, this part:
//
// - fetches `GET <baseUrl>/models` (and for LM Studio `<origin>/api/v0/models`),
// - reads the metadata that the endpoint gives (see `endpointMetadata`),
// - filters the ids, fills the missing metadata from the defaults of the provider, and applies
//   the per-model overrides of the user,
// - registers the provider with `pi.registerProvider` (pi waits for an async factory),
// - keeps the last good answer in `<agent dir>/perry-model-cache-<hash of the id>.json`, for a failed fetch,
// - gives `refreshModels` to pi, so the model picker sees new models without a restart. A
//   provider fetches at most once in five minutes.
//
// The file `perry-providers.json` never holds a key. The key is the secret `provider.<id>`,
// which Perry writes to `auth.json` (design section 10). The cache holds no key and no header.
// A failed fetch never stops pi: the part uses the cache, or registers no models, and warns.
//
// The code uses only syntax that Node can run without a build step.

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

type Env = Record<string, string | undefined>;

export const PROVIDERS_FILE = "perry-providers.json";
/** One cache file for each provider, so that two pi processes never write the same file. */
export const cacheFileName = (id: string) =>
  `perry-model-cache-${createHash("sha1").update(id).digest("hex").slice(0, 16)}.json`;
export const FETCH_TIMEOUT_MS = 10_000;
export const MAX_BODY_BYTES = 4 * 1024 * 1024;
export const REFRESH_INTERVAL_MS = 5 * 60 * 1000;
/** Used when neither the endpoint nor the user gives a value. Pi needs a number. */
export const FALLBACK_CONTEXT_WINDOW = 128_000;
export const FALLBACK_MAX_TOKENS = 16_384;
/** The ids that are clearly not chat models. A provider without `exclude` uses this list. */
export const DEFAULT_EXCLUDE = ["*embed*", "*tts*", "*whisper*", "*dall-e*", "*moderation*"];

export interface EndpointModel {
  id: string;
  name?: string;
  contextWindow?: number;
  maxTokens?: number;
  reasoning?: boolean;
  image?: boolean;
  /** True when the endpoint says that the model is not a chat model (LM Studio `embeddings`). */
  notChat?: boolean;
}

export interface ModelSettings {
  name?: string;
  contextWindow?: number;
  maxTokens?: number;
  reasoning?: boolean;
  imageInput?: boolean;
}

export interface DiscoveryProvider {
  id: string;
  name?: string;
  baseUrl: string;
  api: string;
  /** "none": the server needs no key. Else the key is the secret `provider.<id>`. */
  key: "none" | "secret";
  headers: Record<string, string>;
  defaults: ModelSettings;
  include: string[];
  exclude: string[];
  overrides: Record<string, ModelSettings>;
}

const isObject = (v: unknown): v is Record<string, any> => typeof v === "object" && v !== null && !Array.isArray(v);
const posInt = (v: unknown): number | undefined =>
  typeof v === "number" && Number.isFinite(v) && v >= 1 ? Math.floor(v) : undefined;
const strList = (v: unknown): string[] | undefined =>
  Array.isArray(v) ? v.filter((x) => typeof x === "string" && x !== "") : undefined;

function settings(v: unknown): ModelSettings {
  if (!isObject(v)) return {};
  const out: ModelSettings = {};
  if (typeof v.name === "string" && v.name !== "") out.name = v.name;
  const ctx = posInt(v.contextWindow);
  if (ctx) out.contextWindow = ctx;
  const max = posInt(v.maxTokens);
  if (max) out.maxTokens = max;
  if (typeof v.reasoning === "boolean") out.reasoning = v.reasoning;
  if (typeof v.imageInput === "boolean") out.imageInput = v.imageInput;
  return out;
}

/** Read the text of `perry-providers.json`. A bad file or entry gives no provider, never a throw. */
export function parseProviders(text: string): { providers: DiscoveryProvider[]; warnings: string[] } {
  const warnings: string[] = [];
  let root: any;
  try {
    root = JSON.parse(text);
  } catch {
    return { providers: [], warnings: [`${PROVIDERS_FILE} is not valid JSON. Perry discovers no models.`] };
  }
  const list = isObject(root) && isObject(root.providers) ? root.providers : {};
  const providers: DiscoveryProvider[] = [];
  for (const [id, raw] of Object.entries<any>(list)) {
    if (!isObject(raw) || typeof raw.baseUrl !== "string" || raw.baseUrl.trim() === "") {
      warnings.push(`Provider "${id}": the entry needs a baseUrl. Perry skips it.`);
      continue;
    }
    const headers: Record<string, string> = {};
    if (isObject(raw.headers)) {
      for (const [k, v] of Object.entries(raw.headers)) if (typeof v === "string") headers[k] = v;
    }
    const overrides: Record<string, ModelSettings> = {};
    if (isObject(raw.overrides)) for (const [k, v] of Object.entries(raw.overrides)) overrides[k] = settings(v);
    providers.push({
      id,
      name: typeof raw.name === "string" && raw.name !== "" ? raw.name : undefined,
      baseUrl: raw.baseUrl.trim().replace(/\/+$/, ""),
      api: typeof raw.api === "string" && raw.api !== "" ? raw.api : "openai-completions",
      key: raw.key === "none" ? "none" : "secret",
      headers,
      defaults: settings(raw.defaults),
      include: strList(raw.include) ?? [],
      exclude: strList(raw.exclude) ?? DEFAULT_EXCLUDE,
      overrides,
    });
  }
  return { providers, warnings };
}

/** Does the case-insensitive pattern match the id? `*` matches any text, `?` one character. */
export function globMatch(pattern: string, id: string): boolean {
  const re = pattern
    .toLowerCase()
    .split("")
    .map((c) => (c === "*" ? ".*" : c === "?" ? "." : c.replace(/[\\^$.|+(){}\[\]]/g, "\\$&")))
    .join("");
  return new RegExp(`^${re}$`, "s").test(id.toLowerCase());
}

/** An empty include list allows all ids. The excludes apply after the includes. */
export function filterIds(ids: string[], include: string[], exclude: string[]): string[] {
  return ids.filter(
    (id) => (include.length === 0 || include.some((p) => globMatch(p, id))) && !exclude.some((p) => globMatch(p, id)),
  );
}

/**
 * The metadata that one entry of a models answer gives. These are the forms that are checked
 * in the docs of the servers (WI-141):
 *
 * - OpenRouter `GET /models`: `name`, `context_length`, `top_provider.max_completion_tokens`,
 *   `architecture.input_modalities` (with `image`), `supported_parameters` (with `reasoning`).
 * - vLLM `GET /v1/models`: `max_model_len`.
 * - llama.cpp server `GET /v1/models`: `meta.n_ctx_train` and `architecture.input_modalities`.
 * - LM Studio `GET /api/v0/models`: `max_context_length`, `type` (`vlm` has image input,
 *   `embeddings` is not a chat model). See `lmStudioMetadata`.
 */
export function endpointMetadata(entry: unknown): EndpointModel | null {
  if (!isObject(entry) || typeof entry.id !== "string" || entry.id === "") return null;
  const out: EndpointModel = { id: entry.id };
  if (typeof entry.name === "string" && entry.name !== "") out.name = entry.name;
  const ctx = posInt(entry.context_length) ?? posInt(entry.max_model_len) ?? posInt(entry.meta?.n_ctx_train);
  if (ctx) out.contextWindow = ctx;
  const max = posInt(entry.top_provider?.max_completion_tokens);
  if (max) out.maxTokens = max;
  const modalities = entry.architecture?.input_modalities;
  if (Array.isArray(modalities)) out.image = modalities.includes("image");
  if (Array.isArray(entry.supported_parameters) && entry.supported_parameters.includes("reasoning")) {
    out.reasoning = true;
  }
  return out;
}

/** The entries of an LM Studio `GET /api/v0/models` answer. */
export function lmStudioMetadata(entry: unknown): EndpointModel | null {
  if (!isObject(entry) || typeof entry.id !== "string" || entry.id === "") return null;
  const out: EndpointModel = { id: entry.id };
  const ctx = posInt(entry.max_context_length);
  if (ctx) out.contextWindow = ctx;
  if (entry.type === "vlm") out.image = true;
  if (entry.type === "embeddings") out.notChat = true;
  return out;
}

/** Join the metadata of the same id. The first value of a field wins. */
function mergeMeta(base: EndpointModel, extra: EndpointModel | undefined): EndpointModel {
  if (!extra) return base;
  const out: EndpointModel = { ...extra };
  for (const [k, v] of Object.entries(base)) if (v !== undefined) (out as any)[k] = v;
  return out;
}

/**
 * Make the model of pi. The order of the sources, for each field: the endpoint, then the defaults
 * of the provider, then the fallback; then the override of the user replaces the field. The pi
 * catalog is not a source: the extension API gives no access to it (see the work item).
 */
export function buildModel(p: DiscoveryProvider, m: EndpointModel) {
  const o = p.overrides[m.id] ?? {};
  const d = p.defaults;
  let contextWindow = o.contextWindow ?? m.contextWindow ?? d.contextWindow ?? FALLBACK_CONTEXT_WINDOW;
  let maxTokens = o.maxTokens ?? m.maxTokens ?? d.maxTokens ?? FALLBACK_MAX_TOKENS;
  if (maxTokens > contextWindow) maxTokens = contextWindow;
  const image = o.imageInput ?? m.image ?? d.imageInput ?? false;
  return {
    id: m.id,
    name: o.name ?? m.name ?? m.id,
    reasoning: o.reasoning ?? m.reasoning ?? d.reasoning ?? false,
    input: image ? ["text", "image"] : ["text"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow,
    maxTokens,
  };
}

/** The models of pi for the discovered metadata: filtered, in the order of the endpoint. */
export function buildModels(p: DiscoveryProvider, discovered: EndpointModel[]) {
  const byId = new Map(discovered.filter((m) => !m.notChat).map((m) => [m.id, m]));
  return filterIds([...byId.keys()], p.include, p.exclude).map((id) => buildModel(p, byId.get(id)!));
}

/** Escape a literal key for pi, which reads `$NAME` and a leading `!` as special. */
export function escapeKey(key: string): string {
  return key.replace(/\$/g, "$$$$").replace(/^!/, "$!");
}

export async function fetchJson(
  url: string,
  headers: Record<string, string>,
  signal?: AbortSignal,
  timeoutMs = FETCH_TIMEOUT_MS,
): Promise<unknown> {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(new Error("timeout")), timeoutMs);
  const onAbort = () => ctl.abort(signal?.reason);
  signal?.addEventListener("abort", onAbort, { once: true });
  try {
    const res = await fetch(url, { headers: { accept: "application/json", ...headers }, redirect: "manual", signal: ctl.signal });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const reader = res.body?.getReader();
    if (!reader) throw new Error("no body");
    const chunks: Uint8Array[] = [];
    let size = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.length;
      if (size > MAX_BODY_BYTES) {
        await reader.cancel();
        throw new Error("the answer is too large");
      }
      chunks.push(value);
    }
    return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", onAbort);
  }
}

const requestHeaders = (p: DiscoveryProvider, key: string | undefined) => ({
  ...p.headers,
  ...(key ? { authorization: `Bearer ${key}` } : {}),
});

/** Ask the endpoint. Throws when `GET <baseUrl>/models` fails. Never puts a key into an error. */
export async function discover(p: DiscoveryProvider, key: string | undefined, signal?: AbortSignal): Promise<EndpointModel[]> {
  const headers = requestHeaders(p, key);
  const body = await fetchJson(`${p.baseUrl}/models`, headers, signal);
  const data = isObject(body) ? body.data : undefined;
  if (!Array.isArray(data)) throw new Error('the answer has no "data" list');
  const models = data.map(endpointMetadata).filter((m): m is EndpointModel => m !== null);
  // LM Studio gives the context window only at `/api/v0/models`. Ask only when the standard
  // answer gave no context window at all.
  if (models.length > 0 && !models.some((m) => m.contextWindow)) {
    try {
      const origin = p.baseUrl.replace(/\/v1$/, "");
      const lm: any = await fetchJson(`${origin}/api/v0/models`, headers, signal);
      const extra = new Map<string, EndpointModel>();
      for (const e of Array.isArray(lm?.data) ? lm.data : []) {
        const m = lmStudioMetadata(e);
        if (m) extra.set(m.id, m);
      }
      return models.map((m) => mergeMeta(m, extra.get(m.id)));
    } catch {
      // Not LM Studio. The standard answer is enough.
    }
  }
  return models;
}

// ---- cache

type CacheEntry = { baseUrl: string; models: EndpointModel[] };

function readCache(file: string): CacheEntry | undefined {
  try {
    const v = JSON.parse(fs.readFileSync(file, "utf8"));
    return isObject(v) && typeof v.baseUrl === "string" && Array.isArray(v.models) ? (v as CacheEntry) : undefined;
  } catch {
    return undefined;
  }
}

/** Write with a temporary file and a rename, so that a reader never sees half a file. */
function writeCache(file: string, cache: CacheEntry) {
  const tmp = `${file}.${process.pid}.${createHash("sha1").update(String(Math.random())).digest("hex").slice(0, 8)}.tmp`;
  try {
    fs.writeFileSync(tmp, `${JSON.stringify(cache)}\n`);
    fs.renameSync(tmp, file);
  } catch {
    try {
      fs.rmSync(tmp, { force: true });
    } catch {
      // Ignore. A cache that is not written costs only one later fetch.
    }
  }
}

/** The key of the provider: the `api_key` entry of `auth.json`, or none. */
export function readKey(agentDir: string, id: string): string | undefined {
  try {
    const auth = JSON.parse(fs.readFileSync(path.join(agentDir, "auth.json"), "utf8"));
    const e = auth?.[id];
    return isObject(e) && e.type === "api_key" && typeof e.key === "string" && e.key !== "" ? e.key : undefined;
  } catch {
    return undefined;
  }
}

const safeMessage = (e: unknown, key: string | undefined) => {
  let text = e instanceof Error ? e.message : String(e);
  if (key) text = text.split(key).join("<key>");
  return text;
};

export interface DiscoveryOptions {
  /** The clock, for the tests. */
  now?: () => number;
  refreshIntervalMs?: number;
}

/**
 * Register all discovery providers. It never throws: a problem gives a warning. The warnings go
 * to the log (stderr) and to the UI of pi at `session_start`.
 */
export async function registerDiscovery(pi: any, env: Env = process.env, options: DiscoveryOptions = {}): Promise<string[]> {
  const agentDir = env.PI_CODING_AGENT_DIR;
  if (!agentDir || typeof pi?.registerProvider !== "function") return [];
  let text: string;
  try {
    text = fs.readFileSync(path.join(agentDir, PROVIDERS_FILE), "utf8");
  } catch {
    return [];
  }
  const now = options.now ?? Date.now;
  const interval = options.refreshIntervalMs ?? REFRESH_INTERVAL_MS;
  const { providers, warnings } = parseProviders(text);

  await Promise.all(
    providers.map(async (p) => {
      const key = p.key === "none" ? "none" : readKey(agentDir, p.id);
      if (!key) {
        warnings.push(`Provider "${p.id}": no key. Set the secret provider.${p.id} or choose "No key needed". Perry skips it.`);
        return;
      }
      const sendKey = p.key === "none" ? undefined : key;
      const cacheFile = path.join(agentDir, cacheFileName(p.id));
      let last: EndpointModel[] = [];
      let lastAt = 0;
      let inflight: Promise<EndpointModel[]> | null = null;

      const fetchNow = async (signal?: AbortSignal) => {
        // The throttle starts with the request, so a failed request waits too.
        lastAt = now();
        const found = await discover(p, sendKey, signal);
        last = found;
        writeCache(cacheFile, { baseUrl: p.baseUrl, models: found });
        return found;
      };

      try {
        await fetchNow();
      } catch (e) {
        const cached = readCache(cacheFile);
        const reason = safeMessage(e, sendKey);
        if (cached && cached.baseUrl === p.baseUrl) {
          last = cached.models;
          warnings.push(`Provider "${p.id}": cannot list the models (${reason}). Perry uses the last list.`);
        } else {
          warnings.push(`Provider "${p.id}": cannot list the models (${reason}). No models are available.`);
        }
      }

      pi.registerProvider(p.id, {
        name: p.name ?? p.id,
        baseUrl: p.baseUrl,
        apiKey: p.key === "none" ? "none" : escapeKey(key),
        api: p.api,
        ...(Object.keys(p.headers).length > 0 ? { headers: p.headers } : {}),
        models: buildModels(p, last),
        refreshModels: async (context: { signal?: AbortSignal }) => {
          // A call during a request waits for it. Else the throttle applies.
          if (!inflight && lastAt !== 0 && now() - lastAt < interval) return buildModels(p, last);
          inflight ??= fetchNow(context?.signal).finally(() => {
            inflight = null;
          });
          try {
            await inflight;
          } catch (e) {
            // Keep the last list. A cancelled refresh changes nothing.
            if (!context?.signal?.aborted) console.error(`perry: provider "${p.id}": refresh failed: ${safeMessage(e, sendKey)}`);
          }
          return buildModels(p, last);
        },
      });
    }),
  );

  for (const w of warnings) console.error(`perry: ${w}`);
  if (warnings.length > 0 && typeof pi.on === "function") {
    pi.on("session_start", async (_event: unknown, ctx: any) => {
      for (const w of warnings) ctx?.ui?.notify?.(w, "warning");
    });
  }
  return warnings;
}
