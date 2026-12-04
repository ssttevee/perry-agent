# Session import format: `perry-import-v1`

This document is the spec of the bundle that Perry reads to import agent sessions from other tools. Any tool can write a bundle. Perry does not know which tool made it.

- The manifest has a JSON Schema: [`import-format.schema.json`](import-format.schema.json).
- The Rust types and the pure rules are in `crates/perry-protocol/src/import.rs`.
- The validator of a bundle is `perry_server::import::validate_bundle` (`crates/perry-server/src/import/`).
- The fixture bundles are in `crates/perry-server/tests/fixtures/import/`. The builder is `crates/perry-server/tests/import_format/builder.rs`.
- The route that installs a bundle is `POST /workspaces/{ws}/imports` (WI-129, `crates/perry-server/src/api/imports.rs`). It installs all threads: roots, delegates, side chats and forks (WI-129, WI-130).

A writer can implement the format from this document and the schema alone. Use the fixtures to test a writer.

## 1. Words

- **Bundle**: one tar file in the format of this document.
- **Thread**: one conversation. A thread has one session file.
- **Root**: a thread that has no parent. It becomes a top-level session in Perry.
- **Delegate**: a thread that a root made with its `delegate` tool. It becomes a delegate session.
- **Side chat**: a thread that starts as a copy of its parent up to a point, and that Perry shows next to the parent. It becomes a side chat session.
- **Fork**: a thread that starts as a copy of its parent up to a point and that is a top-level session in Perry.
- **Writer**: the tool that makes a bundle.
- **Key**: a short name of a project or a thread. It is local to the bundle.

## 2. The tar file

The bundle is a plain tar file. Do not compress it. The transport can compress it.

```
manifest.json
sessions/<thread key>.jsonl        one for each thread
attachments/<thread key>/<name>    zero or more
```

Rules:

- `manifest.json` must be the first file in the tar file. Perry reads the tar file one time from start to end, and it needs the manifest first.
- A directory entry (`sessions/`, `attachments/`, `attachments/<thread key>/`) is allowed. It is not needed.
- A file entry must be a regular file. Perry refuses a link, a device and all other entry types.
- Each path is unique. Perry refuses a duplicate.
- A path must be ASCII. It must not start with `/`. It must not have an empty part, a part `.` or `..`, a backslash, a colon or a control character.
- A path of a file must be one of the three forms above. A file in another place is an error. A file in a listed place that the manifest does not name (a session of an unknown thread) is an error too.
- Perry never extracts a file to a path that it takes from the bundle. It uses the paths only to read.

### 2.1 Limits

Perry applies these limits while it reads. Perry stops at the first limit that the bundle breaks.

| Limit | Value |
|---|---|
| Size of the tar file | 256 MiB (268,435,456 bytes). This is a default that the server can change (see below). |
| Number of files | 10,000 |
| Size of `manifest.json` | 1 MiB |
| One line of a session file, without the line end | 8 MiB (8,388,608 bytes) |
| One attachment | 25 MiB |
| Length of a path | 240 bytes |
| Projects | 1,000 |
| Threads | 5,000 |
| Warnings | 10,000 |
| A free text field | 4,096 characters |
| A title | 1,024 characters |

A length in characters means Unicode code points, as in JSON Schema. A writer that needs more room must write more than one bundle. A later version of the format can change the limits. A server can use lower limits (it will say so in its answer).

The size of the tar file is the only limit that the administrator of a server can change. The server setting is `api.max_import_bytes` (environment variable `PERRY_API_MAX_IMPORT_BYTES`). A session file can be as large as the tar file. A writer can make a bundle that is larger than 256 MiB only for a server with a larger setting. A thread and its children must be in the same bundle, so a large thread tree needs a large setting. The other limits stay fixed.

Tip for writers: cut each tool result to about 50 KB when you convert it, and replace a large image with a text note. A session file then stays far below the line limit.

## 3. `manifest.json`

The file is UTF-8 JSON. The top level is an object. **All fields in this section are required.** A field that can be empty is `null` and not absent. An unknown field is an error, at all levels. This lets a later version add fields with a new format name.

