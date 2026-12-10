//! Which channel a group should be on, and what the radio can do: read from `iw` (its listing needs no root), with a
//! cautious guess when `iw` is missing.
//!
//! The rule: a group on the channel this computer's Wi-Fi is already on (one channel, no switching: the lowest
//! latency, and some TVs do not finish joining while the source hops between channels); when that channel cannot
//! carry a group (radar detection, or "no IR": nothing may start a network there, as on every 5 GHz channel of a
//! laptop that does not know its country), 2.4 GHz channel 6, then 1 or 11; else the driver's choice.

use std::process::Command;

/// One channel as `iw list` gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chan {
    pub freq: u32,
    pub disabled: bool,
    /// "no IR" (or the older "passive scanning", "no IBSS"): this computer may not start a network there, unless
    /// the regulatory rules let it next to a network it is on (IR-concurrent).
    pub no_ir: bool,
    pub radar: bool,
}

/// An interface combination: how many interfaces of which kinds may run together, and on how many channels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    pub limits: Vec<(Vec<String>, u32)>,
    pub total: u32,
    pub channels: u32,
}

/// What the first Wi-Fi radio can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Phy {
    pub modes: Vec<String>,
    pub combos: Vec<Combo>,
    pub chans: Vec<Chan>,
}

impl Phy {
    /// Whether the driver does Wi-Fi Direct at all (group owner and client modes).
    pub fn p2p(&self) -> bool {
        ["P2P-GO", "P2P-client"]
            .iter()
            .all(|m| self.modes.iter().any(|x| x == m))
    }

    pub fn chan(&self, freq: u32) -> Option<&Chan> {
        self.chans.iter().find(|c| c.freq == freq)
    }
}

/// Whether the Wi-Fi stays on its network while a group is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Concurrency {
    /// The driver says nothing about it.
    Unknown,
    /// No: the network drops for the session.
    Never,
    /// Yes, if the group is on the network's channel.
    SameChannel,
    /// Yes, on any channel (the radio switches between them, which costs some latency).
    AnyChannel,
}

impl Concurrency {
    pub fn as_str(self) -> &'static str {
        match self {
            Concurrency::Unknown => "unknown",
            Concurrency::Never => "never",
            Concurrency::SameChannel => "same-channel",
            Concurrency::AnyChannel => "any-channel",
        }
    }
}

impl Phy {
    pub fn concurrency(&self) -> Concurrency {
        if self.combos.is_empty() {
            return Concurrency::Unknown;
        }
        let allows = |c: &Combo, kind: &str| {
            c.limits
                .iter()
                .any(|(k, n)| *n > 0 && k.iter().any(|x| x == kind))
        };
        let channels = self
            .combos
            .iter()
            .filter(|c| {
                c.total >= 2
                    && allows(c, "managed")
                    && (allows(c, "P2P-GO") || allows(c, "P2P-client"))
            })
            .map(|c| c.channels)
            .max();
        match channels {
            None => Concurrency::Never,
            Some(n) if n >= 2 => Concurrency::AnyChannel,
            Some(_) => Concurrency::SameChannel,
        }
    }
}

/// Reads the first radio of `iw list`.
pub fn parse_phy(text: &str) -> Option<Phy> {
    let mut phy = Phy::default();
    let mut section = "";
    let mut seen = 0;
    let mut combo = String::new();
    let flush = |combo: &mut String, phy: &mut Phy| {
        if let Some(c) = parse_combo(combo) {
            phy.combos.push(c);
        }
        combo.clear();
    };
    for line in text.lines() {
        if line.starts_with("Wiphy ") {
            seen += 1;
            if seen > 1 {
                break;
            }
            continue;
        }
        let t = line.trim();
        let indent = line.len() - line.trim_start().len();
        if t.ends_with(':') && indent <= 1 {
            flush(&mut combo, &mut phy);
            section = match t {
                "Supported interface modes:" => "modes",
                "valid interface combinations:" => "combos",
                _ => "",
            };
            continue;
        }
        if let Some(c) = freq_line(t) {
            phy.chans.push(c);
            continue;
        }
        match section {
            "modes" => match t.strip_prefix("* ") {
                Some(m) if indent >= 2 => phy.modes.push(m.to_string()),
                _ => section = "",
            },
            "combos" if indent >= 2 && !t.is_empty() => {
                if t.starts_with("* ") {
                    flush(&mut combo, &mut phy);
                }
                combo.push_str(t.trim_start_matches("* "));
                combo.push(' ');
            }
            "combos" => {
                flush(&mut combo, &mut phy);
                section = "";
            }
            _ => {}
        }
    }
    flush(&mut combo, &mut phy);
    (seen > 0).then_some(phy)
}

