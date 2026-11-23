# Plan: shoal as the worktree engine in T3 Code

Goal: when T3 Code makes a new worktree for a thread, it can ask shoal
(viveky259259/ocean_fs) for a copy-on-write session instead of running
`git worktree add` and the setup script. The thread then starts with
dependencies already installed, in about 15 ms on a Mac, instead of waiting
for `npm install` or its equivalent.

Based on T3 Code at `e668e614` (`~/Documents/Projects/t3code`) and shoal 0.2.0
at `57da1d0`. T3 paths are relative to the T3 repository.

## The shape of it

- **No new thread mode.** T3 has two modes, "local" and "worktree", and the
  pair is hard-coded in about 20 places in the web app (`BranchToolbar.logic.ts:30`,
  `composerDraftStore.ts:121`, the env-mode selector, scheduled tasks, settings).
  Instead, add a setting **Worktree engine: Git or Shoal**. The user still picks
  "New worktree"; the server decides how to make it. The web app barely changes.
- **The server recognises a shoal session by its path.** Sessions live under
  `~/.shoal/projects/<repo>-<hash>/sessions/<name>` (`$SHOAL_HOME` if set). A
  thread only stores `branch` and `worktreePath` (`orchestrationV2.ts:483-484`), so
  every place that removes, restores or validates a worktree checks the path and
  routes shoal sessions to shoal. No schema migration.
- **T3 talks to shoal through `shoal api <tool> '<json>'`**, which already exists
  for scripts: JSON in, one JSON object out, exit 1 with `{"error": …}` on failure
  (`ocean_fs/src/main.rs:596`).
- **Fork, not upstream.** Same as the voice plan: T3 does not take outside feature
  PRs. Work on a `shoal-worktrees` branch of your fork, in new files where possible.

## What works unchanged, and what doesn't

Checked by tracing each flow in T3's code.

**Works as is, because it only uses the thread's folder:**
- The agent's working folder (`ProviderTurnStartService.ts:2161-2174`), terminals,
  project scripts, settle scripts.
- Per-turn checkpoints and their diffs. They resolve git from the thread's folder
  (`GitVcsDriver.ts:1112-1180`). In a shoal session they live in the session's own
  `.git` and go away with it.
- The background branch rename after the branch name is generated. It runs
  `renameBranch` in the thread's folder (`ThreadLaunchService.ts:848-858`).
- Status, diff, commit, push and pull requests, **once the session's `origin` is
  GitHub** (see "Push and pull requests" below). All of them run git in the
  thread's folder and read that checkout's own remotes.

**Breaks, and needs a change:**

| Where | What happens with a shoal session today |
|---|---|
| Deleting a thread (`useThreadActions.ts:676-685` → `ws.ts:3223` → `worktreeRemoval.ts`) | `git worktree remove` fails: "is not a working tree". The user sees an error. |
| Launch cancelled or failed (`ThreadLaunchService.ts:1061-1104`) | Same `git worktree remove`, plus deleting the branch in the main repo, where it doesn't exist |
| `KnownWorkspaces.ts:70-134` | Only trusts the managed worktrees folder or `git worktree list`. A shoal path fails, which breaks saving files in the editor (`WorkspaceFileSystem.ts:590`) and the review panel (`ReviewService.ts:73-93`). |
| `restoreMissingWorktree.ts:174` and `CheckpointRollbackService.ts:239-300` | Only acts inside the managed worktrees folder, so a shoal path outside it is left alone. Guard it anyway, so a missing session is never recreated as a git worktree. |
| Push and pull requests | `origin` is your local repo, so a push lands there. Creating a PR fails ("No unknown source control provider is registered.", `SourceControlProviderRegistry.ts:85`). The PR badge stays empty. |
| MCP: launching into an existing worktree (`mcp/toolkits/project/handlers.ts:86`) | Refused: the path is not in `git worktree list` |
| MCP: a child task with `isolation: "worktree"` from a shoal thread (`OrchestratorMcpService.ts:2876-2900`) | Fails: the parent's HEAD exists only in the session |

## Phase 0: small changes to shoal itself (1 to 1.5 days)

These belong in ocean_fs, not T3, and help any agent that uses shoal.

1. **`fork` takes a `branch`.** Today the branch is always `shoal/<name>`
   (`ops.rs:1059`). T3 names branches itself (generated or chosen by the user).
   Renaming afterwards also works, but shoal's own status would then show the old
   name.
