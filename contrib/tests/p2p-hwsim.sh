#!/bin/sh
# Wi-Fi Direct against the real stack, without a radio: mac80211_hwsim's simulated radios share one air, so the real
# NetworkManager and wpa_supplicant search for Miracast TVs that are wpa_supplicants of their own (as hostap's
# tests/hwsim does). What luchd builds on is checked here, not luchd (docs/wifi-direct.md, "Tested against the real
# stack"):
#
#   - NetworkManager's StartFind lists a sink that answers with its WFD IE (WfdIEs says "sink, available") and one
#     that answers without it ("possible screen": WfdIEs empty, the peer listed all the same), with PeerAdded;
#   - StartFind refuses an option it does not know, in the words luchd falls back on (NetworkManager MR !2489 adds
#     `wfd-ies` and `discovery-type`); StopFind;
#   - wpa_supplicant's own Find, a full search and a social one (DiscoveryType), and how long each took to hear both;
#   - a TV that keeps its own group (a Roku) seen passively: its DIRECT- beacon with the WFD IE in the scan dump,
#     which a user without root may read.
#
# Stock wpa_supplicant always puts its WFD IE in a probe response; a sink that leaves it out for sources without one
# (allowed by the Wi-Fi Display spec) is stood in for by one with wifi_display off.
#
# Root only, on a machine (or VM) whose kernel has mac80211_hwsim and where losing NetworkManager's Wi-Fi for a minute
# does not matter: it loads hwsim with four radios, keeps NetworkManager to the first (wlan0), runs the TVs on the
# next two and scans passively with the last (wlan3). Idempotent; everything is undone at the end (--keep leaves it up to look around).
#
# On a Mac (Apple silicon), in a Lima VM (Ubuntu's generic kernel has the module in linux-modules-extra):
#
#     limactl start --name=hwsim --cpus=2 --memory=2 --disk=8 template://ubuntu-24.04
#     limactl shell hwsim sudo sh -c 'apt-get update && apt-get install -y linux-modules-extra-$(uname -r) \
#         network-manager wpasupplicant iw dbus-bin'
#     limactl shell hwsim sudo sh "$PWD/contrib/tests/p2p-hwsim.sh"
#     limactl delete -f hwsim
#
# On CI: .github/workflows/p2p-hwsim.yml (hosted runners' kernels do not always have the module: then it says so and
# passes over).
# SPDX-License-Identifier: GPL-3.0-or-later
set -u
KEEP=0
[ "${1:-}" = --keep ] && KEEP=1
[ "$(id -u)" = 0 ] || { echo "p2p-hwsim: as root (it loads a kernel module and runs wpa_supplicant)" >&2; exit 2; }
for t in busctl nmcli iw wpa_supplicant wpa_cli dbus-monitor; do
    command -v $t >/dev/null || { echo "p2p-hwsim: $t is missing (network-manager, wpasupplicant, iw, dbus)" >&2; exit 2; }
done

PASS=0 FAIL=0
check() { what=$1; shift; if "$@"; then PASS=$((PASS + 1)); echo "  ok   $what"; else FAIL=$((FAIL + 1)); echo "  FAIL $what"; fi; }
note() { echo "  ..   $*"; }
RUN=/run/luch-hwsim
NM=org.freedesktop.NetworkManager
NMP=/org/freedesktop/NetworkManager
P2P=org.freedesktop.NetworkManager.Device.WifiP2P
PEER=org.freedesktop.NetworkManager.WifiP2PPeer
WPAS=fi.w1.wpa_supplicant1
CONF=/etc/NetworkManager/conf.d/90-luch-hwsim.conf
# The sink's WFD IE: device information (subelement 0), 6 bytes: primary sink, available, RTSP 7236, 50 Mbps.
SINK_IE=000600111c440032
now_ms() { date +%s%3N; }

