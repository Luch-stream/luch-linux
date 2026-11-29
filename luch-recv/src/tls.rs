//! This receiver's certificate and its TLS port (PROTOCOL.md 3a): self-signed, made once and kept in its config
//! directory with the key readable only by its owner. There is no CA: every sender must show a certificate of its
//! own, whatever it is, and is known by that certificate's fingerprint (`gate.rs` decides what it may do).

use luch_proto::crypt::{fingerprint, Fingerprint};
use std::{fs, io, os::unix::fs::OpenOptionsExt, path::Path, sync::Arc};
use tokio_rustls::rustls::{
    self,
    client::danger::HandshakeSignatureValid,
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
};

pub struct Identity {
    pub fp: Fingerprint,
    pub acceptor: tokio_rustls::TlsAcceptor,
}

impl Identity {
    /// The certificate in `dir` (receiver-cert.pem, receiver-key.pem), made when there is none.
    pub fn load(dir: &Path) -> Result<Identity, Box<dyn std::error::Error + Send + Sync>> {
        let (cert_path, key_path) = (dir.join("receiver-cert.pem"), dir.join("receiver-key.pem"));
        if !cert_path.exists() || !key_path.exists() {
            fs::create_dir_all(dir)?;
            let key = rcgen::KeyPair::generate()?;
            let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
            params
                .distinguished_name
                .push(rcgen::DnType::CommonName, "Luch receiver");
            // Pinned, never checked for dates; far ahead so that no TLS library minds.
            params.not_after = rcgen::date_time_ymd(2055, 1, 1);
            let cert = params.self_signed(&key)?;
            let _ = fs::remove_file(&key_path);
            use std::io::Write;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&key_path)?
                .write_all(key.serialize_pem().as_bytes())?;
            fs::write(&cert_path, cert.pem())?;
        }
        let cert = CertificateDer::from_pem_file(&cert_path)?;
        let key = PrivateKeyDer::from_pem_file(&key_path)?;
        let fp = fingerprint(&cert);
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(Arc::new(AnySender))
        .with_single_cert(vec![cert], key)?;
        Ok(Identity {
            fp,
            acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(config)),
        })
    }
}

/// The fingerprint of the certificate the sender showed in a finished handshake.
pub fn peer_fp<S>(tls: &tokio_rustls::server::TlsStream<S>) -> io::Result<Fingerprint> {
    tls.get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| fingerprint(c))
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "no sender certificate"))
}

/// Takes any sender certificate: who it is comes from the pin, not from a signature. The handshake signature is still
/// checked, so the sender holds that certificate's key.
#[derive(Debug)]
struct AnySender;

fn algs() -> rustls::crypto::WebPkiSupportedAlgorithms {
    rustls::crypto::ring::default_provider().signature_verification_algorithms
}

impl ClientCertVerifier for AnySender {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_kept_with_a_private_key() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("luch-recv-id-{}", uuid::Uuid::new_v4()));
        let a = Identity::load(&dir).unwrap();
        let b = Identity::load(&dir).unwrap();
        assert_eq!(a.fp, b.fp);
        let mode = fs::metadata(dir.join("receiver-key.pem"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::remove_dir_all(dir).unwrap();
    }
}
