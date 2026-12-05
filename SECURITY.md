# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | Yes |

Only the latest 0.1.x release receives security fixes. If you are on an older
commit, reproduce the issue on the latest `main` before reporting it.

## Reporting a vulnerability

Do **not** open a public issue, pull request, or discussion for a security
problem. Report it privately through GitHub's private vulnerability reporting:

https://github.com/GeneralKaos666/gradle-tui/security/advisories/new

If you cannot use that form, email xkiller1177@gmail.com with `gradle-tui
security` in the subject.

Please include:

- The affected version (`gradle-tui --version`) and platform.
- Steps to reproduce, with the smallest project or input that triggers it.
- The impact you believe it has, and any proof of concept.
- Whether the issue is already public anywhere.

## What to expect

- Acknowledgement within 7 days.
- An assessment and a fix timeline after the report is reproduced.
- Credit in the advisory if you want it.

This is a volunteer project, so timelines are best effort. Please give a
reasonable window for a fix before disclosing the issue publicly.

## Scope

In scope:

- Argument handling that lets a task name or extra argument escape the intended
  `gradle` invocation. Arguments are passed without a shell.
- Cache handling that lets another local user influence the task list or execute
  code, or that leaks data outside `~/.cache/gradle-tui/`.
- Terminal escape sequences from Gradle output that are interpreted rather than
  rendered as text.
- Crashes or terminal corruption caused by untrusted Gradle output.

Out of scope:

- Gradle, the JDK, the terminal emulator, or a dependency having its own
  vulnerability. Report those upstream.
- A Gradle project running its own build scripts. Running Gradle executes
  project code by design; only point the tool at projects you trust.
- Denial of service from a build that consumes all CPU or memory.

## Safe harbor

We will not pursue legal action for good-faith research that respects this
policy, avoids privacy violations, and does not degrade other users' service.
