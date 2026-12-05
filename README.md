# gradle-tui

A terminal UI for Gradle. Point it at any Gradle project, see every task the
project can run, and run one without remembering `./gradlew` incantations.

Rust, ratatui, no async runtime, no JVM embedding.

## Install

```bash
cargo install gradle-tui
```

Or from a checkout:

```bash
cargo install --path .
```

Requires a Gradle project (a `gradlew` wrapper or `gradle` on `PATH`) and a
JDK that Gradle itself can use.

## Usage

```bash
gradle-tui            # use the current directory
gradle-tui ~/my/app   # or any path inside the project
```

The tool walks upward from the given path to find the nearest
`settings.gradle{,.kts}` or `build.gradle{,.kts}`, prefers `./gradlew`, and
asks Gradle for every task in the root project and its subprojects. Results
are cached per project and refreshed when build files change.

## Keys

| Key | Action |
| --- | --- |
| `/` | filter tasks (fuzzy over name, path, description) |
| `Esc` | close filter/overlay, clear filter |
| `Enter` | run selected task |
| `a` | edit extra Gradle arguments (prefilled with the last ones) |
| `c` | cancel the running build (SIGINT, then SIGTERM, then SIGKILL) |
| `r` | rerun the last task with the current arguments |
| `t` | show or hide internal/undescribed tasks |
| `R` | refresh task discovery, bypassing the cache |
| `Tab` | focus the task list or the output pane |
| `j` `k` / `Up` `Down` | move selection, or scroll the focused pane |
| `PgUp` `PgDn` `g` `G` | jump in the output |
| `f` | toggle tail-follow on the output |
| `?` | help overlay |
| `q` | quit (asks for a second press while a build runs; quitting cancels it) |
| `Ctrl-C` | cancel a running build; quit when idle |

Extra arguments are passed straight to Gradle with no shell in between, so
`-Pfoo=bar`, `--info`, `--offline`, and quoted values behave as you type them.

## What it does to your project

Nothing is written into the project source tree. The init script and the JSON
task dump live in a temporary directory and are deleted afterwards. The cache
lives at `~/.cache/gradle-tui/tasks-<hash>.json`.

Gradle itself still creates `.gradle/` when it configures a build, and
`build/` when a task runs, exactly as it does for `gradle tasks`.

If the task dump is unsupported (very old Gradle), the tool falls back to
parsing `gradle tasks --all` and tells you in the status bar.

Discovery and fallback run with `--no-configuration-cache`, because reading the
task graph at execution time is incompatible with Gradle's configuration cache.

## Development

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

The ignored smoke tests include a committed minimal project and an optional
external one:

```bash
cargo test --bins -- --ignored --nocapture
GRADLE_TUI_SMOKE_DIR=~/path/to/project cargo test --bins -- --ignored --nocapture
```

## Contributing

Issues and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for
setup, checks, and commit style. This project follows the
[Contributor Covenant](CODE_OF_CONDUCT.md). Report security problems privately
as described in [SECURITY.md](SECURITY.md).

## License

MIT — see [LICENSE](LICENSE).
