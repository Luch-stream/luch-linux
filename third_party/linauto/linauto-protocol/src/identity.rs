//! Creation of the certificates that identify a phone or a test head unit.

use openssl::asn1::Asn1Time;
use openssl::bn::{BigNum, MsbOption};
use openssl::hash::MessageDigest;
use openssl::pkey::{PKey, Private};
use openssl::rsa::Rsa;
use openssl::x509::extension::{BasicConstraints, KeyUsage};
use openssl::x509::{X509, X509Builder, X509NameBuilder};

use crate::Error;

/// A certificate with its private key, both PEM encoded.
#[derive(Clone)]
pub struct Identity {
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
}

fn build(
    cn: &str,
    days: u32,
    ca: bool,
    issuer: Option<(&X509, &PKey<Private>)>,
) -> Result<(X509, PKey<Private>), Error> {
    let key = PKey::from_rsa(Rsa::generate(2048)?)?;
    let mut name = X509NameBuilder::new()?;
    name.append_entry_by_text("CN", cn)?;
    let name = name.build();
    let mut b = X509Builder::new()?;
    b.set_version(2)?;
    let mut serial = BigNum::new()?;
    serial.rand(127, MsbOption::MAYBE_ZERO, false)?;
    let serial = serial.to_asn1_integer()?;
    b.set_serial_number(&serial)?;
    b.set_subject_name(&name)?;
    b.set_pubkey(&key)?;
    let not_before = Asn1Time::days_from_now(0)?;
    let not_after = Asn1Time::days_from_now(days)?;
    b.set_not_before(&not_before)?;
    b.set_not_after(&not_after)?;
    if ca {
        b.append_extension(BasicConstraints::new().critical().ca().build()?)?;
        b.append_extension(
            KeyUsage::new()
                .critical()
                .key_cert_sign()
                .crl_sign()
                .build()?,
        )?;
    }
    match issuer {
        Some((icert, ikey)) => {
            b.set_issuer_name(icert.subject_name())?;
            b.sign(ikey, MessageDigest::sha256())?;
        }
        None => {
            b.set_issuer_name(&name)?;
            b.sign(&key, MessageDigest::sha256())?;
        }
    }
    Ok((b.build(), key))
}

fn pem(cert: &X509, key: &PKey<Private>) -> Result<Identity, Error> {
    Ok(Identity {
        cert_pem: cert.to_pem()?,
        key_pem: key.private_key_to_pem_pkcs8()?,
    })
}

/// Creates a self-signed certificate authority.
pub fn create_ca(cn: &str, days: u32) -> Result<Identity, Error> {
    let (c, k) = build(cn, days, true, None)?;
    pem(&c, &k)
}

/// Creates a certificate signed by `ca`.
pub fn create_signed(cn: &str, days: u32, ca: &Identity) -> Result<Identity, Error> {
    let ca_cert = X509::from_pem(&ca.cert_pem)?;
    let ca_key = PKey::private_key_from_pem(&ca.key_pem)?;
    let (c, k) = build(cn, days, false, Some((&ca_cert, &ca_key)))?;
    pem(&c, &k)
}

/// Creates a self-signed end entity certificate.
pub fn create_self_signed(cn: &str, days: u32) -> Result<Identity, Error> {
    let (c, k) = build(cn, days, false, None)?;
    pem(&c, &k)
}
