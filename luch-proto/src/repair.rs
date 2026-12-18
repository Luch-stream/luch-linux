//! How a session's sound is protected against loss (PROTOCOL.md 4, audio, "Redundancy" and "The code"): not at all,
//! by copies of earlier frames (`red`), or by the sliding-window code (`fec`). What a person asks for
//! (`luchctl audio repair`, `LUCH_AUDIO_REPAIR`), what a receiver's welcome says it decodes (`hw.audio_code`), what
//! `start`'s `audio.repair` tells it, and the names the stats carry. Pure code, shared by luchd, luch-recv and
//! luchctl.

use crate::fec::{MAX_REPAIRS, MAX_WINDOW};
use serde_json::{json, Value};

/// The code's parameters when only `code` is asked for: over the 4 frames before, one symbol a packet. In the
/// simulations (docs/audio.md) the least bytes and lag for losses that come one at a time.
pub const DEFAULT_CODE: (u8, u8) = (4, 1);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// Nothing but the frames themselves.
    None,
    /// Copies of earlier frames in every packet (`red`): the default.
    Copies,
    /// The sliding-window code (`fec`): `repairs` symbols a packet over the `window` frames before it. `wait_ms`: how
    /// long the receiver's playout waits for a frame to come back (None: one frame's length, what a single loss
    /// takes).
    Code {
        window: u8,
        repairs: u8,
        wait_ms: Option<f64>,
    },
}

/// What a receiver decodes of the code: `hw.audio_code` in its welcome, the longest window and the most symbols a
/// packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decodes {
    pub window: u8,
    pub repairs: u8,
}

impl Decodes {
    /// What luch-recv decodes.
    pub const OURS: Decodes = Decodes {
        window: MAX_WINDOW,
        repairs: MAX_REPAIRS,
    };

    /// `hw.audio_code` of a welcome; None when it has none (every receiver before the code, and every one that is not
    /// luch-recv).
    pub fn of(welcome: &Value) -> Option<Decodes> {
        let c = &welcome["hw"]["audio_code"];
        let n = |k: &str| c[k].as_u64().filter(|v| (1..=255).contains(v));
        Some(Decodes {
            window: n("window")? as u8,
            repairs: n("repairs")? as u8,
        })
    }

    pub fn to_value(self) -> Value {
        json!({"window": self.window, "repairs": self.repairs})
    }

    fn takes(self, window: u8, repairs: u8) -> bool {
        window <= self.window && repairs <= self.repairs
    }
}

impl Mode {
    /// A person's word for it: `none`, `copies`, `code`, `code:W:R` or `code:W:R:WAIT` (WAIT in ms). None for
    /// anything else, a window or a count of symbols out of range included.
    pub fn parse(word: &str) -> Option<Mode> {
        let mut parts = word.trim().split(':');
        match parts.next()? {
            "none" => parts.next().is_none().then_some(Mode::None),
            "copies" => parts.next().is_none().then_some(Mode::Copies),
            "code" => {
                let (mut window, mut repairs) = DEFAULT_CODE;
                let mut wait_ms = None;
                if let Some(w) = parts.next() {
                    window = w.parse().ok()?;
                    repairs = parts.next()?.parse().ok()?;
                    if let Some(ms) = parts.next() {
                        wait_ms = Some(
                            ms.parse::<f64>()
                                .ok()
                                .filter(|m| (0.0..=100.0).contains(m))?,
                        );
                    }
                }
                let fine = (1..=MAX_WINDOW).contains(&window)
                    && (1..=MAX_REPAIRS).contains(&repairs)
                    && parts.next().is_none();
                fine.then_some(Mode::Code {
                    window,
                    repairs,
                    wait_ms,
                })
            }
            _ => None,
        }
    }

    /// The word `parse` reads back.
    pub fn word(&self) -> String {
        match self {
            Mode::None => "none".into(),
            Mode::Copies => "copies".into(),
            Mode::Code {
                window,
                repairs,
                wait_ms: None,
            } => format!("code:{window}:{repairs}"),
            Mode::Code {
                window,
                repairs,
                wait_ms: Some(ms),
            } => format!("code:{window}:{repairs}:{ms}"),
        }
    }

