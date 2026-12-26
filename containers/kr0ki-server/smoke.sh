#!/usr/bin/env bash
# Start a kr0ki-server image as locked down as it can run, with no Kroki behind it, and draw one diagram of each native
# format. ENGINE is podman (default) or docker.
# output: "ok: <image>", or the failed step and the container log
set -euo pipefail
image="${1:?usage: smoke.sh <image>}"
engine="${ENGINE:-podman}"
id=$("$engine" run -d --read-only --tmpfs /tmp --cap-drop=ALL --security-opt no-new-privileges -p 127.0.0.1::8787 "$image")
finish() {
  local status=$?
  [ "$status" -eq 0 ] || "$engine" logs "$id" >&2
  "$engine" rm -f "$id" >/dev/null
}
trap finish EXIT
url="http://$("$engine" port "$id" 8787/tcp | head -n1)"

curl -fsS --retry 30 --retry-delay 1 --retry-all-errors -o /dev/null "$url/health"
draw() { # <format> <svg|png> <what the answer must contain> ; source on stdin
  curl -fsS --data-binary @- "$url/render/$1?output=$2" | grep -aq "$3" || { echo "failed: $1 as $2" >&2; exit 1; }
}
draw d2 svg '<svg' <<< 'a -> b'
draw d2 png PNG <<< 'a -> b'
draw graphviz svg '<svg' <<< 'digraph { a -> b }'
# Without fonts a PNG still comes out, only with no text in it.
png() { curl -fsS --data-binary "digraph { a [fixedsize=true, width=2, label=\"$1\"] }" "$url/render/graphviz?output=png" | sha256sum; }
text=$(png kr0ki) blank=$(png ' ')
[ "$text" != "$blank" ] || { echo "failed: no text in a graphviz png" >&2; exit 1; }

page=$(curl -fsS "$url/playbook/")
assets=$(grep -oE 'assets/[^"]+\.(js|css)' <<< "$page") || { echo "failed: the playbook page names no assets" >&2; exit 1; }
for asset in $assets; do curl -fsS -o /dev/null "$url/playbook/$asset"; done

for file in kr0ki/LICENSE kr0ki/NOTICE d2/LICENSE.txt d2/THIRD_PARTY_NOTICES.txt graphviz/COPYING alpine/EPL-1.0.txt alpine/PACKAGES.txt; do
  "$engine" exec "$id" test -s "/usr/share/licenses/$file" || { echo "failed: licence $file is missing" >&2; exit 1; }
done
echo "ok: $image"
