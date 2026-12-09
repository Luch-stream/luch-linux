//! What a Luch TV shows (PROTOCOL.md 4o) and its controls, for the menus. What it shows comes with its levels
//! (levels.rs): the welcome of a connection or of the short query, and the `show_state` it pushes on a connection
//! whose hello wants `show`. A button is sent on a connection of its own (`control`), so that pausing another
//! device's show needs no session here and shows nothing on the TV.

use std::{net::SocketAddr, time::Duration};

pub use luch_proto::show::Show;
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::pair;

/// How long a command waits for the TV's refusal; silence is a yes (the next show_state says what it did).
pub const ANSWER: Duration = Duration::from_millis(1500);

/// How long a button's connection may take to open, TLS and welcome included: a person is waiting on the menu.
pub const OPEN_WITHIN: Duration = Duration::from_secs(3);

/// The `do`s a button sends (PROTOCOL.md 4o, `can`). Not `seek`: no button names a position.
pub const DOS: [&str; 7] = ["play", "pause", "toggle", "skip", "next", "prev", "stop"];

/// Sends `cmd` (a `media_cmd`) to the Luch receiver at `addr` on a connection of its own: with `tls` (this
/// computer's certificate and the TV's pin) as a paired device on its TLS port. ShowControl sends nothing to a TV it
/// is not paired with; None (the plain port) is for luch-parity's fake TV, which has no TLS. Its hello wants only
/// `control`, so the TV lets it in quietly (no toast, not listed as connected); then the command, 1.5 s for the TV's
/// refusal (a `show_state` meanwhile only says what it shows now: a refusal may still follow), and bye. `id` and
/// `host` are this computer's. Err: why it was not done, in words.
pub async fn control(
    addr: SocketAddr,
    ifname: Option<&str>,
    tls: Option<(&pair::Identity, pair::Fingerprint)>,
    id: &str,
    host: &str,
    cmd: &Value,
) -> Result<(), String> {
    let mut hello = crate::hello(id, host, None, false);
    hello["want"] = json!(["control"]);
    let mut o = timeout(OPEN_WITHIN, async {
        let stream = crate::connect_from(addr, ifname, OPEN_WITHIN).await?;
        crate::open_channel(stream, &hello, tls.map(|t| t.0), tls.map(|t| t.1)).await
    })
    .await
    .map_err(|_| "the TV did not answer".to_string())?
    .map_err(|e| format!("the TV could not be reached: {e}"))?;
    if o.first["t"] != "welcome" {
        let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
        return Err(match o.first["t"].as_str() {
            Some("pair" | "pair_refused") => "this computer is not paired with the TV".into(),
            _ => refusal(&o.first),
        });
    }
    crate::send(&mut o.wr, cmd)
        .await
        .map_err(|e| format!("the TV could not be reached: {e}"))?;
    let answer = timeout(ANSWER, async {
        let mut heard = false;
        loop {
            match crate::read_msg(&mut o.rd).await {
                Ok(Some(v)) if v["t"] == "error" && v["for"] == "media_cmd" => {
                    return Err(refusal(&v))
                }
                // What it shows now: the command went through, unless a refusal follows.
                Ok(Some(v)) if v["t"] == "show_state" => heard = true,
                // Anything else pushed meanwhile (volume, a ping) is not the answer.
                Ok(Some(_)) => {}
                // Gone without a word: the command may never have arrived.
                Ok(None) | Err(_) if !heard => {
                    return Err("the TV closed the connection before it answered".to_string())
                }
                Ok(None) | Err(_) => return Ok(()),
            }
        }
    })
    .await
    .unwrap_or(Ok(()));
    let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
    answer
}

/// The TV's refusal of a command in words: its own when it gave some, else by its code.
fn refusal(v: &Value) -> String {
    if let Some(d) = v["detail"]
        .as_str()
        .map(crate::nav::line)
        .filter(|d| !d.is_empty())
    {
        return d;
    }
    match v["code"].as_str() {
        Some("not_allowed") => "only a paired device controls another's show".into(),
        Some("nothing_shown") => "nothing is shown on the TV".into(),
        Some("cannot") => "the show cannot do that now".into(),
        Some(c) => format!("the TV refused it ({c})"),
        None => format!("the TV answered {v}"),
    }
}