    /// The stats' name for it: `none`, `copies` or `code`.
    pub fn name(&self) -> &'static str {
        match self {
            Mode::None => "none",
            Mode::Copies => "copies",
            Mode::Code { .. } => "code",
        }
    }

    /// What a session's sound really gets, of what was asked for: `opus` (the sound is Opus: raw PCM leaves no room
    /// for a copy or a symbol), `red` (every receiver of the sound reads copies) and `decodes` (what each of them
    /// decodes of the code). The code only when all of them decode these parameters, else copies; copies only when
    /// all read them.
    pub fn agree(self, opus: bool, red: bool, decodes: &[Option<Decodes>]) -> Mode {
        if !opus || decodes.is_empty() {
            return Mode::None;
        }
        match self {
            Mode::Code {
                window, repairs, ..
            } if decodes
                .iter()
                .all(|d| d.is_some_and(|d| d.takes(window, repairs))) =>
            {
                self
            }
            Mode::None => Mode::None,
            _ if red => Mode::Copies,
            _ => Mode::None,
        }
    }

    /// What one receiver gets of a session's mode when it joins later: the same if it reads it, copies in place of
    /// a code it does not decode, else nothing.
    pub fn for_one(self, red: bool, decodes: Option<Decodes>) -> Mode {
        self.agree(true, red, &[decodes])
    }

    /// How long the playout waits for a frame to come back, in µs, with frames of `frame_ms`: the told wait, else
    /// one frame's length (the next packet's symbol brings a single lost frame back).
    pub fn wait_us(&self, frame_ms: f64) -> i64 {
        match self {
            Mode::Code { wait_ms, .. } => (wait_ms.unwrap_or(frame_ms) * 1000.0).round() as i64,
            _ => 0,
        }
    }

    /// `start`'s `audio.repair`.
    pub fn to_value(&self) -> Value {
        match self {
            Mode::Code {
                window,
                repairs,
                wait_ms,
            } => {
                let mut v = json!({"mode": "code", "window": window, "repairs": repairs});
                if let Some(ms) = wait_ms {
                    v["wait_ms"] = json!(ms);
                }
                v
            }
            m => json!({"mode": m.name()}),
        }
    }

    /// `start`'s `audio` block read back: None when it says nothing of the repair (an older sender: copies ride
    /// when the packets' flags say so), or says something this reader does not know.
    pub fn of_start(audio: &Value) -> Option<Mode> {
        let r = &audio["repair"];
        match r["mode"].as_str()? {
            "none" => Some(Mode::None),
            "copies" => Some(Mode::Copies),
            "code" => {
                let n = |k: &str, max: u8| r[k].as_u64().filter(|v| (1..=max as u64).contains(v));
                Some(Mode::Code {
                    window: n("window", MAX_WINDOW)? as u8,
                    repairs: n("repairs", MAX_REPAIRS)? as u8,
                    wait_ms: r["wait_ms"].as_f64().filter(|m| (0.0..=100.0).contains(m)),
                })
            }
            _ => None,
        }
    }
}

