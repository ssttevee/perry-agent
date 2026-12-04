# Perry design, iteration 9: workspace links

Status: plan (2026-12-04). This file adds to `docs/design.md` and `docs/design-v2.md` to `docs/design-v8.md`.

## 1. Goal

The user works on two projects that depend on each other, in two workspaces: Perry and the UI library fabrum. An agent in one workspace must be able to talk to an agent in the other workspace, for example to ask for a change in fabrum or to report a bug back to Perry.

Today all session tools stop at the workspace border: thread links, `read_thread` and delegates work only inside one workspace (`docs/design.md` sections 9.2.1 to 9.2.3).

### Decisions

| Question | Decision |
|---|---|
| What can a session do with a linked workspace? | Send a message to a session there. Nothing more: no transcript reads, no thread links and no delegates across workspaces. |
| How does the sender find the target? | A list of the sessions of the linked workspaces: id, title, kind, status and last activity. The list has no transcript content. |
| How long does a link stay? | Until a person removes it. There is no expiry. |
| Which direction? | Both ways. One link lets sessions in each workspace message sessions in the other workspace. |
| Who can make or remove a link? | A person with the owner role in both workspaces, or an instance admin. |

## 2. Data

Migration `0143_workspace_links.sql` (additive, `AGENTS.md` "Database migrations"):

```
workspace_links(id, workspace_a, workspace_b, created_by, created_at)
  workspace_a < workspace_b (the IDs as text), UNIQUE(workspace_a, workspace_b)
  ON DELETE CASCADE from workspaces
workspace_messages(id, link_id, from_session_id, to_session_id, sent_by, created_at)
```

- A link is one row for the pair. The order of the IDs makes the pair unique.
- A removed link is deleted. `workspace_messages` keeps the record of the messages (`link_id` becomes `NULL` when the link goes, `ON DELETE SET NULL`). The record is for the rate limit and for a later audit view.
- An archived workspace keeps its links, but no message goes to or from it.

## 3. API

| Route | Right | Result |
|---|---|---|
| `GET /workspaces/{ws}/links` | `View` on `{ws}` | `{items: [{id, workspace: {id, name, slug}, created_by, created_at}]}` |
| `POST /workspaces/{ws}/links` `{workspace_id}` | owner of both, or admin | 201 with the link. 400 `self_link`, 404 for a workspace that the caller cannot see, 409 `already_linked`. |
| `DELETE /workspaces/{ws}/links/{id}` | owner of either workspace, or admin | 204 |

A change sends `workspace_links_changed` to the members of both workspaces, so open settings pages update.

## 4. The tools

The Perry pi extension gets a new part, `docker/runner/pi/perry/workspaces.ts`. It registers two tools for each session with a runner loopback:

- `list_linked_sessions {workspace?: string, limit?: number}`
  - Answer: the linked workspaces, each with its sessions that are not archived, newest activity first. Default limit 30, at most 100 for each workspace.
  - Each session: `id`, `title`, `kind` (`session`, `chat`, `delegate`, `side_chat`, `fork`), `status`, `last_activity_at`, and the project name if it has one.
  - No linked workspace: the answer says so and tells the model that a person can link workspaces in the settings.
- `message_session {session: string, text: string, mode?: "auto" | "follow_up" | "steer"}`
  - `auto` (the default): a normal prompt when the target is idle, a follow-up when it runs.
  - `steer`: a steering message when the target runs, else a normal prompt.
  - The answer is `{delivered: true, status}` or an error with a short reason.

Path of a call: extension → runner loopback (`GET /workspaces/linked-sessions`, `POST /workspaces/message`) → `RunnerRequest::LinkedSessions` / `RunnerRequest::MessageSession` → server. The runner adds the sender session ID. The model cannot choose the sender.

## 5. Delivery

The server checks, in this order:

