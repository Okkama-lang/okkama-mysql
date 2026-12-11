#!/usr/bin/env bash
# Checks the licence of the SDK crates a consumer's Cargo reads (Okkama #1238):
# in each unpacked crate of the directory source scripts/sdk-candidate.sh
# wrote, LICENSE-MIT and LICENSE-APACHE byte for byte as tools/sdk/licenses of
# the same Okkama commit, `license = "MIT OR Apache-2.0"` alone in the
# normalized Cargo.toml (no license-file), no other licence or notice file and
# no GPL text or GPL SPDX line anywhere in the crate.
#
#   scripts/sdk-licenses.sh OKKAMA_CHECKOUT SDK_OUT
#
# OKKAMA_CHECKOUT  the checkout scripts/sdk-candidate.sh packed (the commit at
#                  HEAD; sparse with tools/sdk/ is enough).
# SDK_OUT          its OUT_DIR (SDK_OUT/crates is the directory source).
set -euo pipefail
SOURCE="$1"
CRATES="$2/crates"
SDK="okkama-ext-abi okkama-ext-macros okkama-ext"
TEXTS="LICENSE-APACHE LICENSE-MIT"
WANT='MIT OR Apache-2.0'
if command -v sha256sum >/dev/null; then sha() { sha256sum "$1" | cut -d' ' -f1; }
else sha() { shasum -a 256 "$1" | cut -d' ' -f1; }; fi
fail() { echo "::error::$*" >&2; exit 1; }

commit="$(git -C "$SOURCE" rev-parse HEAD)"
listed="$(git -C "$SOURCE" ls-tree --name-only "HEAD:tools/sdk/licenses" | LC_ALL=C sort | tr '\n' ' ')"
[[ "$listed" == "$TEXTS " ]] || fail "tools/sdk/licenses at $commit holds '$listed', not '$TEXTS '"
REF="$(mktemp -d)"
trap 'rm -rf "$REF"' EXIT
for text in $TEXTS; do
    git -C "$SOURCE" show "HEAD:tools/sdk/licenses/$text" > "$REF/$text"
    echo "reference $text at ${commit:0:12}: sha256 $(sha "$REF/$text")"
done

for name in $SDK; do
    matches=("$CRATES/$name"-[0-9]*)
    dir="${matches[0]}"
    [[ ${#matches[@]} -eq 1 && -d "$dir" && "$(basename "$dir")" =~ ^$name-[0-9]+\.[0-9]+\.[0-9]+$ ]] \
        || fail "$CRATES: need exactly one unpacked $name-VERSION"
    crate="$(basename "$dir")"
    for text in $TEXTS; do
        [[ -f "$dir/$text" ]] || fail "$crate: no $text"
        cmp -s "$REF/$text" "$dir/$text" || fail "$crate: $text differs from tools/sdk/licenses/$text at $commit"
        grep -q "\"$text\":" "$dir/.cargo-checksum.json" || fail "$crate: $text missing from .cargo-checksum.json"
    done
    # Licence and notice files at any depth: exactly the two texts, at the top.
    legal="$(find "$dir" -type f | sed "s|^$dir/||" \
        | { grep -iE '(^|/)(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|AUTHORS|UNLICENSE)[^/]*$' || true; } \
        | LC_ALL=C sort | tr '\n' ' ')"
    [[ "$legal" == "$TEXTS " ]] || fail "$crate: licence and notice files '$legal', not '$TEXTS '"
    # [package] licence fields of the normalized Cargo.toml, as cargo writes them
    # (one `key = "value"` line each).
    fields="$(awk '
        /^\[/ { section = $0; next }
        section == "[package]" && /^(license|license-file|license\.workspace)[[:space:]]*=/ { print }
    ' "$dir/Cargo.toml")"
    [[ "$fields" == "license = \"$WANT\"" ]] || fail "$crate: Cargo.toml licence fields '$fields', not license = \"$WANT\" alone"
    # No GPL text (the licences' own titles) and no GPL SPDX line in any file.
    if grep -rIlE 'GNU (AFFERO |LESSER )?GENERAL PUBLIC LICENSE|SPDX-License-Identifier:.*GPL' "$dir" >&2; then
        fail "$crate: GPL text or a GPL SPDX line (files above)"
    fi
    echo "$crate: license = \"$WANT\", $TEXTS as tools/sdk/licenses at ${commit:0:12}, no other licence file, no GPL text"
done
