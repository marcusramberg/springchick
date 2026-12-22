//! The private certificate authority the proxy answers HTTPS with. Made
//! once and kept; only machines that trust its certificate can use the proxy.

use std::fs;
use std::io;
use std::path::Path;

use hudsucker::rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};

use crate::store::write_private;

pub const CERT: &str = "ca.pem";
const KEY: &str = "ca.key";

pub struct Authority {
    pub cert_pem: String,
    pub issuer: Issuer<'static, KeyPair>,
}

pub fn load_or_make(dir: &Path) -> io::Result<Authority> {
    let (cert_path, key_path) = (dir.join(CERT), dir.join(KEY));
    if !cert_path.exists() || !key_path.exists() {
        let (cert, key) = make().map_err(io::Error::other)?;
        write_private(&key_path, key.as_bytes())?;
        fs::write(&cert_path, cert)?;
    }
    let cert_pem = fs::read_to_string(&cert_path)?;
    let key = KeyPair::from_pem(&fs::read_to_string(&key_path)?).map_err(io::Error::other)?;
    let issuer = Issuer::from_ca_cert_pem(&cert_pem, key).map_err(io::Error::other)?;
    Ok(Authority { cert_pem, issuer })
}

fn make() -> Result<(String, String), hudsucker::rcgen::Error> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, "springchick web blocks");
    name.push(DnType::OrganizationName, "springchick");
    params.distinguished_name = name;
    let cert = params.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authority_is_made_once_and_read_back() {
        let dir = std::env::temp_dir().join(format!("sc-web-proxy-ca-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        let first = load_or_make(&dir).unwrap();
        let second = load_or_make(&dir).unwrap();
        assert_eq!(first.cert_pem, second.cert_pem);
        assert!(first.cert_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
