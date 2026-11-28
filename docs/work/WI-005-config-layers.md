# WI-005: Config layer generator

- Status: done
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-layers`
- Branch: ssttevee/config-layer-generator

## Goal

Build the generated pi agent dir from the global and workspace layers (design section 10). Verify how pi reads the layers.

## Scope

- Input: two in-memory file sets (global, workspace) of `(relative path, bytes)`, plus secrets for `auth.json`.
- Output: a plan of files to write under `/ws/.agent`, `/ws/.config/global`, `/ws/.config/workspace` and `/ws/AGENTS.md`, and a function that applies the plan to a directory. Keep files that Perry does not own (for example `trust.json`, `sessions/`).
- `settings.json` merge: deep merge for objects, workspace scalar wins, resource arrays (`extensions`, `skills`, `prompts`, `themes`, `packages`) are the union of both layers with absolute paths. Set `defaultProjectTrust: "always"`.
- Single-file items (`models.json`, `SYSTEM.md`, `APPEND_SYSTEM.md`): workspace wins, else global.
- Verification task: install pi into a local temp prefix (`npm install --prefix <tmp> @earendil-works/pi-coding-agent`). Find out from the pi source or a real run:
  1. where the AGENTS.md parent walk stops,
  2. the order in which pi joins context files,
  3. how project `.agents/skills` and `.pi/` act in a git worktree.
  Write the results in the `## Log` section. Change the generator if the results need it.

## Out of scope

- The API to edit layers (WI-018).

## Acceptance criteria

- Unit tests for the merge rules and the apply step on a temp dir.
- The log answers the three verification questions with evidence (file and line of the pi source, or command output).

## Log

### Plan decisions

A Codex plan review (gpt-6.1-terra, high) gave the plan. The main decisions:

- Modules: `lib.rs` (types, errors), `merge.rs` (settings), `plan.rs` (`build_plan`), `apply.rs` (`Plan::apply`).
- Dependencies: `serde_json 1.0`, `thiserror 2.0`, dev `tempfile 3.23`. The lock file `Cargo.lock` changed because of these.
- `build_plan(root, global, workspace, secrets)` does no I/O. The root must be absolute. Resource paths in `settings.json` use that root (`/ws` in a runner).
- `LayerFiles::insert` rejects absolute, empty, `.`/`..`, backslash and NUL paths, and file/directory conflicts.
- `Secrets` is a map of provider name to API key for each scope. `auth.json` has `{"type":"api_key","key":...}` per provider. The workspace wins. The file has mode 0600.
- Ownership: a manifest `.config/.perry-layers.json` lists the files that Perry owns. Apply removes only files in the manifest that the new plan lacks. It never touches `trust.json` or `sessions/`.
- Resource arrays: for each layer, the conventional dir (`extensions`, `skills`, `prompts`, `themes`) is added if the layer has files in it. Relative entries resolve against the layer copy dir. Entries are joined global first, then workspace, without duplicates. `packages` objects get an absolute `source`. Absolute, `~`, scheme (`npm:`, `git:`, `builtin:`, `://`) and pattern entries (`!`, `+`, `-` or glob characters) stay unchanged.

### Pi verification

Pi `@earendil-works/pi-coding-agent` 1.7.0 (the latest on npm today). Design cites 1.5.2. I installed it with `npm install --prefix <tmp>`. I read the source in `dist/core/` and ran the exported `loadProjectContextFiles` and `DefaultResourceLoader` on a test tree. No LLM key needed.

Test tree: `/ws/AGENTS.md`, `/ws/.agent/AGENTS.md` (agent dir), `/ws/.agents/skills/ws-skill`, a git repo `/ws/projects/p` (with `AGENTS.md`, `.agents/skills/proj-skill`, `.pi/skills/pi-skill`) and a worktree `/ws/worktrees/p/s1` of that repo.

