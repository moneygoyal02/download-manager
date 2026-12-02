//! Certificates for the test server, made in memory at every run.
//!
//! No key and no certificate is stored in the repository, and nothing is installed in the system's
//! certificate store. A test that wants the engine to accept the test server hands the engine the
//! authority's certificate directly, through a hook that exists in test builds only.

use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, CrlDistributionPoint, CustomExtension, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;

/// The extension that tells a verifier where to ask whether a certificate was revoked and where to
/// fetch its issuer's certificate (authority information access, RFC 5280 section 4.2.2.1).
const AUTHORITY_INFORMATION_ACCESS: &[u64] = &[1, 3, 6, 1, 5, 5, 7, 1, 1];
/// `id-ad-ocsp` and `id-ad-caIssuers`, DER-encoded without tag and length.
const ACCESS_STATUS_RESPONDER: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01];
const ACCESS_ISSUER_CERTIFICATE: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x02];

/// A certificate authority that exists for one test.
pub struct TestAuthority {
    parameters: CertificateParams,
    key: KeyPair,
    certificate: Vec<u8>,
}

impl TestAuthority {
    /// # Panics
    ///
    /// If the certificate cannot be generated.
    pub fn new(name: &str) -> Self {
        let key = KeyPair::generate().expect("a key pair for the test authority");
        let mut parameters = CertificateParams::default();
        parameters.distinguished_name.push(DnType::CommonName, name);
        parameters.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        parameters.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let certificate = parameters
            .self_signed(&key)
            .expect("the test authority's certificate")
            .der()
            .to_vec();
        Self {
            parameters,
            key,
            certificate,
        }
    }

    /// The authority's own certificate in DER form: what a test asks the engine to trust.
    pub fn certificate_der(&self) -> Vec<u8> {
        self.certificate.clone()
    }

    /// Issues a certificate for a server.
    ///
    /// # Panics
    ///
    /// If the certificate cannot be generated.
    pub fn issue(&self, leaf: &Leaf) -> ServerIdentity {
        let key = KeyPair::generate().expect("a key pair for the test server");
        let parameters = leaf.parameters();
        let issuer = Issuer::from_params(&self.parameters, &self.key);
        let certificate = parameters
            .signed_by(&key, &issuer)
            .expect("a certificate for the test server");
        ServerIdentity {
            chain: vec![certificate.der().to_vec()],
            key: key.serialize_der(),
        }
    }
}

/// What a server certificate should say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    names: Vec<String>,
    expired: bool,
    revocation_lists: Vec<String>,
    status_responder: Option<String>,
    issuer_certificate: Option<String>,
}

impl Leaf {
    /// A certificate valid for these host names and addresses.
    pub fn for_names(names: &[&str]) -> Self {
        Self {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            expired: false,
            revocation_lists: Vec::new(),
            status_responder: None,
            issuer_certificate: None,
        }
    }

    /// A certificate whose validity ended long ago.
    #[must_use]
    pub fn expired(mut self) -> Self {
        self.expired = true;
        self
    }

    /// Names an address at which a list of revoked certificates could be fetched.
    #[must_use]
    pub fn with_revocation_list(mut self, url: &str) -> Self {
        self.revocation_lists.push(url.to_owned());
        self
    }

    /// Names the addresses of a revocation responder and of the issuer's certificate.
    #[must_use]
    pub fn with_authority_information(mut self, status_responder: &str, issuer_certificate: &str) -> Self {
        self.status_responder = Some(status_responder.to_owned());
        self.issuer_certificate = Some(issuer_certificate.to_owned());
        self
    }

