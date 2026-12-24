#!/usr/bin/env bash
# Read-only discovery of hive configuration from the b00t CLI.
# Output is safe to inject verbatim into a pi errand prompt.
set -euo pipefail

bin="${B00T_BIN:-b00t}"
verb="${1:-}"
shift || true

case "$verb" in
  whoami)          args=(whoami) ;;
  capabilities)    args=(capabilities) ;;
  learn)           args=(learn "$@") ;;
  hive-status)     args=(hive status) ;;
  hive-list)       args=(hive list) ;;
  ontology)
    sub="${1:-}"
    shift || true
    case "$sub" in
      sparql|query|find-agent) args=(ontology "$sub" "$@") ;;
      *) echo "discovery: ontology $sub not allowed (read-only verbs: sparql, query, find-agent)" >&2; exit 2 ;;
    esac
    ;;
  *)
    echo "discovery: unknown verb '$verb' (allowed: whoami, capabilities, learn, ontology, hive-status, hive-list)" >&2
    exit 2
    ;;
esac

raw=$(env -i PATH="$PATH" HOME="$HOME" timeout "${B00T_DISCOVER_TIMEOUT:-30}" "$bin" "${args[@]}" </dev/null)
lines=$(echo "$raw" | wc -l)

if [ "$lines" -gt 200 ]; then
  ts=$(date -u +%Y%m%dT%H%M%SZ)
  dir="${XDG_RUNTIME_DIR:-/tmp}/kr0ki-discover"
  if [ -L "$dir" ]; then echo "discovery: refusing symlinked output dir $dir" >&2; exit 1; fi
  (umask 077; mkdir -p -m 700 "$dir")
  path="$dir/$ts-$verb-$$.txt"
  (umask 077; printf '%s\n' "$raw" > "$path")
  echo "OUTPUT-POINTER $path lines=$lines"
else
  echo "$raw"
fi
