# gradle-tui — Design

Date: 2026-12-04
Status: approved for planning

## Purpose

A Rust terminal UI that shows what any Gradle project can do and runs its
tasks without remembering `./gradlew` incantations. Start it in a project
directory (or pass a path), see every task with its group and description,
search the list, run one, watch live output, cancel it, rerun it with
different flags.

Intended user: a developer working across several Gradle projects who wants
one consistent, fast keyboard-driven front end instead of shell history.

Success criteria:

- Launching inside a Gradle project shows a searchable task list within one
  Gradle configuration cycle.
- Running a task streams its output live, with ANSI colors preserved.
- The exact command being executed is always visible.
- Cancelling actually stops the build.
- The tool leaves no files behind in the target project.

## Scope

In scope:

- Single project per process, chosen by cwd or an optional path argument.
- Task discovery for root and subprojects, cached and refreshable.
- Free-form extra arguments appended to the Gradle invocation.
- Cancel, quick rerun, exact-command display.
- Search/filter, internal-task toggle, log scrollback with tail-follow.

Out of scope:

- Remembering multiple projects or switching between them.
- Persisted run history, saved log files, or a run database.
- Embedding the Gradle Tooling API or a JVM helper.
- Mouse-driven interaction.
- Editing build files, generating wrappers, or managing JDKs.
- Task queues: one build at a time.

## Architecture

Single binary crate `gradle-tui`.

```
src/
  main.rs           argv handling, terminal setup/teardown, panic-safe restore
  app.rs            state machine, event loop, action dispatch
  input.rs          key events -> Action
  model.rs          Task, RunSpec, RunState, LogLine, ExitInfo
  gradle/
    mod.rs
    project.rs      root detection, entry point selection, cache-key inputs
    discovery.rs    init-script dump, JSON parse, text fallback
    runner.rs       spawn, stream, cancel, command rendering
    init.gradle     embedded with include_str!
  ui/
    mod.rs          frame layout
    tasks.rs        grouped, filtered task list
    log.rs          ring buffer, scrollback, tail-follow
    status.rs       command line, elapsed time, exit code, spinner
    help.rs         keybind overlay
  cache.rs          ~/.cache/gradle-tui/tasks-<hash>.json
```

Dependencies: `ratatui`, `crossterm`, `serde`, `serde_json`, `anyhow`,
`dirs`, `nix` (process-group signalling), `unicode-width`. No async runtime.
Blocking threads plus `mpsc` channels keep the build simple and avoid
runtime overhead on Termux/Android.

Data flow:

- Input thread reads crossterm events, sends `Event` on a channel.
- Discovery thread produces `DiscoveryResult` on a channel.
- Runner thread produces `LogLine`, `Spawned`, and `Finished` messages.
- The main loop drains channels, updates `App`, redraws on change or tick.

No shared mutable state between threads; each channel message is owned.

## State machine

States: `Booting`, `Discovering`, `Browsing`, `Running`, `Cancelling`,
`Failed`.

- `Booting -> Discovering`: project root resolved.
- `Discovering -> Browsing`: tasks loaded from cache or Gradle.
- `Discovering -> Failed`: no project, no entry point, or Gradle error.
- `Browsing -> Running`: user confirms a task.
- `Running -> Cancelling`: user presses `c`.
- `Running|Cancelling -> Browsing`: process exited.
- `Failed -> Discovering`: user presses `R`.

`Failed` stores a title, a body (up to 20 captured Gradle lines), and a hint.

## Gradle integration

### Project detection

Starting directory is `argv[1]` if given, else the process cwd. Walk upward
to the nearest directory containing `settings.gradle` or
`settings.gradle.kts`; if no settings file exists anywhere upward, use the
nearest directory containing `build.gradle` or `build.gradle.kts`. That
directory is the project root, stored as an absolute path.

Entry point selection, in order:

1. `<root>/gradlew` if present and executable.
2. `gradlew` present but not executable: invoke through `sh` with the
   script path.
3. `gradle` found on `PATH`.
4. Otherwise `Failed` with the exact paths checked.

The selected entry point, its absolute path, and a hash of the root path form
the cache namespace.

### Discovery call

```
<entry> -I <init-script> -PgradleTuiOut=<tmp.json> gradleTuiDump \
        -Dorg.gradle.configureondemand=false --quiet --console=plain \
        --no-configuration-cache
```

The init script is embedded in the binary (`include_str!`), written to a
uniquely named temp file, and deleted after the call. JSON is written to the
`-PgradleTuiOut` path so stdout noise (warnings, deprecation notices) can
never corrupt parsing. Discovery stdout/stderr is captured for error
reporting only.

The init script is Groovy (`init.gradle`), not Kotlin DSL, so the same file
parses on every Gradle version the tool supports.

