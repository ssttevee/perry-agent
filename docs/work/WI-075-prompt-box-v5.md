# WI-075: Prompt box: popovers, links, files, branches

- Status: in-progress
- Wave: 20
- Depends on: WI-070, WI-071, WI-072
- Path: `ui/perry-ui/src/views/session/prompt_box.rs`, `session/attachments.rs`, `views/draft.rs`, `views/model_picker.rs`, `model/attachments.rs`, `model/prompt.rs`, `ui/web` and `ui/desktop` (file picker host call), `crates/perry-client-core` (calls)
- Branch: `ssttevee/prompt-box-popovers-links-files`

## Goal

Make the prompt box selectors float, add the branch list popover, thread links and file attachments. See `docs/design-v5.md` section 8.

## Scope

- The project and model selectors as floating popovers that close on an outside click, Escape and a loss of focus. "Manage projects…" in the project selector.
- The base branch popover with matching branches (WI-071 API), keys and click.
- "Link thread" button and popover; link chips; `links` in the request; the side chat "Merge back" adds a link chip to the parent prompt box (WI-072 store action).
- "Attach files" for any file; uploads for non-images; file chips; the "no image input" note; real names for dropped files; the attach and link buttons in the new session draft.
- A viewer sees a read-only note and no prompt box.

## Acceptance criteria

- GPUI tests: the popovers do not change the layout height of the transcript; outside click closes them; the branch popover fills the input; link chip add, remove and send; file chip upload, remove and send; the draft sends links and attachments; the viewer has no prompt box.
- `ui/` passes fmt, clippy and tests.
- A Chrome check by the orchestrator, with a real upload on the local stack.

## Log

## Follow-ups
