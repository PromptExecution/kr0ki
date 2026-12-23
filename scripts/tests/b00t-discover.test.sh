#!/usr/bin/env bash
set -euo pipefail

PASS=0; FAIL=0
ok() { echo "PASS $1"; PASS=$((PASS+1)); }
no() { echo "FAIL $1"; FAIL=$((FAIL+1)); }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

STUB_DIR=$(mktemp -d)
trap 'rm -rf "$TMP" "$STUB_DIR"' EXIT

cat > "$STUB_DIR/b00t" <<'EOF'
#!/usr/bin/env bash
SELF_DIR=$(cd "$(dirname "$0")" && pwd)
touch "$SELF_DIR/called"
if [ -f "$SELF_DIR/lines" ]; then
  n=$(cat "$SELF_DIR/lines")
  for ((i=0;i<n;i++)); do echo "line-$i"; done
elif [ -f "$SELF_DIR/sleep" ]; then
  sleep "$(cat "$SELF_DIR/sleep")"
elif [ -f "$SELF_DIR/dumpenv" ]; then
  env | sort | while read -r l; do echo "ENV: $l"; done
else
  for a in "$@"; do echo "ARG: $a"; done
fi
EOF
chmod +x "$STUB_DIR/b00t"
export B00T_BIN="$STUB_DIR/b00t"

SCRIPT=scripts/b00t-discover.sh
DELEGATE=scripts/delegate-qwen38.sh

cleanup_stub() {
  rm -f "$STUB_DIR/lines" "$STUB_DIR/sleep" "$STUB_DIR/dumpenv" "$STUB_DIR/called"
}

# 1a. whoami
cleanup_stub
out=$("$SCRIPT" whoami)
[ "$out" = "ARG: whoami" ] && ok "whoami argv" || no "whoami argv: $out"

# 1b. capabilities
cleanup_stub
out=$("$SCRIPT" capabilities)
[ "$out" = "ARG: capabilities" ] && ok "capabilities argv" || no "capabilities argv: $out"