### 3.1 Top level

| Field | Type | Rule |
|---|---|---|
| `format` | string | The value is `perry-import-v1`. |
| `harness` | string | The value is `pi`. The harness is the agent program that reads the session files. |
| `session_format` | string | The value is `pi-session-v3`. It names the format of the files in `sessions/`. |
| `source` | object | The writer. See 3.2. |
| `projects` | array | At least 1 and at most 1,000 projects. See 3.3. |
| `threads` | array | At least 1 and at most 5,000 threads. See 3.4. |
| `warnings` | array of string | Notes of the writer for the user (for example, "2 images were too large and are text notes"). The array can be empty. Each string has 1 to 4,096 characters. |
| `counts` | object | See 3.5. |

### 3.2 `source`

Perry shows these fields to the user. Perry does not use them to decide anything.

| Field | Type | Rule |
|---|---|---|
| `app` | string | The name of the writing tool. Free text, for example `example-app`. This is the only place for the name of a source tool. |
| `version` | string | The version of the writing tool. Free text. |
| `exported_at` | string | The time of the export. See section 3.7. |

### 3.3 `projects[]`

A project names the repository that a thread worked in.

| Field | Type | Rule |
|---|---|---|
| `key` | string | The key. See 3.6. Unique in `projects`. |
| `name` | string | A name for the user. |
| `git_remote` | string or null | The git remote URL of the repository. Perry uses it to find the project in the workspace. |
| `default_branch` | string or null | The default branch, if the writer knows it. |
| `source_id` | string or null | The id of the project in the source tool. |

A `git_remote` of `null` is valid in the format. Perry cannot match such a project. The route refuses its threads (section 7).

### 3.4 `threads[]`

| Field | Type | Rule |
|---|---|---|
| `key` | string | The key. See 3.6. Unique in `threads`. |
| `project_key` | string | The `key` of a project in `projects`. |
| `title` | string | The title. 1 to 1,024 characters, no control character. |
| `created_at` | string | The original time that the thread started. See 3.7. |
| `updated_at` | string | The original time of the last activity. It must not be before `created_at`. |
| `kind` | string | `root`, `delegate`, `side_chat` or `fork`. |
| `parent_key` | string or null | The `key` of the parent thread. See the table below. |
| `parent_tool_call_id` | string or null | For a delegate: the id of the `delegate` tool call in the file of the parent. |
| `fork_entry_id` | string or null | For a side chat and a fork: the id of the last entry that comes from the parent. |
| `file` | string | The path of the session file. It must be `sessions/<key>.jsonl`. |
| `model_hint` | string or null | The model that the source used, as text. Perry shows it only. |
| `archived` | boolean | `true` when the thread is archived in the source. |
| `branch` | string or null | The git branch that the thread worked on in the source. |
| `source_id` | string or null | The id of the thread in the source tool. |

Rules for the kinds. A cell shows what the field must be.

| `kind` | `parent_key` | `parent_tool_call_id` | `fork_entry_id` |
|---|---|---|---|
| `root` | `null` | `null` | `null` |
| `delegate` | a key | an id | `null` |
| `side_chat` | a key | `null` | an entry id |
| `fork` | a key | `null` | an entry id |

More rules:

- A parent must be in `threads` before its children. A parent that comes later is an error.
- A parent must be a `root` or a `fork`. A delegate or a side chat cannot be a parent. A writer must flatten deeper trees before it writes the bundle. A good way: attach a deeper thread to the root, and write the old parent in its title.
- A child must have the same `project_key` as its parent.
- `parent_tool_call_id` must name exactly one tool call with the name `delegate` in the file of the parent. Two delegates cannot have the same parent and the same call id.
- `fork_entry_id` has 8 lower case hex characters. The entry must be in the file of the child and in the file of the parent (section 4.5).
- A fork keeps `parent_key` as information about where it came from. In Perry, a fork is a top-level session.
- `source_id` and `source.app` together are the stable identity of a thread. A second import of the same thread can use them. A writer must keep `source_id` the same in each export of the same thread, and must set it when it can.
- Keep the original times. Do not write the time of the export in `created_at` or `updated_at`.