1. The sender session and the target session exist. The target is not archived. Neither workspace is archived.
2. A link joins the two workspaces. The same workspace is refused (use the tools of section 9.2 of `docs/design.md`).
3. The user: the message is sent for the user who sent the last prompt of the sender session (`session_prompts`), or the owner of the sender session if it has no prompt (a schedule run). That user must have the `UseSessions` right in the target workspace. Else 403 with the text "user X cannot use sessions in workspace Y".
4. The rate limit: at most 20 messages from one sender session in 10 minutes, and at most 60 for each link in 10 minutes. This stops two agents that answer each other without end.

Then the server sends the message to the target session the same way as the prompt route does, with the user of step 3 in `session_prompts`. A stopped target starts first (`ensure_started`). The text that pi gets:

```
Message from session "<title>" (<session id>) in workspace "<workspace name>", sent for <user name>:

<text>

To answer, call message_session with session="<session id>".
```

The message goes in as a `custom_message` with the custom type `perry-workspace-message` (`display: true`) and `details: {from_workspace_id, from_workspace_name, from_session_id, from_title, sent_by}`, so clients can show a label. Pi sends it to the model as a user message. A target that runs gets it as a follow-up or a steer, as for any prompt (design section 9.3).

How the message reaches pi (WI-143): pi has no RPC command for a custom message, and the hook `before_agent_start` does not run for a follow-up or a steer. So the server sends a `prompt` command with the text `/perry-workspace-message <delivery id>` and the key `perry_workspace_message` (the content, the details and `deliver_as`). The runner removes the key and keeps the message. Pi runs the extension command at once, also when the agent runs. The command reads the message from the runner loopback (`GET /context/workspace-message?id=`, one read) and calls `pi.sendMessage` with `triggerTurn: true` and `deliverAs` `steer` or `followUp` when the target runs. So pi has one custom message and no extra user message. The prompt record (`session_prompts`) keeps the content of the message as its text.

### 5.1 Decisions of WI-143

- `details.sent_by` is the object `{id, name}` of the user (the id of the user and the display name). `details.from_title` is a string: "Untitled" when the sender has no title. The types are in `perry-protocol/src/workspace_links.rs` (WI-144).
- The event of a change is `workspace_links_changed {workspace_id}` (`ServerMsg::WorkspaceLinksChanged`), sent to the members of each of the two workspaces. An old client skips it.
- Errors of `message_session` (runner response codes): `not_found` (a session), `conflict` (an archived target or workspace), `invalid_request` (empty or long text, the same workspace), `forbidden` (no link, or the user cannot use sessions in the target workspace) and `rate_limited`. The text is at most 100 KiB.
- The server records the message before the send (the record is the count, and SQLite makes the check and the record one step). A send that fails removes the record again. A lost answer after pi took the message can also remove it, so the count can be low by one in that case.
- `mode` `follow_up` works as `auto`. A target is running when its status is `running` or `waiting_ui`. The status that the answer shows is the status of the target before the message.
- A target of an old runner (no command-key support or an old extension) shows the line `/perry-workspace-message <id>` as a plain prompt. Both ends of a message must be new. The sender side is off in an old workspace (no loopback routes).
- The list shows sessions that are not archived, for the linked workspaces that are not archived. An archived workspace of the sender gives an empty list.

## 6. Clients

- Settings > workspace > "Linked workspaces": the list of links, "Link a workspace" (a list of the workspaces where the user is an owner, or all for an admin) and "Remove" with a confirm.
- The transcript shows a `perry-workspace-message` with a header "From <workspace> / <session title>". A click on the header opens the sender session if the user can view it.

## 7. Compatibility

- An old runner has no loopback routes and an old extension has no tools: the feature is off in that workspace. The server routes are new.
- An old client does not show the settings page. It shows the message as a normal custom message.
- The migration only adds tables.

## 8. Work items

| Item | Content |
|---|---|
| WI-143 | Server: the tables, the routes, the rights, the two runner requests, the delivery and the rate limit. Runner: the loopback routes. Extension: `workspaces.ts` with the two tools. Tests. |
| WI-144 | Client core: the link API and the event. UI: the settings page and the label of a workspace message in the transcript. Tests. |

WI-143 and WI-144 can run at the same time. The API of section 3 and the message format of section 5 are the contract between them.
