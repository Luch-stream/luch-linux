//! TLS over memory buffers.
//!
//! The handshake travels inside control messages and every encrypted frame
//! body is exactly one TLS record. The session is restricted to TLS 1.2 with
//! AEAD suites that add 29 bytes per record (5 byte header, 8 byte explicit
//! nonce, 16 byte tag), which is what head units expect when they split the
//! stream into records.

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::ssl::{
    ErrorCode, Ssl, SslContext, SslContextBuilder, SslMethod, SslStream, SslVerifyMode, SslVersion,
};
use openssl::x509::X509;
use openssl::x509::store::X509StoreBuilder;

use crate::Error;

/// AES-GCM suites only: the per-record overhead must be 29 bytes.
pub const DEFAULT_CIPHERS: &str = "ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:\
ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:AES128-GCM-SHA256:AES256-GCM-SHA384";

/// How the certificate of the other side is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerVerify {
    /// Do not request a certificate.
    None,
    /// Request a certificate and report its fingerprint, accept any.
    #[default]
    Record,
    /// Require a certificate that chains to the configured CA.
    Ca,
}

#[derive(Clone)]
pub struct TlsConfig {
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
    pub peer_ca_pem: Option<Vec<u8>>,
    pub verify: PeerVerify,
    pub ciphers: String,
}

impl TlsConfig {
    pub fn new(cert_pem: Vec<u8>, key_pem: Vec<u8>) -> Self {
        Self {
            cert_pem,
            key_pem,
            peer_ca_pem: None,
            verify: PeerVerify::Record,
            ciphers: DEFAULT_CIPHERS.into(),
        }
    }

    pub fn with_peer_ca(mut self, ca_pem: Vec<u8>) -> Self {
        self.peer_ca_pem = Some(ca_pem);
        self.verify = PeerVerify::Ca;
        self
    }

    fn build(&self, server: bool) -> Result<SslContext, Error> {
        let mut b = SslContextBuilder::new(SslMethod::tls())?;
        b.set_min_proto_version(Some(SslVersion::TLS1_2))?;
        b.set_max_proto_version(Some(SslVersion::TLS1_2))?;
        b.set_cipher_list(&self.ciphers)?;
        let mut chain = X509::stack_from_pem(&self.cert_pem)?.into_iter();
        let leaf = chain
            .next()
            .ok_or(Error::Tls("identity certificate missing".into()))?;
        b.set_certificate(&leaf)?;
        for extra in chain {
            b.add_extra_chain_cert(extra)?;
        }
        let key = PKey::private_key_from_pem(&self.key_pem)?;
        b.set_private_key(&key)?;
        b.check_private_key()?;
        match self.verify {
            PeerVerify::None => b.set_verify(SslVerifyMode::NONE),
            PeerVerify::Record => {
                b.set_verify_callback(SslVerifyMode::PEER, |_, _| true);
            }
            PeerVerify::Ca => {
                let pem = self
                    .peer_ca_pem
                    .as_ref()
                    .ok_or(Error::Tls("peer CA missing".into()))?;
                let mut store = X509StoreBuilder::new()?;
                for ca in X509::stack_from_pem(pem)? {
                    store.add_cert(ca)?;
                }
                b.set_verify_cert_store(store.build())?;
                let mode = if server {
                    SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT
                } else {
                    SslVerifyMode::PEER
                };
                b.set_verify(mode);
            }
        }
        Ok(b.build())
    }
}

#[derive(Default)]
struct MemIo {
    incoming: VecDeque<u8>,
    outgoing: Vec<u8>,
}

impl Read for MemIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.incoming.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = self.incoming.read(buf)?;
        Ok(n)
    }
}

impl Write for MemIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outgoing.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Details of an established session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsInfo {
    pub version: String,
    pub cipher: String,
    /// SHA-256 over the DER encoding of the peer certificate.
    pub peer_fingerprint: Option<Vec<u8>>,
    pub peer_subject: Option<String>,
    /// Certificates the peer sent (its own first), PEM encoded.
    pub peer_chain_pem: Vec<u8>,
}

pub struct Tls {
    stream: SslStream<MemIo>,
    established: bool,
}