### 3.5 `counts`

| Field | Type | Rule |
|---|---|---|
| `projects` | integer | Must equal the length of `projects`. |
| `threads` | integer | Must equal the length of `threads`. |
| `attachments` | integer | Must equal the number of files under `attachments/`. |

### 3.6 Keys

A key matches `^[a-z0-9][a-z0-9_-]{0,63}$`. A key has no upper case letter, because it is part of a file name and some file systems do not tell upper case and lower case apart. The key of a thread is also in `file` and in the paths of its attachments.

### 3.7 Times

A time in the manifest is RFC 3339 text with these limits:

- `T` and `Z` are upper case.
- The seconds are 00 to 59.
- A fraction of a second has 1 to 9 digits.
- The zone is `Z` or an offset `+HH:MM` or `-HH:MM`.

Example: `2026-11-01T10:00:00Z`, `2026-11-01T11:30:00.250+01:00`.

## 4. Session files

Each file `sessions/<key>.jsonl` is a finished pi session file, version 3. The file is UTF-8. It has one JSON object on each line. A line ends with `\n`. A blank line is an error. The last line can end without `\n`.

This section lists what Perry checks. Perry does not check that the content makes sense for a model.

### 4.1 Header (line 1)

```json
{"type":"session","version":3,"id":"sess-root","timestamp":"2026-11-01T10:00:00.000Z","cwd":"/original/path"}
```

| Field | Rule |
|---|---|
| `type` | `"session"`. |
| `version` | The number `3`. |
| `id` | The pi session id. It matches `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$` and has at most 128 characters. It is unique in the bundle. |
| `timestamp` | An RFC 3339 time (section 3.7). |
| `cwd` | A string. Perry does not use it. It never checks that the directory exists. Perry replaces it with the directory of the new session before pi starts. |
| `parentSession` | Optional string. Perry does not use it as a path. Perry replaces it or removes it. |

Perry can give the installed file another name and another `id`. It will not tell the writer.

### 4.2 Entries (line 2 and later)

Each entry is an object with these fields:

| Field | Rule |
|---|---|
| `type` | One of the types in 4.3. Any other type is an error. |
| `id` | Exactly 8 lower case hex characters. Unique in the file. |
| `parentId` | `null` for the first entry. For all other entries, the `id` of the line before. The file is one linear chain. |
| `timestamp` | An RFC 3339 time. |

The file must have at least one `session_info` entry with a `name` that is a non-empty string. Write the title of the thread there.

A thread with no entries other than `session_info` is valid.

### 4.3 Entry types

Perry checks the fields in this table. It does not check other fields. Pi can need more fields for its own use, so write full entries as pi writes them.

| `type` | Required fields |
|---|---|
| `message` | `message`, an object. See 4.4. |
| `session_info` | `name` (string). |
| `model_change` | `provider`, `modelId` (strings). |
| `thinking_level_change` | `thinkingLevel` (string). |
| `label` | `targetId` (string). `label` is a string or `null`. |
| `usage` | `kind`, `provider`, `model` (strings). `usage`: a complete usage object (see 4.4). |
| `compaction` | `summary` (string). `tokensBefore` (number). `firstKeptEntryId`: the `id` of an earlier entry in the same file. |
| `branch_summary` | `fromId`, `summary` (strings). |
| `custom` | `customType` (string). |
| `custom_message` | `customType` (string). `display` (boolean). `content`: a string or an array of content blocks. |
| `context_edit` | `targetId` (string). `replacement`: `null`, or an object with `content`. |

A writer should add one `custom_message` at the start of the history with `display: true`. It tells the model that the thread comes from another tool and that the paths in old tool calls name another machine.

A writer that wants to keep a long history inside a model context can write a `compaction` entry. Pi then shows the whole history and sends only the summary and the entries from `firstKeptEntryId` to the model.

### 4.4 Messages

