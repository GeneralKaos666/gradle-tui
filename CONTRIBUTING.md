# Contributing to gradle-tui

Thanks for taking the time to improve the tool. This document covers the
practical steps: setup, the checks a change must pass, and what a good pull
request looks like.

By participating you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- Search [existing issues](https://github.com/GeneralKaos666/gradle-tui/issues)
  before opening a new one.
- Open an issue for anything larger than a small fix, so the approach can be
  agreed on first.
- Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md),
  not in a public issue.

## Development setup

You need:

- Rust 1.88 or newer (edition 2024 plus the let-chain syntax used by the
  event loop).
- A JDK and Gradle that work together. `./gradlew` or `gradle` on `PATH` is
  enough for the smoke tests.
- A POSIX shell environment. The runner uses Unix process groups, so Windows is
  not supported yet.

Clone the repository and build it:

```bash
git clone https://github.com/GeneralKaos666/gradle-tui.git
cd gradle-tui
cargo build
```

Run it against a project:

```bash
cargo run -- /path/to/a/gradle/project
```

## Checks

Run the same checks as CI before opening a pull request:

```bash
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

The ignored tests talk to a real Gradle installation. The committed fixture is
safe to run anywhere:

```bash
cargo test --bins -- --ignored --nocapture
```

An external project is optional and slower:

```bash
GRADLE_TUI_SMOKE_DIR=~/path/to/project \
  cargo test --bins -- --ignored --nocapture
```

## Project layout

| Path | Contents |
| --- | --- |
| `src/app.rs` | State machine, actions, filtering, selection |
| `src/gradle/` | Project discovery, embedded init script, runner, process control |
| `src/ui/` | ratatui rendering: tasks, output, status, ANSI parsing, theme |
| `src/input.rs` | Key map and input modes |
| `src/cache.rs` | Per-project task cache and fingerprinting |
| `src/usage.rs` | Per-project pinned and recent task usage |
| `src/insight.rs` | Gradle output progress and failure parser |
| `tests/fixtures/hello/` | Minimal Gradle project used by the smoke tests |
| `docs/specs/`, `docs/plans/` | Design and implementation records |

## Coding guidelines

- Keep behavior changes covered by tests. Prefer tests that fail before the fix.
- Run `cargo fmt` and keep clippy clean with `-D warnings`.
- Do not add a dependency unless the standard library or an existing dependency
  cannot do the job. Say why in the pull request.
- Do not write into the target project. Only Gradle's own `.gradle/` and
  `build/` directories may appear there.
- Keep terminal rendering free of panics on tiny or zero-sized windows.
- Update the README and the design spec when user-visible behavior changes.

## Commits

Use [Conventional Commits](https://www.conventionalcommits.org/):

```text
feat: add a task duration column
fix: keep the viewport stable when the terminal shrinks
docs: explain the cache location
```

Keep each commit focused. Signed commits are welcome but not required from
contributors; the maintainer signs releases.

## Pull requests

A good pull request:

1. Explains the problem and the chosen approach.
2. Includes tests for behavior changes.
3. Passes the checks above.
4. Updates documentation when the behavior or keys change.
5. Stays small enough to review in one sitting. Split unrelated refactors out.

The pull request template repeats the checklist. Fill it in rather than deleting
it.

## License

By contributing, you agree that your contribution is licensed under the
[MIT License](LICENSE).
