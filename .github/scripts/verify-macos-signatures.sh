#!/usr/bin/env bash
# Fails unless every Mach-O file in the given macOS release archives is signed with a Developer
# ID certificate and the hardened runtime, and each archive matches its .sha256 file.
# A linker's ad hoc signature passes `codesign --verify`, so the check is on the designated
# requirement: an ad hoc one is only a cdhash, a certificate's names the team.
# Usage: verify-macos-signatures.sh <directory with the archives> <archive name>...
set -euo pipefail

dir=$1
shift
[[ $# -gt 0 ]] || { echo "::error::no macOS archives to check"; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

failures=0
fail() {
  echo "::error::$1"
  failures=$((failures + 1))
}

for archive in "$@"; do
  path=$dir/$archive
  if [[ ! -f $path ]]; then
    fail "missing archive: $archive"
    continue
  fi

  expected=$(awk '{ print $1; exit }' "$path.sha256")
  actual=$(shasum -a 256 "$path" | awk '{ print $1 }')
  [[ $expected == "$actual" ]] || fail "checksum mismatch: $archive"

  out=$work/${archive%%.tar.*}
  mkdir -p "$out"
  tar -xf "$path" -C "$out"
  found=0
  while IFS= read -r -d '' file; do
    [[ $(file -b "$file") == Mach-O* ]] || continue
    found=1
    name=$archive/${file#"$out"/}

    if ! codesign --verify --strict --verbose=2 "$file"; then
      fail "no valid signature: $name"
      continue
    fi
    requirement=$(codesign --display --requirements - "$file" 2>&1)
    details=$(codesign --display --verbose=2 "$file" 2>&1)
    echo "$name: $(grep -E '^(Authority|TeamIdentifier)=' <<< "$details" | paste -sd ',' -)"
    echo "$name: $requirement"
    grep -Eq 'certificate leaf\[subject\.OU\] = "?[A-Z0-9]{10}"?' <<< "$requirement" ||
      fail "designated requirement names no team identifier (ad hoc or not Developer ID): $name"
    grep -q '^Authority=Developer ID Application: ' <<< "$details" ||
      fail "not signed by a Developer ID Application certificate: $name"
    grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<< "$details" ||
      fail "not signed with the hardened runtime: $name"
  done < <(find "$out" -type f -print0)
  [[ $found == 1 ]] || fail "no Mach-O file in $archive"
done

if [[ $failures -gt 0 ]]; then
  echo "$failures problem(s) with the macOS signatures"
  exit 1
fi