/// The sound's numbers as one line, for the log when a session ends, for `luchctl stats` and for a report: from the
/// sender's `audio` (luchd's Stats, `sender.audio`) and the receiver's (`stats.audio`), either of which may be
/// missing (Null). None when neither says anything of the repair.
pub fn summary(sender: &Value, receiver: &Value) -> Option<String> {
    let n = |v: &Value| match v.as_f64() {
        Some(f) if f.fract() == 0.0 => format!("{f:.0}"),
        Some(f) => format!("{f:.1}"),
        None => "–".into(),
    };
    let mode = |a: &Value| {
        let name = a["repair"].as_str()?;
        Some(match name {
            "code" => format!(
                "code (window {}, {} a packet, waits {} ms)",
                n(&a["repair_window"]),
                n(&a["repair_repairs"]),
                n(&a["repair_wait_ms"])
            ),
            other => other.to_string(),
        })
    };
    let mut parts = Vec::new();
    if let Some(m) = mode(receiver).or_else(|| mode(sender)) {
        parts.push(format!("repair {m}"));
    }
    if sender["frames"].is_number() {
        parts.push(format!(
            "sent {} frames, {} B a packet",
            n(&sender["frames"]),
            n(&sender["bytes_per_packet"])
        ));
    }
    if receiver["frames"].is_number() {
        parts.push(format!(
            "received {} ({} B a packet), lost {}",
            n(&receiver["frames"]),
            n(&receiver["bytes_per_packet"]),
            n(&receiver["frames_lost"])
        ));
        // The code's own numbers only where it was at work: with copies they are all 0.
        parts.push(
            if receiver["repair"] == "code" || receiver["code_symbols"].as_u64() > Some(0) {
                format!(
                    "played from a copy {}, from the code {} (it brought back {} with {} symbols)",
                    n(&receiver["repaired_copy"]),
                    n(&receiver["repaired_code"]),
                    n(&receiver["code_recovered"]),
                    n(&receiver["code_symbols"])
                )
            } else {
                format!("played from a copy {}", n(&receiver["repaired_copy"]))
            },
        );
        parts.push(format!(
            "concealed {} ms, stretched {} ms, left out {} periods, underruns {}",
            n(&receiver["concealed_ms"]),
            n(&receiver["stretched_ms"]),
            n(&receiver["accelerated"]),
            n(&receiver["underruns"])
        ));
        parts.push(format!(
            "lag p50 {} ms, p95 {} ms",
            n(&receiver["lag_ms_p50"]),
            n(&receiver["lag_ms_p95"])
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W4R1: Mode = Mode::Code {
        window: 4,
        repairs: 1,
        wait_ms: None,
    };

    #[test]
    fn a_persons_word_is_read_and_written_back_the_same() {
        assert_eq!(Mode::parse("none"), Some(Mode::None));
        assert_eq!(Mode::parse("copies"), Some(Mode::Copies));
        assert_eq!(Mode::parse("code"), Some(W4R1));
        assert_eq!(
            Mode::parse("code:16:3"),
            Some(Mode::Code {
                window: 16,
                repairs: 3,
                wait_ms: None
            })
        );
        assert_eq!(
            Mode::parse("code:8:2:10"),
            Some(Mode::Code {
                window: 8,
                repairs: 2,
                wait_ms: Some(10.0)
            })
        );
        for word in ["none", "copies", "code:4:1", "code:16:3", "code:8:2:2.5"] {
            assert_eq!(Mode::parse(word).unwrap().word(), word);
        }
        for bad in [
            "",
            "fec",
            "code:4",
            "code:0:1",
            "code:33:1",
            "code:4:0",
            "code:4:5",
            "code:4:1:-1",
            "code:4:1:500",
            "code:4:1:5:6",
            "copies:2",
            "code:x:1",
        ] {
            assert_eq!(Mode::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_welcome_says_what_is_decoded_and_an_older_one_nothing() {
        let w = json!({"hw": {"audio_red": true, "audio_code": Decodes::OURS.to_value()}});
        assert_eq!(Decodes::of(&w), Some(Decodes::OURS));
        assert_eq!(Decodes::of(&json!({"hw": {"audio_red": true}})), None);
        assert_eq!(Decodes::of(&json!({})), None);
        // Half said, or of the wrong type: unknown, as any field read leniently.
        assert_eq!(Decodes::of(&json!({"hw": {"audio_code": true}})), None);
        assert_eq!(
            Decodes::of(&json!({"hw": {"audio_code": {"window": 8}}})),
            None
        );
        assert_eq!(
            Decodes::of(&json!({"hw": {"audio_code": {"window": 0, "repairs": 1}}})),
            None
        );
    }

    #[test]
    fn a_receiver_without_the_capability_gets_copies_and_one_without_either_nothing() {
        let ours = Some(Decodes::OURS);
        assert_eq!(W4R1.agree(true, true, &[ours]), W4R1);
        assert_eq!(W4R1.agree(true, true, &[None]), Mode::Copies);
        assert_eq!(W4R1.agree(true, false, &[None]), Mode::None);
        // A group: one format for all, so the code only when every receiver of the sound decodes it.
        assert_eq!(W4R1.agree(true, true, &[ours, ours]), W4R1);
        assert_eq!(W4R1.agree(true, true, &[ours, None]), Mode::Copies);
        // More than the receiver decodes is not sent to it.
        let small = Some(Decodes {
            window: 8,
            repairs: 1,
        });
        let big = Mode::Code {
            window: 16,
            repairs: 3,
            wait_ms: None,
        };
        assert_eq!(big.agree(true, true, &[small]), Mode::Copies);
        assert_eq!(W4R1.agree(true, true, &[small]), W4R1);
        // Raw PCM has no room for either; nobody hearing, nothing to protect.
        assert_eq!(W4R1.agree(false, true, &[ours]), Mode::None);
        assert_eq!(Mode::Copies.agree(false, true, &[ours]), Mode::None);
        assert_eq!(W4R1.agree(true, true, &[]), Mode::None);
        // Copies as before; none when asked for, whatever the receiver reads.
        assert_eq!(Mode::Copies.agree(true, true, &[ours]), Mode::Copies);
        assert_eq!(Mode::Copies.agree(true, false, &[ours]), Mode::None);
        assert_eq!(Mode::None.agree(true, true, &[ours]), Mode::None);
        // One that joins a session with the code and does not decode it gets copies.
        assert_eq!(W4R1.for_one(true, None), Mode::Copies);
        assert_eq!(W4R1.for_one(true, ours), W4R1);
        assert_eq!(Mode::Copies.for_one(false, ours), Mode::None);
    }

    #[test]
    fn start_tells_the_repair_and_the_wait_follows_the_frames() {
        let told = Mode::Code {
            window: 16,
            repairs: 3,
            wait_ms: Some(10.0),
        };
        for m in [Mode::None, Mode::Copies, W4R1, told] {
            let audio = json!({"codec": "audio/opus", "repair": m.to_value()});
            assert_eq!(Mode::of_start(&audio), Some(m));
        }
        assert_eq!(
            W4R1.to_value(),
            json!({"mode": "code", "window": 4, "repairs": 1})
        );
        // An older sender says nothing; a newer one's unknown mode, or parameters out of range, read as nothing said.
        assert_eq!(Mode::of_start(&json!({"codec": "audio/opus"})), None);
        assert_eq!(Mode::of_start(&json!({"repair": {"mode": "raptor"}})), None);
        assert_eq!(
            Mode::of_start(&json!({"repair": {"mode": "code", "window": 200, "repairs": 1}})),
            None
        );
        // One frame's length unless told: the next packet brings a single lost frame back.
        assert_eq!(W4R1.wait_us(5.0), 5_000);
        assert_eq!(W4R1.wait_us(20.0), 20_000);
        assert_eq!(told.wait_us(5.0), 10_000);
        assert_eq!(Mode::Copies.wait_us(5.0), 0);
    }

    #[test]
    fn the_summary_is_one_line_of_both_sides_numbers() {
        let sender = json!({"repair": "code", "repair_window": 4, "repair_repairs": 1, "repair_wait_ms": 5,
            "frames": 1200, "bytes_per_packet": 243.5});
        let receiver = json!({"repair": "code", "repair_window": 4, "repair_repairs": 1, "repair_wait_ms": 5,
            "frames": 1164, "bytes_per_packet": 243.4, "frames_lost": 36, "repaired_copy": 0, "repaired_code": 35,
            "code_recovered": 36, "code_symbols": 1163, "concealed_ms": 5, "stretched_ms": 0, "accelerated": 0,
            "underruns": 0, "lag_ms_p50": 18.2, "lag_ms_p95": 24});
        assert_eq!(
            summary(&sender, &receiver).unwrap(),
            "repair code (window 4, 1 a packet, waits 5 ms); sent 1200 frames, 243.5 B a packet; received 1164 \
             (243.4 B a packet), lost 36; played from a copy 0, from the code 35 (it brought back 36 with 1163 symbols); concealed 5 ms, stretched 0 ms, left out 0 periods, underruns 0; lag p50 18.2 ms, p95 \
             24 ms"
        );
        // The sender alone (a receiver that says nothing of it), and nothing at all.
        assert_eq!(
            summary(
                &json!({"repair": "copies", "frames": 10, "bytes_per_packet": 361}),
                &Value::Null
            )
            .unwrap(),
            "repair copies; sent 10 frames, 361 B a packet"
        );
        // With copies the code's numbers are left out.
        let copies = json!({"repair": "copies", "frames": 300, "bytes_per_packet": 361, "frames_lost": 3,
            "repaired_copy": 3, "repaired_code": 0, "code_recovered": 0, "code_symbols": 0, "concealed_ms": 0,
            "stretched_ms": 0, "accelerated": 0, "underruns": 0, "lag_ms_p50": 30, "lag_ms_p95": 34});
        assert_eq!(
            summary(&Value::Null, &copies).unwrap(),
            "repair copies; received 300 (361 B a packet), lost 3; played from a copy 3; concealed 0 ms, stretched \
             0 ms, left out 0 periods, underruns 0; lag p50 30 ms, p95 34 ms"
        );
        assert_eq!(summary(&Value::Null, &Value::Null), None);
        // An older receiver's audio block (no repair fields) adds nothing made up.
        assert_eq!(
            summary(&Value::Null, &json!({"plc": 3, "underruns": 0})),
            None
        );
    }
}
