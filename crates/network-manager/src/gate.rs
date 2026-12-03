//! The address rules, applied where a connection is about to be made.
//!
//! A host name is checked on the resolution that the connection actually uses, not on a separate
//! lookup beforehand: a name that answers differently the second time cannot slip a private address
//! past the rules (docs/security.md, section 3, DNS rebinding). The connector is given this gate as
//! its resolver, so it can only ever connect to an address that passed here. A name the session
//! did not ask for is refused outright.
//!
//! A proxy has a gate of its own ([`ProxyGate`]), which judges nothing: where a proxy stands is
//! the user's choice, or the system's. It looks up the names of the session's proxies and no
//! other name, so the name of a source can never be resolved on the way to a proxy.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use hyper_util::client::legacy::connect::dns::Name;
use ipc_protocol::{AttentionKind, ErrorCode};

use crate::address::{AddressPolicy, Hop, Refusal};
use crate::error::NetworkError;
use crate::log::ConnectionLog;
use crate::resolver::Resolver;

/// Why a host name led to no connection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveFailure {
    #[error("the name {host} could not be resolved: {reason}")]
    Lookup { host: String, reason: String },
    #[error("the name {host} has no address")]
    NoAddress { host: String },
    #[error("{host} is at {address}: {refusal}")]
    Refused {
        host: String,
        address: IpAddr,
        refusal: Refusal,
    },
    #[error("a connection to {host} was not asked for")]
    Unexpected { host: String },
}

impl ResolveFailure {
    pub(crate) fn to_network_error(&self) -> NetworkError {
        match self {
            Self::Lookup { .. } | Self::NoAddress { .. } => {
                NetworkError::transient(ErrorCode::NetDns, self.to_string())
            }
            Self::Refused { refusal, .. } => refusal_error(*refusal, self.to_string()),
            Self::Unexpected { .. } => NetworkError::permanent(ErrorCode::Internal, self.to_string()),
        }
    }
}

/// The error for an address the rules refuse.
pub(crate) fn refusal_error(refusal: Refusal, detail: String) -> NetworkError {
    match refusal {
        Refusal::NeedsConfirmation(_) => {
            NetworkError::needing(AttentionKind::PrivateTarget, ErrorCode::UrlBlocked, detail)
        }
        _ => NetworkError::permanent(ErrorCode::UrlBlocked, detail),
    }
}

/// The hosts a session is about to contact, each with the way it was reached.
#[derive(Debug, Default)]
pub(crate) struct ExpectedHosts {
    hosts: Mutex<HashMap<String, Hop>>,
}

impl ExpectedHosts {
    pub(crate) fn expect(&self, host: &str, hop: Hop) {
        self.hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(host.to_ascii_lowercase(), hop);
    }

    fn hop_for(&self, host: &str) -> Option<Hop> {
        self.hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&host.to_ascii_lowercase())
            .copied()
    }
}

/// The resolver the connector uses: the real lookup, followed by the address rules.
#[derive(Clone)]
pub(crate) struct Gate {
    pub(crate) resolver: Arc<dyn Resolver>,
    pub(crate) policy: AddressPolicy,
    pub(crate) expected: Arc<ExpectedHosts>,
    pub(crate) log: Arc<ConnectionLog>,
}

impl Gate {
    /// The addresses of `host` that a connection may be made to.
    pub(crate) async fn admitted(&self, host: &str) -> Result<Vec<IpAddr>, ResolveFailure> {
        let host = host.to_ascii_lowercase();
        let Some(hop) = self.expected.hop_for(&host) else {
            return Err(ResolveFailure::Unexpected { host });
        };
        let addresses = self
            .resolver
            .resolve(&host)
            .await
            .map_err(|error| ResolveFailure::Lookup {
                host: host.clone(),
                reason: error.to_string(),
            })?;
        if addresses.is_empty() {
            return Err(ResolveFailure::NoAddress { host });
        }

        let mut admitted = Vec::new();
        let mut first_refusal = None;
        for address in addresses {
            match self.policy.judge(address, hop) {
                Ok(_) => admitted.push(address),
                Err(refusal) => {
                    first_refusal.get_or_insert((address, refusal));
                }
            }
        }
        if admitted.is_empty() {
            // The list was not empty, so at least one address was refused.
            let Some((address, refusal)) = first_refusal else {
                return Err(ResolveFailure::NoAddress { host });
            };
            return Err(ResolveFailure::Refused {
                host,
                address,
                refusal,
            });
        }
        self.log.resolved(&host, &admitted);
        Ok(admitted)
    }
}

