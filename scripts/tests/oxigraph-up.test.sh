#!/usr/bin/env bash
set -euo pipefail
SCRIPT="$(cd "$(dirname "$0")/.." && pwd)/oxigraph-up.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
PASS=0; FAIL=0
ok() { PASS=$((PASS+1)); echo "PASS $1"; }
no() { FAIL=$((FAIL+1)); echo "FAIL $1"; }
cat > "$TMP/podman" <<EOS
#!/usr/bin/env bash
echo "\$@" >> "$TMP/calls"
if [ "\${1:-}" = "ps" ] && [ -f "$TMP/ps_out" ]; then cat "$TMP/ps_out"; fi
exit 0
EOS
printf '#!/usr/bin/env bash\necho "true"\nexit 0\n' > "$TMP/curl"
chmod +x "$TMP/podman" "$TMP/curl"
export PATH="$TMP:$PATH"
[ "$(command -v podman)" = "$TMP/podman" ] || { echo "ABORT: real podman on PATH" >&2; exit 3; }

# T1: up writes exactly one podman run line with the correct flags
rm -f "$TMP/calls" "$TMP/ps_out"
bash "$SCRIPT" up >/dev/null
run_line=$(grep 'run ' "$TMP/calls" | head -1)
if [[ "$run_line" == *' -d '* ]] && \
   [[ "$run_line" == *'--name kr0ki-oxigraph'* ]] && \
   [[ "$run_line" == *'--memory=2g'* ]] && \
   [[ "$run_line" == *'--memory-swap=2g'* ]] && \
   [[ "$run_line" == *'--read-only'* ]] && \
   [[ "$run_line" == *'--cap-drop=ALL'* ]] && \
   [[ "$run_line" == *'--security-opt no-new-privileges'* ]] && \
   [[ "$run_line" == *'--tmpfs /tmp'* ]] && \
   [[ "$run_line" == *'-v kr0ki-oxigraph-data:/data:U'* ]] && \
   [[ "$run_line" == *'-p 127.0.0.1:7878:7878'* ]] && \
   [[ "$run_line" == *'@sha256:7532c1f9aa5f28c0dc6a4243198f7f6144017fab7429bf6c164a89fec9411767'* ]] && \
   [[ "$run_line" == *' serve --location /data --bind 0.0.0.0:7878'* ]] && \
   [[ "$run_line" != *':latest'* ]]; then
  ok "up run line correct"
else
  no "up run line correct"
fi

# T2: rm before run
rm -f "$TMP/calls" "$TMP/ps_out"
bash "$SCRIPT" up >/dev/null
rm_line=$(grep -n '^rm ' "$TMP/calls" | head -1 | cut -d: -f1)
run_line_no=$(grep -n '^run ' "$TMP/calls" | head -1 | cut -d: -f1)
if [ -n "$rm_line" ] && [ -n "$run_line_no" ] && [ "$rm_line" -lt "$run_line_no" ]; then
  ok "rm before run"
else
  no "rm before run"
fi

# T3: down
rm -f "$TMP/calls" "$TMP/ps_out"
out=$(bash "$SCRIPT" down)
if grep -q '^rm ' "$TMP/calls" && [[ "$out" == *"Oxigraph down"* ]]; then
  ok "down"
else
  no "down"
fi

# T4: status
rm -f "$TMP/calls" "$TMP/ps_out"
set +e
out=$(bash "$SCRIPT" status); rc=$?
set -e
if [ "$rc" -eq 1 ] && [[ "$out" == "down" ]]; then
  ok "status down"
else
  no "status down"
fi
rm -f "$TMP/calls"
echo "kr0ki-oxigraph" > "$TMP/ps_out"
out=$(bash "$SCRIPT" status)
if [[ "$out" == up\ * ]] && [[ "$out" == *"@sha256:"* ]]; then
  ok "status up"
else
  no "status up"
fi

# T5: unknown arg
rm -f "$TMP/calls" "$TMP/ps_out"
set +e
out=$(bash "$SCRIPT" bogus 2>&1); rc=$?
set -e
if [ "$rc" -eq 2 ] && [ ! -f "$TMP/calls" ]; then
  ok "unknown arg exits 2"
else
  no "unknown arg exits 2"
fi

# T6: env overrides
rm -f "$TMP/calls" "$TMP/ps_out"
out=$(KR0KI_OXIGRAPH_PORT=7999 KR0KI_OXIGRAPH_MEMORY=512m bash "$SCRIPT" up)
run_line=$(grep 'run ' "$TMP/calls" | head -1)
if [[ "$run_line" == *'-p 127.0.0.1:7999:7878'* ]] && [[ "$run_line" == *'--memory=512m --memory-swap=512m'* ]]; then
  ok "env overrides"
else
  no "env overrides"
fi

# T8: a server that never answers makes `up` fail with exit 1 (the wait loop is real)
rm -f "$TMP/calls" "$TMP/ps_out"
printf '#!/usr/bin/env bash\nexit 22\n' > "$TMP/curl"
set +e
err=$(KR0KI_OXIGRAPH_WAIT_S=1 bash "$SCRIPT" up 2>&1 >/dev/null)
rc=$?
set -e
printf '#!/usr/bin/env bash\necho "true"\nexit 0\n' > "$TMP/curl"
if [ "$rc" -eq 1 ] && [[ "$err" == *"did not come up"* ]]; then ok "up times out with exit 1"; else no "up timeout rc=$rc err=$err"; fi

# T9: `up` prints exactly one line, the expected banner
rm -f "$TMP/calls" "$TMP/ps_out"
out=$(bash "$SCRIPT" up)
if [ "$(echo "$out" | wc -l)" -eq 1 ] && [[ "$out" == "Oxigraph up: http://127.0.0.1:7878" ]]; then
  ok "up prints single banner line"
else
  no "up prints single banner line (got: $out)"
fi

echo "---"
echo "PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
