// The Perry pi extension. It has these parts, and each part checks its own environment:
//
// - `delegate.ts`: the `delegate` tool, for a session at depth 0 (design-v2 section 7.2).
// - `side-chat.ts`: the context hook and the `read_main_session` tool, for a side chat
//   (design-v4 section 5).
// - `merge.ts`: the delivery of a merge back from a side chat, for a main session
//   (design-v4 section 5.3).
//
// The code uses only syntax that Node can run without a build step, so the tests can load it
// without pi.

import { registerDelegate } from "./delegate.ts";
import { registerMerge } from "./merge.ts";
import { registerSideChat } from "./side-chat.ts";

export * from "./delegate.ts";

export default function (pi: any) {
  registerDelegate(pi);
  registerSideChat(pi);
  registerMerge(pi);
}
