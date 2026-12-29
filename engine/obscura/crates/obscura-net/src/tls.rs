//! rbrowser: certificate verification that also accepts a server which leaves out its
//! intermediate certificate, as Chrome does (it fetches the intermediate from the AIA URL;
//! ncert.nic.in and other sites failed with UnknownIssuer). The webpki verifier still decides
//! every connection; only its UnknownIssuer goes to the Windows verifier, which fetches
//! missing intermediates.
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};

#[derive(Debug)]
struct AiaFallback {
    primary: Arc<WebPkiServerVerifier>,
    fallback: Arc<dyn ServerCertVerifier>,
}

impl AiaFallback {
    fn new(provider: Arc<rustls::crypto::CryptoProvider>, roots: rustls::RootCertStore, fallback: Arc<dyn ServerCertVerifier>) -> Self {
        let primary = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build().expect("webpki verifier with a root store");
        Self { primary, fallback }
    }
}

impl ServerCertVerifier for AiaFallback {
    fn verify_server_cert(
        &self, end_entity: &CertificateDer<'_>, intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>, ocsp_response: &[u8], now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        match self.primary.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer)) => {
                self.fallback.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            }
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.primary.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.primary.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.primary.supported_verify_schemes()
    }
}

/// TLS settings for the engine's reqwest clients (`use_preconfigured_tls`), or None to keep
/// reqwest's own: off Windows, and when SSL_CERT_FILE/SSL_CERT_DIR add roots (reqwest loads those).
/// Same provider, versions, roots and ALPN as reqwest's default, so the handshake is unchanged.
pub fn client_config() -> Option<rustls::ClientConfig> {
    #[cfg(windows)]
    {
        // rbrowser: set but empty is unset, as on the other transport.
        if crate::client::custom_cert_store_requested(
            std::env::var_os("SSL_CERT_FILE").as_deref(), std::env::var_os("SSL_CERT_DIR").as_deref(),
        ) {
            return None;
        }
        #[allow(deprecated)] // the same ring provider reqwest falls back to
        let provider = rustls::crypto::CryptoProvider::get_default().cloned()
            .unwrap_or_else(|| Arc::new(rustls::crypto::ring::default_provider()));
        let fallback = Arc::new(rustls_platform_verifier::Verifier::new(provider.clone()).ok()?);
        Some(config_with_fallback(provider, fallback))
    }
    #[cfg(not(windows))]
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn config_with_fallback(
    provider: Arc<rustls::crypto::CryptoProvider>, fallback: Arc<dyn ServerCertVerifier>,
) -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let verifier = AiaFallback::new(provider.clone(), roots, fallback);
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS).expect("provider supports TLS 1.2 and 1.3")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Debug, Default)]
    struct CountingFallback(AtomicU32);

    impl ServerCertVerifier for CountingFallback {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime)
            -> Result<ServerCertVerified, Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> { unreachable!() }
        fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> { unreachable!() }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { Vec::new() }
    }

    fn ca(name: &str) -> (rcgen::Certificate, rcgen::KeyPair) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.distinguished_name.push(rcgen::DnType::CommonName, name);
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        (params.self_signed(&key).unwrap(), key)
    }

    #[test]
    #[allow(deprecated)]
    fn only_an_unknown_issuer_goes_to_the_fallback() {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let (trusted, trusted_key) = ca("trusted root");
        let (unknown, unknown_key) = ca("missing intermediate");
        let mut roots = rustls::RootCertStore::empty();
        roots.add(trusted.der().clone()).unwrap();
        let fallback = Arc::new(CountingFallback::default());
        let verifier = AiaFallback::new(provider, roots, fallback.clone());
        let leaf = |issuer: &rcgen::Certificate, key: &rcgen::KeyPair| {
            let params = rcgen::CertificateParams::new(vec!["a.test".to_string()]).unwrap();
            params.signed_by(&rcgen::KeyPair::generate().unwrap(), issuer, key).unwrap().der().clone()
        };
        let verify = |cert: &CertificateDer<'_>, name: &str| verifier.verify_server_cert(cert, &[], &ServerName::try_from(name.to_string()).unwrap(), &[], UnixTime::now());

        // Chain to a trusted root: decided by webpki alone.
        assert!(verify(&leaf(&trusted, &trusted_key), "a.test").is_ok());
        assert!(verify(&leaf(&trusted, &trusted_key), "b.test").is_err());
        assert_eq!(fallback.0.load(Ordering::SeqCst), 0);
        // Issuer not in the store (missing intermediate): the fallback decides.
        assert!(verify(&leaf(&unknown, &unknown_key), "a.test").is_ok());
        assert_eq!(fallback.0.load(Ordering::SeqCst), 1);
    }
}
