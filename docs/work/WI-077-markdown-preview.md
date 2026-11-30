# WI-077: Markdown preview for files

- Status: in-progress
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

## Follow-ups