cleanup() {
    [ -f $RUN/monitor.pid ] && kill "$(cat $RUN/monitor.pid)" 2>/dev/null
    for p in $RUN/tv*.pid; do [ -f "$p" ] && kill "$(cat "$p")" 2>/dev/null; done
    i=0   # the TVs' wpa_supplicants gone before their radios are
    while [ $i -lt 30 ] && pgrep -f "$RUN/tv" >/dev/null; do sleep 0.1; i=$((i + 1)); done
    rm -rf $RUN
    # The user the scan dump is read as (no root): made by this script, taken away with it.
    id luchhwsim >/dev/null 2>&1 && userdel luchhwsim 2>/dev/null
    if [ -f $CONF ]; then
        i=0
        while [ -d /sys/module/mac80211_hwsim ] && [ $i -lt 10 ] && ! modprobe -r mac80211_hwsim 2>/dev/null; do
            sleep 0.5; i=$((i + 1))
        done
        [ -d /sys/module/mac80211_hwsim ] && echo "p2p-hwsim: mac80211_hwsim would not unload: rmmod it by hand" >&2
        rm -f $CONF
        systemctl restart wpa_supplicant 2>/dev/null
        systemctl restart NetworkManager
    fi
}

# --- the radios ---------------------------------------------------------------------------------------------------
cleanup
# Undone however it ends (an interrupt, a failed check), unless --keep.
trap '[ $KEEP = 1 ] || cleanup' EXIT
trap 'exit 130' INT TERM
# Simulated radios somebody else made are theirs: not reused, not taken away.
if [ -d /sys/module/mac80211_hwsim ]; then
    echo "p2p-hwsim: mac80211_hwsim is loaded already (not by this script): unload it first" >&2
    KEEP=1
    exit 2
fi
if ! modprobe -n mac80211_hwsim 2>/dev/null; then
    echo "p2p-hwsim: SKIP: this kernel has no mac80211_hwsim ($(uname -r))"
    exit 77
fi
# NetworkManager keeps wlan0 (and its Wi-Fi Direct device); the TVs' radios are theirs, and everything else stays out
# of its hands (a VM's or runner's own network included). Written, and NetworkManager and wpa_supplicant stopped,
# before the radios come: a NetworkManager that sees them first hands wlan1 and wlan2 to wpa_supplicant, whose Wi-Fi
# Direct devices then outlive it and leave none for the TVs' own wpa_supplicants.
mkdir -p /etc/NetworkManager/conf.d $RUN
cat >$CONF <<'EOF'
[keyfile]
unmanaged-devices=*,except:interface-name:wlan0,except:interface-name:p2p-dev-wlan0
[device]
wifi.backend=wpa_supplicant
EOF
systemctl stop NetworkManager
systemctl stop wpa_supplicant 2>/dev/null
if ! modprobe mac80211_hwsim radios=4; then
    echo "p2p-hwsim: mac80211_hwsim is there but would not load" >&2
    exit 1
fi
i=0
while [ $i -lt 50 ] && ! { [ -e /sys/class/net/wlan0 ] && [ -e /sys/class/net/wlan3 ]; }; do sleep 0.1; i=$((i + 1)); done
check "four simulated radios (wlan0-wlan3)" test -e /sys/class/net/wlan3
# Any Wi-Fi Direct device left on them all the same goes (on the simulated radios only, never a real card's).
hwsim_p2p() {
    iw dev | awk '/^phy#/ {p = substr($1, 5)} /wdev/ {w = $2} /type P2P-device/ {print p, w}' | while read -r p w; do
        readlink -f /sys/class/ieee80211/phy$p | grep -q mac80211_hwsim && echo "$w"
    done
}
for w in $(hwsim_p2p); do iw wdev "$w" del; done
check "no Wi-Fi Direct device on the radios before anyone starts" test -z "$(hwsim_p2p)"
systemctl start wpa_supplicant 2>/dev/null
systemctl start NetworkManager

