# WI-167: Dotfiles: clients

- Status: review
- Wave: 56
- Depends on: 166 (API contract)
- Path: `crates/perry-client-core`, `ui/perry-ui` (two settings pages), `ui/fixture`
- Branch: `ssttevee/dotfiles-ui`

## Goal

Implement the clients of section 4 of `docs/design-v11.md`: Settings > Instance > Dotfiles and Settings > workspace > Dotfiles.

## Scope

1. Client core: the dotfile routes of WI-166.
2. UI: the list with the source of each file, the editor of the config files, add, change, unset, delete, the conflict on a revision.
3. Fixture and tests.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

What I did:

- Client core: `DotfileLevel`, and the calls `global_dotfiles`, `workspace_dotfiles`, `dotfile`, `put_dotfile`, `unset_dotfile` and `delete_dotfile` (HTTP and store). A write sends `If-Match` or `If-None-Match` as the config files do.
- Fixture: the routes of section 4.1 of design v11 with revisions, case-insensitive paths, the error codes, the read right for owners and admins, the sync header, and an old-server mode (404 or 405).
- UI: Settings > Instance > Dotfiles (admins) and Settings > workspace > Dotfiles (owners and admins). The list shows the source of each effective file and the unset entries. The editor can add, change, override an instance file, unset, restore and delete.
- Tests: two client tests, four fixture tests, three unit tests and thirteen headless UI tests.

Decisions:

- The editor uses the existing `Editor` model. It got two helpers, `take_server_raw` and `adopt_existing_raw`, so that it works for files that are not `ConfigFile`.
- An override of an instance file saves with `If-None-Match: *`. An unset entry is replaced with `If-Match` and its revision.
- A 412 keeps the text. "Reload" takes the new revision. The next save replaces the new version on purpose.
- The delete route has no revision condition. A delete can remove a newer version. A confirm step guards it.
- A list answer of 404 or 405 gives the text "This server does not support dotfiles". A 404 of a file call does not, because it can mean a missing file.
- The pane drops the view and its loaded data when the user loses the read right.

Codex:

- Plan (gpt-6.1-terra, high): used as the base. It asked for separate pages, the 412 flow, the 404 and 405 rule and a reload after each write.
- Review (gpt-6.1-terra, high): three findings. All are fixed: the instance view is dropped when the user is not an admin, the confirm of unset and delete warns when text is unsaved, and the 403 text names workspace admins.

Checks:

- `scripts/check-all.sh` passed on macOS. I did not run Linux or Windows checks, as the task said.

What I did not do:

- A check of the pages by hand in the GUI is open.
- No test covers the loss of the admin right while the instance page is open.

### Orchestrator checks after the merge

- `main` at `e124c5d3` (WI-165, WI-167 and WI-168): `scripts/check-all.sh` on Linux (11 steps, with `CARGO_BUILD_JOBS=2` for the memory of the machine) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Run `scripts/check-all.sh` on Linux and Windows.
- A client event for dotfile changes (the server has none yet). The pages reload on open and after each write only.
- A revision condition for delete would need a server change.
