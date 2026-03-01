#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
# Runs the Godot peer against the TypeScript hub (../typescript, built with `npm run build`):
# over loopback HTTP, over the beacon alone (with the peer starting first, so that the hub's
# query is what finds it), and over both at once. Needs `godot` (4.2 or later) and `node`.
set -euo pipefail
cd "$(dirname "$0")/../.."
log=build/interop
mkdir -p "$log"
godot=${GODOT:-godot}
failures=0

check() { # file pattern description
  if grep -q -- "$2" "$1"; then echo "ok   $3"; else echo "FAIL $3"; failures=$((failures + 1)); fi
}

count() { # file pattern
  grep -c -- "$2" "$1" || true
}

scenario() { # name lan hubPort peerPort lanPort
  local name=$1 lan=$2 hub_port=$3 peer_port=$4 lan_port=$5
  FUNLINK_PORT=$peer_port FUNLINK_LAN_PORT=$lan_port \
    "$godot" --headless --path . --script res://test/interop/peer.gd -- "$lan" 13 "127.0.0.1:$lan_port" > "$log/$name-peer.log" 2>&1 &
  local peer=$!
  sleep 2.5
  FUNLINK_PORT=$hub_port node test/interop/hub.mjs "$([ "$lan" = 1 ] && echo "$lan_port" || echo 0)" 16 \
    > "$log/$name-hub.log" 2>&1 &
  local hub=$!
  wait "$peer"
  wait "$hub" || true
  check "$log/$name-hub.log" '"event":"found","id":"godot-peer-test"' "$name: hub finds the Godot peer"
  check "$log/$name-hub.log" '"endpoint":"ws://127.0.0.1:8080/ofs","features":\["seek","speed"\]' "$name: services and features"
  check "$log/$name-hub.log" '"ext":{"org.example.test":{"godot":true}}' "$name: ext"
  check "$log/$name-hub.log" '"event":"lost","reason":"bye"' "$name: bye removes it"
  check "$log/$name-peer.log" '"state":"connected"' "$name: peer reads the hub's answer"
  # Over both transports the hub keeps the loopback entry and drops the local network one.
  if [ "$name" = both ]; then
    if awk '/"event":"found"/ { if (/"address"/) { if (local) bad = 1 } else local = 1 } END { exit !(local && !bad) }' "$log/$name-hub.log"; then
      echo "ok   $name: the loopback entry wins"
    else
      echo "FAIL $name: the loopback entry wins"; failures=$((failures + 1))
    fi
  elif [ "$(count "$log/$name-hub.log" '"event":"found"')" = 1 ]; then
    echo "ok   $name: one entry only"
  else
    echo "FAIL $name: one entry only"; failures=$((failures + 1))
  fi
  if grep -q -E "SCRIPT ERROR|^ERROR" "$log/$name-peer.log"; then
    echo "FAIL $name: Godot reports errors"; failures=$((failures + 1))
  fi
}

base=$((40000 + RANDOM % 20000))
scenario local 0 $base $base $((base + 2))
scenario lan 1 $((base + 4)) $((base + 5)) $((base + 6))
scenario both 1 $((base + 8)) $((base + 8)) $((base + 10))
echo "$failures failures"
exit $((failures > 0))
