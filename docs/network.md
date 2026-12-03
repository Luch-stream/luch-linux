# Luch on a busy network

A mirrored screen is a few megabits a second, sound a few hundred kilobits, but both have to arrive on time: a sound
packet 100 ms late is a gap. On Wi-Fi the usual cause is not the bandwidth but a queue: a download to another device,
or to the TV itself, fills the access point's queue, and Luch's packets wait behind it. Luch marks its packets so that
Wi-Fi and a router can let them go first. This page says what it marks and how to make your network honour it.

## What Luch marks

| Stream | DSCP | Wi-Fi queue (WMM) |
| --- | --- | --- |
| Sound (UDP, sender to receiver) | CS6 (48) | voice (AC_VO) |
| Picture (UDP, sender to receiver) | CS5 (40) | video (AC_VI) |
| Input, pen and touch (UDP, receiver back to sender) | EF (46) | voice, or video on older Linux kernels and many phones |
| Google Cast, Miracast streams to a TV | CS5 (40) | video |
| AirPlay sound | CS6 (48) | voice |
| Control (TCP/TLS), files, pictures in a gallery | none | best effort |

How each system turns that into a Wi-Fi queue on its own radio:

- **Linux** (luchd, luch-recv): the kernel picks the queue from the DSCP (CS6 → voice, CS5 → video; EF → voice on
  kernels that follow RFC 8325, video on older ones). Nothing to set up.
- **macOS and iOS**: Apple's Wi-Fi does not read the DSCP. Luch also sets the socket's network service type (voice
  for sound and input, interactive video for the picture), which is what picks the queue there.
- **Windows**: Windows drops a DSCP an application sets by itself. Luch asks the Windows QoS service (qWAVE) instead:
  sound goes as "voice" (CS7 and 802.1p priority 7), the picture as "audio/video" (CS5, priority 5). For a session,
  Luch also puts the Wi-Fi adapter in media streaming mode (fewer background scans, no power save).
- **Android**: the phone marks its sound CS6 and picture CS5; most phones' Wi-Fi takes the queue from the top three
  bits of the DSCP. The TV app holds Android's low-latency Wi-Fi lock for the whole session.

## Make the router honour it

The marks above decide the queue *on the device that sends*. Packets the access point sends on (to the TV, say)
get their queue from the access point, so it matters what it does with the DSCP.

1. **Keep WMM on.** It is on by default and required for 802.11n and newer; some routers show it as "WMM" or "Wi-Fi
   multimedia". Without it there is one queue for everything.
2. **Let the access point map DSCP to WMM.** Access points running Linux (OpenWrt, and the firmware of most home
   routers) do this by default, as described for Linux above. Others have a setting such as "DSCP to WMM mapping",
   "QoS map" or "trust DSCP": map CS6 and EF to voice, CS5 and AF41 to video, as RFC 8325 recommends.
3. **Prefer 5 GHz** and put the TV on it: the air is quieter and the queues drain faster.
4. **Airtime fairness and AQL** (OpenWrt with mt76 or ath10k radios has them on): they keep one slow device from
   holding the air, which helps Luch more than any mark.
5. **Device priority.** A router's "QoS" or "gaming" page that lets you prioritise a device (by its MAC address):
   prioritise the TV and the computer that sends.

### SQM and cake

Luch's traffic stays on your home network; SQM (cake or fq_codel on the internet link) never sees it. SQM still
helps: a large download from the internet is held at the router to the speed of your line, so it no longer floods the
access point's Wi-Fi queue all at once. Shape both directions to about 90–95 % of the line's real speed.

If you shape a LAN or Wi-Fi interface with cake's `diffserv4`, note that it puts CS6 and CS5 both in its "voice"
tin, which keeps priority only up to a quarter of the shaped rate: a 4K picture can be more than that. Shape only the
internet link, or use `diffserv8`.

## On the computer that sends

Power save on the computer's own Wi-Fi delays what comes back to it (input, the receiver's reports) by up to a
beacon interval, about 100 ms. Luch keeps the radio busy with a steady stream while a session runs, which mostly keeps
it awake. To turn power save off for good on Linux with NetworkManager:

```sh
nmcli connection modify "<your Wi-Fi>" 802-11-wireless.powersave 2   # 2: off
iw dev wlan0 get power_save                                          # check (the device name may differ)
```

On the TV, the Luch app holds Android's low-latency Wi-Fi lock during a session; nothing to set.

## On a Linux receiver

luch-recv asks for a 4 MB receive buffer, room for a 4K key frame, but Linux gives an ordinary program no more than
`net.core.rmem_max` (often 208 KB, doubled). A larger one avoids losing a key frame's tail:

```sh
echo 'net.core.rmem_max = 8388608' | sudo tee /etc/sysctl.d/90-luch.conf && sudo sysctl --system
```

## What Luch does not use

- **ECN and L4S**: Luch's media is not ECN-capable yet; it adapts to loss and the receiver's reports instead.
- **SO_TXTIME / ETF** pacing: a picture's packets go in bursts of 16 with a 250 µs pause between bursts, so a key frame
  does not overflow the sender's queue. Sound has its own socket and its own Wi-Fi queue, so it does not wait behind a
  key frame on the sending side; on the access point it does only when the access point ignores the marks (step 2).
