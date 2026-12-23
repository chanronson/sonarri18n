#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 [--tag <tag>]" >&2
  exit 2
}

tag=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --tag)
      [[ $# -ge 2 ]] || usage
      tag="$2"
      shift 2
      ;;
    --tag=*)
      tag="${1#--tag=}"
      shift
      ;;
    *)
      usage
      ;;
  esac
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ -z "$tag" ]]; then
  tag="${GITHUB_REF_NAME:-}"
fi
if [[ -z "$tag" ]]; then
  tag="$(git -C "$root" describe --tags --exact-match 2>/dev/null || true)"
fi
if [[ -z "$tag" ]]; then
  echo "check-version: no tag provided and no tag context found" >&2
  exit 2
fi

tag_version="${tag#v}"
# Local drill convenience: newer cargo pkgid prints "<name>@<version>".
if [[ "$tag" == vsonarri18n@* ]]; then
  tag_version="${tag#vsonarri18n@}"
fi

crate_version=""
if command -v cargo >/dev/null 2>&1; then
  crate_version="$(
    (cd "$root" && cargo metadata --no-deps --format-version 1 2>/dev/null) \
      | sed -n 's/.*"name":"sonarri18n","version":"\([^"]*\)".*/\1/p' \
      | head -n 1
  )" || true
fi

if [[ -z "$crate_version" ]]; then
  crate_version="$(
    awk '
      /^\[package\]/ { in_pkg = 1; next }
      /^\[/ { in_pkg = 0 }
      in_pkg && /^version[[:space:]]*=/ {
        line = $0
        sub(/^[^"]*"/, "", line)
        sub(/".*$/, "", line)
        print line
        exit
      }
    ' "$root/Cargo.toml"
  )"
fi

if [[ -z "$crate_version" ]]; then
  echo "check-version: could not determine Cargo package version" >&2
  exit 1
fi

if [[ "$tag_version" != "$crate_version" ]]; then
  echo "check-version: tag '$tag' (version '$tag_version') does not match Cargo version '$crate_version'" >&2
  exit 1
fi

echo "check-version: tag '$tag' matches Cargo version '$crate_version'"
