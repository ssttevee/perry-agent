# WI-086: Sidebar: search obeys "Show settled"

- Status: in-progress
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
