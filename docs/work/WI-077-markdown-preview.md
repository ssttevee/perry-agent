# WI-077: Markdown preview for files

- Status: review
- Wave: 20
- Depends on: —
- Path: `ui/perry-ui/src/views/panel/file.rs`, `ui/perry-ui/src/views/panel/files.rs` (state only), `ui/perry-ui/src/model/markdown.rs`, new `ui/perry-ui/src/widgets/markdown.rs`, `ui/fixture` (a sample `.md` file)
- Branch: `ssttevee/markdown-file-preview`

## Goal

Show a rendered preview of markdown files in the file tab. See `docs/design-v5.md` section 9a.

## Scope

- A file with the extension `.md`, `.markdown` or `.mdx` gets a "Preview" and "Source" toggle in the file tab. Preview is the default. A changed `.md` file keeps the "Diff" toggle too.
- The renderer covers CommonMark and the GitHub extensions: headings, paragraphs, emphasis, strikethrough, inline code, fenced and indented code blocks (monospace, with a copy button), block quotes, ordered, unordered and nested lists, task lists (read-only check boxes), tables (with column alignment), horizontal rules, links and autolinks, and images.
- Use a parser crate (for example `pulldown-cmark` with exact minor version) instead of the small transcript subset. Keep the current API of `model/markdown.rs` that the transcript uses, or add the new parser beside it. Do not change the transcript view (WI-076 changes it at the same time); write the switch of the transcript to the new renderer as a follow-up.
- Links: an external link opens in the browser (the existing host call). A relative link to another file of the session opens that file in a new file tab. A `#anchor` link scrolls to the heading.
- Images: a relative image path loads through the session files API; an external `https` image loads from its URL; on a failure show the alt text in a small box.
- The text can be selected and copied, as in the source view.
- Long files: the preview must stay fast for a 1 MiB file (the file size limit). Parse once for each file load, not in each frame.
- Light and dark theme.

## Acceptance criteria

- Model tests: each block kind, nested lists, a table with alignment, task lists, relative and anchor link resolution.
- GPUI tests: the toggle; a relative link opens a file tab; an anchor link scrolls.
- A Chrome check with the fixture (a sample `README.md` with all block kinds) in light and dark theme.
- `ui/` passes fmt, clippy and tests.

## Log

### Plan (codex, gpt-6.1-terra)

- Add `pulldown-cmark` 0.13 and a new parser beside the transcript subset (`model/markdown_doc.rs`). The transcript API does not change.
- The parser gives a block tree. Each text has a number in document order, so one selection model can cross blocks. Headings have unique GitHub slugs and the index of their top-level block.
- `FileMode::Preview` is new. `File` is the source. A markdown file opens as a preview. The tab parses the text once for each accepted load and keeps the document and a variable height `ListState`.
- `widgets/markdown.rs` draws one block. The file tab draws the top-level blocks in a GPUI `list`. A link goes to `follow_link`, which opens the browser, scrolls to a heading or opens a file tab.
- Images: the REST content route returns no bytes for binary files, so a relative image needs a new raw-file route (backend, not in this item). GPUI has no HTTP client in this build. The first version shows an alt text box.
- Commit order: parser and tests, tab state and toggle, widget, links, fixture, checks.

### What I did

- `model/markdown_doc.rs`: the new parser (`pulldown-cmark` 0.13). It covers headings, paragraphs, emphasis, strikethrough, inline code, fenced and indented code, quotes, nested and ordered lists, task lists, tables with alignment, rules, links, bare and angle autolinks, and images. It also has `resolve_link` (external, anchor, file with an anchor, invalid) and `resolve_path` (no `..` escape, no `.git`). A heading slug is unique in linear time.
- `FileMode::Preview` and the file tab: a markdown file opens as a preview. The header shows "Preview", "Source" and, for a changed file, "Diff". The parse runs once for each accepted load. Copy gives the selection over blocks, or the source text when nothing is selected.
- `widgets/markdown.rs`: draws one block. The file tab draws the top-level blocks in a GPUI `list` (variable height). Code blocks have a copy button and scroll sideways. Tables scroll sideways.
- `widgets/text.rs`: `SelectableText::with_link_handler` (new, the default is unchanged). The transcript does not change.
- Links: an external link opens the browser. A relative link opens a file tab (`open_file`, so `views/panel/mod.rs` has no change). An `#anchor` link scrolls to the heading. An anchor on a link to a file that is not loaded waits for the preview.
- The fixture `README.md` has all block kinds (`ui/fixture/src/fixture_readme.md`).

### Checks

- Model tests (14), GPUI tests (5 new): the toggle, the Diff fallback of an unchanged file, a relative link, an anchor link, an anchor that waits, a cross-block selection copy. 1 MiB parse test.
- Chrome (web build, release, fixture behind a small proxy, puppeteer-core with Chrome): the preview in light and dark theme at 1400x900. I checked the headings, the list, the task list, the code blocks, the table with alignment, the scroll, a click on an anchor link and a click on a relative link (a `main.rs` tab opens). I did not check a phone width.
- `scripts/check-all.sh` passes.

### Review (codex, gpt-6.1-terra)

- Fixed: an anchor of a link to an unloaded file was lost. Fixed: inline code in the alt text of an image.
- Not fixed, follow-up: images (see below). A long list or table is one row of the list, so a file with one list of tens of thousands of items builds all items at one time.

### What I did not do

- Image loading: not done. A relative image has no way to load because the content route has no bytes for binary files. An `https` image needs an HTTP client in GPUI, which the app does not set. Now an image shows a box with the alt text. A click on the box opens the target (the browser or a file tab). Status is `review` for this reason.
- The transcript still uses the old renderer.

### Orchestrator check (2026-11-29)

Chrome, local stack, 1280x800, dark theme: a changed `hamlet_gen_z.md` opens in Diff (it is in the changes list). "Preview" shows the headings, the rule, bold text and paragraphs. Pass. Images were not checked (known gap).

## Follow-ups

- Server: a raw file route (`GET /sessions/{s}/files/raw?path=`, same path rules, size limit, image content type), the client call and a fixture route. Then decode the image with `gpui::Image` and show it, with the alt box on a failure.
- A GPUI image loader for `https` images (an HTTP client for GPUI on the desktop and on the web), or fetch the bytes with the client core.
- Flatten the items of long top-level lists and the rows of long tables into separate list rows.
- Move the transcript to the new renderer (WI-076 follows).
- Syntax colors in code blocks, and italic text in the UI font (no italic face is loaded).
