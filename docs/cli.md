# TizenForge CLI experience

A first-time user should be able to check a TV, install one app, explain what changed and find the way back. A script should receive the same data it did before.

## First use

Show this path at the top of the command index. The Linux PC and TV need a [developer connection](setup.md#before-you-start).

```sh
tizenforge check
tizenforge install app.apk
tizenforge setup
```

Group commands by task. Show common options before automation, testing and build options. Describe root in words. Only mention it when a choice or action requires it. A command has a `--root` flag only when it works both with and without root. Give copyable examples. A preview example must never apply changes.

## Decisions and results

- Keep the existing confirmation defaults. Ask only in a terminal. Explain the effect of declining before a decision.
- For a new startup service, declining permission to use root cancels installation. Installing without autostart is a separate choice.
- For Launcher, report installation before asking to change Home. Declining this choice keeps Launcher installed and leaves Home alone. If a later action fails, identify what already succeeded.
- Show a useful name and version when available. Use the actual package version when the release tag differs. Give Android users a copyable removal command. Keep installer diagnostics out of success messages.
- For Home, describe what the Home button opens. Distinguish the app assigned to the button from the app that Startup opens. If the selection is unknown, say so.
- For setup and teardown, ask all questions before the first change. When the TV must restart, wait for it in a terminal and continue. Group the teardown preview by its effect: removed, restored and kept. Use product names, not package IDs.
- For setup, separate the preview from execution. Mark completed steps, warnings and failures consistently with the TV check. Distinguish a matching version from a verified previous step. Matching version numbers do not establish that the package contents match.

## Output contract

| Command | Terminal | Redirected standard output |
| --- | --- | --- |
| status, install, uninstall, home, run, key, screenshot, power, push, pull, vconf | Short summary by default. Use `--json` for the script format. | Preserve the JSON schema, including scalar strings, and exit status. |
| check, setup, teardown, report | Readable text with status words or symbols. | Plain text. No terminal color codes. |
| exec, ssh, log, lock | Preserve the command or log stream. | Preserve the command or log stream. |

Questions, download progress and diagnostics belong on standard error. JSON selection changes presentation only. It never grants permission. Keep the existing flags for unattended installation. Avoid redraws and color-only distinctions. Respect `NO_COLOR`.

## Acceptance checklist

- [x] The command index covers every command. Help works without a TV. Examples parse and ordinary help fits an 80-column terminal.
- [x] Terminal summaries and redirected JSON cover installation, removal, Home selection and development results. No progress text contaminates JSON.
- [x] Setup previews, version matches, successful checks, failures and recovery actions are distinguishable without color.
- [x] Local tests exercise terminal and pipe behavior without a TV. Formatting, workspace tests, Clippy and flake checks pass.
- [ ] Hardware follow-up checks a release build on a TV. Verify fresh install, both answers to the Launcher and service questions, a repeat setup and the removal path. On 2026-12-22 the release build passed on the S90C for both service answers, a repeat setup, and the removal of SSH and the Launcher. A setup on a TV without TizenForge is open.
