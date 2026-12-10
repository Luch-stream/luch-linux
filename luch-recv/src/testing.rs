//! A sender made of the parts luchd is made of (luch-proto's commitments, sealing and shards), for the tests of a
//! program built on this crate's network side (`media::Media`): it pairs over TLS with the code the receiver shows,
//! starts a session and sends the picture and the sound as a sender does. The `testing` feature.

use crate::opus;
use luch_proto::crypt::{
    self, commitment, fingerprint, hex, unhex, Fingerprint, Seal, NONCE, RECEIVER, SENDER, TAG,
};
use luch_proto::wire::{self, F_CONFIG, F_IDR, KIND_AUDIO, KIND_VIDEO, SHARD};
use serde_json::{json, Value};
use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::rustls::{
    self,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    DigitallySignedStruct, SignatureScheme,
};

/// The sender's certificate: what the receiver pins once paired.
pub struct Laptop {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
    pub fp: Fingerprint,
}

impl Default for Laptop {
    fn default() -> Self {
        Self::new()
    }
}

impl Laptop {
    pub fn new() -> Laptop {
        let key = rcgen::KeyPair::generate().expect("a key");
        let cert = rcgen::CertificateParams::new(Vec::<String>::new())
            .expect("params")
            .self_signed(&key)
            .expect("a certificate");
        Laptop {
            fp: fingerprint(cert.der()),
            cert: cert.der().clone(),
            key: key.serialize_der(),
        }
    }
}

#[derive(Debug)]
struct AnyTv(Mutex<Option<Fingerprint>>);

fn algs() -> rustls::crypto::WebPkiSupportedAlgorithms {
    rustls::crypto::ring::default_provider().signature_verification_algorithms
}

impl ServerCertVerifier for AnyTv {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.0.lock().unwrap() = Some(fingerprint(end_entity));
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &algs())
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &algs())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        algs().supported_schemes()
    }
}

type Rd = BufReader<Box<dyn AsyncRead + Send + Unpin>>;
type Wr = Box<dyn AsyncWrite + Send + Unpin>;

/// The control connection over TLS.
pub struct Channel {
    rd: Rd,
    wr: Wr,
    pub tv_fp: Option<Fingerprint>,
    pub host: IpAddr,
}

