#!/usr/bin/env bash
# End-to-end test of RustPlug's KISS-over-TCP bridge with Direwolf standing in for the radio's KISS TNC:
#
#   kissutil (TCP client) <-> kiss_bridge example <-> pseudo-terminal <-> direwolf -p (TNC, audio on stdin)
#
# Client->radio: a frame typed into kissutil must be "transmitted" by direwolf ([0L] line in its log).
# Radio->client: a packet generated as audio by gen_packets, decoded by direwolf, must reach kissutil.
#
# Needs: direwolf (with kissutil, gen_packets). Run from the repository root on Linux/WSL.
set -euo pipefail

ROOT=$(pwd)
D=$(mktemp -d)
PORT=${PORT:-8011}
trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$D"' EXIT

cargo build -q -p rustplug-link-io --example kiss_bridge --offline
cd "$D"
cat > dw.conf <<EOF
ADEVICE stdin null
ARATE 44100
CHANNEL 0
MYCALL N0CALL
MODEM 1200
KISSPORT 0
AGWPORT 0
EOF
echo "W1XYZ>APRS,WIDE1-1:>radio-side packet decoded by direwolf" > rx.txt
gen_packets -r 44100 -o rx.wav rx.txt >/dev/null 2>&1

mkfifo audio kin
direwolf -c dw.conf -p -t 0 < audio > dw.log 2>&1 &
exec 3>audio
for _ in $(seq 50); do [ -e /tmp/kisstnc ] && break; sleep 0.1; done

"$ROOT/target/debug/examples/kiss_bridge" /tmp/kisstnc "127.0.0.1:$PORT" 12 > bridge.log 2>&1 &
for _ in $(seq 50); do grep -q listening bridge.log && break; sleep 0.1; done

kissutil -h 127.0.0.1 -p "$PORT" < kin > kissutil.log 2>&1 &
exec 4>kin
sleep 1
echo "W1ABC>APRS:>hello from kissutil via rustplug" >&4
sleep 1.5
tail -c +45 rx.wav >&3       # the WAV's samples, as direwolf reads raw audio on stdin
head -c 88200 /dev/zero >&3  # 1 s of silence to flush the decoder
sleep 3

ok=0
if grep -q "^\[0L\] W1ABC>APRS:>hello from kissutil via rustplug" dw.log; then
  echo "PASS client -> bridge -> TNC"
else
  echo "FAIL client -> bridge -> TNC"; ok=1
fi
if grep -q "W1XYZ>APRS,WIDE1-1:>radio-side packet decoded by direwolf" kissutil.log; then
  echo "PASS TNC -> bridge -> client"
else
  echo "FAIL TNC -> bridge -> client"; ok=1
fi
[ $ok -eq 0 ] || { echo "--- direwolf"; cat dw.log; echo "--- kissutil"; cat kissutil.log; echo "--- bridge"; cat bridge.log; }
exit $ok
