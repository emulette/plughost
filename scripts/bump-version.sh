#!/bin/sh
# Moves plughost to the version given in every file that names it, and opens that version's section
# of the changelog from what is under Unreleased, dated today. The links in the READMEs and llms.txt
# name the release's tag, so that crates.io, npm and docs.rs keep showing the files of the version
# they describe.
#
#   scripts/bump-version.sh 0.4.2
set -eu
cd "$(dirname "$0")/.."

if [ $# -ne 1 ] || ! printf '%s\n' "$1" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+'; then
    echo "usage: scripts/bump-version.sh X.Y.Z" >&2
    exit 2
fi
NEW=$1
OLD=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
if [ "$NEW" = "$OLD" ]; then
    echo "plughost is already $NEW" >&2
    exit 1
fi
export NEW OLD

# The workspace's version and the exact versions its crates depend on each other at.
perl -pi -e 's/^version = "\Q$ENV{OLD}\E"$/version = "$ENV{NEW}"/;
    s/(path = "[^"]*", version = "=)\Q$ENV{OLD}\E"/$1$ENV{NEW}"/' Cargo.toml
cargo update --workspace --quiet
cargo update --workspace --quiet --manifest-path fuzz/Cargo.toml
(cd packages/plughost-remote-receiver && npm version "$NEW" --no-git-tag-version > /dev/null)

# Every other version these files name is plughost's: the tag in links, docs.rs's versions and the
# install lines.
perl -pi -e 's/(?<![\d.])\Q$ENV{OLD}\E(?!\.?\d)/$ENV{NEW}/g' \
    README.md crates/*/README.md packages/plughost-remote-receiver/README.md llms.txt

# Unreleased becomes the new version's section, with an empty Unreleased above it, and the links
# follow.
DATE=$(date +%F)
export DATE
perl -pi -e 's/^## \[Unreleased\]$/## [Unreleased]\n\n## [$ENV{NEW}] - $ENV{DATE}/;
    s{^\[Unreleased\]: (.*)/compare/v.*\.\.\.HEAD$}{[Unreleased]: $1/compare/v$ENV{NEW}...HEAD\n[$ENV{NEW}]: $1/releases/tag/v$ENV{NEW}}' \
    CHANGELOG.md

echo "plughost $OLD -> $NEW; check the changes with git diff"