```groovy
// src/gradle/init.gradle (embedded)
import groovy.json.JsonOutput

gradle.rootProject { root ->
    root.tasks.register('gradleTuiDump') {
        group = 'gradle-tui'
        description = 'Dumps task metadata as JSON for gradle-tui'

        doLast {
            def outPath = gradle.startParameter
                .projectProperties['gradleTuiOut']
            if (outPath == null) {
                throw new GradleException('gradleTuiOut not set')
            }

            def records = []
            root.allprojects.each { p ->
                p.tasks.each { t ->
                    records << [
                        projectPath: p.path,
                        name: t.name,
                        path: t.path,
                        group: t.group,
                        description: t.description,
                        internal: (t.group == null && t.description == null)
                    ]
                }
            }

            def payload = [
                schema: 1,
                gradleVersion: gradle.gradleVersion,
                root: root.projectDir.absolutePath,
                tasks: records
            ]

            new File(outPath).setText(
                JsonOutput.toJson(payload), 'UTF-8')
        }
    }
}
```

`JsonOutput` handles quoting, unicode, and control characters, so no manual
escaping is required. The dump task itself appears in the output and is
filtered out by the reader (group `gradle-tui`). The script prints nothing to
stdout and performs no task realization until `doLast` runs.

Because the dump must see subprojects even when configuration-on-demand is
enabled, discovery passes `-Dorg.gradle.configureondemand=false`.

Discovery timeout: 180 seconds, then `Failed` with a timeout message (or a
status-bar notice when a refresh fails after a task list is already loaded).
The fallback attempt has the same timeout. Discovery can be cancelled with `c` or
`Ctrl-C`; the child process group is killed. Elapsed time and a spinner are
shown while waiting.

### Task model

```rust
struct Task {
    project_path: String, // ":app"
    name: String,         // "assembleDebug"
    path: String,         // ":app:assembleDebug"
    group: Option<String>,
    description: Option<String>,
    internal: bool,       // no group and no description
}
```

Ordering: groups alphabetically, "other" (ungrouped, described) last, then
internal tasks. Within a group, sort by `path`.

Display name: `:app:assembleDebug` for subprojects, `assembleDebug` for the
root project.

### Cache

Path: `~/.cache/gradle-tui/tasks-<sha256(abs_root).hex>.json`.
Contents: schema version, entry point label, mtime stamps of the watched
files, and the task array.

Invalidation: the cache is stale when the entry point or any watched file
under the project root changes. The walk skips VCS, Gradle, build-output, and
dependency directories and records:

- `settings.gradle`, `settings.gradle.kts`
- `build.gradle`, `build.gradle.kts` at any depth (including `buildSrc` and
  convention builds)
- `gradle.properties` at any depth
- `libs.versions.toml` at any depth
- `gradle-wrapper.properties` at any depth
- Kotlin, Java, and Groovy sources under `buildSrc`, `build-logic`,
  `build-plugins`, or `convention-plugins`
- the selected entry point executable

`R` re-resolves the project root, bypasses, and overwrites the cache. A
corrupt or schema-mismatched cache is ignored, not reported as failure.

### Fallback parser

If the dump task is not found, JSON is absent, or the init script is rejected
(Gradle too old), run:

```
<entry> tasks --all --console=plain --no-configuration-cache
```

If Gradle reports that `--no-configuration-cache` is unknown (older than
Gradle 6.6), both attempts are retried without that flag.

Parse lines of the form `<name> - <description>`, tracking the current group
from the dash-underlined section headings Gradle emits. The `Other` section
maps to no group. Tasks with no group and no description are marked internal;
a grouped task without a description stays visible. If the fallback also
yields nothing, `Failed` explains both attempts.

### Execution

```
<entry> <task.path> <extra args...>
```

The process is spawned directly, never through a shell, so flags such as
`-Pfoo=bar`, `--info`, `--offline`, and `--stacktrace` need no quoting.
Arguments typed by the user are tokenized with quote handling
(`"..."` and `'...'`) and appended in order after the task path.

The displayed command is the same argv rendered with POSIX quoting, prefixed
by the entry point, e.g.:

```
$ ./gradlew :app:assembleDebug -Pfoo=bar --info
```

The run inherits the parent environment (`JAVA_HOME`, `ANDROID_HOME`,
`PATH`). The child runs in its own process group so cancellation reaches
Gradle's client and anything it spawned.

### Cancellation

1. SIGINT to the process group.
2. If still alive after 3 s, SIGTERM to the group.
3. If still alive after 3 more seconds, SIGKILL.
4. Status shows `cancelled` or `killed` accordingly.

Cancelling never closes the log view; the captured output stays readable.

### Output

