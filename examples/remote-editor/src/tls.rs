//! HTTPS for a page opened from another machine: a browser gives audio worklets only to secure pages, and localhost
//! is one, another address only over HTTPS.

use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::serve::Listener;
use rustls::ServerConfig;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::errors::ExampleError;

/// How long a client may take to finish its TLS handshake.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long accepting waits after a failure, which such as running out of file descriptors would otherwise repeat at
/// once and for good.
const AFTER_FAILURE: Duration = Duration::from_secs(1);
/// Connections handshaken and not yet taken by the server.
const WAITING: usize = 64;

/// The TLS acceptor of the PEM certificate chain `cert` and PEM private key `key`. The key stays in memory: on macOS
/// the system TLS would put it in a keychain of its own, whose password, made up at random, a locked keychain then
/// asks the person at the Mac for.
pub(crate) fn acceptor(cert: &Path, key: &Path) -> Result<TlsAcceptor, ExampleError> {
    let pem_error = |error| match error {
        pem::Error::Io(error) => ExampleError::TlsFiles(error),
        error => ExampleError::TlsPem(error),
    };
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(pem_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(pem_error)?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(pem_error)?;
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(ExampleError::TlsConfig)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Connections over TLS. Each handshake runs on its own task, so a slow client holds up no other.
pub(crate) struct TlsListener {
    address: SocketAddr,
    accepted: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
}

impl TlsListener {
    pub(crate) fn new(listener: TcpListener, acceptor: TlsAcceptor) -> io::Result<Self> {
        let address = listener.local_addr()?;
        let (handshaken, accepted) = mpsc::channel(WAITING);
        tokio::spawn(async move {
            loop {
                let (stream, peer) = match listener.accept().await {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        tracing::warn!(%error, "a connection was not accepted");
                        tokio::time::sleep(AFTER_FAILURE).await;
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let handshaken = handshaken.clone();
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE, acceptor.accept(stream)).await {
                        Ok(Ok(stream)) => drop(handshaken.send((stream, peer)).await),
                        Ok(Err(error)) => tracing::debug!(%peer, %error, "a TLS handshake failed"),
                        Err(_) => tracing::debug!(%peer, "a TLS handshake took too long"),
                    }
                });
            }
        });
        Ok(Self { address, accepted })
    }
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        // The accepting task keeps the channel open for as long as the process runs.
        match self.accepted.recv().await {
            Some(accepted) => accepted,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.address)
    }
}
