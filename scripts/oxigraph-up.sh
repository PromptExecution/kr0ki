#!/usr/bin/env bash
# Oxigraph SPARQL server, loopback-only, pinned by digest, hardened.
set -euo pipefail
OXIGRAPH_IMAGE="ghcr.io/oxigraph/oxigraph@sha256:7532c1f9aa5f28c0dc6a4243198f7f6144017fab7429bf6c164a89fec9411767"
NAME="kr0ki-oxigraph"
PORT="${KR0KI_OXIGRAPH_PORT:-7878}"
MEM="${KR0KI_OXIGRAPH_MEMORY:-2g}"
WAIT="${KR0KI_OXIGRAPH_WAIT_S:-60}"

case "${1:-up}" in
  up)
    podman rm -f "$NAME" >/dev/null 2>&1 || true
    podman run -d --name "$NAME" --memory="$MEM" --memory-swap="$MEM" --read-only --cap-drop=ALL \
      --security-opt no-new-privileges --tmpfs /tmp -v kr0ki-oxigraph-data:/data:U \
      -p "127.0.0.1:$PORT:7878" "$OXIGRAPH_IMAGE" serve --location /data --bind 0.0.0.0:7878 >/dev/null
    for _ in $(seq 1 "$WAIT"); do
      curl -fsS -m3 -X POST -H 'Content-Type: application/sparql-query' --data 'ASK {}' \
        "http://127.0.0.1:$PORT/query" >/dev/null 2>&1 && { echo "Oxigraph up: http://127.0.0.1:$PORT"; exit 0; }
      sleep 1
    done
    echo "Oxigraph did not come up; logs: podman logs $NAME" >&2
    exit 1
    ;;
  down)
    podman rm -f "$NAME" >/dev/null 2>&1 || true
    echo "Oxigraph down"
    ;;
  status)
    if [ -z "$(podman ps --filter "name=^${NAME}\$" --format '{{.Names}}')" ]; then
      echo "down"
      exit 1
    fi
    echo "up $OXIGRAPH_IMAGE"
    ;;
  *)
    echo "usage: $0 {up|down|status}" >&2
    exit 2
    ;;
esac
