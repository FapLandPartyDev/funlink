#!/usr/bin/env bash
# SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
# Runs build/funlink-peer against the TypeScript hub (../typescript, built with `npm run build`)
# on each transport, with the peer starting before the hub so that the hub's queries are what
# finds it. `--real` uses ports 37420 and 5353 and also asks avahi-browse for the TXT record.
set -euo pipefail
cd "$(dirname "$0")/../.."
peer=build/funlink-peer
log=build/interop
mkdir -p "$log"
real=${1:-}
failures=0

check() { # file pattern description
  if grep -q -- "$2" "$1"; then echo "ok   $3"; else echo "FAIL $3"; failures=$((failures + 1)); fi
}

scenario() { # name transports lanPort mdnsPort
  local name=$1 transports=$2 lan=$3 mdns=$4
  "$peer" --transports "$transports" --lan-port "${lan:-37420}" --mdns-port "${mdns:-5353}" --seconds 12 \
    > "$log/$name-peer.log" 2>&1 &
  local pid=$!
  sleep 2.5 # past the peer's own announces: the hub has to query
  node test/interop/hub.mjs "${lan:-0}" "${mdns:-0}" 12 > "$log/$name-hub.log" 2>&1 &
  local hub=$!
  if [ -n "$real" ] && [ "$transports" != beacon ]; then
    sleep 2
    avahi-browse -rpt _funlink._udp > "$log/$name-avahi.log" 2>&1 || true
  fi
  wait "$pid"
  wait "$hub" || true
  check "$log/$name-hub.log" '"event":"found","id":"c-peer-test"' "$name: hub finds the C peer"
  check "$log/$name-hub.log" '"endpoint":"udp://127.0.0.1:8000","features":\["linear","vibrate"\]' "$name: services and features"
  check "$log/$name-hub.log" '"event":"lost","reason":"bye"' "$name: bye or goodbye removes it"
  if [ "$transports" != mdns ]; then
    check "$log/$name-peer.log" 'state=connected' "$name: peer reads the hub status"
    check "$log/$name-hub.log" '"ext":{"org.example.test":{"c":true}}' "$name: ext over the beacon"
  fi
  if [ -f "$log/$name-avahi.log" ]; then
    check "$log/$name-avahi.log" '"p0=tcode-udp udp://0.0.0.0:8000"' "$name: avahi resolves the TXT record"
    check "$log/$name-avahi.log" '"v=1"' "$name: avahi sees v=1"
  fi
}

if [ -n "$real" ]; then
  scenario real-all all "" ""
else
  base=$((40000 + RANDOM % 20000))
  scenario beacon beacon $base $((base + 1))
  scenario mdns mdns $((base + 2)) $((base + 3))
  scenario all all $((base + 4)) $((base + 5))
fi
echo "$failures failures"
exit $((failures > 0))
