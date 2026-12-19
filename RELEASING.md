# Releasing the BugSplat CLI

The first release was v0.1.0, and `@bugsplat/cli` is on npm. v0.2.0 is the first release with a signed Windows executable, and v0.3.0 the first with signed macOS binaries. This page lists what a release does, what had to be in place before the first one, and the steps for each release.

Releases are built by [dist](https://github.com/axodotdev/cargo-dist) from `dist-workspace.toml`. Pushing a version tag (`v<version>`) runs `.github/workflows/release.yml`, which dist generates. That workflow is the only thing in the repository that creates a GitHub Release or publishes a package.

## What a release contains

The release workflow builds `bugsplat` for five targets and attaches these files to a GitHub Release:

| File | Contents |
| --- | --- |
| `bugsplat-cli-aarch64-apple-darwin.tar.gz` | macOS on Apple silicon, signed (see "macOS signing and notarization") |
| `bugsplat-cli-x86_64-apple-darwin.tar.gz` | macOS on Intel, signed |
| `bugsplat-cli-x86_64-unknown-linux-musl.tar.gz` | Linux x64, statically linked |
| `bugsplat-cli-aarch64-unknown-linux-musl.tar.gz` | Linux arm64, statically linked |
| `bugsplat-cli-x86_64-pc-windows-msvc.zip` | Windows x64, signed (see "Windows signing") |
| `bugsplat-cli-npm-package.tar.gz` | The npm package `@bugsplat/cli` |
| `bugsplat-cli-installer.sh`, `bugsplat-cli-installer.ps1` | Install scripts for a shell and for PowerShell; the PowerShell script is signed |
| `*.sha256`, `sha256.sum`, `source.tar.gz` | Checksums and the source |

There is no Windows arm64 build, because dist cannot sign one (see "Windows signing"). On Windows on Arm:

- the PowerShell installer and the npm package install the x64 build, which Windows 11 runs under emulation. Windows 10 on Arm cannot run x64 programs, so `bugsplat` installs there but does not start;
- someone downloading by hand takes the x64 `.zip`;
- the shell installer works in an x64 Git Bash, which is the usual one. In a native arm64 MSYS2 shell, where `uname -m` says `aarch64`, it stops with `there isn't a download for your platform aarch64-pc-windows-gnu`. dist has no setting that changes this.

The Linux binaries are statically linked, so the same file runs on glibc distributions and on Alpine. `bugsplat` verifies HTTPS connections with the CA certificates installed on the system. An image without them, such as `node:22-slim`, needs the `ca-certificates` package, or every command that talks to BugSplat fails with `No CA certificates were loaded from the system`.

After the GitHub Release is created, the workflow publishes the npm package from it (see "Publishing to npm").

We have not run either install script. Run both against the first prerelease before you document them.

## How the npm package works

npm is the primary way to install the CLI: `npm install -g @bugsplat/cli`.

- The package contains no binary. Its `postinstall` script downloads the archive for your platform from the GitHub Release with the same version and unpacks it inside the package folder. A package manager that skips install scripts gets the same download the first time `bugsplat` runs.
- The download comes from `https://github.com/BugSplat-Git/bugsplat-cli/releases/download/v<version>/`. While the repository is private that URL returns 404 and `npm install` fails with `Error fetching release: HTTP 404`. The npm package cannot work until the repository is public.
- The `bugsplat` command that npm adds is a Node.js script that starts the downloaded binary and passes its arguments, output, and exit code through. You need Node.js 14.18 or later to install the package and every time you run `bugsplat`. On an Apple silicon Mac, `bugsplat --version` took about 0.15 seconds through the script and about 0.02 seconds when we ran the binary directly.
- Unpacking uses the system `tar` on macOS and Linux and PowerShell's `Expand-Archive` on Windows. We ship `.tar.gz` archives because `tar` in slim container images, such as `node:22-slim`, cannot unpack `.tar.xz`.
- The package has one dependency, `detect-libc`.
- The package's README is this repository's `README.md`.

A machine without Node.js can use the archive for its platform from the GitHub Release. The archive holds the `bugsplat` binary, which runs without Node.js.

## Build every target without releasing

The "Build release artifacts" workflow (`.github/workflows/build-artifacts.yml`) builds everything in the table above and keeps the files as workflow artifacts for seven days. It never creates a tag, a GitHub Release, or a package. The workflow also:

- builds the Windows binary unsigned, because it has no signing access: it deletes `[dist.azure-windows-sign]` from its copy of `dist-workspace.toml` and builds with `--allow-dirty`;
- builds the macOS binaries unsigned. It sets none of the `CODESIGN_*` variables, and with them unset dist logs `CODESIGN_IDENTITY is missing` (and the same for the other two) and skips signing, so the configuration needs no change. It then runs the release's macOS signature check (`.github/scripts/verify-macos-signatures.sh`) on each macOS archive and fails if the check accepts it;
- runs `.github/scripts/smoke-test.sh` on each binary on a runner of its own platform, and on the x64 Windows binary on a Windows on Arm runner as well: `bugsplat --version`, `bugsplat symbols info` on committed PDB, PE, ELF and dSYM fixtures, `bugsplat symbols dump` on the ELF fixture, and `whoami` and `logout` against a session in the file token store. On the runner, the script also checks the operating system's credential store: that the macOS keychain and the Windows Credential Manager answer, and that `whoami` and `logout` use the session file on a Linux machine with no Secret Service. Storing a session needs `bugsplat login`, so the script does not cover it;
- checks with `.github/scripts/linux-container-test.sh` that each Linux binary has no loader and no shared library, then runs it in an Alpine container and in a Debian slim container with no network: `bugsplat --version`, `symbols info`, and `symbols dump` on the ELF fixture, on an ELF file with a Swift symbol, on the image's shell and on `bugsplat` itself;
- installs the generated npm package into a temporary project with `.github/scripts/npm-package-test.sh` and runs `bugsplat --version` through it. The script points the package's download URL at the archives the run just built, because the GitHub Release does not exist yet.

The workflow runs only when you start it:

```bash
gh workflow run build-artifacts.yml --ref main
gh run watch
```

The workflow does not run for pull requests. GitHub bills macOS minutes at 10 times and Windows minutes at 2 times the Linux rate in a private repository, and one run uses two macOS runners and two Windows runners (one x64, one arm64).

You can run both scripts on your own machine after `dist build`:

```bash
dist build --artifacts=local --target=aarch64-apple-darwin
dist build --artifacts=global
.github/scripts/smoke-test.sh target/distrib/bugsplat-cli-aarch64-apple-darwin.tar.gz aarch64-apple-darwin
.github/scripts/npm-package-test.sh target/distrib
```

Both scripts set `BUGSPLAT_TOKEN_STORE=file` and a temporary `BUGSPLAT_CONFIG_DIR`, so they never read your keychain or your real session.

## The Linux build image

`bugsplat symbols dump` and `upload --dump-syms` use the `symbolic` crates, whose Swift demangler is C++17. Every build of `bugsplat` therefore needs a C++ compiler for its target. The macOS and Windows runners have one. For the two Linux targets the compiler has to target musl, and Ubuntu packages none: `musl-tools` has only `musl-gcc`, for C.

The two Linux targets are built in a container of [rust-musl-cross](https://github.com/rust-cross/rust-musl-cross), which has GCC 12.4.0 and musl 1.2.5 built with [musl-cross-make](https://github.com/richfelker/musl-cross-make), including `g++` and a static `libstdc++`. The images are set under `[dist.github-custom-runners]` in `dist-workspace.toml`, one for each target, and each runs on a runner of its own architecture:

| Target | Image | Digest |
| --- | --- | --- |
| `x86_64-unknown-linux-musl` | `ghcr.io/rust-cross/rust-musl-cross:x86_64-musl` | `sha256:3f1010eb48311dfde5d51f011163451940af34bd317355c4a8652ce6b4b61051` |
| `aarch64-unknown-linux-musl` | `ghcr.io/rust-cross/rust-musl-cross:aarch64-musl` | `sha256:02e790506c5f15a533bc05b3af8719b16a8a2314480f6f0fdc0166432035d9b4` |

- The digest pins the image, so a build uses these exact files until someone changes the digest. Each digest names an image index that covers x64 and arm64 runners.
- The image is built by the rust-musl-cross project, not by us or by GitHub. Its maintainer also publishes `messense/cargo-xwin` and `cargo-zigbuild`.
- The build takes its C and C++ compilers, its linker, `libstdc++` and the Ubuntu 22.04 userland from the image. Rust still comes from `rust-toolchain.toml`: `rustup` in the image installs that version.
- The same images are on Docker Hub as `messense/rust-musl-cross`, with the same digests.

To move a pin, read the new digest, change it in `dist-workspace.toml`, run `dist generate`, and run the "Build release artifacts" workflow:

```bash
docker buildx imagetools inspect ghcr.io/rust-cross/rust-musl-cross:x86_64-musl
docker buildx imagetools inspect ghcr.io/rust-cross/rust-musl-cross:aarch64-musl
```

To build a Linux target on your own machine, run the build in the same image. On an Apple silicon Mac:

```bash
docker run --rm -v "$PWD":/home/rust/src \
  ghcr.io/rust-cross/rust-musl-cross:aarch64-musl@sha256:02e790506c5f15a533bc05b3af8719b16a8a2314480f6f0fdc0166432035d9b4 \
  sh -c 'rustup target add aarch64-unknown-linux-musl && cargo build --release --target aarch64-unknown-linux-musl'
```

## Before the first release

Each of these needs a person with access we do not give to automation.

1. **Make the repository public.** The npm package and both install scripts download from GitHub Releases, which only works for a public repository.
2. **Choose who publishes to npm.** That person needs permission to publish packages in the `@bugsplat` organization on npmjs.com. See "Publishing to npm".
3. **Agree on the version.** The version comes from `Cargo.toml`, which said `0.1.0` for the first release.
4. **Sign the macOS binaries.** See "macOS signing and notarization". The certificate has to be a Developer ID Application certificate from our Apple Developer account, in three secrets of the `release` environment. They were added on 2026-12-12; without them, every tagged release fails in the macOS builds before it publishes anything.
5. **Set up Windows signing.** See "Windows signing". Until it is set up, every tagged release fails before it publishes anything.

## Publishing to npm

After `host` creates the GitHub Release, `release.yml` calls `.github/workflows/publish.yml` (`publish-jobs` in `dist-workspace.toml`). That job downloads `bugsplat-cli-npm-package.tar.gz` from the release and publishes it with npm's [trusted publishing](https://docs.npmjs.com/trusted-publishers): npm accepts the GitHub Actions run itself, so no npm token is stored anywhere. A release is published under npm's `latest` tag and a prerelease under `next`, so `npm install @bugsplat/cli` gets a prerelease only when asked for it. `announce` waits for the publish job, but the GitHub Release already exists when it runs, so a failed publish leaves a release without an npm package.

We use our own job in place of dist's (`publish-jobs = ["npm"]`), which signs in with an `NPM_TOKEN` secret on Node.js 20. npm's [access token page](https://docs.npmjs.com/about-access-tokens) says publishing new versions directly with a token will be removed in January 2027. Trusted publishing needs Node.js 22.14 or later, npm 11.5.1 or later and the `id-token: write` permission; the job runs Node.js 24.

### The trusted publisher

Someone with publish rights in the `@bugsplat` organization adds it on npmjs.com, under the package's **Settings**, then **Trusted publishing**, choosing GitHub Actions:

| Field | Value |
| --- | --- |
| Organization or user | `BugSplat-Git` |
| Repository | `bugsplat-cli` |
| Workflow filename | `release.yml` |
| Environment name | `release` |

- The workflow filename is `release.yml`, the workflow the tag starts, not `publish.yml`: npm checks the calling workflow's name when the publish runs in a reusable workflow.
- Under allowed actions, permit `npm publish`. A configuration created after 2026-09-03 allows only `npm stage publish` until you do.
- npm does not check the configuration when you save it; a mistake shows only when the job publishes.
- npm drops a new configuration that has not published within two days, so add it shortly before the release that will use it.
- Once a release has published this way, npm recommends **Require two-factor authentication and disallow tokens** under Publishing access, and revoking tokens nobody needs.

### Publishing by hand

If the publish job fails, publish the package from the GitHub Release yourself, after `npm login`:

```bash
gh release download v0.3.0 --pattern bugsplat-cli-npm-package.tar.gz
npm publish --access public bugsplat-cli-npm-package.tar.gz
```

`--access public` is required because npm publishes a scoped package as private by default. For a prerelease, add `--tag next`.

## macOS signing and notarization

### Why the binaries need a signature

`bugsplat login` stores your session in the macOS keychain, and macOS ties a keychain item to the code signature of the program that wrote it. dist's Apple silicon build carries only the ad hoc signature the linker adds. Its requirement is the hash of that exact file:

```
$ codesign -d -r- bugsplat
# designated => cdhash H"439d97dec17495354567f11528f6e0afac5bef42"
```

Every new version has a new hash, so after every upgrade macOS asks for the login password before `bugsplat` can read the session it stored. A binary signed with a Developer ID certificate has a requirement that names the team and the identifier `bugsplat`, which stays the same from one version to the next.

### What signing needs

1. Our membership in the Apple Developer Program.
2. A **Developer ID Application** certificate, exported from Keychain Access with its private key as a `.p12` file with a password. It has to be this type: an Apple Development, Apple Distribution or Developer ID Installer certificate signs too, but the release's check below rejects it, and macOS does not trust such a signature on a downloaded program.
3. Three **environment secrets in the `release` environment** (the one Windows signing uses; see "Windows signing"). The build jobs run in that environment, which only `v*` tags can use, so pull requests and branches never see the certificate. Repository secrets would work as well, but would be readable by any workflow.

   | Secret | Value |
   | --- | --- |
   | `CODESIGN_CERTIFICATE` | The `.p12` file, base64 encoded: `base64 -i certificate.p12 \| pbcopy` |
   | `CODESIGN_CERTIFICATE_PASSWORD` | The password of the `.p12` file |
   | `CODESIGN_IDENTITY` | The certificate's name, in the form `Developer ID Application: <team name> (<team ID>)` |

4. `macos-sign = true` and `github-build-setup` in `dist-workspace.toml`, which are already set.

The certificate can be the one `bugsplat-apple` signs with. That repository keeps it in the secrets `BUILD_CERTIFICATE_BASE64` and `P12_PASSWORD`; GitHub never shows a secret's value again, so add the same two values here under dist's names, plus the identity.

`github-build-setup` adds the step in `.github/release-build-setup.yml` to the release build. The step sets `CODESIGN_OPTIONS=runtime`, which makes dist sign with the hardened runtime. Apple's notary service rejects a binary without it.

dist's workflow template gives the three secrets to every build job, the Linux ones in third-party containers included, and has no setting to limit them. A second step in `.github/release-build-setup.yml` sets them to empty on every runner that is not macOS, before dist, cargo and the crates' build scripts run; dist reads them only on a macOS host. The steps before it (checkout, the Windows long-path setting, the Rust install check) still see them. On the macOS builds the crates' build scripts see them too, because dist signs in the same job that compiles.

With signing on, dist runs `codesign` on each macOS binary during the release build, before it archives the binary and writes its checksum. The "Build release artifacts" workflow never receives the secrets, so its macOS binaries stay unsigned. To see a signed build before the real release, push a prerelease tag (step 3 of the checklist).

### When the secrets are missing

Add the three secrets before you push a release tag. What dist 0.34.0 does depends on whether a variable is unset or empty (`Codesign::new` and `Keychain` in [`cargo-dist/src/sign/macos.rs`](https://github.com/axodotdev/cargo-dist/blob/v0.34.0/cargo-dist/src/sign/macos.rs)):

- **Unset**, as in "Build release artifacts": dist logs `CODESIGN_IDENTITY is missing` (and the same for each other missing variable), skips signing, and the build succeeds unsigned.
- **Empty**, as in a tagged release without the secrets: `release.yml` sets the three variables from `secrets`, and GitHub gives a secret that does not exist the empty string, so the variables are set. dist then signs: the empty certificate decodes as valid, empty base64, dist creates a temporary keychain, and `security import` of the empty `.p12` fails. `dist build` stops with `failed to import certificate` in both macOS build jobs, so `host` never runs and nothing is published. The other targets build normally.
- **Wrong**: a value that is not base64 stops the build with `We failed to decode the certificate stored in the CODESIGN_CERTIFICATE environment variable`; a wrong password fails the same `security import`; an identity that is not in the certificate fails `codesign`.

We read this in the source and have not run a release without the secrets. If dist ever let one through unsigned, `verify-macos-signatures` would still stop it.

### The release's check

`custom-verify-macos-signatures` (`.github/workflows/verify-macos-signatures.yml`, listed in `global-artifacts-jobs`) runs on one macOS runner after the builds and before `host`. For each macOS archive in the plan, `.github/scripts/verify-macos-signatures.sh` checks that the archive matches its `.sha256` and that every Mach-O file in it:

- passes `codesign --verify --strict`;
- has a designated requirement that names a team identifier (`certificate leaf[subject.OU] = <team ID>`). The linker's ad hoc signature on the Apple silicon build passes `--verify`; its requirement is only a `cdhash`;
- was signed by a `Developer ID Application` certificate, with the hardened runtime.

`host` runs only if the check passed. "Build release artifacts" runs the same script on its unsigned builds and fails if the script accepts them.

### Check a signed binary

By hand, on a Mac:

```bash
codesign --verify --strict --verbose=2 bugsplat
codesign -d -r- bugsplat
```

The second command has to print a requirement that contains `identifier bugsplat` and your team ID, with no `cdhash`.

What has been checked so far (2026-12-12):

- The three secrets are in the `release` environment, from a Developer ID Application certificate for BugSplat, LLC (TN6R4Q475K).
- That `.p12`, imported into a temporary keychain on an Apple silicon Mac, signed a freshly linked arm64 binary with dist's command (`codesign --sign <identity> --options runtime --keychain <keychain>`), replacing the linker's ad hoc signature, and the check script accepted the result. "Build release artifacts" shows the script rejecting unsigned and ad hoc signed builds.

Not checked yet: signing inside the release workflow with the secrets, a signed x86_64 binary, and whether macOS keeps the stored session without asking for the password when one signed version replaces another. A prerelease tag covers the first two; the third needs two signed releases.

### Notarization

dist 0.34.0 signs and does not notarize. Notarization is a separate decision:

- npm and `curl` do not mark the files they download as quarantined, so macOS runs a signed `bugsplat` installed either way without checking for notarization.
- A browser does mark its downloads. Someone who downloads the `.tar.gz` from the Releases page in a browser gets a warning that macOS cannot verify the program unless the binary is notarized.

To notarize a release by hand, you need an App Store Connect API key (the `.p8` file, its key ID, and the issuer ID) for the same team. Then, for each of the two macOS archives of the release:

```bash
tar -xzf bugsplat-cli-aarch64-apple-darwin.tar.gz
ditto -c -k bugsplat-cli-aarch64-apple-darwin/bugsplat bugsplat.zip
xcrun notarytool submit bugsplat.zip --key AuthKey.p8 --key-id <key id> --issuer <issuer id> --wait
```

Notarization records the signed binary with Apple and does not change the file, so you can do it after the release is out. A bare binary cannot carry a stapled ticket, so macOS looks the notarization up online the first time the binary runs. We have not run these commands.

## Windows signing

### What the release does

The release signs `bugsplat.exe` and the PowerShell installer with [Azure Artifact Signing](https://learn.microsoft.com/azure/artifact-signing/) through dist's own support for it (`[dist.azure-windows-sign]` in `dist-workspace.toml`, documented in [dist's Windows signing guide](https://axodotdev.github.io/cargo-dist/book/supplychain-security/signing/windows.html)). Signing in to Azure uses OpenID Connect, so no client secret or password is stored anywhere. In `release.yml`:

1. `build-local-artifacts` signs the Windows `bugsplat.exe` right after `cargo build` and before dist zips it and writes its `.sha256`. The archive, its checksum, and `sha256.sum` all describe the signed file. The installers and the npm package download that archive and embed no checksums.
2. `custom-verify-windows-signatures` (`.github/workflows/verify-windows-signatures.yml`) unzips every Windows archive in the plan and fails unless each `.exe` and `.dll` has a `Valid` Authenticode signature with a timestamp and matches its `.sha256`. dist skips signing silently on any host but x64 Windows, so this check is what stops an unsigned build.
3. `sign-artifacts` signs `bugsplat-cli-installer.ps1` after `build-global-artifacts`. The installers have no checksums, so nothing else changes.
4. `host`, which creates the GitHub Release, runs only if all three succeeded. Nothing is published before signing and the check have passed.

dist signs only on x64 Windows and refuses to configure signing while any other Windows target is listed. That is why there is no Windows arm64 build (see "What a release contains").

### One-time setup

1. **Azure.** Create an Artifact Signing account, complete identity validation, and create a **Public Trust** certificate profile. A Public Trust Test profile's signatures are not trusted by Windows, so step 2 above fails with them.
2. **Identity.** Create an app registration (or user-assigned managed identity) and add a federated credential for GitHub Actions with the subject `repo:BugSplat-Git@29414410/bugsplat-cli@1470354397:environment:release`. A tag cannot be matched with a wildcard, which is why the release uses an environment.
3. **Role.** Assign the identity the **Artifact Signing Certificate Profile Signer** role on the certificate profile (or the signing account).
4. **GitHub environment.** Create an environment named `release`. Under deployment branches and tags, allow only tags matching `v*`. Do not add a required reviewer: dist puts every build job, all five targets, in this environment, so a reviewer would have to approve each one.
5. **Environment secrets** in `release` (dist's workflow reads them from `secrets`, not `vars`). They identify the identity and are not credentials:

   | Secret | Value |
   | --- | --- |
   | `AZURE_CLIENT_ID` | The app registration's (or managed identity's) client ID |
   | `AZURE_TENANT_ID` | The Azure tenant ID |
   | `AZURE_SUBSCRIPTION_ID` | The subscription that holds the signing account |

6. **dist-workspace.toml.** `[dist.azure-windows-sign]` holds the account's endpoint, the signing account name and the certificate profile name. dist reads them only from that file. They are not secrets. Changing them does not change `release.yml`, so `dist generate` is not needed.

Until all of this is in place, a tagged release fails before `host`: at the Azure login if the secrets or the federated credential are missing. Pull requests never run the release workflow. "Build release artifacts" builds unsigned and needs none of it.

### Check a signed build

On Windows, after unzipping a release archive:

```powershell
Get-AuthenticodeSignature .\bugsplat.exe | Format-List Status, SignerCertificate, TimeStamperCertificate
```

`Status` has to be `Valid` and `TimeStamperCertificate` must not be empty. Artifact Signing certificates last three days, so an untimestamped signature stops validating soon after the release.

We have not signed a build, because the signing account is not set up. Everything in this section comes from dist 0.34.0's source, `dist generate`, and a local run of the check against signed and unsigned executables.

## Release checklist

1. **Set the version.** Change `version` under `[workspace.package]` in `Cargo.toml`, run `cargo check` so `Cargo.lock` follows, add the version's section to `CHANGELOG.md`, and merge the change to `main` through a pull request. The tag has to match this version. The section is headed `## v0.1.0` and lists what changed for people who use `bugsplat`, under the bold labels "Breaking", "New", and "Fixed". `release-notes.yml` puts it at the top of the GitHub Release; CI fails when it is missing.
2. **Build every target.** Run the "Build release artifacts" workflow on `main` and wait for every job to pass.
3. **Rehearse with a prerelease** when the release workflow, signing or publishing changed since the last release. Set the version to a prerelease such as `0.3.1-rc.1`, tag it `v0.3.1-rc.1`, and push the tag. The workflow creates a GitHub prerelease and publishes it to npm under the `next` tag. Check the files. You can delete the GitHub prerelease and its tag, but the npm version stays: npm never lets a version number be used twice, and allows unpublishing only in the first 72 hours.
4. **Tag the release** on the `main` commit from step 1:

   ```bash
   git switch main && git pull
   git tag "v<version>"
   git push origin "v<version>"
   ```

5. **Watch the Release workflow** with `gh run watch`. It builds the five targets, signs and checks the Windows and macOS files, creates the GitHub Release, and publishes the npm package.
6. **Check the GitHub Release.** It has the files listed under "What a release contains", and its notes start with the version's section of `CHANGELOG.md`. If the `release-notes` job failed, the release keeps dist's plainer notes; rerun the job.
7. **Check the npm package** in an empty folder. If the publish job failed, publish by hand first (see "Publishing by hand"):

   ```bash
   npm view @bugsplat/cli version
   npm install @bugsplat/cli
   npx bugsplat --version
   ```

   `bugsplat --version` prints the version and the target, in the form `bugsplat <version> (<target>)`, such as `aarch64-apple-darwin` for the target. Repeat on Windows and on Linux.
8. **Check the macOS signature** with the two `codesign` commands above, on the binary npm installed: `node_modules/@bugsplat/cli/node_modules/.bin_real/bugsplat`. On Windows, check `bugsplat.exe` in the same folder with `Get-AuthenticodeSignature` (see "Windows signing").
9. **Sign in with the released binary** on macOS: `bugsplat login`, then `bugsplat whoami`. After the next release, upgrade and run `bugsplat whoami` again. macOS should not ask for your password.

npm never lets a version number be reused, so a release that published a broken package needs a new patch version.

## Toolchain versions

- Rust is pinned in `rust-toolchain.toml`. CI, the release builds, and your machine all read that file.
- The C and C++ toolchain of the Linux builds is pinned by the image digests under `[dist.github-custom-runners]` in `dist-workspace.toml`. See "The Linux build image".
- dist is pinned by `cargo-dist-version` in `dist-workspace.toml`. Install the same version locally before you run `dist generate`, because the release workflow fails when `release.yml` differs from what its dist version generates. The Linux job of CI runs `dist generate --check` with that version, so a pull request that leaves the file out of date fails.
- The actions in `release.yml` are pinned to commits under `[dist.github-action-commits]` in `dist-workspace.toml`. Dependabot does not update that workflow; change the pins there and run `dist generate`.