1. Where the AGENTS.md parent walk stops: it does not stop at the git root. It goes up to the file system root. Source: `dist/core/resource-loader.js` `loadProjectContextFiles`, loop at lines 189-207 (`dirname` until `parentDir === currentDir`). Run output: with cwd `/ws/projects/p` and with cwd `/ws/worktrees/p/s1`, `/ws/AGENTS.md` is loaded. So the design assumption is right. Candidate names per dir: `AGENTS.override.md`, `AGENTS.md`, `AGENTS.MD`, `CLAUDE.md`, `CLAUDE.MD` (line 130). Context-file discovery needs no project trust (`docs/configuration.md`).
2. Join order: the agent dir file first, then the ancestor files from the outermost to the innermost directory (cwd last). Source: lines 184-208 (`globalContext` first; `ancestorContextFiles.unshift`). Run output for the worktree: `[/ws/.agent/AGENTS.md = GLOBAL, /ws/AGENTS.md = WS, /ws/worktrees/p/s1/AGENTS.md = PROJ]`. So the order is global, workspace, project. The worktree is not under the main checkout, so pi's "shadowed main repo file" rule (`findShadowedContextFile`, line 153) does not apply and nothing is dropped.
3. Project `.agents/skills` and `.pi/` in a worktree:
   - `.agents/skills` is collected from cwd up to the git repo root only. Source: `dist/core/package-manager.js` `collectAncestorAgentsSkillDirs` (line 306) and `findGitRepoRoot` (line 293, any dir with a `.git` file or dir). In a worktree, `.git` is a file, so the worktree root is the stop point. It loads only with project trust (`projectTrusted`, line 2199).
   - `.pi/` is read only in the cwd (`projectBaseDir = join(this.cwd, ".pi")`, line 764). It has no parent walk.
   - Both come from tracked files, so a worktree has them, as it is a checkout of the same commit. Untracked `.pi/` files in the main checkout do not appear in a worktree.
   - Run output: cwd `/ws` gives skills `[ws-skill]`. cwd `/ws/projects/p` and `/ws/worktrees/p/s1` give `[pi-skill, proj-skill]`. `ws-skill` in `/ws/.agents/skills` is NOT found from a project or worktree, because the walk stops at the repo root. (The extra `rex` skill comes from the real `~/.agents/skills` of the test machine.)
   - Consequence: do not put workspace skills in `/ws/.agents/skills`. Use the `skills` setting with absolute paths, as the generator does. The generator needs no change.
4. Other facts that I confirmed:
   - Relative resource paths in the agent-dir `settings.json` resolve from the agent dir (`docs/settings.md`, "Resources"). So absolute paths are required, as design section 10 says.
   - `defaultProjectTrust` is a valid setting with values `ask`, `always`, `never` (`dist/core/settings-schema.js:193`). Without `always` or a `trust.json` entry, pi does not load `.pi/` and `.agents/skills`.
   - `auth.json` format: `{"<provider>": {"type": "api_key", "key": "..."}}` (`docs/providers.md`).

### Code review

A Codex review (gpt-6.1-terra, high) found these. I fixed 1-4 in commit "layers: fix review findings in the apply step" and I declined 5.

1. Temp file could follow a planted symlink. Fixed: remove the old temp path, open with `create_new`. Test added.
2. A changed manifest could name files that Perry does not own. Fixed: the manifest may list only Perry-owned paths (layer copies and the generated files). Test added.
3. File to directory change (and the reverse) could not apply. Fixed: apply removes stale files that block a new path first. Test added.
4. A failed apply could leave a mixed config. Partly fixed: apply now stages all temp files first, and then renames them. A stage failure leaves the old files in place. A failure during the rename loop can still leave a mix (not atomic over many files). Test added for the stage failure.
5. Relative pattern entries (glob or `!`, `+`, `-` prefix) stay unchanged. Declined: pi matches these patterns against a base dir (`matchesAnyPattern(path, patterns, baseDir)` in `package-manager.js`), so a simple absolute rewrite may not match. I did not verify how pi treats an absolute glob. See follow-ups.
6. The pi verification log was empty. Fixed: this log.

### Not done

- No test runs the generated dir through a real pi. The verification used pi source and a probe script, not the generator output.
- `Cargo.lock` changed (new dependencies). It is outside the crate path, and it cannot be avoided.

## Follow-ups

- Design section 10: the open item is resolved. Replace it with the verified facts above (walk to filesystem root, order global, workspace, project, `.agents/skills` stops at the repo root).
- Design section 9.1 and the runner (WI-012): the pi `--approve` flag exists (`docs/cli.md`). With `defaultProjectTrust: "always"` it is not needed. Check pi `--help` when WI-012 pins the version.
- Pattern entries in resource arrays: verify how pi resolves a glob or `!`/`+`/`-` pattern in agent-dir settings, and then rewrite relative patterns against the layer dir if needed.
- Add an `#[ignore]` live test (`PERRY_PI_BIN`) that runs pi on a generated dir (WI-012 or later).
- WI-018: the layer API should reject `auth.json` as a layer file name, or ignore it. The generator copies layer files as they are into `.config/<layer>/`.
- Pi version: the design cites 1.5.2, but 1.7.0 is the latest. Pin the version in WI-007.
