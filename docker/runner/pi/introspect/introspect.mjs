// Perry extension introspection (design-v4 section 6).
//
// Usage: node introspect.mjs <pi package dir> <cwd> <agent dir>
//
// The script loads the extensions the way a pi session in <cwd> does (the same agent dir, the
// same layers, project trust on) and prints one JSON object on the last line of stdout, after
// the marker line. It never installs a package: PI_OFFLINE is set, so a package that is not
// installed yet is skipped and reported as "installed: false".
//
// Result: {extensions: [...], packages: [...], errors: [...], warnings: [...]}

import { existsSync, readFileSync, realpathSync, statSync } from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

export const MARKER = "@@PERRY_EXTENSIONS@@";
const MAX_SCHEMA_BYTES = 1024 * 1024;
const MAX_TEXT = 500;

function cut(text) {
  const s = typeof text === "string" ? text : "";
  return s.length > MAX_TEXT ? `${s.slice(0, MAX_TEXT)}…` : s;
}

function readJson(path) {
  try {
    if (statSync(path).size > MAX_SCHEMA_BYTES) return undefined;
    return JSON.parse(readFileSync(path, "utf8"));
  } catch {
    return undefined;
  }
}

/** The nearest directory at or above `start` (up to `stop`) that has a package.json. */
export function findPackageRoot(start, stop) {
  let dir = start;
  for (let i = 0; i < 12; i += 1) {
    if (existsSync(join(dir, "package.json"))) return dir;
    const parent = dirname(dir);
    if (parent === dir || dir === stop) return undefined;
    dir = parent;
  }
  return undefined;
}

/**
 * The Perry settings convention of an extension: `package.json` > `perry.settings`
 * `{key, schema}`. The schema path is relative to the package and must stay inside it.
 */
export function readPerrySettings(packageRoot) {
  if (!packageRoot) return undefined;
  const manifest = readJson(join(packageRoot, "package.json"));
  const decl = manifest?.perry?.settings;
  if (!decl || typeof decl.key !== "string" || typeof decl.schema !== "string") return undefined;
  if (!decl.key || isAbsolute(decl.schema)) return undefined;
  // Resolve symbolic links on both sides: the real schema file must be inside the real package.
  let schemaPath;
  try {
    const root = realpathSync(packageRoot);
    schemaPath = realpathSync(resolve(root, decl.schema));
    if (!schemaPath.startsWith(`${root}/`) || !statSync(schemaPath).isFile()) return undefined;
  } catch {
    return undefined;
  }
  const schema = readJson(schemaPath);
  if (!schema || typeof schema !== "object" || Array.isArray(schema)) return undefined;
  return { key: decl.key, schema };
}

function describeExtension(ext) {
  const flags = [...ext.flags.values()].map((f) => ({
    name: f.name,
    type: f.type === "string" ? "string" : "boolean",
    ...(f.default !== undefined ? { default: f.default } : {}),
    ...(f.description ? { description: cut(f.description) } : {}),
  }));
  const commands = [...ext.commands.values()].map((c) => ({
    name: c.name,
    ...(c.description ? { description: cut(c.description) } : {}),
  }));
  const tools = [...ext.tools.values()].map((t) => {
    const def = t.definition ?? t;
    return {
      name: def.name,
      ...(def.description ? { description: cut(def.description) } : {}),
    };
  });
  const info = ext.sourceInfo ?? {};
  const bundled = info.source === "builtin" || String(ext.path).startsWith("builtin:");
  const root = bundled ? undefined : findPackageRoot(dirname(ext.resolvedPath ?? ext.path), info.baseDir);
  const settings = bundled ? undefined : readPerrySettings(root);
  return {
    path: ext.path,
    source: info.source ?? "",
    scope: info.scope ?? "",
    bundled,
    flags,
    commands,
    tools,
    ...(settings ? { settings } : {}),
  };
}

async function main() {
  const [piPackage, cwd, agentDir] = process.argv.slice(2);
  if (!piPackage || !cwd || !agentDir) {
    throw new Error("usage: introspect.mjs <pi package dir> <cwd> <agent dir>");
  }
  process.env.PI_OFFLINE = "1";
  process.env.PI_CODING_AGENT_DIR = agentDir;
  const sdk = await import(pathToFileURL(join(piPackage, "dist", "index.js")).href);
  // Perry forces `defaultProjectTrust: "always"`, so a project is trusted. A session start with
  // that setting trusts the project; do the same here.
  const settingsManager = sdk.SettingsManager.create(cwd, agentDir, { projectTrusted: true });
  const loader = new sdk.DefaultResourceLoader({
    cwd,
    agentDir,
    settingsManager,
    packageCommandOutput: "capture",
  });
  await loader.reload();
  const loaded = loader.getExtensions();
  const extensions = loaded.extensions.map(describeExtension);
  let packages = [];
  try {
    const manager = loader.packageManager;
    packages = manager.listConfiguredPackages().map((p) => ({
      source: p.source,
      scope: p.scope,
      installed: Boolean(p.installedPath),
      ...(p.installedPath
        ? { version: readJson(join(p.installedPath, "package.json"))?.version }
        : {}),
    }));
  } catch {
    packages = [];
  }
  const result = {
    extensions,
    packages,
    errors: loaded.errors.map((e) => ({ path: e.path, error: cut(e.error) })),
    warnings: (loaded.warnings ?? []).map((w) => ({ path: w.path, warning: cut(w.warning) })),
  };
  process.stdout.write(`\n${MARKER}\n${JSON.stringify(result)}\n`);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  main().then(
    () => process.exit(0),
    (e) => {
      process.stderr.write(`introspect failed: ${e?.stack ?? e}\n`);
      process.exit(1);
    },
  );
}
