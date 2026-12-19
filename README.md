# BugSplat CLI

`bugsplat` is a command line for [BugSplat](https://www.bugsplat.com) crash reporting, for people and coding agents. It reads crash reports and crash groups, finds the symbol files a crash needs on your disk, and uploads them.

## Install

```bash
npm install -g @bugsplat/cli
```

The package installs the `bugsplat` command on macOS and Linux, on x64 and arm64, and on Windows x64. Windows on Arm gets the x64 build, which Windows 11 runs under emulation. It downloads the binary for your platform when you install it, and the `bugsplat` command starts that binary through Node.js, so you need Node.js 14.18 or later to install the package and to run `bugsplat`. On a machine without Node.js, download the binary for your platform from the [releases page](https://github.com/BugSplat-Git/bugsplat-cli/releases); it runs on its own.

`bugsplat --version` prints the version and the target the binary was built for, in the form `bugsplat <version> (<target>)`. On an Apple silicon Mac the target is `aarch64-apple-darwin`.

### Build from source

You need Rust, installed with [rustup](https://rustup.rs), and a C++ compiler, which generating Breakpad `.sym` files uses. The first build downloads the toolchain version pinned in `rust-toolchain.toml`.

```bash
git clone https://github.com/BugSplat-Git/bugsplat-cli.git
cd bugsplat-cli
cargo install --path crates/bugsplat-cli --locked
bugsplat --version
```

`cargo install` puts the `bugsplat` binary in `~/.cargo/bin`.

## Sign in

```bash
bugsplat login
```

`bugsplat login` opens your browser so you can sign in to BugSplat. With `--no-browser`, it prints the sign-in URL and leaves opening it to you.

The CLI stores your session in your operating system's keychain. On a machine without a keychain, such as a container, it stores the session in a file. On macOS and Linux, only your user can read that file; on Windows, the file has its folder's permissions, and the default folder is inside your user profile. Set `BUGSPLAT_TOKEN_STORE=file` to always use the file. Builds made with `cargo build` (debug builds) use the file by default, so development never touches your keychain.

`bugsplat whoami` shows who is signed in. `bugsplat logout` deletes the stored session and asks BugSplat to end it. If BugSplat can't be reached, `logout` still deletes the session and warns that the server may accept it until it expires.

## Commands

The table lists the commands in the first release.

| Command | What it does |
| --- | --- |
| `bugsplat login`, `logout`, `whoami` | Sign in through your browser, sign out, and show who is signed in |
| `bugsplat databases list`, `databases create <name>` | List the databases you can open, or create one. `--from <database>` copies settings from an existing database, and the new one joins its company. BugSplat may adjust the name, and the CLI prints the name it used |
| `bugsplat reports list`, `reports get <id>`, `reports reprocess <id>` | List crash reports, show one, or ask BugSplat to process one again |
| `bugsplat reports download <id>` | Save the zip the app uploaded with a crash report, which holds the crash file and any attached files such as logs |
| `bugsplat reports replay <id>` | Experimental. Save a crash's replay as a page that plays offline, or with `--format frames` as its JPEG frames. `--file` reads a crash report archive on disk instead |
| `bugsplat reports breadcrumbs <id>` | Experimental. Print the breadcrumbs the app recorded before a crash, one line per breadcrumb, or with `--format json` as JSON. `--file` reads a breadcrumb file or a crash report archive on disk instead |
| `bugsplat groups list`, `groups get <id>`, `groups set-status <id> <status>` | List crash groups, show one, or change its status |
| `bugsplat grouping list`, `grouping add <action> <pattern>`, `grouping test` | Read a database's crash grouping rules, add one, or show where the rules key a crash and which rule decided it |
| `bugsplat grouping export [file]`, `grouping import <file>` | Write a database's grouping rules to a file as a backup, or restore them from one |
| `bugsplat versions list` | List application versions |
| `bugsplat defects create`, `link`, `unlink` | File a crash group as a defect in your issue tracker, link it to a defect that already exists, or remove the link |
| `bugsplat reports upload <file>` | Post a crash file to a database, or with `--stack-trace` an error from a stack trace in text |
| `bugsplat feedback create` | Post a User Feedback report to a database |
| `bugsplat tool list`, `tool call <name>` | List the tools of BugSplat's MCP server, or call one by name |
| `bugsplat symbols list` | List the symbol files uploaded to a database |
| `bugsplat symbols info <file>...` | Print each file's debug id, module name, and type |
| `bugsplat symbols find` | Search folders for symbol files that match debug ids or names |
| `bugsplat symbols upload`, `symbols delete` | Upload an application version's symbol files, or delete them |
| `bugsplat symbols dump <file>...` | Generate Breakpad `.sym` files from binaries, without uploading them |
| `bugsplat completions <shell>` | Print a shell completion script |

The commands that read crash data call the tools of BugSplat's hosted MCP server, so `bugsplat groups list` returns what a coding agent gets from the `list-groups` tool.

These options work with every command:

| Option | Environment variable | What it does |
| --- | --- | --- |
| `--database`, `-b` | `BUGSPLAT_DATABASE` | The BugSplat database to use |
| `--client-id` | `BUGSPLAT_CLIENT_ID`, `SYMBOL_UPLOAD_CLIENT_ID` | OAuth Client ID for the database, for CI |
| `--client-secret` | `BUGSPLAT_CLIENT_SECRET`, `SYMBOL_UPLOAD_CLIENT_SECRET` | OAuth Client Secret for the database, for CI |
| `--api-url` | `BUGSPLAT_API_URL`, `BUGSPLAT_HOST` | Base URL of the BugSplat API. Defaults to `https://api.bugsplat.com`. It has to use `https://`, except for `localhost`. |
| `--json` | | Print JSON for scripts. The default output is plain text. For the commands that read crash data, `--json` asks the server's tool for `format: "json"` and prints the document it returns. |
| `--quiet`, `-q` | | Print only results and errors, without progress or status messages |
| `--verbose` | | Print more detail about what the command is doing |

Results go to stdout and errors go to stderr. The exit code is 0 for success, 1 for a failure, 2 for a usage error, and 3 when you are not signed in.

## Download a report's files

`bugsplat reports download` saves the zip the app uploaded with a crash report. It holds the crash file and any attached files, such as logs:

```bash
bugsplat reports download 42                 # crash-42.zip
bugsplat reports download 42 -o report.zip   # another path
bugsplat --json reports download 42          # print output and sizeBytes
```

An existing file is only replaced with `--force`. The zip can contain personal data, for example in logs and screenshots.

## Replays

Replay is experimental: the command and the file format may change. A replay is a series of screenshots, so it can contain personal data.

A crash report from a Unity, Unreal Engine or Electron app can carry a replay, the last seconds on screen before the crash, as `replay.bsr`. `bugsplat reports replay` downloads the report and saves it:

```bash
bugsplat reports replay 42                          # crash-42-replay.html, plays offline in any browser
bugsplat reports replay 42 --format frames          # crash-42-replay/: frame-001-<time>.jpg ... and frames.json
bugsplat reports replay --file report.zip -o r.html # a crash report archive (.zip) or a .bsr on disk
bugsplat --json reports replay 42                   # also print frames, start, end, durationSeconds, invalidSlots
```

The frames and the player are the same ones the crash's page in BugSplat saves with the Download button on its Replay card. That page also lists the breadcrumbs, which this one leaves out; `bugsplat reports breadcrumbs` prints them. The page makes no network requests. An existing page or folder of frames is only replaced with `--force`.

## Breadcrumbs

Breadcrumbs are a timeline of the moments before a crash, recorded by the SDK or by the app's code. Messages copied from the app's log are breadcrumbs in category `log`. A crash report carries them as `breadcrumbs.bsb`, and `bugsplat reports breadcrumbs` downloads the report and prints them, oldest first:

```bash
bugsplat reports breadcrumbs 42                                # time before the end, level, category, message, repeats, data
bugsplat reports breadcrumbs 42 --format json                  # the entries as JSON
bugsplat reports breadcrumbs --file breadcrumbs.bsb            # a .bsb or a crash report archive on disk
```

Times are seconds before the end of the session: the latest entry, or the last frame of the replay when the report has one and it is later. A summary line goes to stderr, so the entries can be piped on their own.

Breadcrumbs are experimental: the command and the file format may change. They can include your app's log messages and personal data.

## Use in CI

A build machine has no browser, so it authenticates with an OAuth Client ID and Client Secret. Create the pair as described in [OAuth2 Client Credentials](https://docs.bugsplat.com/introduction/development/web-services/oauth2#client-credentials). Each pair belongs to one database.

Set the credentials as environment variables, or pass `--client-id` and `--client-secret`:

| Environment variable | Value |
| --- | --- |
| `BUGSPLAT_DATABASE` | Your database |
| `BUGSPLAT_CLIENT_ID` | The Client ID |
| `BUGSPLAT_CLIENT_SECRET` | The Client Secret |

When a Client ID and Client Secret are set, the CLI uses them and ignores any stored session.

Prefer the environment variable to `--client-secret`. Other users and processes on the machine can read a program's command line while it runs, and a shell can keep it in its history.

On Linux, `bugsplat` verifies HTTPS connections with the CA certificates installed on the system. A minimal container image, such as `node:22-slim`, has none, and commands fail with `No CA certificates were loaded from the system`. Install the image's `ca-certificates` package first.

This GitHub Actions step uploads the Windows symbols of a build. It assumes an earlier step put `bugsplat` on the `PATH`.

```yaml
- name: Upload symbols to BugSplat
  env:
    BUGSPLAT_DATABASE: ${{ secrets.BUGSPLAT_DATABASE }}
    BUGSPLAT_CLIENT_ID: ${{ secrets.BUGSPLAT_CLIENT_ID }}
    BUGSPLAT_CLIENT_SECRET: ${{ secrets.BUGSPLAT_CLIENT_SECRET }}
  run: bugsplat symbols upload -a MyApp -v 1.0.0 -d build/Release -f "**/*.{pdb,exe,dll}"
```

## Post reports

Two commands post a report to a database from a script, a CI job or a coding agent. Neither needs a sign-in, and both take the database from `--database` or `BUGSPLAT_DATABASE`. A report holds only what the flags pass: the CLI adds no user, email, host name or environment variable.

`bugsplat feedback create` posts a User Feedback report: a group, with an optional description, user, email, attributes and attached files. The group is the category the feedback is filed under, for example Bug, Friction, Configuration or Idea. A group can be narrower, such as `UX (Menus)`, `UX (Gameplay)` or `UX (Characters)`. Feedback in the same group forms one crash group, and the specifics of a report go in `--description`.

```bash
bugsplat feedback create -a my-agent -v 1.4.0 --group Friction \
    --description "The cache key includes the build timestamp, so no run reuses the cache."
```

`bugsplat reports upload` posts a crash file for an application and version. A minidump needs no `--type`: the CLI reads the operating system recorded in it and files the report as `windows` or `crashpad`. Any other crash file needs `--type`, and the CLI checks that the file is what its type takes before it sends anything.

```bash
bugsplat reports upload crash.dmp -a MyApp -v 2.1.0
```

| `--type` | The crash file |
| --- | --- |
| `windows` | A minidump from a Windows application |
| `crashpad` | A minidump from Crashpad or Breakpad, on any operating system |
| `dotnet` | A minidump from a .NET Framework application |
| `electron` | A minidump from an Electron application |
| `unity` | A minidump from a Unity player on Windows |
| `unreal` | The minidump from the crash folder of an Unreal Engine game on Windows |
| `unreal-linux` | `CrashContext.runtime-xml` from an Unreal Engine crash folder that has no minidump, as on a Linux server |
| `macos`, `ios` | A crash report in Apple's text format, as PLCrashReporter writes it |
| `java` | The `.jdmp` file that the BugSplat Java SDK writes for an exception |
| `xml` | A report in BugSplat's XML format |

`--attach` adds the other files of the same crash, such as a Unity `Player.log` or the rest of an Unreal Engine crash folder:

```bash
bugsplat reports upload UEMinidump.dmp --type unreal -a MyGame -v 1.0 \
    --attach CrashContext.runtime-xml --attach MyGame.log
```

When a report includes `CrashContext.runtime-xml`, BugSplat takes the report's attributes from that file, and `--attribute` values are not kept.

With `--stack-trace <file>` and `--type javascript`, the command posts an error from the text of a JavaScript stack trace, with no crash file.

```bash
bugsplat reports upload --stack-trace error.txt --type javascript -a build-script -v 3.0.2
```

Each command prints the new report's id and its link in the web app, and `--json` prints the same as JSON. `--dry-run` prints what would be sent, including each file and its size, and sends nothing. `--help` on either command describes every flag.

## Coming from symbol-upload

`bugsplat symbols upload` does what the `symbol-upload` tool does and keeps its short flags, so most commands translate by changing the first words:

```bash
# before
npx @bugsplat/symbol-upload -b fred -a MyApp -v 1.0.0 -d build/Release -f "**/*.{pdb,exe,dll}"

# after
bugsplat symbols upload -b fred -a MyApp -v 1.0.0 -d build/Release -f "**/*.{pdb,exe,dll}"
```

| `symbol-upload` | `bugsplat symbols upload` |
| --- | --- |
| `-b`, `--database` | `-b`, `--database`. `BUGSPLAT_DATABASE` still works. |
| `-a`, `--application` | `-a`, `--application` |
| `-v`, `--version` | `-v`, `--version` |
| `-f`, `--files` | `-f`, `--files`. The default is still `*.js.map`. |
| `-d`, `--directory` | `-d`, `--directory`. The default is still the current directory. |
| `-w`, `--workers` | `-w`, `--workers` |
| `-l`, `--localPath` | `-l`, `--local-path` |
| `-i`, `--clientId` | `--client-id`, or `BUGSPLAT_CLIENT_ID`. `SYMBOL_UPLOAD_CLIENT_ID` still works. |
| `-s`, `--clientSecret` | `--client-secret`, or `BUGSPLAT_CLIENT_SECRET`. `SYMBOL_UPLOAD_CLIENT_SECRET` still works. |
| `-r`, `--remove` | A separate command: `bugsplat symbols delete -b fred -a MyApp -v 1.0.0` |
| `-m`, `--dumpSyms` | `-m`, `--dump-syms`. Generates a Breakpad `.sym` file from each selected binary and uploads that in place of the binary. |
| `-h`, `--help` | `-h`, `--help` |

What changes:

- Long options with two words are written with a hyphen: `--local-path`, `--client-id`, `--client-secret`.
- The Client ID and Client Secret have no short flags. Use the long options or the environment variables.
- Like `symbol-upload`, `bugsplat symbols upload` reads the application name and version from `./package.json` when you leave out `-a` and `-v`. `bugsplat symbols delete` requires both.
- `bugsplat symbols upload` uploads every file that has a debug id, so `.so`, `.dylib` and extensionless binaries matched by your `-f` pattern upload too. `symbol-upload` skips them.
- `bugsplat symbols delete` asks you to confirm on a terminal. In a script, add `--yes`.

`bugsplat symbols upload --dry-run` lists the files it would upload, with each file's debug id, and uploads nothing.

### WebAssembly

A WebAssembly crash is symbolicated with the module's function-name map and source map. A name map is `<name>.symbols.json` from a Unity WebGL build, or `<name>.js.symbols` or `<name>.symbols` from Emscripten's `--emit-symbol-map`; the source map is `<name>.wasm.map`.

Link with `-Wl,--build-id` so the `.wasm` carries a build id, and keep the `.wasm` in the folder with its symbol files when you upload. `bugsplat symbols upload` reads the id from `<name>.wasm` and stores the name map and source map under it, so each crash gets the files of the build it came from even when two builds share a version:

```bash
bugsplat symbols upload -a MyGame -v 1.0.0 -d Build -f "*.{symbols.json,wasm.map}"
```

Unity's `LineNumberMappings-webgl.json` is stored the same way when the folder holds one `.wasm`. Without a `.wasm` beside them, or when it has no build id, these files are stored with the application version instead, like JavaScript source maps (`*.js.map`) and Unity's other `LineNumberMappings*.json` files.

## Development

```bash
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

CI runs the same checks on Linux, and the tests on macOS and Windows, for every pull request. CI also runs [`cargo deny`](https://github.com/EmbarkStudios/cargo-deny) to check dependency licenses and security advisories. Run `cargo deny check` yourself after you add a dependency.

Releases are built with [dist](https://github.com/axodotdev/cargo-dist) from `dist-workspace.toml`. `dist plan` shows what a release would build. The release workflow runs only when a `v*` version tag is pushed, and nothing is published until the repository is public. To build and smoke-test every target without a release, start the "Build release artifacts" workflow by hand. [RELEASING.md](RELEASING.md) has the release checklist.

## License

MIT