`message.role` is one of the values below. Any other value is an error. Each message except `system` has `timestamp`, a number (milliseconds since the Unix epoch).

| `role` | Required fields |
|---|---|
| `user` | `content`: a string, or an array of content blocks. |
| `assistant` | `content`: an array of blocks. `api`, `provider`, `model`: strings. `usage`: a complete usage object. `stopReason`: `stop`, `length`, `toolUse`, `error` or `aborted`. |
| `toolResult` | `toolCallId`: a tool call id. `toolName`: string. `content`: an array of content blocks. `isError`: boolean. |
| `bashExecution` | `command`, `output`: strings. `exitCode`, if present, is a number or `null`. |
| `system` | No required field. |

Content blocks:

- `{"type":"text","text":"..."}` in `user`, `toolResult`, `custom_message` and `assistant`.
- `{"type":"image","data":"<base64>","mimeType":"image/png"}` in `user`, `toolResult` and `custom_message`. `data` is standard base64 (RFC 4648, with padding) and is not empty. `mimeType` is `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
- `{"type":"thinking","thinking":"..."}` in `assistant`. A signature is optional.
- `{"type":"toolCall","id":"...","name":"...","arguments":{...}}` in `assistant`. `arguments` is an object.

A **complete usage object** has the numbers `input`, `output`, `cacheRead`, `cacheWrite` and `totalTokens`, and an object `cost` with the numbers `input`, `output`, `cacheRead`, `cacheWrite` and `total`. The numbers are zero or more. Zeros are fine.

A **tool call id** has 1 to 256 characters and no control character. It does not need to look like an entry id. A tool call id is unique among the tool calls of one file.

Advice for writers that convert history from another tool:

- Give each assistant message a `provider`, an `api` and a `model` that never equal a real model that pi can use (for example `provider` `imported`, `api` `import`). Pi then treats the history as foreign. It drops thinking blocks and repairs tool call ids for the provider API.
- Write a `toolResult` for each tool call.
- Use the pi tool names `bash`, `read`, `edit` and `write` for the matching tools. Other tool names can stay as they are.

### 4.5 Fork files

A side chat or a fork starts as a copy of the file of its parent. The file of the child must meet these rules:

- The entry with the id `fork_entry_id` is in the file of the child and in the file of the parent.
- It is at the same place in both files (the same number of entries before it).
- All lines up to and including that entry are the same in both files, byte for byte. This includes the entry ids and the `parentId` values.
- The header of the child is its own. It has its own `id`. It can have `parentSession`.
- After the fork entry, the child has its own entries. Their ids must differ from the ids in the copied part.

So: build the file of the parent first, then copy its lines.

### 4.6 Delegate files

A delegate has its own file with its own entries. The file of the parent has the `delegate` tool call (an `assistant` message with a `toolCall` named `delegate`) and a `toolResult` with the result of the delegate. `parent_tool_call_id` is the id of that tool call.

### 4.7 Tool calls without a result

A tool call with no `toolResult` is a **warning**, not an error. Pi adds an error result for it. A `toolResult` with no call before it is also a warning. A writer should avoid both.

### 4.8 References to attachments

A text in a session file can refer to an attachment of its own thread with this exact form, with the angle brackets:

```
<perry-import://attachments/<thread key>/<name>>
```

- The text can be in a `user` message, a `toolResult` or a `custom_message`, as a string or in a `text` block.
- The thread key must be the key of the thread of the file, with one exception for the copied part of a child (see below). The file `attachments/<thread key>/<name>` must be in the bundle.
- A reference with a bad form, or with a name that is not in the bundle, is an error.
- Perry replaces each reference with the path of the installed file when it installs the bundle. The text around the reference stays.
- An attachment that no text refers to is valid. Perry stores it, but no message points to it.
- A line that a side chat or a fork copies from its parent (section 4.5) is the same in both files. So a reference in the copied part names a thread of the parent line: the parent itself, or, for a fork of a fork, a thread whose line the parent copied. This reference is valid in the child when it is valid in the parent line. Perry installs it with the path of the attachment of that thread, so the bundle holds the file one time and both sessions point to the same file.
- The copied part ends at the fork entry. A reference there that names the child itself is refused, because the same line in the parent file cannot name the child.
- A line of the child after the copied part can only name the thread of the child. A wrong reference gives `invalid_attachment_ref`, and a copied line that differs gives `invalid_fork`.

## 5. Attachments

- Path: `attachments/<thread key>/<name>`. The thread key must be in the manifest.
- A name matches `^[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}$`. A name has no space, no non-ASCII character and no leading dot. The writer must make a safe name (and can keep the real name in the text of the message).
- The size limit is 25 MiB for each file.
- Images that a user message shows to the model go inside the session file as `image` blocks. Use an attachment for other files.
- Perry does not need the media type of an attachment. It finds the type from the name.

## 6. What Perry does with the fields

This describes what the import route does for each thread kind.

The route is `POST /workspaces/{ws}/imports`. The body is the tar file. The right is `UseSessions` (as for a new session). The size limit is `api.max_import_bytes` (default 256 MiB; the administrator can change it). The route reads the bundle in two passes from a temporary file, so the bundle is never in memory as a whole.

The route is all or nothing. When one thread fails, the route removes the rows, the worktrees and the files of this request. Sessions of earlier imports stay. Imports of one workspace run one after the other.

| Field | What Perry does |
|---|---|
| `format`, `harness`, `session_format` | Perry refuses a value that it does not support. |
| `source` | Perry shows `app`, `version` and `exported_at` in the import result. It stores them with the imported session as information. |
| `projects[].git_remote` | Perry looks for a project of the workspace with this remote (not archived). It compares the normalized remote: the user name, the scheme, the SSH port, `.git` and slashes at the end are not part of it, and the host is lower case (`perry_protocol::import::normalize_git_remote`). `git@example.org:team/app.git` and `https://example.org/team/app` are the same remote. The route refuses the whole request when a root has no match (400 `project_not_found`) or more than one (409 `ambiguous_project`). The route does not make projects or workspaces. |
| `projects[].default_branch`, `name` | Information. A client can use them to make a project before it calls the route. |
| `threads[].source_id` | With `source.app`, this id tells Perry that a thread was imported before. Perry stores `[source.app, source_id]` (a JSON array) in `sessions.imported_from`. The index is unique for each workspace. A second import of the same thread gives the answer 409 `already_imported` (not the same session). A thread with `source_id` `null` has no such check: the route imports it each time and adds a warning. |
| `projects[].source_id` | Information. |
| `threads[].title` | The title of the session. |
| `threads[].created_at`, `updated_at` | The original times of the session. Perry does not change them to the time of the import. |
| `threads[].kind`, `parent_key`, `parent_tool_call_id`, `fork_entry_id` | Perry makes the links of its session tree from them. See the table after this one. |
| `threads[].file` | The session file. The runner writes it to the session directory as `<header time>_<id>.jsonl`. It sets `cwd` of the header to the directory of the new session. For a side chat and a fork it sets `parentSession` to the installed file of the parent. For all other threads it removes `parentSession`. When another session file has the same header `id`, the runner gives the new file a new `id`. It never overwrites a file. |
| `threads[].model_hint` | Information. Perry does not select a model from it. |
| `threads[].archived` | When the value is `true`, the session is archived and `stopped`. It has no worktree. Its `cwd` is the project directory, or the `cwd` of the parent for a delegate and a side chat. Archive is final in Perry, so the session stays archived. A delegate or a side chat of an archived parent is archived too, with a warning, because Perry has no active child of an archived parent. A fork has its own state. |
| `threads[].branch` | Perry makes the worktree of a root and of a fork on a new branch `perry/<slug>` that starts at this branch when the project has it (a local branch, or a remote-tracking branch `<remote>/<branch>`), and else at the default branch, with a warning. An error of git is an error of the request, not a missing branch. Changes that were not committed in the source are not in the import. |
| `warnings` | Perry returns the warnings of the manifest, of the validator and of the route in the answer. |
| `counts` | Perry checks them. They have no other use. |