/// `* 5260.0 MHz [52] (22.0 dBm) (no IR, radar detection)`, `* 2484 MHz [14] (disabled)`.
fn freq_line(t: &str) -> Option<Chan> {
    let rest = t.strip_prefix("* ")?;
    let (num, after) = rest.split_once(" MHz [")?;
    let freq = num.trim().parse::<f32>().ok()? as u32;
    let flags = after.to_lowercase();
    Some(Chan {
        freq,
        disabled: flags.contains("(disabled)"),
        no_ir: ["no ir", "passive scan", "no ibss"]
            .iter()
            .any(|f| flags.contains(f)),
        radar: flags.contains("radar"),
    })
}

/// `#{ managed } <= 1, #{ P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1, total <= 3, #channels <= 2`.
fn parse_combo(s: &str) -> Option<Combo> {
    let mut c = Combo {
        limits: vec![],
        total: 0,
        channels: 1,
    };
    let mut rest = s.trim();
    if rest.is_empty() {
        return None;
    }
    while let Some(open) = rest.find("#{") {
        let close = rest[open..].find('}')? + open;
        let kinds: Vec<String> = rest[open + 2..close]
            .split(',')
            .map(|k| k.trim().to_string())
            .collect();
        let n = number_after(&rest[close..], "<=")?;
        c.limits.push((kinds, n));
        rest = &rest[close + 1..];
    }
    c.total = number_after(s, "total <=")?;
    if let Some(n) = number_after(s, "#channels <=") {
        c.channels = n;
    }
    Some(c)
}

fn number_after(s: &str, key: &str) -> Option<u32> {
    let i = s.find(key)? + key.len();
    s[i..]
        .trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The frequency the Wi-Fi network is on, from `iw dev`: (interface, MHz) of the first managed interface with one.
pub fn parse_dev(text: &str) -> Option<(String, u32)> {
    // (interface, managed, MHz) of the interface being read.
    let mut cur: Option<(String, bool, Option<u32>)> = None;
    let done = |c: &Option<(String, bool, Option<u32>)>| {
        c.as_ref()
            .filter(|c| c.1)
            .and_then(|c| Some((c.0.clone(), c.2?)))
    };
    for line in text.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix("Interface ") {
            if let Some(f) = done(&cur) {
                return Some(f);
            }
            cur = Some((name.to_string(), false, None));
        } else if let Some(c) = cur.as_mut() {
            if t == "type managed" {
                c.1 = true;
            } else if let Some(rest) = t.strip_prefix("channel ") {
                // "52 (5260 MHz), width: ..."
                c.2 = rest
                    .split_once('(')
                    .and_then(|(_, r)| r.split(' ').next()?.parse::<f32>().ok())
                    .map(|m| m as u32);
            }
        }
    }
    done(&cur)
}

/// The radio and the Wi-Fi network's frequency, through `iw` (found on PATH or in the sbin directories).
pub fn read() -> (Option<Phy>, Option<(String, u32)>) {
    let iw = ["iw", "/usr/sbin/iw", "/sbin/iw"]
        .into_iter()
        .find_map(|p| {
            Command::new(p)
                .arg("--version")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|_| p)
        });
    let Some(iw) = iw else { return (None, None) };
    let out = |args: &[&str]| {
        Command::new(iw)
            .args(args)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    (parse_phy(&out(&["list"])), parse_dev(&out(&["dev"])))
}

