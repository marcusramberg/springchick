use std::fmt;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{aws_lc_rs, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use tokio::io::AsyncWriteExt;

use crate::greet::greeting;
use crate::pin::Pin;

// rustls wants a name to ask for. None is checked.
const NAME: &str = "webxy.proxy";

#[derive(Debug)]
struct Pinned {
    pin: Pin,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if Pin::of(end_entity.as_ref()) == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    Unreachable(String),
    Other(String),
}

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Closed::Unreachable(why) | Closed::Other(why) => f.write_str(why),
        }
    }
}

pub type Stream = StreamOwned<ClientConnection, TcpStream>;

#[derive(Clone)]
pub struct Way {
    pub address: String,
    pub pin: Pin,
    pub window: String,
    pub token: String,
}

impl Way {
    fn unreachable(&self, why: impl fmt::Display) -> Closed {
        Closed::Unreachable(format!("{}: {why}", self.address))
    }

    fn other(&self, why: impl fmt::Display) -> Closed {
        Closed::Other(format!(
            "what listens on {} did not answer as the profile's proxy, and was told nothing: {why}",
            self.address
        ))
    }

    fn config(&self) -> Result<(Arc<ClientConfig>, ServerName<'static>), Closed> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let pinned = Pinned {
            pin: self.pin,
            provider: Arc::clone(&provider),
        };
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| self.other(e))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(pinned))
            .with_no_client_auth();
        let name = ServerName::try_from(NAME).map_err(|e| self.other(e))?;
        Ok((Arc::new(config), name))
    }

    pub fn connect(&self, patience: Duration) -> Result<Stream, Closed> {
        let (config, name) = self.config()?;
        let mut tcp = self.dial(patience)?;
        let _ = tcp.set_read_timeout(Some(patience));
        let _ = tcp.set_write_timeout(Some(patience));
        let _ = tcp.set_nodelay(true);
        let mut tls = ClientConnection::new(config, name).map_err(|e| self.other(e))?;
        while tls.is_handshaking() {
            tls.complete_io(&mut tcp).map_err(|e| self.other(e))?;
        }
        let mut stream = StreamOwned::new(tls, tcp);
        stream
            .write_all(greeting(&self.window, &self.token).as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|e| self.unreachable(e))?;
        Ok(stream)
    }

    fn dial(&self, patience: Duration) -> Result<TcpStream, Closed> {
        let mut last = None;
        let found = self.address.to_socket_addrs();
        for to in found.map_err(|e| self.unreachable(e))? {
            match TcpStream::connect_timeout(&to, patience) {
                Ok(stream) => return Ok(stream),
                Err(err) => last = Some(err),
            }
        }
        Err(match last {
            Some(err) => self.unreachable(err),
            None => self.unreachable("no such address"),
        })
    }

    pub async fn open(
        &self,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, Closed> {
        let (config, name) = self.config()?;
        let tcp = tokio::net::TcpStream::connect(&self.address).await;
        let tcp = tcp.map_err(|e| self.unreachable(e))?;
        let _ = tcp.set_nodelay(true);
        let mut tls = tokio_rustls::TlsConnector::from(config)
            .connect(name, tcp)
            .await
            .map_err(|e| self.other(e))?;
        tls.write_all(greeting(&self.window, &self.token).as_bytes())
            .await
            .map_err(|e| self.unreachable(e))?;
        Ok(tls)
    }
}
