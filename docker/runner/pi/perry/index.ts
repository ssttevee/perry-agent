// The Perry pi extension. It has these parts, and each part checks its own environment:
//
// - `delegate.ts`: the `delegate` tool, for a session at depth 0 (design-v2 section 7.2).
// - `side-chat.ts`: the context hook and the `read_main_session` alias, for a side chat
//   (design-v4 section 5).
// - `links.ts`: the delivery of the links of a prompt, for all sessions (design-v5 section 7.1).
// - `threads.ts`: the `read_thread` tool, for all sessions (design-v5 section 7.2).
// - `runners.ts`: the `list_runners` and `run_on` tools, for all sessions (design-v6 section 5).
// - `update.ts`: the `perry_update` tool, for the sessions of an instance admin (design-v8 section 7).
// - `workspaces.ts`: the `list_linked_sessions` and `message_session` tools and the delivery of
//   messages from linked workspaces, for all sessions (design-v9, WI-143).
// - `session-tool.ts`: the `perry_session` tool, for all sessions (design-v10 section 6, WI-159).
// - `config-tool.ts`: the `perry_config` tool, for all sessions (design-v10, WI-160).
// - `schedule-tool.ts`: the `perry_schedule` tool, for all sessions (design-v10 section 6, WI-161).
// - `discovery.ts`: the model discovery of custom providers, for all sessions (WI-141).
//
// The code uses only syntax that Node can run without a build step, so the tests can load it
// without pi.

import { registerConfigTool } from "./config-tool.ts";
import { registerDelegate } from "./delegate.ts";
import { registerDiscovery } from "./discovery.ts";
import { registerLinks } from "./links.ts";
import { registerRunners } from "./runners.ts";
import { registerScheduleTool } from "./schedule-tool.ts";
import { registerSessionTool } from "./session-tool.ts";
import { registerSideChat } from "./side-chat.ts";
import { registerThreads } from "./threads.ts";
import { registerUpdate } from "./update.ts";
import { registerWorkspaces } from "./workspaces.ts";

export * from "./delegate.ts";

// The factory is async: pi waits for it, so the discovered models are there at the start. All
// other parts register before the first `await`.
export default async function (pi: any) {
  registerDelegate(pi);
  registerSideChat(pi);
  registerLinks(pi);
  registerThreads(pi);
  registerRunners(pi);
  registerUpdate(pi);
  registerWorkspaces(pi);
  registerSessionTool(pi);
  registerConfigTool(pi);
  registerScheduleTool(pi);
  await registerDiscovery(pi);
}
