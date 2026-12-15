#!/usr/bin/env bash
# Cuts a release: bumps [workspace.package].version in linux/Cargo.toml (patch
# by default), commits it, tags vX.Y.Z and pushes both, which starts the
# GitHub Actions release workflow.
#
#   ./bin/release.sh            0.1.0 -> 0.1.1
#   ./bin/release.sh --minor    0.1.0 -> 0.2.0
#   ./bin/release.sh --major    0.1.0 -> 1.0.0
#   ./bin/release.sh -n         show what would happen, change nothing
set -euo pipefail
cd "$(dirname "$0")/.."

bump=patch
dry=0
for arg in "$@"; do
    case "$arg" in
        --major) bump=major ;;
        --minor) bump=minor ;;
        --patch) bump=patch ;;
        -n | --dry-run) dry=1 ;;
        -h | --help) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

cfg=linux/Cargo.toml
current=$(awk '
    /^\[workspace\.package\]/ { in_sec=1; next }
    /^\[/ { in_sec=0 }
    in_sec && /^version[[:space:]]*=/ {
        gsub(/.*=[[:space:]]*"|".*/, "", $0)
        print $0
        exit
    }
' "$cfg")

if [[ ! "$current" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "no X.Y.Z [workspace.package].version in $cfg (got: '$current')" >&2
    exit 1
fi

IFS=. read -r major minor patch <<<"$current"
case "$bump" in
    major) major=$((major + 1)); minor=0; patch=0 ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    patch) patch=$((patch + 1)) ;;
esac
next="$major.$minor.$patch"
tag="v$next"

branch=$(git symbolic-ref --short HEAD)
echo "$current -> $next ($tag, from $branch)"
[ "$dry" = 1 ] && exit 0

git fetch --quiet --tags origin
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    echo "tag $tag already exists" >&2
    exit 1
fi
if [ -n "$(git rev-list "HEAD..origin/$branch" 2>/dev/null)" ]; then
    echo "origin/$branch has commits you don't: pull first" >&2
    exit 1
fi

tmp=$(mktemp)
awk -v next_ver="$next" '
    /^\[workspace\.package\]/ { in_sec=1; print; next }
    /^\[/ { in_sec=0; print; next }
    in_sec && !done && /^version[[:space:]]*=/ {
        sub(/"[^"]*"/, "\"" next_ver "\"")
        done=1
    }
    { print }
' "$cfg" >"$tmp"
mv "$tmp" "$cfg"

# Only the version file goes in; other uncommitted work stays out of the release commit
git commit --quiet -o "$cfg" -m "Release $tag"
git tag -a "$tag" -m "$tag"
git push --atomic origin "$branch" "refs/tags/$tag"
echo "pushed $tag"