# --- the TVs -------------------------------------------------------------------------------------------------------
# tv N IFACE NAME WFD: a wpa_supplicant of its own on IFACE, a display (WSC category 7), waiting to be found.
tv() {
    n=$1 ifc=$2 name=$3 wfd=$4
    cat >$RUN/tv$n.conf <<EOF
ctrl_interface=$RUN/tv$n
device_name=$name
device_type=7-0050F204-1
manufacturer=Acme
model_name=TV
config_methods=push_button
p2p_listen_reg_class=81
p2p_listen_channel=6
EOF
    wpa_supplicant -B -i "$ifc" -c $RUN/tv$n.conf -P $RUN/tv$n.pid -f $RUN/tv$n.log -dd
    i=0
    while [ $i -lt 50 ] && ! wpa_cli -p $RUN/tv$n -i "$ifc" ping >/dev/null 2>&1; do sleep 0.1; i=$((i + 1)); done
    w() { wpa_cli -p $RUN/tv$n -i "$ifc" "$@" >/dev/null; }
    w set wifi_display "$wfd"
    [ "$wfd" = 1 ] && w wfd_subelem_set 0 $SINK_IE
    w p2p_listen
}
tv 1 wlan1 "Living room TV" 1
tv 2 wlan2 "Strict TV" 0
check "the TVs' wpa_supplicants run" sh -c "kill -0 $(cat $RUN/tv1.pid) && kill -0 $(cat $RUN/tv2.pid)"

# --- NetworkManager -------------------------------------------------------------------------------------------------
note "$(NetworkManager --version 2>/dev/null | sed 's/^/NetworkManager /') / $(wpa_supplicant -v 2>/dev/null | head -1)"
# NetworkManager's Wi-Fi Direct device: the one of type 30 (wifi-p2p).
p2p_dev() {
    for d in $(busctl call $NM $NMP $NM GetDevices | cut -d' ' -f3- | tr -d '"'); do
        [ "$(busctl get-property $NM "$d" $NM.Device DeviceType | awk '{print $2}')" = 30 ] && echo "$d" && return
    done
}
dev=""
i=0
while [ $i -lt 100 ] && [ -z "$dev" ]; do
    dev=$(p2p_dev)
    [ -z "$dev" ] && sleep 0.2
    i=$((i + 1))
done
check "NetworkManager has a Wi-Fi Direct device (p2p-dev-wlan0)" test -n "$dev"
if [ -z "$dev" ]; then
    nmcli device
    echo "p2p-hwsim: $PASS passed, $FAIL failed"
    exit 1
fi
i=0   # it searches only once it is no longer "unavailable"
while [ $i -lt 50 ] && [ "$(busctl get-property $NM "$dev" $NM.Device State | awk '{print $2}')" -lt 30 ]; do
    sleep 0.2; i=$((i + 1))
done

dbus-monitor --system "type='signal',interface='$P2P',member='PeerAdded'" >$RUN/monitor.log 2>&1 &
echo $! >$RUN/monitor.pid
sleep 0.5

# The peers NetworkManager lists now: "addr wfd-ies-hex name" per line.
peers() {
    for p in $(busctl get-property $NM "$dev" $P2P Peers | cut -d' ' -f3- | tr -d '"'); do
        a=$(busctl get-property $NM "$p" $PEER HwAddress | awk '{print $2}' | tr -d '"' | tr A-F a-f)
        ies=$(busctl get-property $NM "$p" $PEER WfdIEs | cut -d' ' -f3- |
            awk '{for (i = 1; i <= NF; i++) printf "%02x", $i}')
        n=$(busctl get-property $NM "$p" $PEER Name | cut -d' ' -f2- | tr -d '"')
        echo "$a ${ies:--} $n"
    done
}
# Each TV's Wi-Fi Direct device address, as its wpa_supplicant says it.
p2p_addr() { wpa_cli -p $RUN/tv$1 -i $2 status | sed -n 's/^p2p_device_address=//p'; }
A1=$(p2p_addr 1 wlan1) A2=$(p2p_addr 2 wlan2)
note "TVs: $A1 (with its WFD IE), $A2 (without)"
heard() { peers >$RUN/peers; grep -q "^$A1 " $RUN/peers && grep -q "^$A2 " $RUN/peers; }

