# Options for pi extensions in Perry

This page is for authors of pi extensions. It tells how an extension gets a settings form and flag controls on the Perry Extensions page.

pi has no schema for the options of an extension. Perry uses two sources. You do not need to change a plain pi extension for the first one.

## Flags

Perry lists each flag that your extension registers with `pi.registerFlag`.

```ts
pi.registerFlag("plan", { type: "boolean", default: false, description: "Start in plan mode." });
pi.registerFlag("plan-label", { type: "string", description: "A label for the plan file." });
```

- A boolean flag shows as a switch. A string flag shows as a text field.
- Perry writes the values to the key `perryExtensionFlags` of the layer `settings.json`. Example: `{"perryExtensionFlags": {"plan": true, "plan-label": "Q4"}}`. pi ignores this key.
- At each pi start, Perry passes a boolean `true` as `--plan`. It passes a text as `--plan-label=Q4`. A boolean `false` passes nothing.
- Perry passes only flags that a loaded extension registers. An unknown flag makes pi stop. Perry never passes a flag with the name of a pi option (for example `--model` or `--offline`). Use a name that starts with a letter or a digit and has only letters, digits, `-` and `_`.
- Read the value in the extension with `pi.getFlag("plan")`.

## Settings with a JSON Schema

Add a `perry` key to the `package.json` of your package.

```json
{
  "name": "pi-foo",
  "pi": { "extensions": ["./index.ts"] },
  "perry": {
    "settings": { "key": "foo", "schema": "./settings.schema.json" }
  }
}
```

- `key` is the key in `settings.json` that holds the values of your extension.
- `schema` is a path in your package to a JSON Schema file. The file must be inside the package. Perry reads the real path, so a symbolic link that leaves the package does not work. The file can have at most 1 MiB.
- Do not use a key that pi uses (for example `packages`) or `perryExtensionFlags`. Perry ignores such a declaration.
- Read the values in the extension with `pi.getSettings()`.

```ts
const settings = (pi.getSettings() as Record<string, any>).foo ?? {};
```

This works in plain pi too: pi keeps unknown keys of `settings.json` and gives them to the extension. Perry only adds a form for them.

The form supports these schema shapes:

| Schema | Control |
|---|---|
| `boolean` | switch |
| `enum`, or `anyOf` of `const` | select |
| `integer`, `number` (with `minimum` and `maximum`) | number field |
| `string` | text field |
| array of `string` | list, one item on each line |
| other objects and arrays | JSON editor with a check |

Use `title`, `description` and `default` in the schema. The page shows them.

## Where the values live

- Perry has layers: Instance, workspace and (in the repository) project. The Extensions page edits the Instance layer or the workspace layer. Each layer is a `settings.json` file.
- For flags and settings, a workspace value replaces the Instance value with the same name (a deep merge by key). The page of a workspace does not show the Instance values.
- Changes apply to new sessions. In a running session, use `/reload`.

## Packages

The Extensions page edits the list `packages` of the layer. An entry is `npm:name@version`, `git:host/user/repo@ref`, a git URL or a local path.

- pi installs a package that is not installed when a session starts. Perry never runs `pi install` for a layer. The page shows "Not installed yet" until the first session has installed it.
- Discovery never installs a package. So a package that is not installed shows no extension until a session has started.
- A relative local path in the Instance layer is relative to `/ws/.config/global/`. In a workspace layer it is relative to `/ws/.config/workspace/`. Perry makes the path absolute when it builds the agent settings, so the page shows "Not loaded yet" for such an entry. Use an absolute path to see the installed state.
- The `packages` lists of the Instance layer and the workspace layer join. A workspace list adds to the Instance list. It does not replace it. The page shows the Instance packages that a workspace has as read only entries.

## Try the example

The repository has an example package: `docker/runner/pi/examples/perry-options-example`. It has two flags, a command, a tool and a settings schema.

1. Copy the folder to a place that the runner can read, for example `/ws/ext/perry-options-example` (use the Files page or a terminal tab).
2. Open Settings > Extensions of the workspace. Add the package `/ws/ext/perry-options-example` and save.
3. Start a new session. Open Settings > Extensions again. The card "perry-options-example" shows the flags and the settings form.
4. Set `greeting`, `repeat` and a flag. Save. Start a new session and send `/perry-hello`.

## How Perry finds the extensions

The runner starts a short Node process with the pi SDK in the same directory, agent directory and layers as a session. It has a time limit of 20 s and a memory limit. It loads your extension code, so a slow or broken extension shows an error on the page. See `docs/design.md`, section 9.6.