### 6.1 Thread kinds

The route imports the threads in the order of the manifest, so a parent is always stored before its children. It treats each thread alone for the rules of the table above (identity, title, times, file, archive state). The kind decides the rest:

| Kind | Perry session | Directory | Links | `parentSession` |
|---|---|---|---|---|
| `root` | Top-level session. | A new worktree. | None. | None. |
| `fork` | Top-level session (it is not a child). | A new worktree, like a root. | `forked_from` is the session of the parent. | The installed file of the parent. |
| `delegate` | Delegate session (trigger `delegate`). | The `cwd` of the parent. No worktree. | `parent_session_id` and `delegate_key` = `<parent session id>/<parent_tool_call_id>`. | None. |
| `side_chat` | Side chat session (trigger `side_chat`). | The `cwd` of the parent. No worktree. | `parent_session_id` and `fork_entry_id`. | The installed file of the parent. |

More rules:

- A parent can be a root or a fork. The writer flattens deeper trees (section 3.4), for example with the old parent in the title. The route uses the title as it is.
- A delegate or a side chat of a fork is a child of the fork session.
- A fork does not store `fork_entry_id`, as the fork route of Perry does not. The file of the fork has the fork point.
- The parent of a child is in the same import. The route does not link a child to a session of an earlier import.
- A child counts for `child_count` of its parent unless it is archived.
- The side chat uses its file and its stored `fork_entry_id` when it starts. The delegate has its own file and no pi process until the first prompt.
- The identity of a child (`source.app` and `source_id`) is checked as for a root. A child that was imported before gives 409 `already_imported`, and the route imports nothing.
- If one thread fails, the route removes all threads of the request, the children first.