impl Tls {
    pub fn server(cfg: &TlsConfig) -> Result<Self, Error> {
        Self::new(cfg, true)
    }

    pub fn client(cfg: &TlsConfig) -> Result<Self, Error> {
        Self::new(cfg, false)
    }

    fn new(cfg: &TlsConfig, server: bool) -> Result<Self, Error> {
        let ctx = cfg.build(server)?;
        let mut ssl = Ssl::new(&ctx)?;
        if server {
            ssl.set_accept_state();
        } else {
            ssl.set_connect_state();
        }
        Ok(Self {
            stream: SslStream::new(ssl, MemIo::default())?,
            established: false,
        })
    }

    pub fn established(&self) -> bool {
        self.established
    }

    /// Feeds handshake bytes from the peer (may be empty to start a client
    /// handshake) and advances the handshake. Returns true once complete.
    pub fn handshake(&mut self, data: &[u8]) -> Result<bool, Error> {
        self.stream.get_mut().incoming.extend(data);
        if self.established {
            return Ok(true);
        }
        match self.stream.do_handshake() {
            Ok(()) => {
                self.established = true;
                Ok(true)
            }
            Err(e) if e.code() == ErrorCode::WANT_READ || e.code() == ErrorCode::WANT_WRITE => {
                Ok(false)
            }
            Err(e) => Err(Error::Tls(format!("handshake failed: {e}"))),
        }
    }

    /// Takes TLS bytes produced for the peer.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.stream.get_mut().outgoing)
    }

    /// Seals one plaintext chunk (at most one record) into a TLS record.
    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.established {
            return Err(Error::Tls("encrypt before handshake".into()));
        }
        debug_assert!(plain.len() <= crate::frame::MAX_FRAME_PLAINTEXT);
        let mut written = 0;
        while written < plain.len() {
            written += self
                .stream
                .ssl_write(&plain[written..])
                .map_err(|e| Error::Tls(e.to_string()))?;
        }
        Ok(self.take_output())
    }

    /// Opens TLS records and returns the plaintext they contain.
    pub fn open(&mut self, records: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.established {
            return Err(Error::Tls("decrypt before handshake".into()));
        }
        self.stream.get_mut().incoming.extend(records);
        let mut plain = Vec::with_capacity(records.len());
        let mut buf = [0u8; 16 * 1024];
        loop {
            match self.stream.ssl_read(&mut buf) {
                Ok(0) => break,
                Ok(n) => plain.extend_from_slice(&buf[..n]),
                Err(e) if e.code() == ErrorCode::WANT_READ => break,
                Err(e) if e.code() == ErrorCode::ZERO_RETURN => return Err(Error::Closed),
                Err(e) => return Err(Error::Tls(format!("decrypt failed: {e}"))),
            }
        }
        Ok(plain)
    }

    pub fn info(&self) -> TlsInfo {
        let ssl = self.stream.ssl();
        let peer = ssl.peer_certificate();
        TlsInfo {
            version: ssl.version_str().to_string(),
            cipher: ssl
                .current_cipher()
                .map(|c| c.name().to_string())
                .unwrap_or_default(),
            peer_fingerprint: peer
                .as_ref()
                .and_then(|c| c.digest(MessageDigest::sha256()).ok())
                .map(|d| d.to_vec()),
            peer_subject: peer.as_ref().map(|c| {
                c.subject_name()
                    .entries()
                    .map(|e| {
                        format!(
                            "{}={}",
                            e.object().nid().short_name().unwrap_or("?"),
                            String::from_utf8_lossy(e.data().as_slice())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }),
            peer_chain_pem: {
                let mut pem = peer
                    .as_ref()
                    .and_then(|c| c.to_pem().ok())
                    .unwrap_or_default();
                // On the server side the chain does not include the peer certificate.
                for c in ssl.peer_cert_chain().into_iter().flatten() {
                    let p = c.to_pem().unwrap_or_default();
                    if !pem.windows(p.len().max(1)).any(|w| w == p.as_slice()) {
                        pem.extend_from_slice(&p);
                    }
                }
                pem
            },
        }
    }
}

/// Formats a fingerprint as colon separated hex.
pub fn fingerprint_hex(fp: &[u8]) -> String {
    fp.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}
