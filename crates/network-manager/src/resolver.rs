//! Looking up the addresses of a host name.
//!
//! The lookup itself is the operating system's: it asks the DNS server the user's connection is set
//! up with. This file holds the one call that does so, and it is the single place in the product
//! where a name is resolved; the lint that forbids it everywhere else lists this file as its only
//! exception. What may be done with the addresses is decided elsewhere (`gate.rs`).
#![allow(clippy::disallowed_methods)]

use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;

/// The future a [`Resolver`] returns.
pub type Resolving<'resolver> = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send + 'resolver>>;

/// Turns a host name into addresses. Tests supply their own, so that no invented name is ever sent
/// to a real DNS server.
pub trait Resolver: Send + Sync + 'static {
    /// The addresses of `host`, in the order in which they should be tried.
    fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver>;
}

/// Asks the operating system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver> {
        Box::pin(async move {
            // The port is not part of the question; the connector supplies it.
            let addresses = tokio::net::lookup_host((host, 0)).await?;
            Ok(addresses.map(|address| address.ip()).collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_system_knows_this_machine_by_name() {
        // `localhost` is answered by the operating system itself; nothing is asked of a server.
        let addresses = SystemResolver.resolve("localhost").await.unwrap();
        assert!(!addresses.is_empty());
        assert!(addresses.iter().all(IpAddr::is_loopback), "{addresses:?}");
    }
}
