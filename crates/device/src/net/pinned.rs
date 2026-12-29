use std::sync::{Arc, Mutex};

use rustls::{
    CertificateError, DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sdrmm_wire::phone::{key_check, spki_pin};

use crate::{
    DeviceError, lock,
    net::{Connection, Endpoint, Pins, tls},
};

/// Accepts a certificate the platform vouches for, and any other only while its key is the one
/// the server showed first.
#[derive(Debug)]
struct FirstUse {
    platform: Arc<dyn ServerCertVerifier>,
    known: Option<String>,
    seen: Mutex<Option<String>>,
}

impl FirstUse {
    fn changed(&self) -> Option<(String, String)> {
        let seen = lock(&self.seen).clone()?;
        let known = self.known.clone().filter(|known| *known != seen)?;
        Some((known, seen))
    }
}

impl ServerCertVerifier for FirstUse {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let pin = spki_pin(end_entity)
            .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
        *lock(&self.seen) = Some(pin.clone());
        let vouched = self.platform.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        if vouched.is_err() && self.known.as_ref().is_some_and(|known| *known != pin) {
            return vouched;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.platform.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.platform.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.platform.supported_verify_schemes()
    }
}

pub(crate) fn dial(server: &Endpoint, pins: &Pins) -> Result<Connection, DeviceError> {
    dial_vouched(server, pins, tls::platform_verifier()?)
}

fn dial_vouched(
    server: &Endpoint,
    pins: &Pins,
    platform: Arc<dyn ServerCertVerifier>,
) -> Result<Connection, DeviceError> {
    let check = Arc::new(FirstUse {
        platform,
        known: pins.of(server)?,
        seen: Mutex::new(None),
    });
    let config = tls::verified_by(check.clone())?;
    let connection =
        Connection::secure(server.connect()?, server.host(), config).map_err(|error| {
            check.changed().map_or(error, |(known, seen)| {
                DeviceError::Io(format!(
                    "{}: its certificate changed (key {} was {}); if you expected that, \
                     remove the radio and add it again",
                    server.authority(),
                    key_check(&seen),
                    key_check(&known)
                ))
            })
        })?;
    if let Some(seen) = lock(&check.seen).as_ref() {
        if check.known.is_none() {
            tracing::info!(server = %server.authority(), key = %key_check(seen), "trusting this server's key from now on");
        }
        pins.keep(server, seen)?;
    }
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::testing::{FakeServer, TlsFront};

    #[derive(Debug)]
    struct Vouches(Arc<dyn ServerCertVerifier>);

    impl ServerCertVerifier for Vouches {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            self.0.verify_tls12_signature(message, cert, dss)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            self.0.verify_tls13_signature(message, cert, dss)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.supported_verify_schemes()
        }
    }

    fn front() -> (TlsFront, Endpoint) {
        let front = TlsFront::spawn(&FakeServer::spawn(|_, _| {}));
        let server = Endpoint::parse(&front.endpoint(), 1).expect("parses");
        (front, server)
    }

    fn vouching() -> Arc<dyn ServerCertVerifier> {
        Arc::new(Vouches(tls::platform_verifier().expect("a verifier")))
    }

    #[test]
    fn the_first_key_is_held_to_and_another_is_refused() {
        let (front, server) = front();
        let pins = Pins::default();
        dial(&server, &pins).expect("trusted on first use");
        dial(&server, &pins).expect("the same key");
        front.reissue();
        let error = dial(&server, &pins).expect_err("another key");
        assert!(error.to_string().contains("certificate changed"), "{error}");
        pins.forget(&server).expect("forgotten");
        dial(&server, &pins).expect("trusted anew");
    }

    #[test]
    fn a_vouched_certificate_may_be_renewed_but_not_swapped_for_one_nobody_vouches_for() {
        let (front, server) = front();
        let pins = Pins::default();
        dial_vouched(&server, &pins, vouching()).expect("vouched for");
        front.reissue();
        dial_vouched(&server, &pins, vouching()).expect("renewed");
        front.reissue();
        assert!(dial(&server, &pins).is_err(), "nobody vouches for this one");
    }
}
