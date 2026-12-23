use std::io::{self, Read};
use std::net::TcpStream;
use std::sync::Arc;

use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::greet::GREETING_MOST;
use crate::pin::Pin;

#[derive(Clone)]
pub struct Identity {
    pub cert_pem: String,
    pub key_pem: String,
}

pub fn make() -> Result<Identity, String> {
    let made = || -> Result<Identity, rcgen::Error> {
        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(vec!["webxy.proxy".to_owned()])?;
        let mut name = rcgen::DistinguishedName::new();
        name.push(rcgen::DnType::CommonName, "webxy proxy");
        params.distinguished_name = name;
        let cert = params.self_signed(&key)?;
        Ok(Identity {
            cert_pem: cert.pem(),
            key_pem: key.serialize_pem(),
        })
    };
    made().map_err(|e| e.to_string())
}

fn cert(identity: &Identity) -> Result<CertificateDer<'static>, String> {
    CertificateDer::from_pem_slice(identity.cert_pem.as_bytes())
        .map_err(|e| format!("the certificate: {e}"))
}

pub fn pin(identity: &Identity) -> Result<Pin, String> {
    Ok(Pin::of(cert(identity)?.as_ref()))
}

pub fn config(identity: &Identity) -> Result<Arc<ServerConfig>, String> {
    let key = PrivateKeyDer::from_pem_slice(identity.key_pem.as_bytes())
        .map_err(|e| format!("the key: {e}"))?;
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![cert(identity)?], key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(config))
}

pub async fn greeting_of<S: AsyncRead + Unpin>(stream: &mut S) -> Option<String> {
    let mut line = Vec::new();
    loop {
        match stream.read_u8().await.ok()? {
            b'\n' => return String::from_utf8(line).ok(),
            _ if line.len() >= GREETING_MOST => return None,
            byte => line.push(byte),
        }
    }
}

pub fn accept_blocking(
    config: &Arc<ServerConfig>,
    mut tcp: TcpStream,
) -> io::Result<StreamOwned<ServerConnection, TcpStream>> {
    let mut tls = ServerConnection::new(Arc::clone(config)).map_err(io::Error::other)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut tcp)?;
    }
    Ok(StreamOwned::new(tls, tcp))
}

pub fn greeting_of_blocking(stream: &mut impl Read) -> Option<String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream.read_exact(&mut byte).ok()?;
        match byte[0] {
            b'\n' => return String::from_utf8(line).ok(),
            _ if line.len() >= GREETING_MOST => return None,
            byte => line.push(byte),
        }
    }
}
