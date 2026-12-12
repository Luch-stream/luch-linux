# Wi-Fi Direct

Miracast TVs (and other Wi-Fi Display sinks) are reached over Wi-Fi Direct (P2P): the computer and the TV make a
small Wi-Fi network of their own, a *group*, and the Miracast session (RTSP on TCP 7236, then MPEG-TS over RTP) runs
inside it. `luchd/src/p2p/` finds those TVs, makes the group and says where it stands; `Mirror` on such a TV runs the
Miracast session over it (`p2p/session.rs`; the session and its steps in words: [miracast.md](miracast.md#over-wi-fi-direct)). Luch's own direct connection (PROTOCOL.md 4m) joins a group the Luch receiver made as a plain Wi-Fi
network, and uses this layer only for its checks (below).

## What it does

- **Find**: by itself in short bursts while a picker is open (the GNOME menu, luch-gui's window, a `Find` waiting;
  below, "Searching in the background"), and when asked (`luchctl find miracast`, also part of `find all`): the TVs
  nearby with what their WFD IE says: sink or source (only sinks are listed), session
  available, RTSP port, throughput, HDCP, UIBC, coupled sink, R2 role, whether the TV keeps its own group. Each is a
  row of `Devices` with kind `miracast`; a TV that is also on the LAN (mDNS, SSDP, Cast, MS-MICE) stays one row when it
  can be told: by the LAN address in its WFD IE (subelement 8), by its MAC (a Wi-Fi Direct address is mostly the
  Wi-Fi MAC with the locally administered bit set), or by an exact name no other row has.
- **Possible screens**: a peer that answered without a WFD IE is not dropped. NetworkManager cannot send our WFD IE
  while it searches (its `StartFind` takes none until NetworkManager MR !2489), and the Wi-Fi Display spec lets a
  sink leave its own IE out of an answer to a probe without one, so such a TV shows up in NetworkManager with empty
  `WfdIEs`. It is listed as a row of its own marked `possible` (never a printer by its name or WSC category, never a
  source), under the Miracast search; connecting to it works, as NetworkManager sets our WFD IE before GO negotiation,
  and its IE is read again once connected. A peer whose IE comes later (`PropertiesChanged`) becomes a plain sink.
- **Passive**: a TV that keeps its own group (a Roku) sends beacons as `DIRECT-…` with its WFD IE. They are read from
  the Wi-Fi scan results the kernel keeps (nl80211 `GET_SCAN`, which needs no root), at every burst, without a search.
  Samsung and LG TVs wait in listen and send no beacons: only a search finds them.
- **MS-MICE in P2P answers**: a Windows "Wireless Display" or another MS-MICE sink puts its host name and addresses in
  a WSC vendor extension (MS-MICE 2.2.8). wpa_supplicant gives it (`VendorExtension` of a peer; NetworkManager does
  not, NM #1828): such a sink becomes an MS-MICE row at that address, mirrored over the LAN without a group.
- **Connect**: GO negotiation, or joining the group a TV keeps (a Roku); the channel; addresses; timeouts with
  reasons in words. **Close**, and **cleanup** of groups left from before.
- **Say what is missing**: `luchctl wifi-direct` (D-Bus `WifiDirect`).
- **Mirror**: `luchctl mirror <TV>`, the GNOME menu, or D-Bus `Mirror`: the group, then the Miracast session in it,
  then the group removed when the show ends. A TV that is on the LAN as an MS-MICE sink too is mirrored over MICE.

The interface for the Miracast session (`p2p/mod.rs`):

```rust
let p = P2p::open(&system_bus, &Names::default()).await?;     // Err(Caps): the reasons, in words
let sinks = p.find(Duration::from_secs(10)).await?;           // Vec<Sink>: addr, name, model, wfd (wfd::Info), owner
let link = p.connect(&sink, &Want { name, rtsp_port: 7236, within: Duration::from_secs(60) }, &|step| ...).await?;
// link.iface ("p2p-wlan0-0": bind RTSP to it), link.role (Owner | Client), link.ours, link.prefix,
// link.peer (the TV's address: at once as a client; as the owner `p.peer(&link, within)` waits for its DHCP lease)
p.close(&link).await;
```

Steps reported: `preparing` (NetworkManager's Wi-Fi Direct device is not ready: waited for, see below), `negotiating`
or `joining`, `waiting` (nothing for 3 s: the TV may show "Allow?"), `asking` (the TV
said "not now"), `addressing`. The session tells them to the person as "Asking the TV…", "Waiting for Allow on the
TV" and "Connecting…" (`MirrorProgress`).

`p2p/session.rs` puts the session on top: `session::open(p2p, &sink, &want, &ours, &say)` claims the radio for one TV
(a second session, and Luch's direct connection, are refused until the group is gone), connects, binds our RTSP port
on `link.ours` the moment the group is up, finds the TV's address (`link.peer` as a client; as the owner, `peer`
waits up to 20 s for its lease in the neighbour table), and gives `tv::wfd::open` a `Group`: its `gone` resolves when
NetworkManager's connection for the group is no longer up, its `end` closes the group.

## How: wpa_supplicant and NetworkManager together

wpa_supplicant (`fi.w1.wpa_supplicant1`, `Interface.P2PDevice`) is the only part that lets us choose: our WFD IE set
on the root object *before* the first search (`WFDIEs`), the group owner intent and the channel
(`P2PDeviceConfig`: `GOIntent`, `OperRegClass`, `OperChannel`), the peers' IEs as they are now, whether a peer keeps a
group (`groupcapability`), and `Connect` with `join`, `go_intent` and `frequency`.

NetworkManager (`Device.WifiP2P`) is the only part that may give the group's interface an address without root,
through polkit for the person at the computer: as a client it runs DHCP against the TV, as the group owner its
"shared" method (dnsmasq). It negotiates with intent 7 and never joins, and it adopts a group that starts while one of
its Wi-Fi Direct connections activates.

So every group is a NetworkManager connection (`wifi-p2p`, kept in memory only, bound to luchd's bus connection: a
crash leaves no group behind), and when wpa_supplicant answers us, our own request replaces NetworkManager's the
moment it has made it (`Cancel`, then `Connect` with our intent, channel or `join`); the group that starts is still
NetworkManager's connection, which gives it addresses. When wpa_supplicant does not answer us (its usual policy),
NetworkManager alone does all of it with its fixed choices.

**Addresses, decided:** NetworkManager, never our own DHCP server. A DHCP server needs UDP port 67 and an address on
the group's interface, both root's; luchd runs as the person, and giving a network-facing daemon
`CAP_NET_ADMIN`/`CAP_NET_BIND_SERVICE` for this would widen it a lot. NetworkManager already has both sides. As the
owner, our address is moved onto 192.168.49.1/24 (`Reapply`), where every Miracast device and Android expect it;
NetworkManager's own 10.42.0.1 makes some TVs finish RTSP and never play. As a client, a TV that hands out addresses
in the handshake (P2P IP allocation, LG) gives them in `GroupStarted`; the others (Samsung) through DHCP, and the TV's
address is the DHCP server's. As the owner, the TV's address is read from the neighbour table once it has its lease.

Without NetworkManager there is no group: only a search (wpa_supplicant alone), and the reason says so.

## The channel

A group of ours goes on the channel the Wi-Fi network is on (one channel, no switching: lower latency, and a
Samsung TV was seen not to finish WPS while the source hopped to a 5 GHz network). When that channel cannot carry a
group, on 2.4 GHz channel 6 (then 1, then 11), else the driver chooses:

- *radar detection* (5 GHz 52-144, DFS): never;
- *no IR*: this computer may not start a network there. A laptop that has not learned its country marks every 5 GHz
  channel so; next to a network it is on, the rules usually allow it (IR-concurrent), so the network's own non-DFS
  channel is tried;
- read from `iw list` and `iw dev` (no root needed); without `iw`, DFS channels are avoided and the rest tried.

We ask for the group (intent 14, not 15: a TV at 15 would make both fail) only when that keeps one channel; otherwise
intent 7 and the TV chooses. A TV that keeps its own group is joined on its channel.

## TVs that keep their own group (Roku)

They do not answer GO negotiation; a source must join, by WPS push button, and NetworkManager never does that. With
wpa_supplicant open to us, luchd joins (`Connect` with `join`). What is known from others' work on Roku (rokast):
joining this way gets a working link (WPS, DHCP), but a Roku starts the stream only for a source that joins the way an
Android phone does: its own P2P-client interface, with the phone's exact P2P and WFD IEs in the very first
association request. That needs a separately running, patched wpa_supplicant (vendor IEs in the association, a
P2P-client interface kept in that mode), which is out of reach without patching the system's. So: Roku-like TVs are
joined as well as stock wpa_supplicant allows; whether the stream then starts needs a real Roku.

## TVs that ask "Allow?"

Until its person answers, such a TV says "session not available" in its WFD IE, and answers GO negotiation with
status 1 ("information currently unavailable"). luchd waits, and does not ask again (that would show the prompt
twice). A Samsung was seen to go from `0x0111` to `0x0101` during the prompt and for a while after a session, and
NetworkManager may keep an old value for long: availability is shown, never used to hide a TV. NetworkManager gives
up after 45 s; the person's time for the prompt is that, at most.

## When NetworkManager's device is not ready

While wpa_supplicant restarts (the Wi-Fi reconnecting, a resume) NetworkManager's Wi-Fi Direct device is `unavailable`
(state 20): a search fails with `Device.NotActive: WPA Supplicant management interface is currently unavailable.` and
an activation with `UnknownConnection: Connection '…' is not available on device p2p-dev-… because device is not
available`. Once wpa_supplicant is back, NetworkManager drops the device and makes it anew at another object path
(`unmanaged`, `unavailable`, then `disconnected`). So `connect` looks at the device first and waits up to 30 s for one
that is `disconnected` or further (NetworkManager's `DeviceAdded` and `StateChanged`, and a look every 0.5 s),
telling `preparing`; an activation refused for the device mid-way waits the same and is asked once more. A search
waits within its own time instead of asking blindly, and the background search logs this once until a search works
again. The person reads "Wi-Fi Direct on this computer isn't ready (its Wi-Fi is reconnecting). Try again in a
moment." (in their language in the GNOME menu, luch-gui and the KDE widget); NetworkManager's words stay in the log.

## Searching in the background

GNOME's Network Displays searches all the time its window is open, restarting every 20 s. Each NetworkManager
`StartFind` is a full scan of every channel first (wpa_supplicant's `start_with_full`), then rounds of a scan of the
social channels 1, 6 and 11 and a listen of 100–300 ms; on a computer with one radio all of that is time away from the
Wi-Fi network's channel. So luchd searches only while a person is choosing a screen, in bursts, and not for ever
(`luch_proto::scout`, the same schedule in luch-win):

| When | What |
|---|---|
| The first picker opens (`Picker(true)`: the GNOME menu, luch-gui's window; or a client's `Find`) | a 12 s burst with a full scan first |
| While open | an 8 s burst of the social channels every 42 s, from the start of one to the next |
| Open 2 minutes | every 75 s |
| 5 minutes with nothing done in it | none, until the person does something (opens it again, `Find`, "Search Miracast screens") |
| The last picker closes | `StopFind` at once |
| This computer shows something (any way), has a direct connection or a Miracast group | none |
| A Miracast TV being connected to | the burst running ends at once (its `StopFind` would break the negotiation), none until the group is up |
| "Search Miracast screens" (`Find("miracast")`) | a full search now, the burst running ended for it; it counts as one of the schedule's |
| `MiracastSearch` off | none (asked-for searches still run) |

One search per burst: never restarted while it runs (a restart is a new full scan). Peers come by signals
(NetworkManager's `PeerAdded`, `PeerRemoved` and each peer's `PropertiesChanged`; wpa_supplicant's `DeviceFound`,
`DeviceLost` and `PropertiesChanged`), read again when they change, and listed as they come. A TV found while a
picker is open stays listed until the last one closes (otherwise 5 minutes after it was last heard).

Through wpa_supplicant (its D-Bus open to the person): our WFD IE before the search; `DiscoveryType` `social` for
every burst after the first; and the listen channel moved onto the Wi-Fi network's when that is 1, 6 or 11
(`P2PDeviceConfig` `ListenRegClass` 81, `ListenChannel`), so the listen phase costs the network nothing. Through
NetworkManager: `StartFind` with `wfd-ies` (ours) and `discovery-type`, as NetworkManager MR !2489 adds them; a
NetworkManager without them says `Unsupported options key`, and luchd asks again with `timeout` alone and does not
try the options again until it restarts.

What a search costs the Wi-Fi network (read from hostap, iwlwifi and mac80211 sources; measured below):

| Step | Away from the network's channel | Notes |
|---|---|---|
| Full scan (the first burst only) | 2–5 s in all, in slices: iwlwifi 120 ms away and 30 ms home (`WILD`), 120/120 under load | P2P scans never use iwlwifi's fragmented type; mac80211 software scans stay at most 125 ms away at a time |
| Social scan (1, 6, 11) | tens of ms per round; nothing for the network's own channel when it is 1, 6 or 11 | each round |
| Listen | 100–300 ms per round (1–3 × 100 TU) | free when the listen channel is the network's (above) |
| Pause between rounds | wpa_supplicant's `p2p_search_delay`, 500 ms at home | only while connected |
| In all, during a burst | bursts of 100–300 ms latency about once a second, 20–40 % of airtime away | the AP buffers frames meanwhile (power save): delayed, not lost |

So an 8 s burst every 42 s costs a call or a stream a hiccup now and then; while luchd itself shows something, no
burst runs.

Measured on the test laptop (2026-12-10; Intel CNVi, NetworkManager 1.56.0, wpa_supplicant 2.11; the network on
channel 52, 5 GHz, 160 MHz wide; the AP 1 hop away): `ping -n -i 0.02 <gateway>` for 12 s, a NetworkManager
`StartFind {timeout: 10}` 1 s in (a full search: NetworkManager 1.56 has no `discovery-type`), twice, with a plain
12 s before each:

| | Pings | Mean | p50 | p95 | p99 | Max | Over 50 ms | Over 100 ms | Lost |
|---|---|---|---|---|---|---|---|---|---|
| No search (2 runs) | 586, 585 | 3.1, 2.2 ms | 1.7, 1.4 | 8.2, 6.4 | 20.8, 9.0 | 89, 14 | 2, 0 | 0 | 1, 0 |
| NetworkManager's search, 10 s (2 runs) | 582, 581 | 17.4, 17.0 ms | 2.5, 2.3 | 90, 91 | 119, 117 | 132, 122 | 82, 81 | 20, 21 | 0 |

So a search delays about one packet in seven by 50–130 ms while it runs, and loses none: the AP buffers frames while
the radio is away. An 8 s burst every 42 s gives a video call that much jitter for 8 s in each 42 s; this is why bursts
run only while a picker is open and never while luchd shows something. Not measured yet: wpa_supplicant's social
search (`DiscoveryType` `social`; on this laptop wpa_supplicant's D-Bus is root's only, and opening it needs the
policy below, installed with sudo), and a network on 2.4 GHz channel 1, 6 or 11, where the listen phase would cost
nothing.

What else the laptop showed:

- NetworkManager 1.56.0 refuses both search options, with its own error name:
  `org.freedesktop.NetworkManager.Device.InvalidArgument: Unsupported options key "discovery-type"` (and the same for
  `"wfd-ies"`). luchd remembers it and searches plainly from then on (`p2p/nm.rs`).
- `StartFind` is allowed to luchd (a systemd user service, in the user's manager session) and refused over SSH
  (`org.freedesktop.NetworkManager.wifi.scan request failed: not authorized`). So `luchctl find miracast` from an SSH
  shell asks luchd, which can; a test tool run over SSH needs `systemd-run --user --pipe --wait`.
- The radio: `#{ managed } <= 1, #{ P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1, #channels <= 2`, so a group can
  stay on another channel than the network's. The regulatory domain is unset (`country 00`), so 5 GHz is passive scan
  only, and the group goes on 2.4 GHz.
- The scan dump (`iw dev <wifi> scan dump`, nl80211's `GET_SCAN`) is readable without root, but while connected it
  holds only what the last scan saw (one network here): `DIRECT-` beacons are heard passively only after a scan,
  NetworkManager's or a search's.
- No peers were heard in either search: no Miracast sink nearby had screen mirroring open.

And the Windows 10 PC next to it (MediaTek MT7925 Wi-Fi 7, driver 3.5.0.1383; `netsh wlan show drivers`: "Wireless
Display Supported: Yes (Graphics Driver: Yes, Wi-Fi Driver: Yes)", no hosted network), luch-win's watcher alone in a
console program, unpackaged, over SSH: `WiFiDirectDevice.GetDeviceSelector(AssociationEndpoint)`, a `DeviceWatcher`
with `System.Devices.WiFiDirect.InformationElements`, 15 s. It starts (Started, then EnumerationCompleted, then
Stopped), with no error and no device. With the laptop's NetworkManager searching for 25 s at the same time, neither
heard the other: a computer searching is no sink, and a watcher does not make Windows findable (that needs the
"Connect" app or a `WiFiDirectAdvertisementPublisher`). A Windows sink for the laptop to find is the next check: the
"Connect" app open on the PC, and on the laptop `luchctl find miracast`.

## Sinks tested

| Sink | How | Found | WFD IE without ours | Connected | Notes |
|---|---|---|---|---|---|
| wpa_supplicant sink (`wifi_display=1`), mac80211_hwsim | contrib/tests/p2p-hwsim.sh | yes, about 7 s by NetworkManager (see "How it is tested") | yes (wpa_supplicant always sends it) | — | stock wpa_supplicant cannot be strict |
| Same with `wifi_display=0` (stands in for a strict sink) | same | yes, as a possible screen | no | — | |
| Fakes (`p2p/fake.rs`): Samsung-, Roku-, LG-like, one that asks, one that refuses, a strict one, a GO beacon | `cargo test -p luchd p2p::` | yes | scripted | yes (fakes) | |
| Samsung, LG, Windows Wireless Display, Roku | not yet: no such sink near the test laptop (the Windows 10 test PC lacks the Wireless Display optional feature, which installing needs an administrator) | | | | capture whether each answers a probe without a WFD IE with its own |
| A Windows 10 PC as the sink (MediaTek MT7925; `netsh wlan show drivers`: "Wireless Display Supported: Yes") | the "Connect" app on the PC, the laptop searching | not yet | | | its watcher runs unpackaged and hears nothing without a sink nearby (above) |

## Requirements

| What | Check | Without it |
|---|---|---|
| A driver with P2P | `iw list`: `P2P-GO`, `P2P-client` under "Supported interface modes", a `P2P-device` | nothing; Intel (iwlwifi: AX200, AX201, AX210, AX211, BE200, newer CNVi) has it; Realtek on rtw88 has none |
| wpa_supplicant built with `CONFIG_P2P` and `CONFIG_WIFI_DISPLAY` | as root: `busctl get-property fi.w1.wpa_supplicant1 /fi/w1/wpa_supplicant1 fi.w1.wpa_supplicant1 Capabilities` lists `p2p`; `... WFDIEs` answers | no Wi-Fi Direct, or TVs not seeing a source |
| NetworkManager with the wpa_supplicant backend | `nmcli device` shows `p2p-dev-<wifi>` of type `wifi-p2p` | iwd as NetworkManager's backend gives it no Wi-Fi Direct here: `wifi.backend=wpa_supplicant` in NetworkManager.conf |
| polkit lets the person control networking | `nmcli general permissions` | NetworkManager refuses the connection (e.g. over SSH) |
| wpa_supplicant's D-Bus open to the person (optional) | `luchctl wifi-direct` has no "answers only root" hint | NetworkManager alone: intent 7, its channel, no joins |
| Flatpak: `--system-talk-name=org.freedesktop.NetworkManager` and `fi.w1.wpa_supplicant1` | in the manifest | the reason names the `flatpak override` |

Whether the Wi-Fi keeps its network meanwhile comes from `iw list`'s interface combinations: "#channels <= 2" with
managed and P2P-GO/client together: yes (switching channels when they differ); "<= 1": only with the group on the
network's channel; managed alone: the network drops while the group is up.

## Permissions: wpa_supplicant's D-Bus policy

wpa_supplicant has no polkit; its D-Bus policy decides, and most distributions let only root in (Debian and Ubuntu
also let group `netdev`). `packaging/wifi-direct/zz-dev.luch.wpa-supplicant.conf` lets groups `wheel` and `sudo` (people
who could become root anyway) call `Properties` and `Interface.P2PDevice` and hear its signals; never everyone.
Install it into `/etc/dbus-1/system.d/` (packages: `/usr/share/dbus-1/system.d/`), then
`busctl call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig` (the commands are under
"Real-device test plan"). dbus-daemon notes a group a system lacks and goes on. Remove the file to take it back.

## Cleanup

- Our NetworkManager connections are named `Luch Miracast: <TV>`, kept in memory only, and bound to luchd's bus
  connection: luchd ending ends them. At start luchd also deactivates any such connection left active.
- Before a connection, a group interface (`p2p-<wifi>-N`) that no NetworkManager connection owns (a crashed tool's) is
  removed: most radios have room for one group.
- `close` deactivates the connection; NetworkManager removes the group.

## Luch's own direct connection (4m)

The Luch receiver makes a group and hands over its name and passphrase over Bluetooth; luchd joins it as a plain Wi-Fi
client (`direct/nm.rs`), unchanged. Before it leaves its network, it now checks with this layer: not while a Miracast
group holds the radio, and not to a channel this Wi-Fi cannot use (switched off by its country rules, or 5 GHz on a
2.4 GHz-only card), said in words while the computer is still on its own network.

## Troubleshooting checklist

1. `luchctl wifi-direct`: what searches and connects, or why nothing can; the hints.
2. `iw list` (interface modes, combinations, frequencies and their flags); `iw dev` (the network's channel, the
   `P2P-device`, leftover `p2p-*` interfaces).
3. `nmcli device`: `p2p-dev-<wifi>` present and not "unmanaged"; NetworkManager's log while connecting:
   `journalctl -u NetworkManager -f`.
4. The TV: screen mirroring (Smart View, Screen Mirroring, Miracast) open on it; answer its "Allow?" within 45 s.
5. The group up, no address: a firewall. The TV needs DHCP (udp 67, when we own the group) and RTSP (tcp 7236) to
   this computer on the group's interface. firewalld: add both to the zone that interface lands in (usually the
   default zone, `firewall-cmd --get-default-zone`), e.g. `firewall-cmd --add-service=dhcp --add-port=7236/tcp`;
   ufw: `ufw allow in on <the p2p interface> to any port 7236 proto tcp` and the same for udp 67.
6. A Wi-Fi network on a DFS channel (5 GHz 52-144): the group goes to 2.4 GHz channel 6 and the radio switches between
   the two; a TV that needs one channel may then fail. Move the network to channel 36-48 or 149-165, or to 2.4 GHz.
7. A TV that keeps its own group (Roku): needs wpa_supplicant's policy (above); see what is known about it above.
8. Stale state: a leftover `p2p-wlan0-N` is removed before each connection; `nmcli connection show --active` should not
   list a `Luch Miracast:` connection after the session.

## A test laptop, read-only

What an Intel laptop running a current distribution says, read without root and without starting anything:

- Intel Arrow Lake CNVi Wi-Fi (iwlwifi), modes include `P2P-client`, `P2P-GO`, `P2P-device`; combinations
  `#{ managed } <= 1, #{ P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1, total <= 3, #channels <= 2` (keeps its network,
  on two channels if needed) and `#{ managed } <= 1, #{ AP, P2P-client, P2P-GO } <= 1, ..., #channels <= 1`.
- NetworkManager 1.56 with wpa_supplicant 2.11, `p2p-dev-<wifi>` of type `wifi-p2p` present: the NetworkManager path
  works for the person.
- wpa_supplicant's D-Bus policy: root only (`AccessDenied` even to read `Capabilities`): without the policy above,
  NetworkManager alone.
- Regulatory domain self-managed by the card, country not learned: every 5 GHz channel "no IR", 52 and up also radar.
  The network was on 5 GHz channel 52 (DFS): a group of ours would go to 2.4 GHz channel 6, with the radio switching.
- No firewalld, no ufw.

## How it is tested (no hardware)

`luchd/src/p2p/`: `cargo test -p luchd p2p::` under `dbus-run-session`.

- `session_tests.rs`: the fakes below glued to the fake Miracast sink (`tv/wfd/fake_sink.rs`). The group lives on a
  loopback subnet of each test's own (`Names::owner`, the fake's `subnet`): when it is up the fake TV takes its
  address there, reads the port and the source role from our WFD IE, and connects. Full sessions: a Samsung-like TV
  from GO negotiation through M1-M7 and a checked TS to TEARDOWN and the group removed; a Roku-like TV's own group
  joined; a TV that asks, then leaves the group mid-stream (the session ends with why); a refusal on the TV's screen;
  one TV at a time.

- `fake.rs`: wpa_supplicant and NetworkManager on a private bus, sharing one radio with scripted TVs: a Samsung-like TV
  (GO negotiation at intent 7, DHCP on its side), a Roku-like one (its own group, ignores negotiation, takes a join,
  hands out addresses in the handshake), one that says "not now" while its person decides (one prompt however often
  asked), one that refuses, an LG-like one at intent 3, a phone (a source) and a printer (no WFD IE). NetworkManager's
  own request (intent 7, no join), its 45 s limit, its adoption of a group, DHCP, the shared method on 10.42.0.1,
  `Reapply`, its WFD IEs kept from the first sighting, and wpa_supplicant's AccessDenied are copied.
- `tests.rs`: our WFD IE set before the search; only sinks listed, availability as it is now; the Samsung-like TV
  with our intent and channel (owner, moved to 192.168.49.1, the TV's address from the neighbour table); NetworkManager
  alone (the TV owns it; or we do and move); the Roku-like TV joined, and without wpa_supplicant the error that names
  the way out; the TV that asks waited for, one prompt, no second request; a refusal, silence and a TV gone, each in
  words and leaving nothing behind; leftovers taken back (ours and an orphan group, never the Wi-Fi network); the
  policy hint.
- `wfd.rs`: IE vectors from real devices recorded by other open Miracast sources (Samsung Tizen available and asking,
  LG webOS, an Android phone's association request captured over the air, gnome-network-displays' source IE), all
  subelements, broken IEs. `channel.rs`: `iw` output of an Intel and a Realtek card, the channel choice in every case.
  `probe.rs`: every reason. `sightings.rs`: one row per TV.
- The fakes also hold a strict sink (its WFD IE only in answers to a probe carrying ours), a peer heard late whose IE
  comes later still (by signals, no polling), a Windows Wireless Display with its MS-MICE vendor extension, and
  NetworkManager with and without `StartFind`'s options (refused with "Unsupported options key", as NetworkManager
  before MR !2489). `tests.rs` checks: the strict sink a possible screen through NetworkManager alone and connected all
  the same (its IE read again after the group is up), a sink through NetworkManager with options and through
  wpa_supplicant; the options refused once, then a plain search; `social` and the listen channel set before the
  search; a search stopped by the picker closing; the MICE address.
- `scout.rs` (and `luch-proto/src/scout.rs`, shared with luch-win): the schedule on a paused clock, from opening to
  idle, the burst running stopped when the last picker closes, none while showing. `beacons.rs`: a scan dump from
  nl80211 with a group owner's `DIRECT-` beacon carrying a WFD IE, and the ones dropped (a network that is no group,
  a printer's group without WFD, a beacon too old).
- `contrib/tests/p2p-hwsim.sh` (root; a Lima VM on a Mac, or CI `.github/workflows/p2p-hwsim.yml` where the
  runner's kernel has `mac80211_hwsim`): the real NetworkManager and wpa_supplicant on simulated radios, with two TVs
  that are wpa_supplicants of their own: a sink with its WFD IE, and one with `wifi_display=0` standing in for a sink
  that leaves its IE out for sources without one (stock wpa_supplicant always sends it, so the strict case is
  approximated). Checked: NetworkManager's `StartFind` lists both, the second with empty `WfdIEs` (a "possible
  screen"), `PeerAdded` for each; `StartFind` with `discovery-type` is taken or refused with "Unsupported options
  key"; `StopFind`; wpa_supplicant's own `Find` with `DiscoveryType` `start_with_full` and `social`, timed; a TV
  keeping its own group seen passively, its `DIRECT-` beacon with the WFD IE in `iw dev wlan3 scan dump` (a radio of its own) read by a
  user without root.

  On CI (ubuntu-24.04, NetworkManager 1.46.0, wpa_supplicant 2.10), all 14 checks passing in three runs in a row (2026-12-10):

  | What | Result |
  |---|---|
  | NetworkManager's `StartFind` (a full scan first) | both TVs in 6.9-7.1 s; the sink with `WfdIEs` `00000600111c440032`, the other with none |
  | `StartFind` with `discovery-type` | refused: `Unsupported options key "discovery-type"` (luchd falls back) |
  | wpa_supplicant's `Find`, `start_with_full` | both in 3.9-4.1 s |
  | wpa_supplicant's `Find`, `social` | both in about 0.21 s |
  | The group owner's `DIRECT-xy` beacon | P2P IE and WFD IE (iw -u prints it as `WFA 0x0a`), read without root |

  What the first runs taught the script:
  - NetworkManager and wpa_supplicant must be stopped before the radios load. A NetworkManager that sees them first
    hands wlan1 and wlan2 to wpa_supplicant, whose Wi-Fi Direct devices outlive it (one per radio), so the TVs'
    own wpa_supplicants got none and one TV was never heard.
  - The runner's wpa_supplicant (started `-u`, given wlan0 by NetworkManager) shows no `p2p-dev-wlan0` on its
    D-Bus; its wlan0 object takes `Find` and lists the peers, which is the fallback luchd's `wpas.rs` takes as well.
  - A group owner answers an active scan's probe request (one without a P2P IE) with neither its P2P IE nor its WFD
    IE; only its beacon always has both. So the scan is passive, on a fourth radio nobody manages: in the runs that
    tried wlan0, its wpa_supplicant refused iw's trigger ("Device or resource busy") and kept a scan asked of it
    over D-Bus pending ("Reject scan trigger since one is already pending"). luchd reads the beacon's own elements
    (`NL80211_BSS_BEACON_IES`) from the dump of the system's own scans; that a busy wlan0's dump holds a group
    owner's beacon is not shown here, and is for the real-device test.
  - iw -u prints the WFD IE as `WFA 0x0a, data: ...`, not as vendor data.

## Real-device test plan

Needs: a Linux laptop with an Intel card, a Samsung or LG TV with screen mirroring, ideally a Roku and an Android TV.
First, once, as root, the D-Bus policy (the person must be in group `wheel`, or `sudo` on Debian and Ubuntu):

```sh
sudo install -m 644 packaging/wifi-direct/zz-dev.luch.wpa-supplicant.conf /etc/dbus-1/system.d/
sudo busctl call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig
```

1. `luchctl wifi-direct`: the verdict matches `iw list` and `nmcli device`. With the policy installed: "searches
   through wpa_supplicant".
2. Open screen mirroring on the TV; `luchctl find miracast`: the TV listed within 10 s, its row beside its DLNA/Cast
   row when it has one (`gdbus call ... Devices`: one row, `transports` with `miracast`).
3. `luchctl mirror <TV> fast`: with the network on 2.4 GHz or 5 GHz 36-48, expect the log "intent 14, the Wi-Fi
   network's own channel", the group on that channel (`iw dev`), our address 192.168.49.1, the TV's from the
   neighbour table within 5 s, then "waiting for <TV> at 192.168.49.x on 192.168.49.1:7236" and the RTSP session.
   Time from Mirror to addresses: expect 3-8 s, plus the prompt; to the picture, about 1 s more. Then `luchctl stop`:
   the TEARDOWN, then "left the Wi-Fi Direct group".
4. The TV's "Allow?": answer after 20 s: one prompt, `asking` then up. Deny: "refused this computer".
5. Without the policy: the same through NetworkManager alone (intent 7): note who owns the group and whether the TV
   plays on 192.168.49.x.
6. Network on a DFS channel: the group on 2.4 GHz channel 6; note whether the TV finishes joining.
7. Roku: `owner` true in `luchctl wifi-direct`; the join gives a link and addresses; record whether RTSP starts.
8. Kill luchd during a session: the group is gone within seconds (`iw dev`, `nmcli connection show --active`).
9. A Luch receiver's `luchctl direct` while a Miracast session over Wi-Fi Direct is up or still connecting: refused in
   words before leaving the Wi-Fi.
10. Switch the TV off mid-show: the show ends within a second with "the Wi-Fi Direct group with <TV> ended ...", and
    no group is left.
