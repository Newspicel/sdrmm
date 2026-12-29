use std::{
    io::{ErrorKind, Read as _, Write as _},
    net::{Shutdown, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

use rustls::{ServerConfig, ServerConnection, pki_types::PrivateKeyDer};

use super::FakeServer;
use crate::lock;

const POLL: Duration = Duration::from_millis(1);
const CHUNK: usize = 16 << 10;

/// Puts TLS with a self-signed certificate in front of a [`FakeServer`], the way a receiver that
/// serves its own API does.
pub struct TlsFront {
    server: FakeServer,
    config: Arc<Mutex<Arc<ServerConfig>>>,
}

impl TlsFront {
    /// Starts one that passes every connection on to `behind` once its handshake is done.
    ///
    /// # Panics
    /// If the loopback interface cannot be bound or no certificate can be made.
    #[must_use]
    pub fn spawn(behind: &FakeServer) -> Self {
        let config = Arc::new(Mutex::new(self_signed()));
        let current = config.clone();
        let target = behind.endpoint();
        let server = FakeServer::spawn(move |stream, _| {
            let config = lock(&current).clone();
            let _ = relay(&stream, &target, config);
            let _ = stream.shutdown(Shutdown::Both);
        });
        Self { server, config }
    }

    #[must_use]
    pub fn endpoint(&self) -> String {
        self.server.endpoint()
    }

    /// Serves a certificate with a new key from the next connection on.
    ///
    /// # Panics
    /// If no certificate can be made.
    pub fn reissue(&self) {
        *lock(&self.config) = self_signed();
    }
}

fn self_signed() -> Arc<ServerConfig> {
    let issued =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .expect("a certificate");
    let key = PrivateKeyDer::Pkcs8(issued.signing_key.serialize_der().into());
    let config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("protocol versions")
    .with_no_client_auth()
    .with_single_cert(vec![issued.cert.der().clone()], key)
    .expect("a server config");
    Arc::new(config)
}

fn relay(mut outer: &TcpStream, target: &str, config: Arc<ServerConfig>) -> std::io::Result<()> {
    let mut session = ServerConnection::new(config).map_err(std::io::Error::other)?;
    while session.is_handshaking() {
        session.complete_io(&mut outer)?;
    }
    let mut inner = TcpStream::connect(target)?;
    outer.set_read_timeout(Some(POLL))?;
    inner.set_read_timeout(Some(POLL))?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        if quiet(session.read_tls(&mut outer))? == Some(0) {
            return inner.shutdown(Shutdown::Both);
        }
        session
            .process_new_packets()
            .map_err(std::io::Error::other)?;
        while let Some(n) = quiet(session.reader().read(&mut buf))? {
            if n == 0 {
                return inner.shutdown(Shutdown::Both);
            }
            inner.write_all(&buf[..n])?;
        }
        match quiet(inner.read(&mut buf))? {
            Some(0) => {
                session.send_close_notify();
                flush(&mut session, outer)?;
                return Ok(());
            }
            Some(n) => session.writer().write_all(&buf[..n])?,
            None => {}
        }
        flush(&mut session, outer)?;
    }
}

fn flush(session: &mut ServerConnection, mut outer: &TcpStream) -> std::io::Result<()> {
    while session.wants_write() {
        session.write_tls(&mut outer)?;
    }
    Ok(())
}

fn quiet(read: std::io::Result<usize>) -> std::io::Result<Option<usize>> {
    match read {
        Ok(n) => Ok(Some(n)),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(None),
        Err(e) => Err(e),
    }
}
