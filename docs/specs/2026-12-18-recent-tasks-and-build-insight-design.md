# gradle-tui — Pinned/Recent Tasks and Build Insight Design

Date: 2026-12-18
Status: proposed for review

## Purpose

Make `gradle-tui` faster for repeated workflows and clearer during longer
builds. Two features are in scope:

1. Remember pinned tasks and recently run tasks per project so the tasks a
   developer uses most are immediately reachable.
2. Summarize live build progress from Gradle output: current task, number of
   tasks reported, wall-clock duration, and a concise failure summary.

Both features preserve the existing constraints: no async runtime, no new
dependencies, no writes into the target project, and no changes to the core
discovery/runner/cancellation behavior except where explicitly described.

Parked work is listed in `ideas.md`.

## Scope

### In scope

- Per-project usage persistence for pinned tasks and recent runs.
- `p` key to pin/unpin the selected task.
- Synthetic `Pinned` and `Recent` sections at the top of the unfiltered task
  list.
- Incremental parsing of Gradle output for task progress, build result, failed
  task, and one-line failure summary.
- Progress display in the output pane title, failure summary after non-zero
  exits, and run duration in the status bar.
- Tests, help overlay, README, and supporting docs updates.

### Out of scope

- Log search, error navigation, stderr styling, or saving logs (parked).
- Fixing duplicate group headings in filtered task results (parked).
- Argument presets or quick flag toggles (parked).
- Multi-project switching, Windows support, config files, or task queues
  (parked).
- Progress percentages or estimates of remaining tasks; Gradle's configured
  graph is not known in advance.
- Parsing individual compiler diagnostics beyond the concise failure summary.

## Feature 1: Pinned and Recent Tasks

### Module layout and persistence

Create `src/usage.rs` owning per-project usage state and its JSON file.

Reuse the cache directory and root-key algorithm from `src/cache.rs`:

- Extract `pub fn project_key(root: &Path) -> String` in `cache.rs` returning
  the lowercase hex SHA-256 of the canonical root path. `Cache::path` uses this
  helper, so task cache and usage files always share the same key.
- Expose the cache base directory (`Cache::base(&self) -> &Path` or equivalent)
  so `main` can construct the usage store with the same directory and fallback
  behavior as `Cache::user()`.
- Usage file path:
  `<cache-base>/usage-<project_key(root)>.json`.
- Write atomically: create base dirs, write to a temp file in the cache
  directory, then persist/rename. Call sites ignore store errors; persistence
  failure never blocks or crashes the UI.
- Missing, unreadable, corrupt, or schema-mismatched usage files load as an
  empty usage map without reporting an error.

Schema:

```json
{
  "schema": 1,
  "tasks": {
    ":app:assembleDebug": {
      "runCount": 4,
      "lastRun": 1766000000,
      "pinned": true
    }
  }
}
```

- `tasks` is a map keyed by full Gradle task path.
- Each entry has `runCount: u64`, `lastRun: u64` (Unix seconds), and `pinned:
  bool`, all defaulting to `0`/`false` when absent.
- Unknown fields are ignored by serde's default behavior.
- The usage type lives in `src/usage.rs` and exposes operations to record a
  run, toggle a pin, retain existing task paths, and query pinned/recent
  entries.

`UsageStore` has `load(&self, root) -> Usage` and `store(&self, root,
&Usage) -> anyhow::Result<()>`. `App` holds an optional store handle; production
sets it from the same cache base as task discovery, tests may set a temp store
or leave it absent. Loading happens when the project root is resolved, and
again on refresh if the resolved root changes. On successful task discovery,
usage entries whose task paths are not in the discovered task list are removed
and the file is rewritten if anything changed. Internal tasks count as existing
for pruning even when hidden.

### Recording runs

- When `RunnerMsg::Spawned` arrives, record the current run's task path if
  `App::run` is `Some`: increment `runCount`, set `lastRun` to the current Unix
  time, and preserve `pinned`.
- A failed spawn is not recorded.
- Save after recording and invalidate the display-list cache.
- Timestamp acquisition uses system time and falls back to `0` if the clock is
  before the Unix epoch. Pure usage operations accept the timestamp as a
  parameter so ordering tests are deterministic.

### Pinning

- Add `Action::TogglePin`, mapped from `p` in `InputMode::Normal` only.
  `p` in filter or args input remains a normal character.
- Toggling flips `pinned` for the selected task path. If the task has no usage
  entry yet, create one with `pinned: true` and zero run count/last run.
