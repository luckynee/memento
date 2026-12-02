#!/bin/sh
set -eu

usage() {
    printf 'Usage: %s <X.Y.Z>\n' "$0" >&2
    exit 2
}

[ "$#" -eq 1 ] || usage
version=$1
printf '%s\n' "$version" | grep -Eq '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' || usage

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"

write_if_changed() {
    target=$1
    temporary="$target.bump-version.tmp"
    cat > "$temporary"
    if cmp -s "$target" "$temporary"; then
        rm -f "$temporary"
    else
        cat "$temporary" > "$target"
        rm -f "$temporary"
    fi
}

workspace_version_count=$(awk '
    /^\[/ { in_section = ($0 == "[workspace.package]") }
    in_section && /^version[[:space:]]*=/ { count++ }
    END { print count + 0 }
' Cargo.toml)
[ "$workspace_version_count" -eq 1 ] || {
    printf 'Cargo.toml: expected one version in [workspace.package], found %s\n' "$workspace_version_count" >&2
    exit 1
}
awk -v version="$version" '
    /^\[/ { in_section = ($0 == "[workspace.package]") }
    in_section && /^version[[:space:]]*=/ { print "version = \"" version "\""; next }
    { print }
' Cargo.toml | write_if_changed Cargo.toml

for manifest in adapters/agy/plugin.json adapters/codex/plugin.json adapters/claude-code/.claude-plugin/plugin.json; do
    manifest_version_count=$(grep -Ec '^    "version": "[^"]*",?$' "$manifest" || true)
    [ "$manifest_version_count" -eq 1 ] || {
        printf '%s: expected one top-level "version" field, found %s\n' "$manifest" "$manifest_version_count" >&2
        exit 1
    }
    sed -E "s/^(    \"version\": \")[^\"]*(\",?)$/\\1$version\\2/" "$manifest" | write_if_changed "$manifest"
done

cargo update -w
scripts/sync-adapter-skills.sh --check
printf 'Bumped to %s\n' "$version"
