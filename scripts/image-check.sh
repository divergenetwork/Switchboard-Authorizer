#!/bin/sh
# The image itself, tried: built, started with the memory its document
# asks for beside a Postgres where the proxy's would be, and every tool
# of it called over MCP. Ends with the most memory the tool took.
#
#     sh scripts/image-check.sh
#
# `PODMAN` names the podman to use, as for `scripts/linux-check.sh`. The
# image is built as `localhost/switchboard-check-image`, and not released.
set -eu

podman=${PODMAN:-podman}
root=$(cd "$(dirname "$0")/.." && pwd)
if command -v cygpath > /dev/null 2>&1; then
    root=$(cygpath -w "$root")
    export MSYS_NO_PATHCONV=1
fi

# `BUILT=1` tries the image as it was built last.
[ -n "${BUILT:-}" ] || $podman build --quiet --tag localhost/switchboard-check-image --file "$root/Containerfile" "$root" > /dev/null
$podman build --quiet --tag switchboard-check --file "$root/scripts/check.Containerfile" "$root/scripts" > /dev/null

# The tool first: it is on the other's network.
trap 'for one in tool postgres; do $podman rm --force --time 0 "switchboard-check-$one" > /dev/null 2>&1 || true; done' EXIT
$podman run --detach --name switchboard-check-postgres --volume "$root/scripts:/check:ro" switchboard-check sh -c '
    export PATH="/usr/libexec/postgresql18:$PATH"
    install -d -o postgres -g postgres /run/postgresql /data
    su postgres -c "initdb -N -D /data -U admin -A trust -E UTF8 --no-locale" > /dev/null
    echo "create database admin" | su postgres -c "postgres --single -c fsync=off -D /data postgres" > /dev/null
    python3 -B /check/image-check-relay.py &
    exec su postgres -c "postgres -D /data -c fsync=off -c listen_addresses=127.0.0.1"' > /dev/null
# The tool is not started until it answers, as with the proxy.
tries=0
until $podman exec switchboard-check-postgres /usr/libexec/postgresql18/pg_isready -q -h 127.0.0.1 -p 81; do
    tries=$((tries + 1))
    [ "$tries" -lt 30 ] || { $podman logs switchboard-check-postgres; exit 1; }
    sleep 1
done
memory=$(sed -n 's/.*"memory": \([0-9]*\).*/\1/p' "$root/.diverge/DIVERGE.md")
# And some more, since the scripts tried hold much.
memory=$((memory + 201326592))
$podman run --detach --name switchboard-check-tool --network container:switchboard-check-postgres --pids-limit 300 --memory "$memory" localhost/switchboard-check-image > /dev/null
$podman run --rm --network container:switchboard-check-postgres --volume "$root/scripts:/check:ro" switchboard-check python3 -B /check/image-check.py
echo "The most memory it took: $($podman exec switchboard-check-tool cat /sys/fs/cgroup/memory.peak) of $memory bytes; now $($podman exec switchboard-check-tool grep -E '^anon ' /sys/fs/cgroup/memory.stat)."
echo "What runs in it, with its memory in KiB:"
$podman exec switchboard-check-tool sh -c 'for one in /proc/[0-9]*; do [ "$one" = "/proc/$$" ] || echo "$(tr "\0" " " < "$one/cmdline" | cut -c1-60) $(grep -E "^Rss(Anon|File)" "$one/status" | tr -s "\n\t " " ")"; done' || true
echo "IMAGE CHECK OK"
