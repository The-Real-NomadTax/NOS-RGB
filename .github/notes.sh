#!/bin/sh
# Prints what CHANGELOG.md says about a version tag. Fails if the tag isn't the version in Cargo.toml, or
# the changelog has nothing on it.
set -eu
here="$(dirname "$0")"
version="$("$here/version.sh")"
if [ "$1" != "v$version" ]; then
    echo "The tag is $1, but Cargo.toml says $version." >&2
    exit 1
fi
notes="$(awk -v v="$version" '/^## /{on = ($2 == v); next} on' "$here/../CHANGELOG.md" | sed '/./,$!d')"
if [ -z "$notes" ]; then
    echo "CHANGELOG.md has no section for $version." >&2
    exit 1
fi
printf '%s\n' "$notes"