2. **Point a session's `origin` at the real remote.** A `session_origin = "source"`
   setting in `shoal.toml` (or a `fork` argument): after the copy, set the session's
   `origin` URL to the source repo's `origin` URL, fetch, and run
   `remote set-head origin --auto`. Without this, a push from any shoal session
   goes to the local repo.
   - Safe for shoal's own commands: `land` and `import` fetch from the source repo
     by path (`ops.rs:2726-2734`, `:2862-2872`), not through `origin`.
3. **`init` as an API tool**, with JSON output, so T3 can build the template with
   the project's own setup command and get a parseable result. Today `fork`
   builds the template on first use with a setup command guessed from the
   lockfile (`config.rs:130`), and `init` is CLI only.
4. Tests for each, in shoal's existing end-to-end suite.

## Phase 1: the server side in T3 (3 to 4 days)

1. **Settings.**
   - `worktreeEngine: "git" | "shoal"` (default `git`), at environment level with
     a project override. Copy how `worktreeSubmodules` is done: `settings.ts:1179`,
     `:1217`, `:1528`, `:1942`, and `t3ProjectFile.ts:99` / `:131` for an optional
     `t3.json` key.
   - `shoalBinaryPath` per machine (default: `shoal` on `PATH`, then
     `~/.local/bin/shoal`).
2. **`apps/server/src/vcs/ShoalService.ts`** (new). It wraps the binary:
   - `available()`, `fork({project, name, branch})`, `discard({path, keepWork})`,
     `status({project})`, `conflicts({project})`, `init({project, setup, copy})`.
   - `isShoalSession(path)`: under the shoal home's `projects/*/sessions/*`,
     confirmed with `status`.
   - Runs through T3's process runner with a timeout; parses the JSON; maps
     `{"error"}` to a typed error.
   - Tests against a fake `shoal` script that prints canned JSON.
3. **Launch** (`ThreadLaunchService.ts`, the `type === "worktree"` branch at
   `:643-823`). When the engine is Shoal:
   - Use shoal only when the base is the branch shoal's template follows (the
     source repo's current branch when the template was made). For any other
     base, or `startFromOrigin`, fall back to `git worktree add` and say so in the
     setup progress. shoal templates follow one branch, and its refresh pulls from
     the local repo, not from GitHub.
   - Call `fork` with the thread's branch name. Set `createdWorktreePath` and
     `createdBranch` as `onWorktreeClaimed` does today (`:746-750`), so cancel and
     rollback know about it.
   - Stages: report the fork as "checkout"; mark "fetch" and "submodules" skipped.
   - **Setup script:** skipped by default, since the template already ran the
     install. The skip goes next to the existing `worktreePath === null` check
     (`:947-950`). A project setting can turn it back on for scripts that do more
     than install.
   - First use in a project: run shoal `init` with the project's
     `runOnWorktreeCreate` script as the setup command, shown as the "setup-script"
     stage, with its output in the setup terminal.
4. **Removal, routed by path.**
   - The server's `vcsRemoveWorktree` handler (`ws.ts:3223`, through
     `GitWorkflowService.removeWorktree`, `:516`): for a shoal session, call
     `discard` with `keepWork: true`. Its work is saved in the main repo as
     `shoal/<name>` before the session is removed. No web change needed.
   - Launch rollback (`ThreadLaunchService.ts:1061-1104`): `discard` with
     `keepWork: false`; skip the main-repo branch delete.
5. **Trust and restore.**
   - `KnownWorkspaces.ts`: accept a thread's `worktreePath` when
     `isShoalSession` says it belongs to that thread's project.
   - `restoreMissingWorktree.ts:174` and `CheckpointRollbackService.ts:239-300`:
     never recreate a shoal path. Fail with "The shoal session for this thread is
     gone; its work, if any, is on branch shoal/<name>."
