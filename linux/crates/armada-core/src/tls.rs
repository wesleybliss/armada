use std::sync::{Arc, Once};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError, ServerConfig, SignatureScheme};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use x509_parser::parse_x509_certificate;
use x509_parser::time::ASN1Time;

use crate::error::{ArmadaError, Result};
use crate::identity::{sha256_hex, DeviceIdentity};

static INIT_CRYPTO_PROVIDER: Once = Once::new();

#[allow(deprecated)]
pub fn ensure_crypto_provider() {
    INIT_CRYPTO_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[derive(Clone)]
pub struct ArmadaTlsContext {
    pub acceptor: TlsAcceptor,
    pub connector: TlsConnector,
}

impl ArmadaTlsContext {
    #[allow(deprecated)]
    pub fn new(identity: &DeviceIdentity) -> Result<Self> {
        ensure_crypto_provider();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let supported = provider.signature_verification_algorithms;

        let cert_chain = vec![CertificateDer::from(identity.cert_der.clone())];
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone()));

        let client_verifier = Arc::new(ArmadaCertVerifier { supported });
        let mut server_config = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| ArmadaError::Tls(format!("server protocol versions failed: {e}")))?
            .with_client_cert_verifier(client_verifier)
            .with_single_cert(cert_chain.clone(), key_der.clone_key())
            .map_err(|e| ArmadaError::Tls(format!("server cert config failed: {e}")))?;
        server_config.send_tls13_tickets = 0;

        let server_verifier = Arc::new(ArmadaCertVerifier { supported });
        let client_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| ArmadaError::Tls(format!("client protocol versions failed: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(server_verifier)
            .with_client_auth_cert(cert_chain, key_der)
            .map_err(|e| ArmadaError::Tls(format!("client auth cert config failed: {e}")))?;

        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(server_config)),
            connector: TlsConnector::from(Arc::new(client_config)),
        })
    }

    pub fn dummy_server_name() -> ServerName<'static> {
        ServerName::try_from("armada.local").expect("static DNS name is valid")
    }
}

pub fn peer_cert_fingerprint(certs: Option<&[CertificateDer<'_>]>) -> Result<String> {
    let certs = certs.ok_or_else(|| ArmadaError::Tls("peer presented no certificate".into()))?;
    let leaf = certs
        .first()
        .ok_or_else(|| ArmadaError::Tls("peer presented empty certificate chain".into()))?;
    Ok(sha256_hex(leaf.as_ref()))
}

#[derive(Debug)]
struct ArmadaCertVerifier {
    supported: WebPkiSupportedAlgorithms,
}

impl ArmadaCertVerifier {
    fn validate_leaf_cert(&self, end_entity: &CertificateDer<'_>, now: UnixTime) -> std::result::Result<(), TlsError> {
        let (_, x509) = parse_x509_certificate(end_entity.as_ref())
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        let now_asn1 = ASN1Time::from_timestamp(now.as_secs() as i64)
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::Other(rustls::OtherError(Arc::new(std::io::Error::other("invalid timestamp"))))))?;
        if !x509.validity().is_valid_at(now_asn1) {
            return Err(TlsError::InvalidCertificate(rustls::CertificateError::Expired));
        }
        Ok(())
    }
}

impl ServerCertVerifier for ArmadaCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        self.validate_leaf_cert(end_entity, now)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.supported)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.supported)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported.supported_schemes()
    }
}

impl ClientCertVerifier for ArmadaCertVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn offer_client_auth(&self) -> bool {
        true
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, TlsError> {
        self.validate_leaf_cert(end_entity, now)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.supported)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.supported)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported.supported_schemes()
    }
}
