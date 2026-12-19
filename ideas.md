# gradle-tui ideas

Parked feature ideas, grouped by theme. The next scoped work covers pinned and
recent tasks plus build insight; everything below is intentionally deferred.

## Output and log tooling

- **Search in output**: `/` currently filters tasks only. When the output pane
  has focus, `/` should search the captured log, highlight matches, and let
  `n`/`N` step through them.
- **Error navigation**: jump to the next or previous error/FAILURE marker with
  a single key instead of manually scrolling large builds.
- **Stream distinction**: `LogLine.stream` is already captured by the runner,
  but `LogBuffer` stores only bytes. Keep the stream with each line so stderr
  can be styled differently or filtered on demand.
- **Save output**: export the current in-memory log to a file (`s`) so long
  build output survives quitting and can be shared for debugging.
- **Line wrapping toggle**: long lines are clipped horizontally. Offer an
  optional wrap mode for reading compiler diagnostics.

## Filtering and task list polish

- **Fix grouped filter results**: `TaskList::filter_indices` sorts matches by
  score across all tasks, while the UI draws a new heading whenever the group
  changes. Filtered results can therefore repeat group headings. Either keep
  matches grouped in their original order or switch to a ranked flat list.
- **Scoped filters**: support qualifiers such as `group:build` and
  `project::app`, alongside free-text fuzzy matching.
- **Match feedback**: show why a task matched, or show the relevance ordering
  when the list is ranked.
- **Task details**: a description panel or expandable row for long task
  descriptions that are truncated in the list.
- **Resizable panes**: let users change the task/output height split instead of
  the fixed percentage layout.

## Argument presets

- **Quick flag toggles**: common Gradle flags such as `--info`, `--offline`,
  `--stacktrace`, and `--rerun-tasks` as toggleable options, with active flags
  shown in the status bar.
- **Saved presets**: named, per-project argument sets so recurring invocations
  do not need retyping through the `a` prompt.
- Keep the current free-form argument editor as the escape hatch for arbitrary
  flags and `-P` properties.

## Multiple projects

- **Project switcher**: remember recently opened Gradle projects and switch
  between them without leaving the TUI.
- **Workspace view**: a picker or tab-like view over several projects, sharing
  the same cache and usage data.

## Platform and configuration

- **Windows support**: replace Unix process-group signalling with a
  platform-specific runner layer.
- **Config file**: user-configurable keybindings and theme colors.
- **Task execution queue**: originally out of scope; one-at-a-time builds
  remain the default, but a queue could be an opt-in mode.

## Gradle workflow extras

- **Dry-run preview**: run or preview the task graph with `--dry-run` to inspect
  what Gradle would execute before starting a real build.
- **Composite builds**: discover tasks from included builds, not just the root
  project and its subprojects.
- **Non-interactive mode**: list tasks or run one from the command line for
  scripts while sharing discovery/cache logic with the TUI.