6. **Push and pull requests.** If phase 0's `session_origin` exists, nothing to do.
   Otherwise T3 does it right after `fork`: in the session, set `origin`'s URL to
   the main repo's `origin` URL, `fetch --prune origin`, `remote set-head origin
   --auto`.
   - Set the URL, not only `pushurl`. PR creation and the PR badge read the
     *fetch* URL to recognise GitHub, so `pushurl` alone still fails.
   - Don't keep the local repo as a second remote. GitHub repo detection ranks
     remotes by name, and two remotes tracking the same branch give "Multiple
     remotes track" (`GitManager.ts:2935-2940`).

## Phase 2: settings screen, MCP, docs (1.5 to 2 days)

1. **Settings → Worktrees → Engine**, next to Submodules
   (`ProjectDefaultsSettings.tsx:574-600`). Shows whether shoal was found and
   which version. Offers the install command when it is missing. Adds a
   `settingsSearch.ts` entry.
2. **MCP.**
   - `assertProjectWorktree` (`project/handlers.ts:86`): also accept the project's
     shoal sessions.
   - Child tasks with `isolation: "worktree"` from a shoal thread
     (`OrchestratorMcpService.ts:2876-2900`): `fork` from the parent's session
     (`from: <session>`). The child then starts with the parent's uncommitted
     work, which a git worktree can't do.
3. **Sidebar.** A small shoal mark on threads whose folder is a shoal session, so
   it is clear why "delete" saves a `shoal/<name>` branch.
4. **Translations** (`vp run i18n:generate`, translate, `vp run i18n:check`) and
   **docs**: a "Shoal worktrees" section in `docs/user/project-settings.md`, next
   to "Fast worktree checkout on macOS".

## Phase 3 (optional): what only shoal can do (3 to 4 days)

1. **Conflicts between threads, before merging.** Call `shoal api conflicts`
   every so often (it is incremental: 0.2 s when nothing changed). Show a badge on
   threads whose changes would conflict with another thread's, naming the files.
   T3 has nothing like this today.
2. **Full checkpoints at the end of a turn.** `shoal checkpoint` saves installed
   dependencies and build output too, which T3's git checkpoints leave out. Offer
   "rewind including dependencies" next to T3's own rollback.
3. **A port per thread.** Each session has a block of ten ports (`SHOAL_PORT`).
   T3 assigns none today and removes `PORT` from terminal environments
   (`terminal/Manager.ts:121-132`). Pass `SHOAL_PORT` to the thread's terminals
   and agent, so several threads' dev servers don't fight over port 3000.
4. **Idle shutdown.** Use `shoal serve --on-demand` and `shoal reap` for thread
   previews, so idle dev servers free their memory.

## Checks

- shoal: `cargo test --release` for phase 0.
- T3:
  - `vp test run <files>` while working; `vp run check:changed` before each PR
    into the fork.
  - Unit tests: ShoalService with a fake binary; launch with each engine; removal
    and restore routing; KnownWorkspaces.
- Manual, on this Mac, with the free "Replay (dev)" provider and then a real
  Haiku turn, in a small Node project:
  - Create three threads on Shoal and time each against a git worktree.
  - Edit files in the editor; open the review panel.
  - Commit, push and open a PR from a shoal thread against a throwaway GitHub repo.
  - Delete a thread and confirm the `shoal/<name>` branch exists in the main repo.
  - Cancel a launch midway; delete a session by hand and send a message to its
    thread.
- Follow T3's AGENTS.md: no `pkill -f`, nothing written to `~/.t3/userdata`, no
  `VITE_HTTP_URL`/`VITE_WS_URL`, no repo-wide checks.

## Effort

| Phase | Days |
|---|---|
| 0. shoal changes | 1–1.5 |
| 1. Server: engine setting, ShoalService, launch, removal, trust, remotes | 3–4 |
| 2. Settings screen, MCP, sidebar mark, translations, docs | 1.5–2 |
| Manual testing and fixes | 1 |
| **Working shoal worktrees** | **6.5–8.5 days** |
| 3. Conflicts badge, full checkpoints, ports, idle shutdown | +3–4 |

Add about an hour a week for pulling in upstream changes.

## Limits to know up front

- **macOS is the good case.** On Linux, the overlay engine needs root, and the
  clone engine copies files in full unless the disk is XFS or btrfs.
- **One base branch per template.** Threads based on another branch, or on the
  latest GitHub commit, fall back to git worktrees.
- **Remote environments.** shoal must be installed on whichever machine runs the
  T3 server for that project.
- **The template goes stale.** shoal refreshes it from the local repo when a
  thread is created. setup runs again only when a lockfile changes, so the first
  thread after a dependency change waits for the install.
- **Checkpoints die with the session.** A thread's turn-by-turn checkpoints live
  in its session's `.git`. Deleting the thread keeps the work as `shoal/<name>`,
  but not the per-turn history.

## Decisions before starting

1. Engine choice at environment level with project override (recommended), or
   per thread in the "New worktree" menu (touches the ~20 web places above).
2. Do phase 0 in shoal first (recommended: T3's side gets simpler, and other
   agents benefit), or keep all changes in T3.
3. Setup script in shoal threads: skipped (recommended) or still run.
4. Include phase 3, or stop at working shoal worktrees.