impl Channel {
    pub async fn tls(host: IpAddr, port: u16, me: &Laptop) -> std::io::Result<Channel> {
        let seen = Arc::new(AnyTv(Mutex::new(None)));
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(std::io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(seen.clone())
        .with_client_auth_cert(
            vec![me.cert.clone()],
            PrivateKeyDer::try_from(me.key.clone()).map_err(std::io::Error::other)?,
        )
        .map_err(std::io::Error::other)?;
        let s = TcpStream::connect((host, port)).await?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(ServerName::IpAddress(host.into()), s)
            .await?;
        let tv_fp = *seen.0.lock().unwrap();
        let (r, w) = tokio::io::split(tls);
        Ok(Channel {
            rd: BufReader::new(Box::new(r)),
            wr: Box::new(w),
            tv_fp,
            host,
        })
    }

    pub async fn send(&mut self, v: Value) {
        let _ = self
            .wr
            .write_all(luch_proto::control::line(&v).as_bytes())
            .await;
        let _ = self.wr.flush().await;
    }

    /// The next line; None when the receiver closed the connection or said nothing for 10 s.
    pub async fn recv(&mut self) -> Option<Value> {
        let mut l = String::new();
        let n = timeout(Duration::from_secs(10), self.rd.read_line(&mut l))
            .await
            .ok()?
            .ok()?;
        (n > 0).then(|| serde_json::from_str(&l).ok()).flatten()
    }

    /// The next message of type `t`, skipping stats, pings and keyframe requests; an error names what came instead.
    pub async fn until(&mut self, t: &str) -> Result<Value, String> {
        loop {
            let v = self.recv().await.ok_or(format!("closed before {t}"))?;
            if v["t"] == t {
                return Ok(v);
            }
            if !["stats", "ping", "keyframe"].contains(&v["t"].as_str().unwrap_or("")) {
                return Err(format!("expected {t}, got {v}"));
            }
        }
    }

    pub async fn hello(&mut self, pair: bool, want: &[&str]) {
        let mut h = json!({"t": "hello", "v": 1, "id": "laptop-id", "name": "Linux Laptop", "app": "luchd/test",
            "want": want});
        if pair {
            h["pair"] = json!(true);
        }
        self.send(h).await;
    }

    /// The sender's half of the code check, as luchd's pair::code_check does it, then `paired`.
    pub async fn code_check(&mut self, code: &[u8], me: &Fingerprint) -> Result<(), String> {
        let tv = self.tv_fp.ok_or("no receiver certificate")?;
        for (round, &digit) in code.iter().enumerate() {
            let nonce = crypt::random::<NONCE>().ok_or("no randomness")?;
            self.send(json!({"t": "pair_commit", "round": round,
                "c": hex(&commitment(SENDER, round, digit, &nonce, me, &tv))}))
                .await;
            let theirs = self.recv().await.ok_or("closed")?;
            if theirs["t"] != "pair_commit" {
                return Err(theirs.to_string());
            }
            self.send(json!({"t": "pair_open", "round": round, "n": hex(&nonce)}))
                .await;
            let open = self.recv().await.ok_or("closed")?;
            if open["t"] != "pair_open" {
                return Err(open.to_string());
            }
            let n = unhex(open["n"].as_str().unwrap_or("")).ok_or("bad nonce")?;
            let c = unhex(theirs["c"].as_str().unwrap_or("")).ok_or("bad commitment")?;
            if commitment(RECEIVER, round, digit, &n, me, &tv)[..] != c[..] {
                return Err("the receiver's opening is wrong".into());
            }
        }
        let paired = self.recv().await.ok_or("closed")?;
        if paired["t"] != "paired" {
            return Err(paired.to_string());
        }
        Ok(())
    }
}

/// Media as a sender sends it: each frame sealed as a whole when `ready` carries a key, then cut into shards.
pub struct Media {
    sock: UdpSocket,
    to: SocketAddr,
    seal: Option<Seal>,
    pub seq: u32,
}

impl Media {
    /// To the port `ready` names under `port_key` (`video_port`, `audio_port`) at `host`.
    pub fn new(ready: &Value, port_key: &str, host: IpAddr) -> std::io::Result<Media> {
        use base64::Engine;
        let seal = ready["key"].as_str().and_then(|k| {
            let k = base64::engine::general_purpose::STANDARD.decode(k).ok()?;
            Seal::new(&k)
        });
        let port = ready[port_key].as_u64().unwrap_or(0) as u16;
        // In the control connection's family (PROTOCOL.md 4: IPv6 control, IPv6 media).
        let local: IpAddr = match (host, host.is_loopback()) {
            (IpAddr::V4(_), true) => [127, 0, 0, 1].into(),
            (IpAddr::V4(_), false) => [0, 0, 0, 0].into(),
            (IpAddr::V6(_), true) => std::net::Ipv6Addr::LOCALHOST.into(),
            (IpAddr::V6(_), false) => std::net::Ipv6Addr::UNSPECIFIED.into(),
        };
        Ok(Media {
            sock: UdpSocket::bind((local, 0))?,
            to: SocketAddr::new(host, port),
            seal,
            seq: 0,
        })
    }

    /// One frame of `kind` with the sender's `pts` (µs).
    pub fn send(&mut self, kind: u8, flags: u8, pts: u32, data: &[u8]) {
        self.seq += 1;
        let body = match &self.seal {
            Some(s) => {
                let len = data.len() + TAG;
                let h = wire::header(
                    kind,
                    flags,
                    0,
                    len.div_ceil(SHARD).max(1) as u16,
                    self.seq,
                    pts,
                    len as u32,
                    20,
                );
                s.seal(&h, data)
            }
            None => data.to_vec(),
        };
        for (h, chunk) in wire::shards(kind, flags, self.seq, pts, 20, &body) {
            let mut p = h.to_vec();
            p.extend_from_slice(chunk);
            let _ = self.sock.send_to(&p, self.to);
        }
    }

    /// An access unit of the picture.
    pub fn video(&mut self, au: &[u8], idr: bool, pts: u32) {
        self.send(KIND_VIDEO, if idr { F_IDR } else { 0 }, pts, au);
    }