t0=$(now_ms)
check "StartFind {timeout: 30}" busctl call $NM "$dev" $P2P StartFind 'a{sv}' 1 timeout i 30
i=0
while [ $i -lt 150 ] && ! heard; do sleep 0.2; i=$((i + 1)); done
note "NetworkManager heard both TVs after $(($(now_ms) - t0)) ms (a full scan first)"
sed 's/^/       /' $RUN/peers
check "the sink is listed with its WFD IE (primary sink, available, 7236)" grep -q "^$A1 0000060011" $RUN/peers
check "the strict sink is listed, without a WFD IE (a possible screen)" grep -q "^$A2 - " $RUN/peers
check "PeerAdded came for each" sh -c "[ \$(grep -c 'member=PeerAdded' $RUN/monitor.log) -ge 2 ]"
out=$(busctl call $NM "$dev" $P2P StartFind 'a{sv}' 2 timeout i 10 discovery-type s social 2>&1)
note "StartFind with discovery-type: ${out:-accepted}"
case "$out" in
    *"Unsupported options key"*|"") check "an option NetworkManager does not know: refused in the words luchd falls back on, or taken" true ;;
    *) check "an option NetworkManager does not know: refused in the words luchd falls back on, or taken" false ;;
esac
check "StopFind" busctl call $NM "$dev" $P2P StopFind

# --- wpa_supplicant's own search: full, then social ----------------------------------------------------------------
# Its P2P device where the driver gives wpa_supplicant one, else wlan0 itself (as luchd's wpas.rs picks).
wifc=""
for w in p2p-dev-wlan0 wlan0; do
    wdev=$(busctl call $WPAS /fi/w1/wpa_supplicant1 $WPAS GetInterface s $w 2>/dev/null | awk '{print $2}' | tr -d '"')
    [ -n "$wdev" ] && wifc=$w && break
done
[ -n "$wdev" ] && note "wpa_supplicant searches from $wifc"
if [ -n "$wdev" ]; then
    wpeers() { busctl get-property $WPAS "$wdev" $WPAS.Interface.P2PDevice Peers | cut -d' ' -f3- | tr -d '"'; }
    wfind() {
        busctl call $WPAS "$wdev" $WPAS.Interface.P2PDevice Flush >/dev/null
        t0=$(now_ms)
        busctl call $WPAS "$wdev" $WPAS.Interface.P2PDevice Find 'a{sv}' 2 Timeout i 20 DiscoveryType s "$1" >/dev/null || return 1
        i=0
        while [ $i -lt 100 ] && [ "$(wpeers | wc -w)" -lt 2 ]; do sleep 0.2; i=$((i + 1)); done
        ms=$(($(now_ms) - t0))
        busctl call $WPAS "$wdev" $WPAS.Interface.P2PDevice StopFind >/dev/null
        [ "$(wpeers | wc -w)" -ge 2 ] && note "wpa_supplicant, $1: both TVs in $ms ms"
    }
    check "wpa_supplicant's Find, DiscoveryType start_with_full, hears both" wfind start_with_full
    check "wpa_supplicant's Find, DiscoveryType social, hears both" wfind social
else
    note "wpa_supplicant has neither p2p-dev-wlan0 nor wlan0 on its D-Bus: its own search not tried"
fi