- Save after toggling and rebuild the display list.
- Pinning is allowed while a build is running because it only affects the task
  list; the selected path remains selected after the list reorders.

### Display ordering

The existing `TaskList::sorted()` order remains the source order (group, path,
internal last). Visibility rules still apply before promotion: internal tasks
are hidden unless `show_internal` is enabled.

When the filter query is empty (`filter.trim().is_empty()`):

1. **Pinned**: visible tasks whose usage entry has `pinned == true`, in normal
   sorted task order.
2. **Recent**: non-pinned visible tasks with `runCount > 0` and `lastRun > 0`,
   sorted by `lastRun` descending, ties broken by normal task order, limited to
   `RECENT_LIMIT = 5`. Tasks already promoted to Pinned are not repeated in
   Recent.
3. **Rest**: remaining visible tasks in normal sorted task order.

Promoted tasks appear exactly once; they are moved out of their original group
while unfiltered. A task never appears in both Pinned and Recent. Synthetic
section headings `Pinned` and `Recent` are rendered only when the section is
non-empty; other rows use the existing `Task::group_label()`.

When the filter query is non-empty, behavior stays as today: fuzzy-filtered
results ordered by score, rendered with the task group labels. Pinned/Recent
promotion and synthetic headings are suppressed while filtering.

The task list view must receive each row's section label from the app rather
than deriving every heading from `Task::group_label()`. Existing selection and
viewport behavior stays unchanged. Selection is preserved by task path across
recording, pin toggles, pruning, discovery, and reordering; if the selected path
is gone, fall back to the current clamp/zero behavior.

The footer count remains `visible of total tasks`, using the displayed task
count and the total discovered tasks; because promoted tasks are not duplicated,
counts stay consistent.

### Filter cache invalidation

Invalidate the cached filtered/display indices after any of:

- usage load for a project,
- recording a run,
- toggling a pin,
- pruning stale paths,
- discovery replacing the task list.

The cache key may remain `(query, show_internal, tasks_len)` only if those
mutations explicitly invalidate; adding a usage generation is also acceptable.

## Feature 2: Build Insight

### Parser module

