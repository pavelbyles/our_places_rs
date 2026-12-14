#!/usr/bin/env bash
# Derives a GCS-safe bucket suffix from an already-sanitized branch slug.
# GCS forbids bucket names containing "google" or close misspellings ("goog", "g00gle", etc.).
set -euo pipefail

slug="${1:-}"
if [[ -z "$slug" ]]; then
  echo "usage: $0 <safe-branch-slug>" >&2
  exit 1
fi

# Replace restricted "goog"/"google" (and 0/1/3 leetspeak variants) with "gl".
# "gl" contains no o/0 so replacement cannot introduce a new restricted substring
# and never increases length.
bucket_slug=$(printf '%s\n' "$slug" \
  | sed -E 's/g[o0]{2,}g([l1][e3]?)?/gl/g; s/-+/-/g; s/^-//; s/-$//' \
  | cut -c 1-35 \
  | sed 's/-$//')

if [[ -z "$bucket_slug" ]]; then
  echo "error: derived empty GCS bucket suffix from '$slug'" >&2
  exit 1
fi

printf '%s\n' "$bucket_slug"