    fn parameters(&self) -> CertificateParams {
        let mut parameters =
            CertificateParams::new(self.names.clone()).expect("host names that fit in a certificate");
        parameters
            .distinguished_name
            .push(DnType::CommonName, "test server");
        parameters.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        parameters.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        parameters.use_authority_key_identifier_extension = true;
        if self.expired {
            parameters.not_before = rcgen::date_time_ymd(2001, 1, 1);
            parameters.not_after = rcgen::date_time_ymd(2002, 1, 1);
        } else {
            parameters.not_before = rcgen::date_time_ymd(2020, 1, 1);
            parameters.not_after = rcgen::date_time_ymd(2090, 1, 1);
        }
        if !self.revocation_lists.is_empty() {
            parameters.crl_distribution_points = vec![CrlDistributionPoint {
                uris: self.revocation_lists.clone(),
            }];
        }
        let mut descriptions = Vec::new();
        if let Some(url) = &self.status_responder {
            descriptions.extend(access_description(ACCESS_STATUS_RESPONDER, url));
        }
        if let Some(url) = &self.issuer_certificate {
            descriptions.extend(access_description(ACCESS_ISSUER_CERTIFICATE, url));
        }
        if !descriptions.is_empty() {
            parameters
                .custom_extensions
                .push(CustomExtension::from_oid_content(
                    AUTHORITY_INFORMATION_ACCESS,
                    der(0x30, &descriptions),
                ));
        }
        parameters
    }
}

/// One `AccessDescription`: a method and the address at which it is offered.
fn access_description(method: &[u8], url: &str) -> Vec<u8> {
    let mut content = der(0x06, method);
    // A uniform resource identifier inside a GeneralName: context tag 6, primitive.
    content.extend(der(0x86, url.as_bytes()));
    der(0x30, &content)
}

/// Tag, length and content in the distinguished encoding rules.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut encoded = vec![tag];
    let length = content.len();
    if length < 0x80 {
        encoded.push(length as u8);
    } else if length <= 0xFF {
        encoded.extend([0x81, length as u8]);
    } else {
        assert!(length <= 0xFFFF, "the test certificates need no longer fields");
        encoded.extend([0x82, (length >> 8) as u8, (length & 0xFF) as u8]);
    }
    encoded.extend_from_slice(content);
    encoded
}

/// A server's certificate chain and private key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerIdentity {
    chain: Vec<Vec<u8>>,
    key: Vec<u8>,
}

impl ServerIdentity {
    /// A certificate that no authority issued: it vouches for itself.
    ///
    /// # Panics
    ///
    /// If the certificate cannot be generated.
    pub fn self_signed(names: &[&str]) -> Self {
        let key = KeyPair::generate().expect("a key pair for the test server");
        let certificate = Leaf::for_names(names)
            .parameters()
            .self_signed(&key)
            .expect("a self-signed certificate for the test server");
        Self {
            chain: vec![certificate.der().to_vec()],
            key: key.serialize_der(),
        }
    }

    /// The server's own certificate in DER form.
    pub fn certificate_der(&self) -> Vec<u8> {
        self.chain[0].clone()
    }

    /// The TLS set-up of a server that presents this certificate.
    ///
    /// # Panics
    ///
    /// If the certificate and key cannot be used together.
    pub fn tls(&self, versions: TlsVersions) -> ServerTls {
        let versions: &[&rustls::SupportedProtocolVersion] = match versions {
            TlsVersions::Both => &[&rustls::version::TLS13, &rustls::version::TLS12],
            TlsVersions::Only12 => &[&rustls::version::TLS12],
            TlsVersions::Only13 => &[&rustls::version::TLS13],
        };
        let chain: Vec<CertificateDer<'static>> = self
            .chain
            .iter()
            .map(|certificate| CertificateDer::from(certificate.clone()))
            .collect();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut configuration = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .expect("the protocol versions the test server offers")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("a certificate and key that belong together");
        configuration.alpn_protocols = vec![b"http/1.1".to_vec()];
        ServerTls {
            configuration: Arc::new(configuration),
        }
    }
}

/// Which TLS versions a test server accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVersions {
    Both,
    Only12,
    Only13,
}

/// The TLS set-up of a test server.
#[derive(Clone)]
pub struct ServerTls {
    configuration: Arc<rustls::ServerConfig>,
}

impl ServerTls {
    pub(crate) fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(Arc::clone(&self.configuration))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::Content;
    use crate::server::{FileResource, Reply, Request, TestServer};
    use crate::sockets::RawTlsClient;

    #[test]
    fn encodes_lengths_in_the_short_and_the_long_form() {
        assert_eq!(der(0x04, &[1, 2, 3]), vec![0x04, 3, 1, 2, 3]);
        let long = der(0x04, &[7; 200]);
        assert_eq!(long[..3], [0x04, 0x81, 200]);
        assert_eq!(long.len(), 203);
        let longer = der(0x04, &[7; 300]);
        assert_eq!(longer[..4], [0x04, 0x82, 0x01, 0x2C]);
    }

