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

On Termux aarch64, build a Termux-native `.deb` (needs `cargo-deb`):

```bash
scripts/build-termux-deb.sh
dpkg -i target/debian/gradle-tui_*_aarch64.deb
```

The script wraps `cargo deb` and repacks for Termux's `aarch64` architecture
and `$PREFIX` layout. It embeds a `dpkg-sig` signature using your GPG key
(`git config user.signingkey`, or the first secret key). Plain `cargo deb`
still builds a standard Linux package.

Requires a Gradle project (a `gradlew` wrapper or `gradle` on `PATH`) and a
JDK that Gradle itself can use. Linux, macOS, and Termux are supported.
Windows is not supported yet: the runner relies on Unix process groups and
signals. Building from source requires Rust 1.88 or newer.

## Usage

```bash
gradle-tui            # use the current directory
gradle-tui ~/my/app   # or any path inside the project
```

The tool walks upward from the given path to find the nearest
`settings.gradle{,.kts}`, falling back to the nearest `build.gradle{,.kts}`
when no settings file exists, prefers `./gradlew`, and asks Gradle for every
task in the root project and its subprojects. Results
are cached per project and refreshed when watched build inputs change,
including nested project files, version catalogs, and buildSrc/build-logic
sources.

While a build runs, the output pane title shows live progress with the task
count and current task. After a failed build, it names the failed task and
Gradle's failure summary. The status bar also shows how long the last run took
alongside its exit status.

## Keys

| Key | Action |
| --- | --- |
| `/` | filter tasks (fuzzy over name, path, description) |
| `Esc` | close filter/overlay, clear filter |
| `Enter` | run selected task |
| `a` | edit extra Gradle arguments (prefilled with the last ones) |
| `c` | cancel the running build or task discovery (SIGINT, then SIGTERM, then SIGKILL) |
| `r` | rerun the last task with the current arguments |
| `t` | show or hide internal/undescribed tasks |
| `p` | pin or unpin the selected task |
| `R` | refresh task discovery, bypassing the cache |
| `Tab` | focus the task list or the output pane |
| `j` `k` / `Up` `Down` | move selection, or scroll the focused pane |
| `PgUp` `PgDn` `g` `G` | jump in the output |
| `f` | toggle tail-follow on the output |
| `?` | help overlay |
| `q` | quit (asks for a second press while a build runs; quitting cancels it) |
| `Ctrl-C` | cancel a running build or discovery; quit when idle |

Extra arguments are passed straight to Gradle with no shell in between, so
`-Pfoo=bar`, `--info`, `--offline`, and quoted values behave as you type them.

## What it does to your project

Nothing is written into the project source tree. The init script and the JSON
task dump live in a temporary directory and are deleted afterwards. The cache
lives in the platform cache directory, normally
`~/.cache/gradle-tui/tasks-<hash>.json` on Linux and Termux. Pinned and recent
tasks are stored per project beside it in `usage-<hash>.json`.

Gradle itself still creates `.gradle/` when it configures a build, and
`build/` when a task runs, exactly as it does for `gradle tasks`.

If the task dump is unsupported (very old Gradle), the tool retries without
flags that old versions reject, then falls back to parsing
`gradle tasks --all` and tells you in the status bar.

Discovery and fallback disable the configuration cache when the Gradle version
supports the flag, because reading the task graph at execution time is
incompatible with it; older versions are retried without the flag.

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