/// The connector asks for the addresses of a host name through this interface, and connects to
/// nothing it was not given here.
impl tower_service::Service<Name> for Gate {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = ResolveFailure;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let gate = self.clone();
        Box::pin(async move { Ok(for_the_connector(gate.admitted(name.as_str()).await?)) })
    }
}

/// Addresses in the form the connector takes them. Port zero tells it to use the port of the
/// address it was asked to connect to.
fn for_the_connector(addresses: Vec<IpAddr>) -> std::vec::IntoIter<SocketAddr> {
    let addresses: Vec<SocketAddr> = addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, 0))
        .collect();
    addresses.into_iter()
}

/// The resolver of the connector that leads to a proxy.
///
/// A proxy is where the setting says it is: the user named it, or the system did, and it usually
/// stands in the local network or on this machine. Its address is therefore not judged by the
/// rules for a source (docs/phase-4d-plan.md, section 2.6, difference 5).
///
/// What this gate does hold to is whose name it looks up: the names of the proxies the session
/// was given, and no other. A source that is reached through a proxy is looked up by the proxy.
/// Its name never comes here, and if it did it would be refused before anybody was asked.
#[derive(Clone)]
pub(crate) struct ProxyGate {
    pub(crate) resolver: Arc<dyn Resolver>,
    /// The hosts of the session's proxies that are written as names, in lower case.
    pub(crate) proxies: Arc<[String]>,
    pub(crate) log: Arc<ConnectionLog>,
}

impl ProxyGate {
    /// The addresses of the proxy `host`.
    pub(crate) async fn admitted(&self, host: &str) -> Result<Vec<IpAddr>, ResolveFailure> {
        let host = host.to_ascii_lowercase();
        if !self.proxies.contains(&host) {
            return Err(ResolveFailure::Unexpected { host });
        }
        let addresses = self
            .resolver
            .resolve(&host)
            .await
            .map_err(|error| ResolveFailure::Lookup {
                host: host.clone(),
                reason: error.to_string(),
            })?;
        if addresses.is_empty() {
            return Err(ResolveFailure::NoAddress { host });
        }
        self.log.resolved(&host, &addresses);
        Ok(addresses)
    }
}

impl tower_service::Service<Name> for ProxyGate {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = ResolveFailure;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let gate = self.clone();
        Box::pin(async move { Ok(for_the_connector(gate.admitted(name.as_str()).await?)) })
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;
    use crate::address::{AddressClass, RequestOrigin};
    use crate::resolver::Resolving;

    /// Answers from a fixed table.
    struct Table(Vec<(&'static str, Vec<&'static str>)>);

    impl Resolver for Table {
        fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver> {
            Box::pin(async move {
                match self.0.iter().find(|(name, _)| *name == host) {
                    Some((_, addresses)) => {
                        Ok(addresses.iter().map(|address| address.parse().unwrap()).collect())
                    }
                    None => Err(io::Error::new(io::ErrorKind::NotFound, "no such host")),
                }
            })
        }
    }

    fn gate(table: Vec<(&'static str, Vec<&'static str>)>, policy: AddressPolicy) -> Gate {
        Gate {
            resolver: Arc::new(Table(table)),
            policy,
            expected: Arc::default(),
            log: Arc::default(),
        }
    }

    fn typed() -> AddressPolicy {
        AddressPolicy::new(RequestOrigin::Typed)
    }

    #[tokio::test]
    async fn admits_the_addresses_of_an_expected_host_and_logs_them() {
        let gate = gate(vec![("files.test", vec!["93.184.216.34", "10.0.0.5"])], typed());
        gate.expected.expect("Files.Test", Hop::First);

        let addresses = gate.admitted("files.test").await.unwrap();
        assert_eq!(addresses.len(), 2);
        assert_eq!(gate.log.snapshot().resolved.len(), 2);
    }

    #[tokio::test]
    async fn refuses_a_host_nobody_asked_for() {
        let gate = gate(vec![("files.test", vec!["93.184.216.34"])], typed());
        let failure = gate.admitted("files.test").await.unwrap_err();
        assert_eq!(
            failure,
            ResolveFailure::Unexpected {
                host: "files.test".to_owned()
            }
        );
        assert_eq!(failure.to_network_error().code, ErrorCode::Internal);
        assert!(gate.log.snapshot().resolved.is_empty());
    }

    #[tokio::test]
    async fn a_name_that_does_not_resolve_is_a_transient_dns_failure() {
        let gate = gate(vec![("empty.test", vec![])], typed());
        gate.expected.expect("missing.test", Hop::First);
        gate.expected.expect("empty.test", Hop::First);

        let error = gate
            .admitted("missing.test")
            .await
            .unwrap_err()
            .to_network_error();
        assert_eq!(error.code, ErrorCode::NetDns);
        assert!(error.transient);

        let error = gate.admitted("empty.test").await.unwrap_err().to_network_error();
        assert_eq!(error.code, ErrorCode::NetDns);
    }

