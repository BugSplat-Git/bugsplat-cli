#!/usr/bin/env bash
# Prints a GitHub Release's notes: the version's section of CHANGELOG.md, one install command,
# and the other installers and the downloads folded away.
# Usage: release-notes.sh <tag> <file with the release's current notes>
# The download table comes from the current notes, because dist knows which targets it built.
set -euo pipefail

tag=$1
current=$2
version=${tag#v}
base=https://github.com/BugSplat-Git/bugsplat-cli/releases/download/$tag

section() {
  awk -v heading="## v$1" '$0 == heading { on = 1; next } /^## / { on = 0 } on' CHANGELOG.md | sed '/./,$!d'
}

changes=$(section "$version")
# As dist does, a prerelease without a section of its own uses the final version's.
if [ -z "$changes" ]; then changes=$(section "${version%%-*}"); fi
if [ -z "$changes" ]; then
  echo "CHANGELOG.md has no section for $tag" >&2
  exit 1
fi

downloads=$(tr -d '\r' < "$current" | grep '^|' || true)
if [ -z "$downloads" ]; then
  echo "The current notes of $tag have no download table" >&2
  exit 1
fi

cat <<NOTES
$changes

---

**Install**

\`\`\`sh
npm install -g @bugsplat/cli@$version
\`\`\`

<details>
<summary>Install without npm</summary>

macOS and Linux:

\`\`\`sh
curl --proto '=https' --tlsv1.2 -LsSf $base/bugsplat-cli-installer.sh | sh
\`\`\`

Windows:

\`\`\`powershell
powershell -ExecutionPolicy Bypass -c "irm $base/bugsplat-cli-installer.ps1 | iex"
\`\`\`

</details>

<details>
<summary>Downloads and checksums</summary>

$downloads

</details>
NOTES