    #[test]
    fn an_issued_certificate_carries_the_addresses_it_was_given() {
        let authority = TestAuthority::new("Test Authority");
        let identity = authority.issue(
            &Leaf::for_names(&["localhost", "127.0.0.1"])
                .with_revocation_list("http://127.0.0.1:1/list.crl")
                .with_authority_information("http://127.0.0.1:1/status", "http://127.0.0.1:1/issuer.cer"),
        );
        let certificate = identity.certificate_der();
        let contains = |needle: &[u8]| certificate.windows(needle.len()).any(|window| window == needle);

        assert!(contains(b"http://127.0.0.1:1/list.crl"));
        assert!(contains(b"http://127.0.0.1:1/status"));
        assert!(contains(b"http://127.0.0.1:1/issuer.cer"));
        assert!(contains(b"localhost"));
        assert_ne!(certificate, authority.certificate_der());
    }

    #[test]
    fn a_server_set_up_can_be_built_for_each_choice_of_versions() {
        let authority = TestAuthority::new("Test Authority");
        let identity = authority.issue(&Leaf::for_names(&["localhost"]));
        for versions in [TlsVersions::Both, TlsVersions::Only12, TlsVersions::Only13] {
            let _ = identity.tls(versions).acceptor();
        }
        let _ = ServerIdentity::self_signed(&["localhost"]).tls(TlsVersions::Both);
        let _ = authority.issue(&Leaf::for_names(&["localhost"]).expired());
    }

    fn fetch(server: &TestServer, client: &mut RawTlsClient) -> Vec<u8> {
        client
            .send(b"GET /file HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-999\r\n\r\n")
            .unwrap();
        let head = client.read_head().unwrap();
        assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
        assert_eq!(server.failed_handshakes(), 0);
        client.read_exact(1_000).unwrap()
    }

    #[test]
    fn a_client_that_trusts_the_authority_downloads_over_each_tls_version() {
        let authority = TestAuthority::new("Test Authority");
        let identity = authority.issue(&Leaf::for_names(&["localhost", "127.0.0.1"]));
        let content = Content::new(21, 5_000);

        for (versions, expected) in [(TlsVersions::Only12, "TLSv1_2"), (TlsVersions::Only13, "TLSv1_3")] {
            let file = FileResource::new(content);
            let server = TestServer::start_tls(&identity.tls(versions), move |request| file.respond(request));
            assert!(server.url("/file").starts_with("https://127.0.0.1:"));

            let mut client =
                RawTlsClient::connect(server.address(), "localhost", &[authority.certificate_der()]).unwrap();
            assert_eq!(client.protocol_version(), expected);
            assert_eq!(fetch(&server, &mut client), content.bytes(0..1_000));
            assert_eq!(server.requests().len(), 1);
        }
    }

    #[test]
    fn a_client_rejects_what_it_has_no_reason_to_trust() {
        let authority = TestAuthority::new("Test Authority");
        let other_authority = TestAuthority::new("Another Authority");
        let trusted = [authority.certificate_der()];
        let reply = |_: &Request| Reply::empty(200);

        // Issued by an authority the client does not know.
        let identity = other_authority.issue(&Leaf::for_names(&["localhost"]));
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), reply);
        assert!(RawTlsClient::connect(server.address(), "localhost", &trusted).is_err());

        // Vouching for itself.
        let identity = ServerIdentity::self_signed(&["localhost"]);
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), reply);
        assert!(RawTlsClient::connect(server.address(), "localhost", &trusted).is_err());

        // Issued for another name.
        let identity = authority.issue(&Leaf::for_names(&["elsewhere.test"]));
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), reply);
        assert!(RawTlsClient::connect(server.address(), "localhost", &trusted).is_err());
        assert!(RawTlsClient::connect(server.address(), "elsewhere.test", &trusted).is_ok());

        // No longer valid.
        let identity = authority.issue(&Leaf::for_names(&["localhost"]).expired());
        let server = TestServer::start_tls(&identity.tls(TlsVersions::Both), reply);
        assert!(RawTlsClient::connect(server.address(), "localhost", &trusted).is_err());
        assert!(server.requests().is_empty());
    }
}
