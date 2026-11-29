// A small example extension for the Perry Extensions page (docs/extensions.md).
// It has two flags, a command, a tool and a settings key with a JSON Schema.
// The extension reads the settings with `pi.getSettings()`, so it also works in plain pi.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const SETTINGS_KEY = "perryOptionsExample";

interface ExampleSettings {
  greeting?: string;
  repeat?: number;
  style?: "plain" | "shout";
  names?: string[];
}

export default function (pi: ExtensionAPI) {
  pi.registerFlag("perry-example-loud", {
    type: "boolean",
    default: false,
    description: "Make the example greeting upper case.",
  });
  pi.registerFlag("perry-example-name", {
    type: "string",
    description: "Add one more name to the example greeting.",
  });

  const text = (): string => {
    const settings = ((pi.getSettings() as Record<string, unknown>)[SETTINGS_KEY] ?? {}) as ExampleSettings;
    const names = [...(settings.names ?? [])];
    const extra = pi.getFlag("perry-example-name");
    if (typeof extra === "string" && extra) names.push(extra);
    const greeting = settings.greeting ?? "Hello";
    const line = `${greeting} ${names.length ? names.join(", ") : "world"}`;
    const loud = pi.getFlag("perry-example-loud") === true || settings.style === "shout";
    const out = loud ? line.toUpperCase() : line;
    return Array.from({ length: settings.repeat ?? 1 }, () => out).join("\n");
  };

  pi.registerCommand("perry-hello", {
    description: "Show the example greeting (uses the Perry example settings and flags).",
    handler: async (_args, ctx) => {
      ctx.ui.notify(text(), "info");
    },
  });

  pi.registerTool({
    name: "perry_example_greeting",
    label: "Perry example greeting",
    description: "Return the example greeting that the user set on the Perry Extensions page.",
    parameters: { type: "object", properties: {}, additionalProperties: false } as never,
    async execute() {
      return { content: [{ type: "text", text: text() }], details: {} };
    },
  });
}