/// The social channel (1, 6 or 11) a frequency is, if it is one: where a search listens without leaving a Wi-Fi
/// network on it.
pub fn social(freq: u32) -> Option<u8> {
    match freq {
        2412 => Some(1),
        2437 => Some(6),
        2462 => Some(11),
        _ => None,
    }
}

/// The operating class and channel number of a frequency (802.11 annex E, 20 MHz), as wpa_supplicant's
/// `OperRegClass` and `OperChannel` take them.
pub fn class_and_channel(freq: u32) -> Option<(u8, u8)> {
    let (class, base) = match freq {
        2412..=2472 => (81, 2407),
        2484 => return Some((82, 14)),
        5180..=5240 => (115, 5000),
        5260..=5320 => (118, 5000),
        5500..=5720 => (121, 5000),
        5745..=5805 => (124, 5000),
        5825..=5885 => (125, 5000),
        5955..=7115 => (131, 5950),
        _ => return None,
    };
    Some((class, ((freq - base) / 5) as u8))
}

/// Where a group of ours should be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    /// None: the driver chooses.
    pub freq: Option<u32>,
    /// On the Wi-Fi network's channel: no switching.
    pub same: bool,
    pub why: String,
}

/// Without `iw`: 5 GHz channels with radar detection (52-144) never carry a group; the others are tried.
fn guess_ok(freq: u32) -> bool {
    !(5250..=5730).contains(&freq) && class_and_channel(freq).is_some() && freq < 5900
}

/// The channel for a group this computer owns, next to the Wi-Fi network on `sta` MHz (None: not connected).
pub fn pick_go(sta: Option<u32>, phy: Option<&Phy>) -> Pick {
    let phy = phy.filter(|p| !p.chans.is_empty());
    let can_own = |f: u32, beside_sta: bool| match phy.and_then(|p| p.chan(f)) {
        Some(c) => !c.disabled && !c.radar && (!c.no_ir || beside_sta),
        None => phy.is_none() && guess_ok(f),
    };
    if let Some(f) = sta {
        if can_own(f, true) {
            return Pick {
                freq: Some(f),
                same: true,
                why: format!(
                    "the Wi-Fi network's own channel ({}): no switching",
                    describe(f)
                ),
            };
        }
    }
    let why_not = match sta {
        Some(f) => format!(
            "the Wi-Fi network's channel ({}) cannot carry a group",
            describe(f)
        ),
        None => "no Wi-Fi network to share a channel with".into(),
    };
    for f in [2437, 2412, 2462] {
        if can_own(f, false) {
            return Pick {
                freq: Some(f),
                same: false,
                why: format!("{why_not}: {}", describe(f)),
            };
        }
    }
    Pick {
        freq: None,
        same: false,
        why: format!("{why_not}, nor 2.4 GHz: the driver chooses"),
    }
}

/// Whether this computer can join a network on `freq` at all (a client may use "no IR" channels, not disabled ones
/// or ones the radio lacks). The reason in words when not.
pub fn can_join(freq: u32, phy: Option<&Phy>) -> Result<(), String> {
    let Some(phy) = phy.filter(|p| !p.chans.is_empty()) else {
        return Ok(());
    };
    match phy.chan(freq) {
        Some(c) if !c.disabled => Ok(()),
        Some(_) => Err(format!(
            "{} is switched off on this computer's Wi-Fi (its country rules)",
            describe(freq)
        )),
        None if freq > 4900 && !phy.chans.iter().any(|c| c.freq > 4900) => Err(format!(
            "this computer's Wi-Fi has no 5 GHz, and the TV's network is on {}",
            describe(freq)
        )),
        None => Err(format!(
            "this computer's Wi-Fi cannot use {}",
            describe(freq)
        )),
    }
}

