//! The private certificate authority the proxy answers HTTPS with. Made
//! once and kept; only machines that trust its certificate can use the proxy.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use hudsucker::rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};

use crate::store::{exclusive, write_private};

pub const CERT: &str = "ca.pem";
const KEY: &str = "ca.key";

pub struct Authority {
    pub cert_pem: String,
    pub issuer: Issuer<'static, KeyPair>,
}

/// The authority in `dir`, made there if it is not whole. Two proxies
/// started at once on a new folder would each make one and could leave
/// the key of one beside the certificate of the other, so it is made
/// under a lock, and the certificate is put in place last: a key with no
/// certificate is one whose making was cut short, and is made again.
pub fn load_or_make(dir: &Path) -> io::Result<Authority> {
    let (cert_path, key_path) = (dir.join(CERT), dir.join(KEY));
    let _one_at_a_time = exclusive(&dir.join("ca.lock"))?;
    if !cert_path.exists() || !key_path.exists() {
        let (cert, key) = make().map_err(io::Error::other)?;
        let (new_cert, new_key) = (dir.join("ca.pem.new"), dir.join("ca.key.new"));
        write_private(&new_key, key.as_bytes())?;
        write_private(&new_cert, cert.as_bytes())?;
        fs::set_permissions(&new_cert, fs::Permissions::from_mode(0o644))?;
        match fs::remove_file(&cert_path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        fs::rename(&new_key, &key_path)?;
        fs::rename(&new_cert, &cert_path)?;
        fs::File::open(dir)?.sync_all()?;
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
    name.push(DnType::CommonName, "webxy");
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
        let dir = std::env::temp_dir().join(format!("webxy-proxy-ca-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        let first = load_or_make(&dir).unwrap();
        let second = load_or_make(&dir).unwrap();
        assert_eq!(first.cert_pem, second.cert_pem);
        assert!(first.cert_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn proxies_started_at_once_make_one_authority() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-ca-race-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        let made: Vec<_> = (0..8)
            .map(|_| {
                let dir = dir.clone();
                std::thread::spawn(move || load_or_make(&dir).unwrap().cert_pem)
            })
            .collect();
        let certs: Vec<String> = made.into_iter().map(|t| t.join().unwrap()).collect();
        assert!(certs.iter().all(|c| *c == certs[0]));
        // And the key kept is that certificate's.
        let key = KeyPair::from_pem(&fs::read_to_string(dir.join(KEY)).unwrap()).unwrap();
        let cert = fs::read_to_string(dir.join(CERT)).unwrap();
        assert_eq!(cert, certs[0]);
        assert!(is_for(&cert, &key));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_key_left_without_its_certificate_is_made_again() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-ca-cut-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        load_or_make(&dir).unwrap();
        let old_key = fs::read_to_string(dir.join(KEY)).unwrap();
        fs::remove_file(dir.join(CERT)).unwrap();
        let again = load_or_make(&dir).unwrap();
        let key = fs::read_to_string(dir.join(KEY)).unwrap();
        assert_ne!(key, old_key);
        let key = KeyPair::from_pem(&key).unwrap();
        assert!(is_for(&again.cert_pem, &key));
        let other = KeyPair::from_pem(&old_key).unwrap();
        assert!(!is_for(&again.cert_pem, &other));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Whether the certificate is for `key`: its public key is in it.
    fn is_for(cert_pem: &str, key: &KeyPair) -> bool {
        use base64::Engine;
        let body: String = cert_pem
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(body)
            .unwrap();
        let public = key.public_key_raw();
        der.windows(public.len()).any(|part| part == public)
    }
}
