//! Hooks for tests. This module exists only when the crate is built with its `testing` feature,
//! which no product build enables.

use std::io;
use std::net::IpAddr;

use crate::resolver::{Resolver, Resolving};

/// A resolver that answers from a table and asks nobody. Tests use invented host names; with this
/// resolver none of them is ever sent to a DNS server.
#[derive(Debug, Clone, Default)]
pub struct StaticResolver {
    entries: Vec<(String, Vec<IpAddr>)>,
}

impl StaticResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a name with the addresses it resolves to. An empty list is a name without an address.
    #[must_use]
    pub fn with(mut self, host: &str, addresses: &[IpAddr]) -> Self {
        self.entries.push((host.to_ascii_lowercase(), addresses.to_vec()));
        self
    }
}

impl Resolver for StaticResolver {
    fn resolve<'resolver>(&'resolver self, host: &'resolver str) -> Resolving<'resolver> {
        Box::pin(async move {
            self.entries
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(host))
                .map(|(_, addresses)| addresses.clone())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such host"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answers_from_its_table_only() {
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let resolver = StaticResolver::new()
            .with("Files.Test", &[loopback])
            .with("empty.test", &[]);
        assert_eq!(resolver.resolve("files.test").await.unwrap(), [loopback]);
        assert!(resolver.resolve("empty.test").await.unwrap().is_empty());
        assert_eq!(
            resolver.resolve("unknown.test").await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
