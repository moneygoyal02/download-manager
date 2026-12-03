//! A record of every place a download reached out to.
//!
//! The engine promises that a download talks to its source and to nobody else, or to the proxy it
//! was told to use and to nobody else. The log is how that is checked: the tests compare it with
//! the addresses of the test server and of the test proxy, and a diagnostic export can show it to
//! the user.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::proxy::Proxy;

/// What one session did on the network.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionRecord {
    /// Every destination a request was sent towards, as `host:port`, in order and without
    /// repetition. An address that the address rules refused is not here: nothing was sent to
    /// it. A destination that never answered is here and not in `connected`. An IPv6 address
    /// stands in brackets, so that every entry with an address reads back as one.
    pub requested: Vec<String>,
    /// Which of the destinations in `requested` were asked for through a proxy, each with that
    /// proxy: the destination as it stands in `requested`, and the proxy as `kind://host:port`,
    /// without its user and password. A destination that is not here went to its source.
    ///
    /// For a destination that is here, the three parts below name the proxy and nothing else:
    /// the name of the source was not looked up, and no socket went to the source.
    pub via: Vec<(String, String)>,
    /// Every address a host name resolved to and that the address rules let through. The name of
    /// a proxy is here with every address it resolved to: a proxy's address is not judged.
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

    /// The proxy a destination of `requested` was asked for through, if it was.
    pub fn proxy_of(&self, destination: &str) -> Option<&str> {
        self.via
            .iter()
            .find(|(asked, _)| asked == destination)
            .map(|(_, proxy)| proxy.as_str())
    }

    /// The destinations that were given by name and asked for through a proxy. The proxy looked
    /// those names up, not the engine, so the address rules were not applied to where they lead
    /// (docs/security.md, section 4): the engine never learned it.
    pub fn names_left_to_a_proxy(&self) -> Vec<&str> {
        self.via
            .iter()
            .map(|(destination, _)| destination.as_str())
            .filter(|destination| destination.parse::<SocketAddr>().is_err())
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

    /// Notes that a request is about to be sent towards `host` and `port`: to that source
    /// itself, or through `proxy`.
    pub(crate) fn requested(&self, host: &str, port: u16, proxy: Option<&Proxy>) {
        // Only an IPv6 address contains a colon.
        let destination = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let mut record = self.lock();
        if let Some(proxy) = proxy {
            let way = (destination.clone(), proxy.to_string());
            if !record.via.contains(&way) {
                record.via.push(way);
            }
        }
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
        log.requested("files.test", 8080, None);
        log.requested("files.test", 8080, None);
        log.requested("mirror.test", 443, None);
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        log.resolved("files.test", &[loopback, loopback]);
        log.opened(SocketAddr::new(loopback, 8080));
        log.opened(SocketAddr::new(loopback, 8080));
        log.connected(SocketAddr::new(loopback, 8080));
        log.connected(SocketAddr::new(loopback, 8080));

        let record = log.snapshot();
        assert_eq!(record.requested, ["files.test:8080", "mirror.test:443"]);
        assert!(record.via.is_empty());
        assert_eq!(record.resolved, [("files.test".to_owned(), loopback)]);
        assert_eq!(record.opened, [SocketAddr::new(loopback, 8080)]);
        assert_eq!(record.connected, [SocketAddr::new(loopback, 8080)]);
        assert_eq!(record.addresses().into_iter().collect::<Vec<_>>(), [loopback]);
    }

    #[test]
    fn a_connection_that_was_opened_and_never_answered_is_in_the_record() {
        let log = ConnectionLog::default();
        let silent: SocketAddr = "192.0.2.9:443".parse().unwrap();
        log.requested("192.0.2.9", 443, None);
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
        log.requested("127.0.0.1", 8080, None);
        log.requested("::1", 8443, None);
        log.requested("2001:db8::7", 443, None);

        let record = log.snapshot();
        assert_eq!(
            record.requested,
            ["127.0.0.1:8080", "[::1]:8443", "[2001:db8::7]:443"]
        );
        for destination in &record.requested {
            assert!(destination.parse::<SocketAddr>().is_ok(), "{destination}");
        }
    }

    #[test]
    fn a_destination_that_was_asked_for_through_a_proxy_is_written_down_with_the_proxy() {
        let proxy = Proxy::parse("http://user:secret@proxy.test:3128").unwrap();
        let other = Proxy::parse("socks5://[::1]:1080").unwrap();
        let log = ConnectionLog::default();
        log.requested("files.test", 443, Some(&proxy));
        log.requested("files.test", 443, Some(&proxy));
        log.requested("192.0.2.9", 80, Some(&proxy));
        log.requested("2001:db8::7", 8443, Some(&other));
        log.requested("intranet.test", 80, None);

        let record = log.snapshot();
        assert_eq!(
            record.requested,
            [
                "files.test:443",
                "192.0.2.9:80",
                "[2001:db8::7]:8443",
                "intranet.test:80"
            ]
        );
        // Each once, with the proxy as its address reads, and never with its user or password.
        assert_eq!(
            record.via,
            [
                ("files.test:443".to_owned(), "http://proxy.test:3128".to_owned()),
                ("192.0.2.9:80".to_owned(), "http://proxy.test:3128".to_owned()),
                ("[2001:db8::7]:8443".to_owned(), "socks5://[::1]:1080".to_owned()),
            ]
        );
        assert_eq!(record.proxy_of("files.test:443"), Some("http://proxy.test:3128"));
        assert_eq!(record.proxy_of("intranet.test:80"), None);
        assert!(!format!("{record:?}").contains("secret"));
        // Of the three that went through a proxy, one was given by name: the proxy looked it up,
        // and the address rules could say nothing about where it leads.
        assert_eq!(record.names_left_to_a_proxy(), ["files.test:443"]);
    }
}