The imported sessions are `stopped`, also when they are not archived. The import starts no pi process. A session with a file and no pi process is `stopped` everywhere in Perry. The first read of the entries or the first prompt starts pi with the installed file, and the status becomes `idle`. An imported session has no interruption mark and no continue prompt. The route does not choose a model.

The attachments are stored in `<ws_root>/.perry/attachments/<import id>/<name>`, outside all worktrees. The route does not make attachment rows. The runner replaces the references in the session text with these paths.

The answer is `{sessions: [{key, session_id}], warnings, source}` with the status 201.

## 7. What Perry refuses

The validator gives an error with a **code**, a **location** and a short message. The location is a path, a line (`sessions/root.jsonl:14`) or a manifest field (`threads[2].parent_key`). The message never holds content of a session. The validator collects up to 200 errors. It stops at the first error for problems in the tar structure.

| Code | Meaning |
|---|---|
| `bundle_too_large` | The tar file is larger than the limit. |
| `invalid_tar` | The data is not a readable tar file. |
| `too_many_files` | More files than the limit. |
| `invalid_entry_type` | An entry is not a regular file or a directory. |
| `invalid_path` | A path has a bad form (absolute, `..`, backslash, empty part, too long, not ASCII, bad attachment name). |
| `duplicate_path` | The same path is in the tar file two times. |
| `file_too_large` | The manifest or an attachment is larger than its limit. |
| `missing_manifest` | The first file is not `manifest.json`, or there is none. |
| `invalid_manifest_json` | The manifest is not valid JSON. |
| `invalid_manifest` | The manifest breaks the schema (a field is absent, has the wrong type, is too long, or is unknown). |
| `unsupported_format` | `format` is not `perry-import-v1`. |
| `unsupported_harness` | `harness` is not a supported harness. |
| `unsupported_session_format` | `session_format` is not a supported format. |
| `invalid_key` | A key has a bad form. |
| `duplicate_key` | A key is used two times. |
| `invalid_reference` | A thread names a project or a parent that is not in the manifest. |
| `invalid_thread_relation` | The fields of the kind are wrong, the parent has a wrong kind or project, or two delegates share a call. |
| `invalid_order` | A parent comes after its child in `threads`. |
| `invalid_timestamp` | A time has a bad form, or `updated_at` is before `created_at`. |
| `count_mismatch` | A value in `counts` is not the real number. |
| `missing_session` | A thread has no session file in the bundle. |
| `unexpected_file` | A file is in a place that the format does not use, or belongs to an unknown thread. |
| `invalid_session_json` | A line of a session file is not a JSON object (or is blank). |
| `line_too_large` | A line is longer than the limit. |
| `invalid_session_header` | The header is wrong. |
| `duplicate_session_id` | Two files have the same header `id`. |
| `invalid_entry` | An entry has an unknown type, a bad `id`, or a missing or wrong field. A file has no title. |
| `duplicate_entry_id` | An entry id is used two times in a file. |
| `invalid_parent_chain` | The `parentId` values are not one linear chain. |
| `invalid_message` | A message has a wrong or missing field. |
| `invalid_image` | An image has a bad type or bad base64 data. |
| `invalid_tool_call` | A tool call or a tool call id is wrong, or the delegate call is not found exactly one time. |
| `invalid_attachment_ref` | A reference to an attachment is wrong or names an unknown file. |
| `invalid_fork` | The fork entry is not in both files, is at another place, or the copied lines differ. |
| `io_error` | The validator cannot read the data. |