Create `src/insight.rs` with a pure, incrementally updated parser. No Gradle
process or terminal access.

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildResult {
    Success,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildInsight {
    pub current_task: Option<String>,
    pub tasks_seen: usize,
    pub failed_task: Option<String>,
    pub failure_summary: Option<String>,
    pub result: Option<BuildResult>,
    expecting_summary: bool,
}

impl BuildInsight {
    pub fn observe(&mut self, line: &[u8]);
}
```

`observe` strips ANSI/terminal sequences, converts invalid UTF-8 lossily,
trims surrounding whitespace, and processes one line. Reuse the existing ANSI
handling (add a plain-text extraction helper beside the parser in
`src/ui/ansi.rs`, or share its logic) rather than writing a second ANSI parser.

Rules:

- A line beginning with `> Task ` starts a task report. Split the remainder at
  the first whitespace: the first token is the task path; the first token of
  any remaining text (if present) is the optional outcome. Increment
  `tasks_seen` once per such line and set `current_task` to the task path. If
  the outcome is `FAILED`, set `failed_task` to that path.
- Other outcomes such as `UP-TO-DATE`, `FROM-CACHE`, `SKIPPED`, and `NO-SOURCE`
  still count as tasks seen; the parser does not need to store every outcome.
- A line beginning with `Execution failed for task '` extracts the text
  between the first pair of single quotes into `failed_task` only if no failed
  task is recorded yet.
- A line equal to `* What went wrong:` sets the private `expecting_summary`
  flag. The next non-empty line sets `failure_summary` if none is set, then
  clears the flag. The summary is trimmed and capped at 200 Unicode scalar
  values: if longer, keep the first 199 and append `…`.
- A line beginning with `BUILD SUCCESSFUL` sets `result` to `Success`; a line
  beginning with `BUILD FAILED` sets `result` to `Failed`.
- All other lines are ignored. Blank input, malformed lines, split UTF-8, and
  arbitrary binary bytes must not panic.

Each run gets a fresh `BuildInsight`; values from a previous run never leak
into the next.

### App integration

- `App` gains `pub insight: BuildInsight` and a stored last-run duration
  (`Option<Duration>`).
- Starting a run clears the insight and duration.
- Each `RunnerMsg::Log` line is fed to `insight.observe` before/while being
  appended to the log buffer. The stored log bytes are unchanged.
- On `RunnerMsg::Finished`, store the wall-clock duration from `App::started`
  to completion. Keep the insight available for failure display; starting the
  next run resets it.
- Never classify success/failure from text alone when reporting exit status:
  `ExitInfo` remains authoritative for exit/cancel/killed state.

### UI

Output pane title (`src/ui/log.rs`):

- Keep the existing `Output — follow on` / `Output — N lines back` indicator.
- While state is `Running` or `Cancelling`, append progress:
  ` · {tasks_seen} tasks · {current_task}` when a current task exists, or
  ` · {tasks_seen} tasks` before the first task line.
- After a non-cancelled run finishes with a non-zero exit code or signal,
  append a failure suffix instead: ` · FAILED`, followed by ` {failed_task}` if
  known, then ` — {failure_summary}` if known. The title is clipped naturally
  by the terminal width; the full output remains in the log pane.
- Cancelled runs keep the normal title and existing cancelled status.
- Successful runs return to the normal title.

Status bar (`src/ui/status.rs`):

- Append run duration to exit/cancel status labels when available, e.g.
  `exit 0 in 4s`, `exit 1 in 12s`, `cancelled in 2s`,
  `cancelled (killed) in 6s`, `killed by signal 9 in 1s`.
- Format duration as whole seconds (`0s`, `4s`) below one minute, and
  `Nm Ns` above that (`1m 05s`). Sub-second runs display `0s`.
- Keep existing `exit code` and `cancelled` substrings intact for status-bar
  tests and readability.

No new panes or keybindings are added for build insight. Existing tiny-terminal
clipping/wrapping behavior must not panic.

## Error Handling

- Usage load/store errors are ignored: corrupt or missing usage starts empty;
  failed saves do not interrupt interaction or builds.
- Insight parsing is best-effort and never fails or panics; malformed or
  non-UTF-8 log output is simply not recognized.
- Existing discovery, runner, cancellation, and terminal-restore behavior is
  unchanged.

## Files

- Create: `src/usage.rs`, `src/insight.rs`.
- Modify: `src/cache.rs` (shared root key/base accessor), `src/app.rs`,
  `src/input.rs`, `src/ui/tasks.rs`, `src/ui/log.rs`, `src/ui/status.rs`,
  `src/ui/help.rs`, `src/ui/ansi.rs` (plain-text helper if needed), `src/main.rs`,
  `README.md` (keys and cache/usage files), `CONTRIBUTING.md` (layout table if
  new modules are listed there).
- Do not add dependencies.

## Testing

Unit tests:

- `usage`: missing file loads empty; store/load round-trip; corrupt JSON and
  wrong schema ignored; record increments count and last run without losing
  pinned; pin toggle creates/toggles entries; prune removes missing paths;
  paths for different roots do not collide; recent sorting and limit behavior.
- `insight`: task line counting and current task updates; outcome parsing
  including `FAILED`; ANSI-colored task/failure lines; `Execution failed for
  task '...'` extraction; summary collection, blank-line skipping, and
  truncation; build result detection; malformed/empty/binary input is safe.
- `app`: unfiltered ordering with Pinned then Recent then rest, no duplicate
  paths, top-5 cap, deterministic recent order; filtered queries suppress
  synthetic sections; internal toggle hides promoted internal tasks;
  pin toggle preserves selected path; record on `Spawned` and no record on
  `FailedToStart`; usage pruning after discovery; new run resets insight;
  log messages update insight while log bytes stay unchanged; finish stores
  duration and keeps failure insight.
- UI: task list renders `Pinned`/`Recent` headers and keeps selection styling;
  footer count stays correct; output title shows progress and failure suffix;
  status shows duration labels; tiny sizes 20x1 through 80x24 do not panic.

Docs tests/checks:

- Help overlay tests still cover the key table and include `p`.
- Existing tests remain green; update only assertions whose text intentionally
  changes (e.g. status labels containing duration).

Verification commands:

```bash
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

## Acceptance Criteria

- Running a task persists its recent entry across restarts; pinning persists
  across restarts; corrupt usage files never block launch.
- The unfiltered list shows Pinned and Recent sections with no duplicate task
  rows, capped at five recent non-pinned tasks; filtering and internal toggle
  behave as specified.
- During a build, the output title shows the reported task count and current
  task; on failure it shows the failed task/summary; exit status includes
  duration.
- No new dependencies, no writes into the target project, and all existing
  tests plus new tests pass with fmt/clippy clean.