# 1c. learn rust
cleanup_stub
out=$("$SCRIPT" learn rust)
[ "$out" = "ARG: learn
ARG: rust" ] && ok "learn rust argv" || no "learn rust argv: $out"

# 1d. hive-status
cleanup_stub
out=$("$SCRIPT" hive-status)
[ "$out" = "ARG: hive
ARG: status" ] && ok "hive-status argv" || no "hive-status argv: $out"

# 1e. hive-list
cleanup_stub
out=$("$SCRIPT" hive-list)
[ "$out" = "ARG: hive
ARG: list" ] && ok "hive-list argv" || no "hive-list argv: $out"

# 1f. ontology sparql
cleanup_stub
out=$("$SCRIPT" ontology sparql --subject x --predicate all)
expected="ARG: ontology
ARG: sparql
ARG: --subject
ARG: x
ARG: --predicate
ARG: all"
[ "$out" = "$expected" ] && ok "ontology sparql argv" || no "ontology sparql argv: $out"

# 2. task add exits 2, stub not called
cleanup_stub
if "$SCRIPT" task add x 2>/dev/null; then
  no "task add should exit 2"
else
  rc=$?
  if [ $rc -eq 2 ] && [ ! -f "$STUB_DIR/called" ]; then
    ok "task add exits 2, stub not called"
  else
    no "task add rc=$rc called=$([ -f "$STUB_DIR/called" ] && echo yes || echo no)"
  fi
fi

# 3a. ontology update exits 2
cleanup_stub
if "$SCRIPT" ontology update 2>/dev/null; then
  no "ontology update should exit 2"
else
  rc=$?
  if [ $rc -eq 2 ]; then ok "ontology update exits 2"; else no "ontology update rc=$rc"; fi
fi

# 3b. ontology sparql exits 0
cleanup_stub
if "$SCRIPT" ontology sparql --subject x --predicate all >/dev/null 2>&1; then
  ok "ontology sparql exits 0"
else
  no "ontology sparql should exit 0"
fi

# 4. output ceiling
cleanup_stub
echo "250" > "$STUB_DIR/lines"
out=$("$SCRIPT" whoami)
rm -f "$STUB_DIR/lines"
if echo "$out" | grep -q '^OUTPUT-POINTER '; then
  path=$(echo "$out" | sed 's/OUTPUT-POINTER //; s/ lines=[0-9]*$//')
  n=$(wc -l < "$path")
  if [ "$n" = "250" ]; then ok "output ceiling pointer + 250 lines"; else no "pointer file has $n lines"; fi
else
  no "output ceiling: no pointer, got: $out"
fi

# 4b. distinct pointer files per process
cleanup_stub
echo "250" > "$STUB_DIR/lines"
out1=$("$SCRIPT" whoami)
out2=$("$SCRIPT" whoami)
rm -f "$STUB_DIR/lines"
p1=$(echo "$out1" | sed 's/OUTPUT-POINTER //; s/ lines=[0-9]*$//')
p2=$(echo "$out2" | sed 's/OUTPUT-POINTER //; s/ lines=[0-9]*$//')
if [ "$p1" != "$p2" ] && [ -f "$p1" ] && [ -f "$p2" ]; then
  ok "two same-second calls give distinct pointer files"
else
  no "distinct pointer files: p1=$p1 p2=$p2"
fi

# 4c. symlinked output dir is refused
mkdir -p "$TMP/xdg" "$TMP/elsewhere"
ln -s "$TMP/elsewhere" "$TMP/xdg/kr0ki-discover"
echo "250" > "$STUB_DIR/lines"
set +e
XDG_RUNTIME_DIR="$TMP/xdg" "$SCRIPT" whoami >/dev/null 2>&1
rc=$?
set -e
rm -f "$STUB_DIR/lines"
if [ $rc -eq 1 ] && [ -z "$(ls -A "$TMP/elsewhere" 2>/dev/null)" ]; then
  ok "symlinked output dir is refused"
else
  no "symlinked dir: rc=$rc"
fi
rm -f "$TMP/xdg/kr0ki-discover"

# 5. caller env isolation
cleanup_stub
touch "$STUB_DIR/dumpenv"
out=$(GH_TOKEN=secret "$SCRIPT" whoami)
rm -f "$STUB_DIR/dumpenv"
if echo "$out" | grep -q "GH_TOKEN"; then
  no "env isolation: GH_TOKEN leaked"
else
  ok "env isolation: no GH_TOKEN"
fi

# 6. timeout
cleanup_stub
echo "5" > "$STUB_DIR/sleep"
set +e
B00T_DISCOVER_TIMEOUT=1 "$SCRIPT" whoami >/dev/null 2>&1
rc=$?
set -e
rm -f "$STUB_DIR/sleep"
if [ $rc -eq 124 ]; then ok "timeout exits 124"; else no "timeout rc=$rc"; fi

# 7. dry-run hive context
cleanup_stub
out=$(DELEGATE_DRY_RUN=1 B00T_BIN="$STUB_DIR/b00t" "$DELEGATE" --hive whoami "PROMPT TEXT" 2>/dev/null)
if echo "$out" | grep -q '=== HIVE CONTEXT' && echo "$out" | grep -q '\$ b00t whoami' && echo "$out" | grep -q '=== END HIVE CONTEXT ==='; then
  hc=$(echo "$out" | grep -n '=== HIVE CONTEXT' | head -1 | cut -d: -f1)
  pt=$(echo "$out" | grep -n 'PROMPT TEXT' | head -1 | cut -d: -f1)
  if [ "$hc" -lt "$pt" ]; then
    ok "dry-run hive context ordering"
  else
    no "dry-run: HIVE CONTEXT not before PROMPT TEXT"
  fi
else
  no "dry-run: missing hive context markers"
fi

echo "---"
echo "PASS=$PASS FAIL=$FAIL"
[ $FAIL -eq 0 ] || exit 1