Warnings (they do not refuse the bundle): `unmatched_tool_call`, `unmatched_tool_result`.

The route (WI-129) adds its own refusals:

| Status | Code | Meaning |
|---|---|---|
| 400 | `invalid_bundle` | The validator refused the bundle, or the runner refused a session file. The message has the codes and locations of up to 10 issues. It has no content of a session. |
| 400 | `project_not_found` | A thread has a project with no `git_remote`, or the workspace has no project with this remote. |
| 409 | `ambiguous_project` | For a thread: more than one project of the workspace has the git remote. |
| 409 | `already_imported` | A thread (of any kind) has the same `source.app` and `source_id` as a session of the workspace. |
| 413 | `too_large` | The body is larger than `api.max_import_bytes`. The message gives the limit in bytes and the names of the setting and the environment variable (`PERRY_API_MAX_IMPORT_BYTES`). |
| 409 | `runner_too_old` | A request with `replace=unchanged` found a session to check, and the runner does not know the replace operations. The route changed nothing. Recreate the workspace container. |
| 400 | (replace) | The value of the query parameter `replace` is not `unchanged`. |
| 501 | `runner_outdated` | The runner is too old to install session files, or to install a fork that refers to an attachment of its parent in the copied part (the runner command `commit_linked`). Recreate the workspace container. |

The usual codes for a missing right (403, 404), an archived workspace (409) and a runner that is not available (503, 504) also apply. The route never makes a workspace or a project.

## 8. What a schema cannot check

The JSON Schema checks each field alone and the rules of the kinds. It cannot check these rules. Perry checks them, and a writer must meet them:

- A key is unique in `projects` and in `threads`.
- `project_key` and `parent_key` name an entry that exists.
- A parent comes before its child, has the kind `root` or `fork`, and has the same project.
- `file` is `sessions/<key>.jsonl` for the key of the same thread.
- `updated_at` is not before `created_at`.
- `counts` equal the real numbers.
- All rules about the tar file and the session files (sections 2, 4 and 5).

The tests of this repository check that the schema and the Rust rules agree on a table of changed manifests (`tests/import_format/main.rs`). The schema does not refuse a manifest that the Rust rules accept. It refuses each fault that the fields of one object can show.

## 9. Writer checklist

1. Write `manifest.json` first. Then write the session files and the attachments.
2. Use only the keys, names and paths of this document.
3. Give each thread its original times, a `source_id` and a title.
4. Flatten delegate and side chat trees to one level under a `root` or a `fork`.
5. Write session files as pi version 3: one linear chain, 8 hex entry ids, complete assistant messages, a `session_info` with the title.
6. Copy the lines of the parent for a fork or a side chat. Do not rewrite them.
6a. Keep the `id` and the `type` of each entry the same for the same source data, in each export. Only a `compaction` entry can be new or different. A replace (section 10) matches the entries of an installed session with the entries of the new file by `id` and `type`. A writer that makes new ids for old data stops all replaces.
7. Cut large tool results and replace large images or missing files with a short text note. Add a line to `warnings` for each such change.
8. Check the manifest with `import-format.schema.json`, and the whole bundle with the fixtures as examples. Tell the user that a bundle holds full transcripts and can hold secrets.