/// "5 GHz channel 52", "2.4 GHz channel 6".
pub fn describe(freq: u32) -> String {
    let band = match freq {
        2400..=2500 => "2.4 GHz",
        4900..=5900 => "5 GHz",
        5925..=7125 => "6 GHz",
        _ => return format!("{freq} MHz"),
    };
    let ch = match freq {
        2484 => 14,
        2412..=2472 => (freq - 2407) / 5,
        4910..=5885 => (freq - 5000) / 5,
        5955..=7115 => (freq - 5950) / 5,
        _ => return format!("{band} ({freq} MHz)"),
    };
    format!("{band} channel {ch}")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `iw list` of an Intel card (iwlwifi) in a laptop that has not learned its country: every 5 GHz channel is
    /// "no IR", those from 52 up also need radar detection. Trimmed; the layout is iw's.
    pub(crate) const INTEL: &str = "Wiphy phy0
\twiphy index: 0
\tmax # scan SSIDs: 20
\tSupported Ciphers:
\t\t* WEP40 (00-0f-ac:1)
\tAvailable Antennas: TX 0x3 RX 0x3
\tSupported interface modes:
\t\t * IBSS
\t\t * managed
\t\t * AP
\t\t * AP/VLAN
\t\t * monitor
\t\t * P2P-client
\t\t * P2P-GO
\t\t * P2P-device
\tBand 1:
\t\tCapabilities: 0x19ef
\t\tFrequencies:
\t\t\t* 2412.0 MHz [1] (22.0 dBm)
\t\t\t* 2437.0 MHz [6] (22.0 dBm)
\t\t\t* 2462.0 MHz [11] (22.0 dBm)
\t\t\t* 2484.0 MHz [14] (disabled)
\tBand 2:
\t\tFrequencies:
\t\t\t* 5180.0 MHz [36] (22.0 dBm) (no IR)
\t\t\t* 5240.0 MHz [48] (22.0 dBm) (no IR)
\t\t\t* 5260.0 MHz [52] (22.0 dBm) (no IR, radar detection)
\t\t\t* 5340.0 MHz [68] (disabled)
\t\t\t* 5745.0 MHz [149] (22.0 dBm) (no IR)
\tSupported commands:
\t\t * new_interface
\tvalid interface combinations:
\t\t * #{ managed } <= 1, #{ P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1,
\t\t   total <= 3, #channels <= 2
\t\t * #{ managed } <= 1, #{ AP, P2P-client, P2P-GO } <= 1, #{ P2P-device } <= 1,
\t\t   total <= 3, #channels <= 1
\tHT Capability overrides:
\t\t * MCS: ff ff ff ff ff ff ff ff ff ff
\tDevice supports TX status socket option.
Wiphy phy1
\tSupported interface modes:
\t\t * managed
";

    /// A Realtek card on rtw88: managed and AP, no Wi-Fi Direct; one interface at a time.
    const RTW88: &str = "Wiphy phy0
\tSupported interface modes:
\t\t * managed
\t\t * AP
\t\t * monitor
\tBand 1:
\t\tFrequencies:
\t\t\t* 2412 MHz [1] (20.0 dBm)
\t\t\t* 2437 MHz [6] (20.0 dBm)
\tvalid interface combinations:
\t\t * #{ managed } <= 1, #{ AP } <= 1,
\t\t   total <= 1, #channels <= 1
";

    const DEV: &str = "phy#0
\tUnnamed/non-netdev interface
\t\twdev 0x7
\t\taddr 02:00:00:00:00:07
\t\ttype P2P-device
\tInterface wlan0
\t\tifindex 3
\t\twdev 0x1
\t\taddr 02:00:00:00:00:01
\t\tssid Home
\t\ttype managed
\t\tchannel 52 (5260 MHz), width: 160 MHz, center1: 5250 MHz
\t\ttxpower 20.00 dBm
";

    pub(crate) fn intel() -> Phy {
        parse_phy(INTEL).unwrap()
    }

    #[test]
    fn the_radio_is_read_from_iw() {
        let p = intel();
        assert!(p.p2p());
        assert_eq!(p.modes.len(), 8);
        assert_eq!(p.combos.len(), 2);
        assert_eq!(
            p.combos[0],
            Combo {
                limits: vec![
                    (vec!["managed".into()], 1),
                    (vec!["P2P-client".into(), "P2P-GO".into()], 1),
                    (vec!["P2P-device".into()], 1)
                ],
                total: 3,
                channels: 2
            }
        );
        assert_eq!(p.concurrency(), Concurrency::AnyChannel);
        assert_eq!(
            p.chan(5260),
            Some(&Chan {
                freq: 5260,
                disabled: false,
                no_ir: true,
                radar: true
            })
        );
        assert!(p.chan(2484).unwrap().disabled);
        assert_eq!(p.chans.len(), 9);

        let r = parse_phy(RTW88).unwrap();
        assert!(!r.p2p());
        assert_eq!(r.concurrency(), Concurrency::Never);
        assert_eq!(parse_phy("command failed: No such device"), None);
        assert_eq!(parse_dev(DEV), Some(("wlan0".into(), 5260)));
        assert_eq!(
            parse_dev("phy#0\n\tInterface wlan0\n\t\ttype managed\n"),
            None
        );
    }

    #[test]
    fn a_group_goes_on_the_wifi_s_channel_when_it_can() {
        let p = intel();
        // On 2.4 GHz channel 11: the same channel.
        let k = pick_go(Some(2462), Some(&p));
        assert_eq!((k.freq, k.same), (Some(2462), true));
        // On 5 GHz channel 36, "no IR" but not radar: beside the network the rules allow it (IR-concurrent).
        assert_eq!(pick_go(Some(5180), Some(&p)).freq, Some(5180));
        // On channel 52 (radar): never there; 2.4 GHz channel 6 instead.
        let k = pick_go(Some(5260), Some(&p));
        assert_eq!((k.freq, k.same), (Some(2437), false));
        assert_eq!(
            k.why,
            "the Wi-Fi network's channel (5 GHz channel 52) cannot carry a group: 2.4 GHz channel 6"
        );
        // Not on a network: never a "no IR" 5 GHz channel, so 2.4 GHz.
        assert_eq!(pick_go(None, Some(&p)).freq, Some(2437));
        // Channel 6 switched off: then 1.
        let mut q = p.clone();
        q.chans.retain(|c| c.freq != 2437);
        assert_eq!(pick_go(Some(5260), Some(&q)).freq, Some(2412));
        // Nothing allowed: the driver chooses.
        q.chans.iter_mut().for_each(|c| c.no_ir = true);
        assert_eq!(pick_go(None, Some(&q)).freq, None);
    }

    #[test]
    fn without_iw_it_guesses_carefully() {
        assert_eq!(pick_go(Some(5180), None).freq, Some(5180));
        assert_eq!(pick_go(Some(5745), None).freq, Some(5745));
        assert_eq!(pick_go(Some(5500), None).freq, Some(2437));
        assert_eq!(pick_go(Some(6115), None).freq, Some(2437));
        assert_eq!(pick_go(None, None).freq, Some(2437));
    }

    #[test]
    fn channels_are_named_for_wpa_supplicant_and_people() {
        assert_eq!(class_and_channel(2437), Some((81, 6)));
        assert_eq!(class_and_channel(5180), Some((115, 36)));
        assert_eq!(class_and_channel(5260), Some((118, 52)));
        assert_eq!(class_and_channel(5745), Some((124, 149)));
        assert_eq!(class_and_channel(5825), Some((125, 165)));
        assert_eq!(class_and_channel(1000), None);
        assert_eq!(describe(5745), "5 GHz channel 149");
        assert_eq!(describe(2412), "2.4 GHz channel 1");
    }

    #[test]
    fn a_tv_network_this_wifi_cannot_use_is_said_before_leaving() {
        let p = intel();
        assert_eq!(can_join(5260, Some(&p)), Ok(()));
        assert_eq!(
            can_join(5340, Some(&p)),
            Err(
                "5 GHz channel 68 is switched off on this computer's Wi-Fi (its country rules)"
                    .into()
            )
        );
        let r = parse_phy(RTW88).unwrap();
        assert_eq!(
            can_join(5180, Some(&r)),
            Err(
                "this computer's Wi-Fi has no 5 GHz, and the TV's network is on 5 GHz channel 36"
                    .into()
            )
        );
        assert_eq!(can_join(5180, None), Ok(()));
    }
}