# --- a TV that keeps its own group, seen in the scan dump ---------------------------------------------------------
wpa_cli -p $RUN/tv1 -i wlan1 p2p_stop_find >/dev/null
wpa_cli -p $RUN/tv1 -i wlan1 p2p_group_add freq=2437 >/dev/null
i=0   # its group interface up (p2p-wlan1-0, a P2P-GO)
while [ $i -lt 50 ] && ! iw dev | grep -q 'type P2P-GO'; do sleep 0.2; i=$((i + 1)); done
sleep 1
# Passive scans: a group owner (hostapd) puts its P2P and WFD IEs in a probe response only for a request that carried
# them, so an active scan's entry shows neither; its beacon always has both, and beacons are what the scan dump holds
# from the system's own background scans. They are made on wlan3, a radio nobody else uses: wlan0's wpa_supplicant
# keeps a scan asked of it pending while its Wi-Fi Direct work holds the radio. One scan can miss the beacon, so it
# is made again until the beacon is in, five times at most.
ip link set wlan3 up
id luchhwsim >/dev/null 2>&1 || useradd -M -s /usr/sbin/nologin luchhwsim
# The WFD IE (50:6f:9a type 0x0a) in the group owner's DIRECT-xy entry: iw -u prints a WFA element it does not know
# as "WFA 0x0a, data: ..." (older ones as vendor data, newer may name it WFD).
go_wfd() { awk '/^BSS/ {p = 0} /SSID: DIRECT-../ {p = 1} p' $RUN/dump | grep -Eiq 'WFA 0x0a|WFD|50:6f:9a, data: 0a'; }
n=0
while [ $n -lt 5 ]; do
    n=$((n + 1))
    iw dev wlan3 scan freq 2437 passive >/dev/null 2>$RUN/scan.err || sleep 1
    su -s /bin/sh luchhwsim -c "iw dev wlan3 scan dump -u" >$RUN/dump 2>$RUN/dump.err
    go_wfd && break
done
how="by iw on wlan3"
[ -s $RUN/scan.err ] && how="$how ($(head -1 $RUN/scan.err))"
note "scan: passive, on 2437 MHz, $how; $n asked"
check "the scan dump can be read without root" test -s $RUN/dump
check "a DIRECT- group owner's beacon with its WFD IE" go_wfd
[ -s $RUN/dump.err ] && note "scan dump: $(head -1 $RUN/dump.err)"

# What the stack says, when a check failed: the TVs' logs and state, NetworkManager's and wpa_supplicant's.
diag() {
    echo "--- diagnostics -------------------------------------------------------------------------------------"
    iw dev
    ps -eo pid,args | grep '[w]pa_supplicant'
    systemctl cat wpa_supplicant 2>/dev/null | grep -i '^ExecStart'
    nmcli device
    for o in $(busctl get-property $WPAS /fi/w1/wpa_supplicant1 $WPAS Interfaces | cut -d' ' -f3- | tr -d '"'); do
        echo "wpa_supplicant $o: $(busctl get-property $WPAS "$o" $WPAS.Interface Ifname)"
    done
    for n in 1 2; do
        echo "--- tv$n status"; wpa_cli -p $RUN/tv$n -i wlan$n status 2>&1
        echo "--- tv$n interfaces"; ls $RUN/tv$n 2>&1
        echo "--- tv$n log (P2P setup)"; grep -E 'p2p-dev|P2P: (Add|Remov|Fail|Could)|Failed|failed' $RUN/tv$n.log 2>/dev/null | head -n 30
    done
    echo "--- scan dump"; cat $RUN/dump.err 2>/dev/null
    grep -E '^BSS|SSID|elements from|P2P|50:6f:9a|WFD|WFA' $RUN/dump 2>/dev/null | head -n 30
    echo "--- journal"; journalctl -b --no-pager -u NetworkManager -u wpa_supplicant 2>/dev/null | tail -n 80
}
[ $FAIL = 0 ] || diag

[ $KEEP = 1 ] && echo "p2p-hwsim: kept up (logs in $RUN; run again without --keep to undo)"
echo "p2p-hwsim: $PASS passed, $FAIL failed"
[ $FAIL = 0 ]