/// The `media_cmd` for a button: `do` one of `DOS`, `by` for skip (seconds, negative back).
pub fn command(what: &str, by: f64) -> Result<Value, String> {
    if !DOS.contains(&what) {
        return Err(format!("{what}: not one of {}", DOS.join(", ")));
    }
    let mut v = json!({"t": "media_cmd", "do": what});
    if what == "skip" {
        if by == 0.0 || !by.is_finite() {
            return Err("skip needs seconds, e.g. 10 or -10".into());
        }
        v["by"] = json!(by);
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::tv::Tv;
    use crate::{read_msg, send};

    fn dir(what: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("luch-{what}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A paired TV is asked over TLS with its pin: a probe (nothing shown on the TV, nothing to pair), and its
    /// welcome says what it shows.
    #[tokio::test]
    async fn a_paired_tv_is_asked_over_tls_and_tells_its_show() {
        let me = pair::Identity::load(&dir("show-query")).unwrap();
        let tv = Tv::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let at = tv
            .serve(move |hello, mut rd, mut wr, _| async move {
                send(&mut wr, &json!({"t": "welcome", "v": 1, "show": {"kind": "media",
                    "from": {"id": "x", "name": "Phone"}, "title": "Film", "state": "paused", "can": ["play"]}}))
                .await
                .unwrap();
                let bye = read_msg(&mut rd).await.unwrap().unwrap();
                let _ = tx.send((hello, bye));
            })
            .await;
        let w = crate::levels::welcome(
            at,
            None,
            Some((&me, tv.fp)),
            "s",
            "Linux Laptop",
            crate::levels::WITHIN,
        )
        .await
        .unwrap();
        let mut s = Show::default();
        s.apply_welcome(&w);
        assert_eq!(s.text("s"), "⏸ paused Film from Phone");
        let (hello, bye) = rx.await.unwrap();
        assert_eq!(
            (hello["v"].as_u64(), hello["probe"].as_bool()),
            (Some(1), Some(true))
        );
        assert!(hello.get("pair").is_none(), "pinned: nothing to pair");
        assert_eq!(bye["t"], "bye");
    }

    /// A button: hello wanting only control, the command, bye; the TV's refusal comes back in words.
    #[tokio::test]
    async fn a_button_is_sent_on_a_quiet_connection_of_its_own() {
        let me = pair::Identity::load(&dir("show-control")).unwrap();
        for refuse in [false, true] {
            let tv = Tv::new();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let at = tv
                .serve(move |hello, mut rd, mut wr, _| async move {
                    send(&mut wr, &json!({"t": "welcome", "v": 1}))
                        .await
                        .unwrap();
                    let cmd = read_msg(&mut rd).await.unwrap().unwrap();
                    // What it shows comes first either way: a refusal after it still counts.
                    send(
                        &mut wr,
                        &json!({"t": "show_state", "show": {"kind": "none"}}),
                    )
                    .await
                    .unwrap();
                    if refuse {
                        send(
                            &mut wr,
                            &json!({"t": "error", "code": "cannot", "for": "media_cmd"}),
                        )
                        .await
                        .unwrap();
                    }
                    let bye = read_msg(&mut rd).await.unwrap().unwrap();
                    let _ = tx.send((hello, cmd, bye));
                })
                .await;
            let cmd = command("skip", 10.0).unwrap();
            let r = control(at, None, Some((&me, tv.fp)), "s", "Linux Laptop", &cmd).await;
            let (hello, sent, bye) = rx.await.unwrap();
            assert_eq!(hello["want"], json!(["control"]));
            assert_eq!((hello["v"].as_u64(), hello.get("probe")), (Some(1), None));
            assert_eq!(sent, json!({"t": "media_cmd", "do": "skip", "by": 10.0}));
            assert_eq!(bye["t"], "bye");
            if refuse {
                assert_eq!(r, Err("the show cannot do that now".to_string()));
            } else {
                assert_eq!(r, Ok(()));
            }
        }
    }

    /// A TV that hangs up after the command without a word: not a yes.
    #[tokio::test]
    async fn a_tv_gone_without_an_answer_is_a_failure() {
        let me = pair::Identity::load(&dir("show-gone")).unwrap();
        let tv = Tv::new();
        let at = tv
            .serve(|_, mut rd, mut wr, _| async move {
                send(&mut wr, &json!({"t": "welcome", "v": 1}))
                    .await
                    .unwrap();
                let _ = read_msg(&mut rd).await;
            })
            .await;
        let stop = command("stop", 0.0).unwrap();
        let r = control(at, None, Some((&me, tv.fp)), "s", "Linux Laptop", &stop).await;
        assert!(r.unwrap_err().contains("closed"));
    }

    #[test]
    fn commands_are_the_ones_a_button_sends() {
        assert_eq!(
            command("pause", 0.0),
            Ok(json!({"t": "media_cmd", "do": "pause"}))
        );
        assert_eq!(
            command("skip", -10.0),
            Ok(json!({"t": "media_cmd", "do": "skip", "by": -10.0}))
        );
        assert!(command("skip", 0.0).is_err());
        assert!(command("volume", 0.0).is_err());
        assert!(command("seek", 0.0).is_err(), "no button names a position");
    }
}
