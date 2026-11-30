# WI-075: Prompt box: popovers, links, files, branches

- Status: done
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

### Plan (codex gpt-6.1-terra, high, role design)

- Step 1: a shared popover helper (`widgets/popover.rs`): deferred, opaque, `occlude`, anchored above the prompt card, a transparent backdrop for the outside click, a focus group that closes the popover on a loss of focus. The model and project selectors use it. "Manage projects…" in the project selector.
- Step 2: base branch popover in the draft (`Store::project_branches`, a ticket for stale answers, arrow keys, Enter and click fill).
- Step 3: thread links: a link picker and chips. The session pane reads the chips from the store pending links (so "Merge back" shows too). The draft keeps its own list and sends `links` in both create requests.
- Step 4: files: `pick_files`, one intake for pick, paste and drop (real names), uploads with `Store::upload_attachment`, file chips, image note by `ModelInfo::accepts_images()`.
- Step 5: the same attach and link buttons in the draft (create requests have no image field, so draft images go as files).
- Step 6: a viewer sees a read-only note.

### What I did

- Popovers: `widgets/popover.rs` (`above`: deferred, opaque, `occlude`, over the top edge of the prompt card; `backdrop`: a click outside closes it). The model and thread link popovers of the session pane and the project, model and link popovers of the draft use it. The popover and its fields share one focus handle, and a loss of the focus closes it (`Context::on_focus_out`). Escape in the search field closes it (the field takes Escape with `set_capture`). The model picker has no frame of its own now (`ModelPickerEvent::Closed` is new).
- "Manage projects…" in the draft project popover. The draft emits `DraftEvent::ManageProjects(server, workspace)`. The shell opens Settings > Workspace > Projects (the same route as the sidebar filter). The project popover has a search field.
- Branch popover (draft, worktree mode): `Store::project_branches` for each change of the base input and when it gets the focus (a ticket drops stale answers). Up and Down move, Enter and Tab fill, a click fills (on mouse down, so that the loss of focus cannot close it first), Escape closes. A pick does not open the popover again (`Branches.filled`).
- Thread links: `views/thread_picker.rs` (search field, status dot, title, project, age, archived last and dim; `model/links.rs` has the pure list rules). The session pane keeps the links in the client store (`pending_links`), so a "Merge back" link shows as a chip too, with an "x". The draft keeps its own list and sends `links` in both create requests. A failed first prompt (`prompt_error`) puts the links of the draft into the pending links of the new session.
- Files: `model/attachments.rs` has `Attachments::intake` (any file; images as images or as files with a note), `FileItem`, upload states, `images_to_files`, `guess_mime`. `session/attachments.rs` has one path for the attach button, paste and drop (`choose_files`, `read_dropped`, `start_uploads`), file chips (icon, name, size, state, note) and the image note by `ModelInfo::accepts_images()` (an unknown model counts as yes), `images.blockImages` (the image goes as a file with a note) and the draft (the create request has no image field, so all go as files). A send waits for the uploads and stops on a failed upload. The store has `send_prompt_with_pending_extras` (client core). The host call is `pick_files` (was `pick_images`) and has `take_dropped_files`.
- Real names: the vendor `gpui_web` drop now gives every dropped file (any type) as a `ClipboardEntry::ExternalPaths` with the file names and keeps the bytes in a queue (`take_dropped_files`). `TextInput` emits `PastedFiles`. The desktop uses the real paths (also for a paste of files). `PERRY.md` of `gpui_web` says so.
- Viewer: the pane shows a read-only note (`viewer-note`) and no prompt box, and ignores drops.
- A new link icon (`assets/icons/link.svg`, Lucide).

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- High: after a change of the workspace the draft started the upload numbers again, so an old upload could mark a new file as ready. `Attachments::clear` keeps the counter.
- Medium: `images_to_files` took all images before it checked the file limit. Now only the images that fit move, the others stay, and the error shows.
- Medium: a failed first prompt of the draft lost the links. They are pending links of the new session now. The files cannot move, so the error text says it.
- Medium: the web drop queue kept files that nobody took. A drop replaces the queue, and a drop with no focused input clears it.

### What I did not do

- No check in Chrome with the fixture web build (the web build needs the wasm toolchain). The web drop path (`take_dropped_files`) has no test: it compiles for wasm (`cargo check -p perry-web --target wasm32-unknown-unknown`) and the desktop path of the same code has a test.
- A draft with only files and no text cannot send (the create request needs a prompt text).
- No drag and drop of text or links between prompt boxes. No limit of the popover height by the window size on small screens (the lists scroll).
- The flaky test `alt_enter_steers_and_clear_brings_the_queue_back` (see WI-071 and WI-072) timed out in some runs here too. It passes alone.

### How I checked it

- New GPUI tests (`views/prompt_popover_tests.rs`, `images_tests.rs`): the popovers do not change the box height; outside click, Escape and loss of focus close them; the branch popover lists, moves, fills by key and by click; link chip add, remove, merge back chip and send; file upload, chip, remove, send and the wait for an upload; a dropped file keeps its name; the image note for a model without image input; the images of the box move to files when the model changes; `blockImages`; the draft sends links and files; a failed first prompt keeps the links; Manage projects; a viewer has no prompt box. Unit tests for `model/links.rs`, `model/pick_list.rs`, `model/attachments.rs` and the create requests.
- `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` in `ui/`, and `cargo check -p perry-web --target wasm32-unknown-unknown`.

### Live check for the orchestrator (Chrome, local stack)

1. Open a thread. Click the model chip: a popover floats above the box and the transcript does not move. A click outside, Escape and a click in the transcript close it.
2. Click the link icon, search a thread, pick it: a chip with an "x" shows. Send. The thread has the link (read_thread works on it). Use "Merge back" in a side chat: the chip shows in the parent box.
3. Attach a text file (any type) with the paperclip, by paste and by drop. The chip shows the real name. Send and check that pi reads the file path. With a model that has no image input, attach an image: the chip has the note.
4. New session draft: the project popover has "Manage projects…" (opens the settings). Type in the base branch box: the branch list shows above the box, a click fills it.
5. Sign in as a viewer: the prompt box is a short read-only note.

### Orchestrator check (2026-11-30)

Chrome, local stack (LAN URL), 1280x800, `main` with protocol 5, model `strata`/`iq3_s`:

- The model popover and the link popover float above the prompt box; the transcript does not move. The link search ("hamlet") lists other threads only. Pass.
- A pick adds a link chip. A synthetic drop of `magic-notes.txt` adds a file chip with the real name. The send uploaded the file; the user message shows "magic-notes.txt 26 B", the transcript shows a "Linked threads" row, and pi answered "7731" from the file. Pass.
- New session draft, Worktree: typing "ma" in the base branch box lists "main" above the card. The project popover floats and has "Manage projects…". The draft has the attach and link buttons. Pass.
- Problem: the drop also typed "magic-notes.txt" into the prompt text. Added to the follow-ups.

## Follow-ups
- A file drop also types the file name into the prompt text (seen with a synthetic drop event in Chrome; check with a real drop). Found in the orchestrator check.
