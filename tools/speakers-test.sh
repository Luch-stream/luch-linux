#!/bin/bash
# TVs and speakers as sound outputs (docs/speakers.md), end to end on a computer with PipeWire: a luchd of its own
# (its own config and D-Bus session, the desktop's luchd left alone) and a luch-recv on this computer as the receiver,
# playing into nothing and writing what it plays to a WAV. Nothing is heard and no TV is played to.
#
#   tools/speakers-test.sh [luchd] [luchctl] [luch-recv]
set -u
LUCHD=${1:-target/release/luchd}
LUCHCTL=${2:-target/release/luchctl}
RECV=${3:-target/release/luch-recv}
DIR=$(mktemp -d /tmp/luch-speakers.XXXXXX)
fail() { echo "FAIL: $*"; echo "--- luchd"; tail -40 "$DIR/luchd.log"; echo "--- luch-recv"; tail -20 "$DIR/recv.log"; exit 1; }
cleanup() { rm -rf "$DIR/home" "$DIR/sender"; }
trap cleanup EXIT

# Each its own config: one that shares the receiver's would take it for its own receiver.
mkdir -p "$DIR/home/.config" "$DIR/sender/.config"
DEFAULT=$(pactl get-default-sink)

export LUCHD LUCHCTL RECV DIR DEFAULT
# Both in a D-Bus session of their own: the receiver's pairing code goes to its log, not the desktop's notifications.
dbus-run-session -- bash -c '
set -u
fail() { echo "FAIL: $*"; echo "--- luchd"; tail -60 "$DIR/luchd.log"; echo "--- luch-recv"; tail -20 "$DIR/recv.log"; exit 1; }
LUCH_RECV_AUDIO_SINK="fakesink sync=true" LUCH_RECV_AUDIO_TAP="$DIR/recv.wav" HOME="$DIR/home" \
    XDG_CONFIG_HOME="$DIR/home/.config" "$RECV" --no-announce --name "Speaker test" >"$DIR/recv.log" 2>&1 &
RPID=$!
XDG_CONFIG_HOME="$DIR/sender/.config" "$LUCHD" >"$DIR/luchd.log" 2>&1 &
LPID=$!
trap "kill $LPID $RPID 2>/dev/null" EXIT
for _ in $(seq 50); do grep -q "on port" "$DIR/recv.log" && break; sleep 0.2; done
PORT=$(sed -nE "s/.* on port ([0-9]+),.*/\1/p" "$DIR/recv.log" | head -1)
[ -n "$PORT" ] || fail "luch-recv did not start"
for _ in $(seq 50); do "$LUCHCTL" speakers >/dev/null 2>&1 && break; sleep 0.2; done
"$LUCHCTL" add "luch://connect?host=127.0.0.1&port=$PORT" >"$DIR/add.log" 2>&1 || fail "add: $(cat $DIR/add.log)"
RID=$(sed -nE "s/.*Speaker test id=([0-9a-f-]+) .*/\1/p" "$DIR/recv.log" | head -1)
# Paired as a person would: the code it shows typed in.
"$LUCHCTL" connect "$RID" >/dev/null 2>&1
for _ in $(seq 40); do grep -q "type the code" "$DIR/recv.log" && break; sleep 0.25; done
CODE=$(sed -nE "s/.*type the code ([0-9]{3}) ([0-9]{3}) .*/\1\2/p" "$DIR/recv.log" | tail -1)
[ -n "$CODE" ] || fail "no pairing code"
"$LUCHCTL" pair "$RID" "$CODE" >"$DIR/pair.log" 2>&1 || fail "pair: $(cat $DIR/pair.log)"
echo "paired"
"$LUCHCTL" speakers on || fail "speakers on"
SINK=
for _ in $(seq 60); do
    SINK=$("$LUCHCTL" speakers | sed -nE "s/^  Speaker test  (luch_spk_[a-z0-9_]+) .*/\1/p")
    [ -n "$SINK" ] && pactl list short sinks | grep -q "	$SINK	" && break
    SINK=; sleep 0.5
done
[ -n "$SINK" ] || fail "no output for the receiver: $("$LUCHCTL" speakers)"
echo "output: $SINK"
pactl list sinks | sed -n "/Name: $SINK/,/Formats/p" | grep -E "Description|icon_name|form_factor"
# A tone into the output, as a program would play.
timeout 12 gst-launch-1.0 -q audiotestsrc freq=997 volume=0.25 is-live=true ! audio/x-raw,rate=48000,channels=2 \
    ! pulsesink device="$SINK" >/dev/null 2>&1 &
TPID=$!
PLAYED=
for _ in $(seq 40); do
    "$LUCHCTL" speakers | grep -q "Speaker test .* playing" && PLAYED=1 && break
    sleep 0.25
done
[ -n "$PLAYED" ] || fail "no show while the tone played: $("$LUCHCTL" speakers)"
echo "show: playing"
[ "$(pactl get-default-sink)" = "$DEFAULT" ] || fail "the default output changed to $(pactl get-default-sink)"
wait $TPID
echo "tone stopped, waiting for the quiet"
STOPPED=
for _ in $(seq 50); do
    "$LUCHCTL" speakers | grep -q "Speaker test  $SINK  idle" && STOPPED=1 && break
    sleep 0.5
done
[ -n "$STOPPED" ] || fail "the show did not stop after the quiet: $("$LUCHCTL" speakers)"
echo "show: stopped after the quiet"
"$LUCHCTL" speakers off
for _ in $(seq 20); do pactl list short sinks | grep -q "	$SINK	" || break; sleep 0.25; done
pactl list short sinks | grep -q "	$SINK	" && fail "the output stayed after off"
echo "output: gone when off"
[ "$(pactl get-default-sink)" = "$DEFAULT" ] || fail "the default output is $(pactl get-default-sink)"
' || exit 1

# What the receiver played: the tone, not silence.
python3 -I - "$DIR/recv.wav" <<'PY' || fail "the receiver played no tone"
import sys, wave, struct, math
w = wave.open(sys.argv[1])
n = w.getnframes(); ch = w.getnchannels(); data = w.readframes(n)
s = struct.unpack("<%dh" % (len(data) // 2), data)
peak = max((abs(x) for x in s), default=0)
loud = sum(1 for i in range(0, len(s), ch * 4800) if max((abs(x) for x in s[i:i + ch * 4800]), default=0) > 2000)
print("receiver played %.1f s, peak %d, %d loud tenths" % (len(s) / ch / w.getframerate(), peak, loud))
sys.exit(0 if loud >= 20 else 1)
PY
echo "PASS"
