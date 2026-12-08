//! The colour of a mirror's picture (PROTOCOL.md 4, `start.video.color`): SDR BT.709, or HDR (PQ or HLG in BT.2020,
//! 10 bits) when the sender's screen is HDR and the receiver's codec, decoder and screen all take it. The same rule in
//! every sender (luch-parity spec/hdr.json); the block goes into `start` and the same values into the bitstream.

use serde_json::{json, Value};

/// What a sender can give: `hdr` the transfers its screen is captured in, best first ("pq", "hlg"; empty for an SDR
/// screen, HDR off, or a platform without HDR capture), `ten_bit` the codecs (MIME) its encoder does in 10 bits.
#[derive(Debug, Clone, Copy)]
pub struct Sender<'a> {
    pub hdr: &'a [&'a str],
    pub ten_bit: &'a [&'a str],
}

/// A sender that sends SDR only (no HDR capture on its platform yet).
pub const SDR_ONLY: Sender<'static> = Sender {
    hdr: &[],
    ten_bit: &[],
};

/// The picture's colour as `start.video.color` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub primaries: &'static str,
    pub transfer: &'static str,
    pub matrix: &'static str,
    pub range: &'static str,
    pub bits: u8,
}

/// SDR: BT.709 primaries, transfer and matrix, limited range, 8 bits.
pub const SDR: Color = Color {
    primaries: "bt709",
    transfer: "bt709",
    matrix: "bt709",
    range: "limited",
    bits: 8,
};
/// HDR10's signal: BT.2020, SMPTE ST 2084 (PQ), non-constant luminance, limited range, 10 bits.
pub const PQ: Color = Color {
    primaries: "bt2020",
    transfer: "pq",
    matrix: "bt2020nc",
    range: "limited",
    bits: 10,
};
/// HLG (ARIB STD-B67) in BT.2020, limited range, 10 bits.
pub const HLG: Color = Color {
    transfer: "hlg",
    ..PQ
};

impl Color {
    /// The `color` object of `start.video`.
    pub fn json(&self) -> Value {
        json!({"primaries": self.primaries, "transfer": self.transfer, "matrix": self.matrix,
               "range": self.range, "bits": self.bits})
    }

    pub fn is_hdr(&self) -> bool {
        self.transfer != SDR.transfer
    }
}

/// The rule's answer: the colour, whether the sender's HDR screen goes as its SDR rendering (`tone_map`: the system's
/// SDR version is captured, never an HDR signal marked SDR), and why (for the log).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub color: Color,
    pub tone_map: bool,
    pub why: &'static str,
}

/// The HDR types the receiver's screen shows (`hw.display.hdr`): a list of names; an older receiver's `true` is
/// HDR10, `false` or anything else none.
fn screen_types(welcome: &Value) -> Vec<&str> {
    match &welcome["hw"]["display"]["hdr"] {
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        Value::Bool(true) => vec!["hdr10"],
        _ => Vec::new(),
    }
}

/// Whether a screen showing `types` takes `transfer`: PQ with HDR10 or HDR10+, HLG with HLG. Dolby Vision alone
/// does not vouch for plain PQ.
fn shows(types: &[&str], transfer: &str) -> bool {
    match transfer {
        "pq" => types.iter().any(|t| *t == "hdr10" || *t == "hdr10plus"),
        "hlg" => types.contains(&"hlg"),
        _ => false,
    }
}