## 10. Replace mode

A writer can improve the file of a thread that Perry imported before. For example, it adds checkpoint digests (`compaction` entries). A second import of the same thread gives 409 `already_imported`. The replace mode gives the thread the new file and keeps the session.

### 10.1 The request

`POST /workspaces/{ws}/imports?replace=unchanged`

- Without `replace`, the route works as before.
- The only value is `unchanged`. Any other value gives 400.
- The body is the same bundle as in section 2. The validator checks it as always.

The route finds an earlier session of each thread by `source.app` and `source_id` (section 6). A thread without an earlier session is imported as in section 6. This includes a thread that is new in a tree that has other threads that were imported before.

### 10.2 When a session is replaced

A session S is **unchanged** when all of these are true:

- Each entry in the current session file of S, except a `compaction`, `model_change` or `thinking_level_change` entry, has an entry with the same `id` and the same `type` in the new file of the thread. Pi writes the last two types when it opens a session; they are no part of the conversation, and the replace drops them.
- S has no live pi process (its status is `stopped` or `error`), and no prompt is in flight.
- S has the same kind as the thread (`root`, `delegate`, `side_chat` or `fork`), and the same parent session. A root has no parent. For a fork, the parent is the session that it was forked from.

The unit of a replace is a thread that has no parent, with all threads below it in the bundle (children, forks and their children). The route replaces a unit only when all sessions of the unit that exist are unchanged. If one session is not, the route skips the whole unit. A skip is not an error. The route does not import a new thread of a skipped unit, and it adds a warning for it.

The route checks the sessions of all units before it changes one. The check of the file is also made again at the moment of the replace.

### 10.3 What a replace does

For each session in a unit that is replaced:

- The session file takes the new content, in one atomic step. The file keeps its name and its pi session id. A reader sees the old file or the new file, never a part of one. A request that fails in the middle leaves each session with its old file or its new file.
- The header and the references to attachments are rewritten as for a new import (section 6). The attachments of the new bundle are stored in a new directory. The old attachments stay, because other sessions can name them.
- The title and the original times (`created_at`, `updated_at`) and the stored `source` get the new values.

These stay as they are: the session id, `imported_from`, the row, the worktree and the directory, the archive state, the links to other sessions and the messages of linked workspaces. A session that Perry made from S (a fork or a side chat that a user made in Perry) is not in the bundle. It keeps its own file.

### 10.4 The answer

The answer of a request with `replace=unchanged` has the fields of section 6 and these fields:

| Field | Meaning |
|---|---|
| `replaced` | A list of `{ "key": <thread key>, "session_id": <id> }` for each session that got the new file. |
| `skipped` | A list of `{ "key": <thread key>, "session_id": <id>, "reason": <code> }` for each existing session that the route did not replace. |

`sessions` lists only the sessions that the route made new. The status is 201 when the route made a session, and else 200.

The reason codes:

| Code | Meaning |
|---|---|
| `changed_since_import` | The current file has an entry that the new file does not have. |
| `session_active` | The session has a live pi process, or a prompt is in flight. |
| `kind_changed` | The session has another kind than the thread. |
| `parent_changed` | The session has another parent session than the thread. |

A session that fails a rule gets its own code. The other existing sessions of the same unit get the code of the first session that fails, in the order of the manifest.

### 10.5 Old runners

A runner that does not know the replace operations cannot check a session. The route then gives 409 `runner_too_old` and changes nothing. A request that has no session to check does not need the new operations.

## 11. Versions

The format name has the version: `perry-import-v1`. A change that breaks a v1 reader gets a new name (`perry-import-v2`). Perry can read more than one version. A writer must write the name of the version that it follows.
