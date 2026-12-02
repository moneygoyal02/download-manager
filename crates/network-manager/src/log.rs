//! A record of every place a download reached out to.
//!
//! The engine promises that a download talks to its source and to nobody else. The log is how that
//! is checked: the tests compare it with the addresses of the test server, and a diagnostic export
//! can show it to the user.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What one session did on the network.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionRecord {
    /// Every destination a request was sent towards, as `host:port`, in order and without
    /// repetition. An address that the address rules refused is not here: nothing was sent to
    /// it. A destination that never answered is here and not in `connected`. An IPv6 address
    /// stands in brackets, so that every entry with an address reads back as one.
    pub requested: Vec<String>,
    /// Every address a host name resolved to and that the address rules let through.
    pub resolved: Vec<(String, IpAddr)>,
    /// The remote address of every connection that was opened, written down at the moment it
    /// existed and before anything was sent on it. Whether an answer ever came is not asked here.
    pub opened: Vec<SocketAddr>,
    /// The remote address of every connection a response arrived on.
    pub connected: Vec<SocketAddr>,
}

impl ConnectionRecord {
    /// Every address that appears anywhere in the record.
    pub fn addresses(&self) -> BTreeSet<IpAddr> {
        self.resolved
            .iter()
            .map(|(_, address)| *address)
            .chain(self.opened.iter().map(SocketAddr::ip))
            .chain(self.connected.iter().map(SocketAddr::ip))
            .collect()
    }
}

#[derive(Debug, Default)]
pub(crate) struct ConnectionLog {
    record: Mutex<ConnectionRecord>,
}

impl ConnectionLog {
    fn lock(&self) -> MutexGuard<'_, ConnectionRecord> {
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn requested(&self, host: &str, port: u16) {
        // Only an IPv6 address contains a colon.
        let destination = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let mut record = self.lock();
        if !record.requested.contains(&destination) {
            record.requested.push(destination);
        }
    }

    pub(crate) fn resolved(&self, host: &str, addresses: &[IpAddr]) {
        let mut record = self.lock();
        for address in addresses {
            let entry = (host.to_owned(), *address);
            if !record.resolved.contains(&entry) {
                record.resolved.push(entry);
            }
        }
    }

    pub(crate) fn opened(&self, address: SocketAddr) {
        let mut record = self.lock();
        if !record.opened.contains(&address) {
            record.opened.push(address);
        }
    }

    pub(crate) fn connected(&self, address: SocketAddr) {
        let mut record = self.lock();
        if !record.connected.contains(&address) {
            record.connected.push(address);
        }
    }

    pub(crate) fn snapshot(&self) -> ConnectionRecord {
        self.lock().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_each_destination_once_in_order() {
        let log = ConnectionLog::default();
        log.requested("files.test", 8080);
        log.requested("files.test", 8080);
        log.requested("mirror.test", 443);
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        log.resolved("files.test", &[loopback, loopback]);
        log.opened(SocketAddr::new(loopback, 8080));
        log.opened(SocketAddr::new(loopback, 8080));
        log.connected(SocketAddr::new(loopback, 8080));
        log.connected(SocketAddr::new(loopback, 8080));

        let record = log.snapshot();
        assert_eq!(record.requested, ["files.test:8080", "mirror.test:443"]);
        assert_eq!(record.resolved, [("files.test".to_owned(), loopback)]);
        assert_eq!(record.opened, [SocketAddr::new(loopback, 8080)]);
        assert_eq!(record.connected, [SocketAddr::new(loopback, 8080)]);
        assert_eq!(record.addresses().into_iter().collect::<Vec<_>>(), [loopback]);
    }

    #[test]
    fn a_connection_that_was_opened_and_never_answered_is_in_the_record() {
        let log = ConnectionLog::default();
        let silent: SocketAddr = "192.0.2.9:443".parse().unwrap();
        log.requested("192.0.2.9", 443);
        log.opened(silent);

        let record = log.snapshot();
        assert_eq!(record.opened, [silent]);
        assert!(record.connected.is_empty());
        // Its address counts among those the record names.
        assert!(record.addresses().contains(&silent.ip()));
    }

    #[test]
    fn a_destination_given_as_an_address_reads_back_as_one() {
        let log = ConnectionLog::default();
        log.requested("127.0.0.1", 8080);
        log.requested("::1", 8443);
        log.requested("2001:db8::7", 443);

        let record = log.snapshot();
        assert_eq!(
            record.requested,
            ["127.0.0.1:8080", "[::1]:8443", "[2001:db8::7]:443"]
        );
        for destination in &record.requested {
            assert!(destination.parse::<SocketAddr>().is_ok(), "{destination}");
        }
    }
}