Reader threads on stdout and stderr emit `LogLine { stream, bytes }`.
Ordering is approximate across the two streams (a known consequence of two
pipes); within a stream it is exact.

Ring buffer keeps the last 10,000 lines. ANSI escape sequences are preserved
and converted for rendering; unsupported sequences are dropped, not printed
raw. Oversized lines are truncated at 32 KiB with a visible marker.

`f` toggles tail-follow. Scrolling up disables follow automatically; `f` or
`G` plus `f` resumes it.

## User interface

Two panes plus a status bar and a footer.

```
┌ Tasks ── gradle-tui · /home/user/StudioProjects/ghost-rain ─────────────┐
│ > assemble                     build          Builds the app           │
│   :app:assembleDebug           build                                   │
│   test                         verification                            │
├────────────────────────────────────────────────────────────────────────┤
│ $ ./gradlew :app:assembleDebug -Pfoo=bar     ● 00:12                   │
│ > Task :app:preBuild UP-TO-DATE                                        │
│ > Task :app:compileDebugKotlin                                         │
└ / search  enter run  a args  c cancel  r rerun  t toggle  ? help  q  ┘
```

- Task pane occupies the upper portion; the log pane takes the rest. When
  nothing has run, the log pane shows the exact command that will run and a
  short hint.
- Long descriptions truncate with an ellipsis; the selected row is
  highlighted. Descriptions are dropped below 60 columns.
- Status bar shows the command (clipped on narrow terminals; the log records
  the full line), spinner plus elapsed while running, then exit code colored
  green/red, then `cancelled`/`killed` when applicable.
- Minimum supported terminal: 80x24. Below 60 columns, the description column
  is dropped rather than wrapped.

Keys:

| Key | Action |
| --- | --- |
| `/` | filter tasks (fuzzy over name, path, description) |
| `Esc` | close filter/overlay, clear filter |
| `Enter` | run selected task |
| `a` | edit extra args; prompt prefilled with last args |
| `c` | cancel running build |
| `r` | rerun last task with current args |
| `t` | toggle internal/undescribed tasks |
| `R` | refresh discovery, bypass cache |
| `Tab` | focus list / log |
| `j` `k` `Down` `Up` | move selection or scroll |
| `PgUp` `PgDn` `g` `G` | jump in log |
| `f` | toggle tail-follow |
| `?` | help overlay |
| `q` | quit (confirmation when a build is running) |

Enter while running shows a notice instead of starting a second build.
`JAVA_HOME` and `GRADLE_OPTS` are not modified by the tool.

## Error handling

- No build file found upward from start dir: list checked paths, suggest
  passing a project path.
- No wrapper and no `gradle` on PATH: name both, no fallback attempt.
- Initial discovery failure: `Failed` with the exit code and last 20 lines.
  A failed refresh with a known task list keeps browsing and reports the
  failure in the status bar. `R` retries either case.
- Discovery success but zero tasks: explicit message naming both the JSON
  and fallback attempts.
- Cache read or write failure: ignored; discovery proceeds live.
- Terminal restore always runs on exit, on error, and on panic (panic hook).

## Testing

Unit tests:

- Task JSON parse, including null group/description, unicode, escapes.
- Init script string escaping of quotes, backslashes, newlines.
- Text fallback parser against captured Gradle 8 and Gradle 9 output.
- Command rendering and POSIX quoting for spaces, quotes, globs.
- Argument tokenizer: quoted strings, empty tokens, unterminated quote.
- Cache key stability and invalidation on each watched file.
- Log ring buffer eviction at 10,000 lines and oversized-line truncation.

Integration tests, using a fake `gradle` shim placed first on `PATH`:

- Streaming: shim prints lines with delays; assert ordering and completion.
- Exit codes: shim exits 0 and 7; assert status text.
- Cancel: shim sleeps; assert SIGINT received and state returns to browsing.
- ANSI passthrough: shim emits color codes; assert they survive to the buffer.
- Discovery failure paths: shim exits non-zero; assert Failed state body.

One ignored-by-default smoke test runs against `tests/fixtures/hello`, a
minimal Gradle project committed to the repo. It requires Gradle on PATH and
is opt-in via an environment variable so CI without Gradle still passes.

Manual verification before release: run against an Android project
(`~/StudioProjects/ghost-rain`) and a plain JVM project, confirming task list,
real build, cancel, rerun with `--info`, and zero new files in the project
tree other than what Gradle itself creates (`.gradle/`, `build/`).

## Delivery

- New repository at `~/repos/gradle-tui`.
- `cargo init`, MIT license, README with the keybind table and the
  no-project-footprint note.
- This spec lives at `docs/specs/2026-12-04-gradle-tui-design.md`.
- Builds with the toolchain present on this machine: Rust 1.100.1, Gradle
  9.9.3, JDK 21, Termux aarch64.
