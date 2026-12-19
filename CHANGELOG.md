# Changelog

Changes that affect people who use `bugsplat`. Each version's section becomes the notes of its GitHub Release.

## v0.7.0

**New**

- **Download a crash report's files.** `bugsplat reports download <id>` saves the zip the app uploaded with a crash report, which holds the crash file and any attached files such as logs. ([#72](https://github.com/BugSplat-Git/bugsplat-cli/pull/72))

**Fixed**

- **Portrait replays fit on screen.** The page that `bugsplat reports replay` saves no longer makes a phone recording taller than the window. ([#73](https://github.com/BugSplat-Git/bugsplat-cli/pull/73))
- **Replay and breadcrumb downloads try again.** If a download fails, `reports replay` and `reports breadcrumbs` try once more with a new link. ([#72](https://github.com/BugSplat-Git/bugsplat-cli/pull/72))

## v0.6.0

**New**

- **Save a crash's replay.** `bugsplat reports replay <id>` saves the last seconds on screen before a crash as a page that plays offline, or as JPEG images with `--format frames`. Experimental. ([#49](https://github.com/BugSplat-Git/bugsplat-cli/pull/49))
- **Print a crash's breadcrumbs.** `bugsplat reports breadcrumbs <id>` prints what the app recorded before a crash, oldest first, or as JSON with `--format json`. Experimental. ([#49](https://github.com/BugSplat-Git/bugsplat-cli/pull/49))

Both commands also read a crash report archive on disk with `--file`. Replays and breadcrumbs can contain personal data.

## v0.5.0

**New**

- **Filter reports by environment.** `bugsplat reports list --environment 'Windows 11*'` lists the reports whose SDK reported a matching runtime environment. ([#66](https://github.com/BugSplat-Git/bugsplat-cli/pull/66))

**Fixed**

- **Symbol uploads retry a refused token.** `symbols upload` and `symbols delete` try again when BugSplat answers 401 to a token it just issued for a Client ID and Client Secret. ([#68](https://github.com/BugSplat-Git/bugsplat-cli/pull/68))

## v0.4.0

**New**

- **Create a database.** `bugsplat databases create <name>` creates one, and `--from <database>` copies the settings of an existing one. ([#61](https://github.com/BugSplat-Git/bugsplat-cli/pull/61))
- **Logout ends the session on the server.** If BugSplat can't be reached, `bugsplat logout` still deletes the local session and prints a warning. ([#55](https://github.com/BugSplat-Git/bugsplat-cli/pull/55))

**Fixed**

- **Credentials stay off plain HTTP.** The API URL has to use `https://`, except for `localhost` and loopback addresses. If you set `--api-url`, `BUGSPLAT_API_URL`, or `BUGSPLAT_HOST` to another `http://` address, change it. ([#60](https://github.com/BugSplat-Git/bugsplat-cli/pull/60))

## v0.3.0

**New**

- **Post user feedback.** `bugsplat feedback create` posts a User Feedback report, with attributes and attached files if you want them. ([#53](https://github.com/BugSplat-Git/bugsplat-cli/pull/53))
- **Post crash files.** `bugsplat reports upload` posts a minidump, an Apple crash report, or another crash file. It also posts JavaScript errors from a stack trace. ([#53](https://github.com/BugSplat-Git/bugsplat-cli/pull/53))
- **Signed macOS binaries.** They carry BugSplat's Developer ID signature, which stays the same across versions, so macOS can recognize an upgraded `bugsplat` when it reads your stored session. ([#31](https://github.com/BugSplat-Git/bugsplat-cli/pull/31))

## v0.2.0

**Breaking**

- **No Windows arm64 build.** Windows on Arm gets the x64 build, which runs on Windows 11 but not on Windows 10. ([#44](https://github.com/BugSplat-Git/bugsplat-cli/pull/44))

**New**

- **WebAssembly symbols by build.** `symbols upload` stores name maps and source maps under the build id of the `.wasm` beside them, so builds that share a version keep their own symbols. Link with `-Wl,--build-id`. ([#45](https://github.com/BugSplat-Git/bugsplat-cli/pull/45))
- **WebAssembly build ids.** `symbols info` and `symbols find` recognize them. ([#45](https://github.com/BugSplat-Git/bugsplat-cli/pull/45))
- **Signed Windows files.** The executable and the PowerShell installer are signed. ([#44](https://github.com/BugSplat-Git/bugsplat-cli/pull/44))

**Fixed**

- **Modules with a dot in their name.** Symbols for modules such as `addon.node` now match. If you uploaded them with v0.1.0, upload them again. ([#43](https://github.com/BugSplat-Git/bugsplat-cli/pull/43))
- **Complete call stacks on macOS.** `.sym` files combine a `.dSYM` with its Mach-O binary, so they have function names, line numbers, and unwind data. ([#39](https://github.com/BugSplat-Git/bugsplat-cli/pull/39))
- **Breakpad ids in `symbols find`.** `--debug-id` matches a UUID and its Breakpad id, with or without dashes. ([#38](https://github.com/BugSplat-Git/bugsplat-cli/pull/38))

## v0.1.0

**The first release of the BugSplat command line**

- **Sign in.** Use your browser, or an OAuth Client ID and Client Secret in CI.
- **Read crash data.** List and show reports and crash groups, and list versions and databases.
- **Triage.** Change a crash group's status, or file it as a defect in your issue tracker.
- **Manage symbols.** Find the symbol files a crash needs on your disk, upload or delete them, and generate Breakpad `.sym` files.
- **Script it.** `--json` prints JSON for scripts and coding agents, and `bugsplat tool` calls BugSplat's MCP tools.