    #[tokio::test]
    async fn only_the_addresses_the_rules_allow_are_handed_on() {
        // A name that answers with a public and a link-local address: the trick behind rebinding.
        let gate = gate(
            vec![("mixed.test", vec!["169.254.169.254", "93.184.216.34"])],
            typed(),
        );
        gate.expected.expect("mixed.test", Hop::First);
        let addresses = gate.admitted("mixed.test").await.unwrap();
        assert_eq!(addresses, ["93.184.216.34".parse::<IpAddr>().unwrap()]);
    }

    #[tokio::test]
    async fn a_name_with_no_allowed_address_is_blocked_with_the_reason() {
        let gate = gate(
            vec![
                ("metadata.test", vec!["169.254.169.254"]),
                ("nas.test", vec!["192.168.1.10"]),
            ],
            typed(),
        );
        gate.expected.expect("metadata.test", Hop::First);
        let error = gate
            .admitted("metadata.test")
            .await
            .unwrap_err()
            .to_network_error();
        assert_eq!(error.code, ErrorCode::UrlBlocked);
        assert!(!error.transient);
        assert!(error.detail.contains("link-local"), "{}", error.detail);

        // The same private address is fine when typed, and refused after a redirect from a public host.
        gate.expected.expect("nas.test", Hop::First);
        assert!(gate.admitted("nas.test").await.is_ok());
        gate.expected
            .expect("nas.test", Hop::RedirectFrom(AddressClass::Public));
        let error = gate.admitted("nas.test").await.unwrap_err().to_network_error();
        assert_eq!(error.code, ErrorCode::UrlBlocked);
        assert!(error.detail.contains("redirected"), "{}", error.detail);
    }

    #[tokio::test]
    async fn a_captured_address_in_the_local_network_asks_for_confirmation() {
        let gate = gate(
            vec![("nas.test", vec!["192.168.1.10"])],
            AddressPolicy::new(RequestOrigin::Captured),
        );
        gate.expected.expect("nas.test", Hop::First);
        let error = gate.admitted("nas.test").await.unwrap_err().to_network_error();
        assert_eq!(error.code, ErrorCode::UrlBlocked);
        assert_eq!(error.attention, Some(AttentionKind::PrivateTarget));
    }

    fn proxy_gate(table: Vec<(&'static str, Vec<&'static str>)>, proxies: &[&str]) -> ProxyGate {
        ProxyGate {
            resolver: Arc::new(Table(table)),
            proxies: proxies.iter().map(|name| (*name).to_owned()).collect(),
            log: Arc::default(),
        }
    }

    #[tokio::test]
    async fn the_address_of_a_proxy_is_not_judged_by_the_rules_for_a_source() {
        // Every one of these would be refused as the address of a source, or would wait for the
        // user: on this machine, in the local network, on the link.
        let gate = proxy_gate(
            vec![(
                "proxy.test",
                vec!["127.0.0.1", "192.168.1.10", "169.254.7.7", "93.184.216.34"],
            )],
            &["proxy.test"],
        );
        let addresses = gate.admitted("Proxy.Test").await.unwrap();
        assert_eq!(addresses.len(), 4);
        // What was looked up is written down, as for a source.
        let resolved = gate.log.snapshot().resolved;
        assert_eq!(resolved.len(), 4);
        assert!(resolved.iter().all(|(host, _)| host == "proxy.test"));
    }

    #[tokio::test]
    async fn the_gate_of_a_proxy_looks_up_no_name_but_the_proxys() {
        // The table knows the source, so a lookup would succeed if it were made.
        let gate = proxy_gate(
            vec![
                ("proxy.test", vec!["127.0.0.1"]),
                ("files.test", vec!["93.184.216.34"]),
            ],
            &["proxy.test"],
        );
        let failure = gate.admitted("files.test").await.unwrap_err();
        assert_eq!(
            failure,
            ResolveFailure::Unexpected {
                host: "files.test".to_owned()
            }
        );
        assert!(gate.log.snapshot().resolved.is_empty());
    }

    #[tokio::test]
    async fn a_proxy_whose_name_does_not_resolve_is_a_transient_dns_failure() {
        let gate = proxy_gate(vec![("empty.test", vec![])], &["missing.test", "empty.test"]);
        for name in ["missing.test", "empty.test"] {
            let error = gate.admitted(name).await.unwrap_err().to_network_error();
            assert_eq!(error.code, ErrorCode::NetDns, "{name}");
            assert!(error.transient, "{name}");
            assert!(error.detail.contains(name), "{}", error.detail);
        }
    }
}
