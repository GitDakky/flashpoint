//! Direct runner mTLS. No TLS settings means legacy transport, never partial TLS.
use anyhow::{Context, Result, ensure};
use axum::serve::Listener;
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use std::{
    env, io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ClientConfig, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::WebPkiClientVerifier,
    },
    server::TlsStream,
};

struct Credentials {
    roots: RootCertStore,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}

fn credentials() -> Result<Option<Credentials>> {
    let [ca, cert, key] = ["FP_TLS_CA", "FP_TLS_CERT", "FP_TLS_KEY"].map(env::var_os);
    if ca.is_none() && cert.is_none() && key.is_none() {
        return Ok(None);
    }
    let ca = ca.context("missing FP_TLS_CA")?;
    let cert = cert.context("missing FP_TLS_CERT")?;
    let key = key.context("missing FP_TLS_KEY")?;
    let mut roots = RootCertStore::empty();
    for root in CertificateDer::pem_file_iter(ca).context("FP_TLS_CA")? {
        roots.add(root.context("FP_TLS_CA")?).context("FP_TLS_CA")?;
    }
    ensure!(!roots.is_empty(), "empty FP_TLS_CA");
    let chain = CertificateDer::pem_file_iter(cert)
        .context("FP_TLS_CERT")?
        .collect::<Result<Vec<_>, _>>()
        .context("FP_TLS_CERT")?;
    ensure!(!chain.is_empty(), "empty FP_TLS_CERT");
    let key = PrivateKeyDer::from_pem_file(key).context("FP_TLS_KEY")?;
    Ok(Some(Credentials { roots, chain, key }))
}

pub(crate) fn client(builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
    let Some(c) = credentials()? else {
        return Ok(builder);
    };
    let config = ClientConfig::builder()
        .with_root_certificates(c.roots)
        .with_client_auth_cert(c.chain, c.key)
        .context("invalid client certificate or key")?;
    Ok(builder.https_only(true).use_preconfigured_tls(config))
}

pub(super) fn server(ip: IpAddr) -> Result<Option<TlsAcceptor>> {
    let Some(c) = credentials()? else {
        ensure!(ip.is_loopback(), "non-loopback FP_BIND requires mutual TLS");
        return Ok(None);
    };
    let verifier = WebPkiClientVerifier::builder(Arc::new(c.roots)).build()?;
    let config = ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(c.chain, c.key)
        .context("invalid server certificate or key")?;
    Ok(Some(TlsAcceptor::from(Arc::new(config))))
}

type Connection = (TlsStream<TcpStream>, SocketAddr);
struct SecureListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
    pending: FuturesUnordered<BoxFuture<'static, Option<Connection>>>,
}

pub(super) fn listener(
    tcp: TcpListener,
    acceptor: TlsAcceptor,
) -> impl Listener<Addr = SocketAddr> {
    SecureListener {
        tcp,
        acceptor,
        pending: FuturesUnordered::new(),
    }
}

impl Listener for SecureListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    async fn accept(&mut self) -> Connection {
        // A stalled handshake must not block other peers or spawn unbounded tasks.
        loop {
            tokio::select! {
                ready = self.pending.next(), if !self.pending.is_empty() => {
                    if let Some(Some(conn)) = ready { return conn; }
                }
                (socket, addr) = Listener::accept(&mut self.tcp), if self.pending.len() < 128 => {
                    let handshake = self.acceptor.accept(socket);
                    self.pending.push(Box::pin(async move {
                        let stream = timeout(Duration::from_secs(5), handshake).await.ok()?.ok()?;
                        Some((stream, addr))
                    }));
                }
            }
        }
    }
}