    /// A sound packet; `config`: OpusHead.
    pub fn audio(&mut self, packet: &[u8], config: bool, pts: u32) {
        self.send(KIND_AUDIO, if config { F_CONFIG } else { 0 }, pts, packet);
    }
}

/// Pairs with the receiver at `host:tls_port`: hello with `pair`, the code `code` gives (what the person reads off the
/// receiver), six rounds, then the welcome, which is returned with the channel.
pub async fn pair<F, Fut>(
    host: IpAddr,
    tls_port: u16,
    me: &Laptop,
    code: F,
) -> Result<(Channel, Value), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Option<String>>,
{
    let mut c = Channel::tls(host, tls_port, me)
        .await
        .map_err(|e| e.to_string())?;
    c.hello(true, &["mirror"]).await;
    let step = c.recv().await.ok_or("closed before the code step")?;
    if step != json!({"t": "pair", "step": "code", "digits": 6}) {
        return Err(format!("expected the code step, got {step}"));
    }
    let code = code().await.ok_or("no code shown on the receiver")?;
    c.code_check(code.as_bytes(), &me.fp).await?;
    let w = c.until("welcome").await?;
    Ok((c, w))
}

/// How well this machine keeps time while a test runs: a thread sleeps 1 ms at a time and keeps the most it overslept.
/// On a busy machine (other builds, an unoptimised build) packets reach the playout in bursts no network made, and
/// what only time spoils (sound concealed, frames per second) is not judged then; what does not depend on time is.
pub struct Stalls {
    worst_us: Arc<std::sync::atomic::AtomicU64>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for Stalls {
    fn default() -> Self {
        Self::watch()
    }
}

impl Stalls {
    /// The most a machine may stall and its take still be judged for timing.
    pub const KEPT: Duration = Duration::from_millis(5);

    pub fn watch() -> Stalls {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let (worst_us, stop) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (w, s) = (worst_us.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let t = std::time::Instant::now();
                std::thread::sleep(Duration::from_millis(1));
                let over = t.elapsed().saturating_sub(Duration::from_millis(1));
                w.fetch_max(over.as_micros() as u64, Ordering::Relaxed);
            }
        });
        Stalls { worst_us, stop }
    }

    /// The longest stall so far.
    pub fn worst(&self) -> Duration {
        Duration::from_micros(self.worst_us.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Whether the machine kept time (stalled no more than `KEPT`); says so when it did not.
    pub fn kept(&self) -> bool {
        let w = self.worst();
        if w > Self::KEPT {
            eprintln!("this machine stalled {w:?}: what only time spoils is not judged");
        }
        w <= Self::KEPT
    }
}

impl Drop for Stalls {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Opus as luchd sends it: `packets` packets of `ms` of a 440 Hz tone, 48 kHz stereo.
pub fn opus_tone(packets: usize, ms: usize) -> Result<Vec<Vec<u8>>, String> {
    let mut enc = opus::Encoder::new(48_000, 2)?;
    let n = 48 * ms;
    let mut t = 0usize;
    Ok((0..packets)
        .map(|_| {
            let pcm: Vec<i16> = (0..n)
                .flat_map(|i| {
                    let v = ((2.0 * std::f64::consts::PI * 440.0 * (t + i) as f64 / 48_000.0).sin()
                        * 8_000.0) as i16;
                    [v, v]
                })
                .collect();
            t += n;
            enc.encode(&pcm)
        })
        .collect())
}

/// An H.264 Annex B stream cut into access units at its access unit delimiters (NAL type 9), each with whether it
/// holds an IDR slice (type 5). Streams without delimiters are cut before each SPS or first slice is not needed by
/// the tests: their fixtures are written with delimiters (`x264 --aud`).
pub fn h264_access_units(stream: &[u8]) -> Vec<(Vec<u8>, bool)> {
    let mut starts = vec![];
    let mut i = 0;
    while i + 3 < stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            let at = if i > 0 && stream[i - 1] == 0 {
                i - 1
            } else {
                i
            };
            starts.push((at, stream[i + 3] & 0x1f));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut aus = vec![];
    let cuts: Vec<usize> = starts
        .iter()
        .filter(|(_, t)| *t == 9)
        .map(|(at, _)| *at)
        .collect();
    for (k, &from) in cuts.iter().enumerate() {
        let to = cuts.get(k + 1).copied().unwrap_or(stream.len());
        let idr = starts
            .iter()
            .any(|&(at, t)| at >= from && at < to && t == 5);
        aus.push((stream[from..to].to_vec(), idr));
    }
    aus
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_cut_at_its_delimiters() {
        let s = [
            0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 7, 1, 0, 0, 1, 5, 2, // AUD, SPS, IDR
            0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 1, 3, // AUD, a P slice
        ];
        let aus = h264_access_units(&s);
        assert_eq!(aus.len(), 2);
        assert!(aus[0].1 && !aus[1].1);
        assert_eq!(aus[0].0.len() + aus[1].0.len(), s.len());
    }
}