/// The colour of a picture in `codec` (MIME) to the receiver of `welcome`, from `sender` (spec/hdr.json, design in
/// PROTOCOL.md 4): HDR only when the sender's screen is HDR, the codec is HEVC or AV1, the receiver's decoder says
/// `10bit: true` for it, the sender encodes it in 10 bits and the receiver's screen shows one of the sender's
/// transfers (the sender's order first). Else SDR BT.709.
pub fn choose(welcome: &Value, codec: &str, sender: &Sender) -> Choice {
    let sdr = |why| Choice {
        color: SDR,
        tone_map: !sender.hdr.is_empty(),
        why,
    };
    if sender.hdr.is_empty() {
        return sdr("this screen is SDR");
    }
    if codec != crate::session::HEVC && codec != crate::session::AV1 {
        return sdr("HDR goes in HEVC or AV1 only");
    }
    if welcome["hw"]["video"][codec]["10bit"] != Value::Bool(true) {
        return sdr("the receiver's decoder does not say it takes 10 bits");
    }
    if !sender.ten_bit.contains(&codec) {
        return sdr("this encoder does not do 10 bits of the codec");
    }
    let types = screen_types(welcome);
    for t in sender.hdr {
        if shows(&types, t) {
            let color = if *t == "hlg" { HLG } else { PQ };
            return Choice {
                color,
                tone_map: false,
                why: "HDR all the way",
            };
        }
    }
    sdr("the receiver's screen shows no HDR this screen is captured in")
}

/// Puts `video.color` into a mirror's `start` for its codec (no `video`: nothing).
pub fn put(start: &mut Value, welcome: &Value, sender: &Sender) {
    let Some(codec) = start["video"]["codec"].as_str().map(str::to_string) else {
        return;
    };
    start["video"]["color"] = choose(welcome, &codec, sender).color.json();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row of luch-parity's spec/hdr.json (copied as color_cases.json).
    #[test]
    fn the_parity_table() {
        let spec: Value = serde_json::from_str(include_str!("color_cases.json")).unwrap();
        let cases = spec["cases"].as_array().unwrap();
        assert!(cases.len() >= 27);
        for c in cases {
            let strs = |k: &str| -> Vec<&str> {
                c["sender"][k]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect()
            };
            let (hdr, ten) = (strs("hdr"), strs("ten_bit"));
            let got = choose(
                &c["welcome"],
                c["codec"].as_str().unwrap(),
                &Sender {
                    hdr: &hdr,
                    ten_bit: &ten,
                },
            );
            let want = &spec["colors"][c["want"].as_str().unwrap()];
            assert_eq!(got.color.json(), *want, "{}: {}", c["id"], got.why);
            assert_eq!(got.tone_map, c["tone_map"] == true, "{} tone_map", c["id"]);
        }
    }

    /// The three blocks are what protocol/schema/start.json takes, in a start as a sender makes it.
    #[test]
    fn the_blocks_validate_in_a_start() {
        for c in [SDR, PQ, HLG] {
            let s = json!({"t": "start", "mode": "mirror", "video": {"codec": "video/hevc", "width": 3840,
                "height": 2160, "fps": 60, "color": c.json()}});
            crate::schema::assert_valid("start", &s);
        }
    }

    #[test]
    fn the_blocks_are_the_protocols() {
        assert_eq!(
            SDR.json(),
            json!({"primaries": "bt709", "transfer": "bt709", "matrix": "bt709", "range": "limited", "bits": 8})
        );
        assert_eq!(HLG.json()["transfer"], "hlg");
        assert_eq!(HLG.json()["bits"], 10);
        assert!(PQ.is_hdr() && !SDR.is_hdr());
    }

    #[test]
    fn put_follows_the_codec_and_leaves_sound_only_alone() {
        let w = json!({"hw": {"display": {"hdr": ["hdr10"]}, "video": {"video/hevc": {"10bit": true}}}});
        let hdr = Sender {
            hdr: &["pq"],
            ten_bit: &["video/hevc"],
        };
        let mut s = json!({"t": "start", "mode": "mirror", "video": {"codec": "video/hevc"}});
        put(&mut s, &w, &hdr);
        assert_eq!(s["video"]["color"]["transfer"], "pq");
        s["video"]["codec"] = json!("video/avc");
        put(&mut s, &w, &hdr);
        assert_eq!(s["video"]["color"], SDR.json());
        let mut sound = json!({"t": "start", "mode": "audio"});
        put(&mut sound, &w, &hdr);
        assert!(sound.get("video").is_none());
    }
}
