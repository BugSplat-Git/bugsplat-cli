# Changelog

Changes in each release of the BugSplat CLI that affect people who use `bugsplat`. The release workflow copies a version's section into its GitHub Release.

## v0.5.0

### Features

- `bugsplat reports list --environment` filters crash reports by the runtime environment the SDK reported, such as the operating system or Node.js version. It takes a pattern such as `'Windows 11*'`, several values, or an object of operators such as `'{"startsWith":"Node.js"}'`. ([#66](https://github.com/BugSplat-Git/bugsplat-cli/pull/66))

### Fixes

- `bugsplat symbols upload` and `bugsplat symbols delete` try again when BugSplat answers 401 to a token it just issued for a Client ID and Client Secret. Previously, the first 401 failed the whole command. ([#68](https://github.com/BugSplat-Git/bugsplat-cli/pull/68))

## v0.4.0

### Features

- `bugsplat databases create <name>` creates a database. Add `--from <database>` to copy settings from an existing one. ([#61](https://github.com/BugSplat-Git/bugsplat-cli/pull/61))
- `bugsplat logout` asks BugSplat to end the session, in addition to deleting it from your machine. If BugSplat can't be reached, `logout` still deletes the local session and prints a warning. ([#55](https://github.com/BugSplat-Git/bugsplat-cli/pull/55))

### Fixes

- The CLI refuses an `http://` API URL unless the host is `localhost` or a loopback address, so a mistyped URL can't send your credentials unencrypted. If you set `--api-url`, `BUGSPLAT_API_URL`, or `BUGSPLAT_HOST` to any other `http://` address, change it to `https://`. ([#60](https://github.com/BugSplat-Git/bugsplat-cli/pull/60))

## v0.3.0

### Features

- `bugsplat feedback create` posts a User Feedback report, with an optional description, user, email, attributes, and attached files. ([#53](https://github.com/BugSplat-Git/bugsplat-cli/pull/53))
- `bugsplat reports upload` posts a crash file, such as a minidump or an Apple crash report. With `--stack-trace` and `--type javascript`, it posts an error from the text of a JavaScript stack trace. ([#53](https://github.com/BugSplat-Git/bugsplat-cli/pull/53))
- The macOS binaries are signed with BugSplat's Developer ID certificate. The signature identifies `bugsplat` the same way in every signed version, which macOS uses to decide whether an upgraded `bugsplat` can read your stored session without asking for your password. ([#31](https://github.com/BugSplat-Git/bugsplat-cli/pull/31))

## v0.2.0

### Breaking changes

- There is no Windows arm64 build. On Windows on Arm, the npm package and the PowerShell installer install the x64 build, which Windows 11 runs under emulation. Windows 10 on Arm can't run it. ([#44](https://github.com/BugSplat-Git/bugsplat-cli/pull/44))

### Features

- `bugsplat symbols upload` uploads WebAssembly function-name maps and source maps under the build id of the `.wasm` file beside them, so each build keeps its own symbols even when the version number doesn't change. Link with `-Wl,--build-id` to give the `.wasm` a build id. ([#45](https://github.com/BugSplat-Git/bugsplat-cli/pull/45))
- `bugsplat symbols info` and `bugsplat symbols find` recognize the build id of a `.wasm` file. ([#45](https://github.com/BugSplat-Git/bugsplat-cli/pull/45))
- The Windows executable and the PowerShell installer are signed. ([#44](https://github.com/BugSplat-Git/bugsplat-cli/pull/44))

### Fixes

- `.sym` files are named after the module on their `MODULE` line, so symbols match modules with a dot in their name, such as `addon.node`. If you uploaded symbols for such a module with v0.1.0, upload them again. ([#43](https://github.com/BugSplat-Git/bugsplat-cli/pull/43))
- A `.sym` file generated from a `.dSYM` or its Mach-O binary combines both when they are next to each other or converted together, so it has function names, line numbers, and the unwind data that complete call stacks need. ([#39](https://github.com/BugSplat-Git/bugsplat-cli/pull/39))
- `bugsplat symbols find --debug-id` matches a UUID and its Breakpad id, with or without dashes. ([#38](https://github.com/BugSplat-Git/bugsplat-cli/pull/38))

## v0.1.0

The first release of `bugsplat`, a command line for BugSplat crash reporting.

### Features

- `bugsplat login` signs you in through your browser. In CI, use an OAuth Client ID and Client Secret.
- `bugsplat reports`, `groups`, `versions`, and `databases` read your crash data. You can also reprocess a report and change a crash group's status.
- `bugsplat defects` files a crash group as a defect in your issue tracker, or links it to a defect that already exists.
- `bugsplat symbols` finds the symbol files a crash needs on your disk, uploads and deletes them, and generates Breakpad `.sym` files. `bugsplat symbols upload` keeps the short flags of the `symbol-upload` tool for selecting and uploading files.
- `bugsplat tool` lists and calls the tools of BugSplat's MCP server.
- `--json` prints JSON for scripts and coding agents.
