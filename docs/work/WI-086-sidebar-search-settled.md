# WI-086: Sidebar: search obeys "Show settled"

- Status: done
- Wave: 23
- Depends on: —
- Path: `ui/perry-ui/src/views/sidebar/`
- Branch: `ssttevee/sidebar-search-show-settled`

## Goal

In the tree view, a search does not show settled threads while "Show settled" is off. The user decided this on 2026-11-30 (WI-082 showed them).

## Scope

- The tree search hides settled threads when the toggle is off, with the same rule as the tree (a settled parent of a match that is not settled stays, so the match has its place in the tree).
- The mailbox search does not change.

## Acceptance criteria

- GPUI tests: a search with the toggle off does not find a settled thread; with the toggle on it does; a settled parent of an unsettled match stays.

## Log

- Plan (codex design child): call `hide_settled` in `build_tree` whenever the toggle is off, before `prune`. Keep `load_missing_children` and the `tree_with_settled(true)` call in the collapse code as they are. The mailbox search does not change.
- Done: `build_tree` in `ui/perry-ui/src/model/tree.rs` now hides settled threads with a search too. A settled parent of an unsettled match stays. The doc comment and one unit test are updated. I added one unit test for the parent case.
- Done: two GPUI tests in `views/sidebar/tests.rs`: a settled thread is found only when the toggle is on, and a settled parent of an unsettled match stays.
- Review (codex review child): one finding. The GPUI tests did not cover the settled parent. I added the test `a_tree_search_keeps_a_settled_parent_of_an_unsettled_match`.
- Not done: no check in Chrome (the orchestrator does it after the merge).

## Follow-ups

- A settled parent whose children are not loaded matches a search by title until the children load. Then it goes away if it has no unsettled child. This is a short flicker, and it is acceptable.
