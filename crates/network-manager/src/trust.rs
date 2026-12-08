//! Which certificate authorities the engine trusts, and how certificates are checked
//! (docs/roadmap.md, decision D19).
//!
//! rustls checks every certificate itself, against two lists joined together: the operating
//! system's, read from its store, and Mozilla's, compiled into the program. The operating system is
//! not asked to judge a certificate, because on Windows that makes it contact certificate
//! authorities and Microsoft on its own. Nothing is contacted here: no revocation lookup, and no
//! fetching of a certificate the server left out.
//!
//! There is no way to switch the check off, and none to lower the TLS version.

use std::sync::Arc;

use ipc_protocol::ErrorCode;
use rustls::pki_types::CertificateDer;

use crate::error::NetworkError;

/// Where the trusted authorities of a session came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustSummary {
    /// Authorities compiled into the program.
    pub built_in: usize,
    /// Authorities read from the operating system's store and accepted.
    pub from_system: usize,
    /// Entries of the system's store that could not be used as authorities.
    pub system_ignored: usize,
    /// Why the system's store could not be read, if it could not. The built-in list still applies.
    pub system_problem: Option<String>,
    /// Authorities a test added. Always zero in a product build.
    pub added_by_test: usize,
}

/// The TLS set-up of the HTTP client: TLS 1.3 and 1.2, HTTP/1.1, and the trusted authorities.
pub(crate) fn client_configuration(
    test_roots: &[Vec<u8>],
) -> Result<(rustls::ClientConfig, TrustSummary), NetworkError> {
    let mut summary = TrustSummary::default();
    let mut roots = rustls::RootCertStore::empty();

    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    summary.built_in = roots.len();

    match system_certificates() {
        Ok((certificates, problem)) => {
            let (added, ignored) = roots.add_parsable_certificates(certificates);
            summary.from_system = added;
            summary.system_ignored = ignored;
            summary.system_problem = problem;
        }
        Err(problem) => summary.system_problem = Some(problem),
    }
    if let Some(problem) = &summary.system_problem {
        tracing::warn!(
            problem,
            "the system's list of certificate authorities was not read completely"
        );
    }

    for certificate in test_roots {
        roots
            .add(CertificateDer::from(certificate.clone()))
            .map_err(|error| internal(format!("a test certificate authority was refused: {error}")))?;
        summary.added_by_test += 1;
    }

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut configuration = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|error| internal(format!("the TLS versions were refused: {error}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    configuration.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((configuration, summary))
}

fn internal(detail: String) -> NetworkError {
    NetworkError::permanent(ErrorCode::Internal, detail)
}

/// The certificates in the operating system's store, and a note if some could not be read.
///
/// The library that reads the store can panic on an entry it does not understand. A damaged store
/// must not take the engine down, so a panic is turned into an error; the built-in list remains.
fn system_certificates() -> Result<(Vec<CertificateDer<'static>>, Option<String>), String> {
    let loaded = std::panic::catch_unwind(rustls_native_certs::load_native_certs)
        .map_err(|_| "reading the system's certificate store failed unexpectedly".to_owned())?;
    let problem = if loaded.errors.is_empty() {
        None
    } else {
        let first = loaded.errors.first().map(ToString::to_string).unwrap_or_default();
        Some(format!("{} problems, the first: {first}", loaded.errors.len()))
    };
    Ok((loaded.certs, problem))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_list_is_always_there_and_the_system_list_is_added_to_it() {
        let (configuration, summary) = client_configuration(&[]).unwrap();
        assert!(summary.built_in > 100, "{summary:?}");
        assert_eq!(summary.added_by_test, 0);
        // The store of the machine the tests run on differs; it must at least have been read.
        assert!(
            summary.from_system > 0 || summary.system_problem.is_some(),
            "{summary:?}"
        );
        assert_eq!(configuration.alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    #[test]
    fn a_test_can_add_an_authority_and_garbage_is_refused() {
        let authority = test_support::TestAuthority::new("Trust Test Authority");
        let (_, summary) = client_configuration(&[authority.certificate_der()]).unwrap();
        assert_eq!(summary.added_by_test, 1);

        let error = client_configuration(&[b"not a certificate".to_vec()]).unwrap_err();
        assert_eq!(error.code, ErrorCode::Internal);
    }

    /// What setting up the trust of one session costs on the machine this runs on, and how
    /// much of it is the reading of the system's store: every download sets it up for itself
    /// (docs/reports/phase-5a.md, the measurement of a thousand small files). A measurement: it
    /// asserts nothing.
    #[test]
    #[ignore = "times the set-up of the trusted authorities; run it alone, with --release"]
    fn how_long_the_trust_of_a_session_takes_to_set_up() {
        const TIMES: u32 = 50;
        let each = |started: std::time::Instant| started.elapsed().as_secs_f64() * 1_000.0 / f64::from(TIMES);

        let started = std::time::Instant::now();
        let mut summary = TrustSummary::default();
        for _ in 0..TIMES {
            summary = client_configuration(&[]).unwrap().1;
        }
        let whole = each(started);

        let started = std::time::Instant::now();
        let mut read = 0;
        for _ in 0..TIMES {
            read = system_certificates().unwrap().0.len();
        }
        let of_the_system = each(started);

        println!(
            "--- trust: set up {TIMES} times, {whole:.2} ms each, with {} authorities built in and {} of the {read} \
             entries of the system's store; reading that store alone took {of_the_system:.2} ms each",
            summary.built_in, summary.from_system
        );
    }
}
