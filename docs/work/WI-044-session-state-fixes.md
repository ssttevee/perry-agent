# WI-044: Session state fixes

- Status: todo
- Wave: 11
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-git`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch:

## Goal

Fix the bugs 5, 7 and 8 of `docs/design-v3.md` section 2, and do the sessions row of section 7.

## Scope

- Bug 7: find why a session made from the draft (create with a prompt) does not show as working until a second prompt. Check the order of create, subscribe and the first `running` change, the `last_prompt_at`/`activity_rev` of the first prompt, and the mailbox rule. Fix the cause and add a test that fails before the fix.
- Bug 8: keep the pi queue of a session across a client reload. Pi sends its queue in events (check pi 1.7.0 `docs/rpc.md` for the queue event and `get_state`). The runner keeps the last queue state of each session and returns it with the entries (`EntriesResponse.queue`) and in `resync`; the client shows it after a reload.
- Bug 5: restore of an archived worktree session makes the worktree again. If the branch still exists, `git worktree add <path> <branch>`. If the archive deleted the branch (it had no commits that the base lacks), make the branch again at the base commit that the session started from (keep that commit in the worktree row at create time; migration `0006`). Then pi resumes the session file in the same `cwd`.
- `SessionMarks` version: a counter that the server raises at each change; the client ignores an event or a load answer with an older version than it has (WI-030 follow-up).
- Worktree status in the top bar: ahead and behind counts against the base branch and the number of changed files. Runner `fs` op `status` or a git op; REST `GET /sessions/{s}/worktree-status`; the client asks again after the same tool events that reload the Files tab.
- Docs: `docs/design.md` sections 9, 11 and 14, and the protocol README.

## Acceptance criteria

- A test that fails before the bug 7 fix and passes after it.
- Runner and server tests for the queue kept across a reload, and for restore with a kept branch and with a deleted branch.
- Client core tests for the marks version.
- A server or runner test for the worktree status, and a GPUI test for the top bar.
- Root and `ui/` pass fmt, clippy and tests.

## Log
