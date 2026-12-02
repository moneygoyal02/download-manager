//! Which network addresses a download may connect to (docs/security.md, section 4).
//!
//! A download manager legitimately fetches from the local network, so private addresses are not
//! refused outright. What is allowed depends on who asked and on how the address was reached: a
//! file server the user typed in is fine, the same address reached through a redirect from a public
//! site is not.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

/// What kind of destination an address is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressClass {
    /// Routable on the internet.
    Public,
    /// This machine.
    Loopback,
    /// A private network: RFC 1918, or an IPv6 unique local address.
    Private,
    /// Shared address space between a provider and its customers (RFC 6598).
    CarrierGrade,
    /// Valid on one link only. Cloud metadata services live here.
    LinkLocal,
    /// Not a destination at all: unspecified, multicast, broadcast, reserved or documentation.
    Unusable,
}

impl AddressClass {
    /// Loopback, private and carrier-grade addresses: reachable only from where the user is.
    pub const fn is_local(self) -> bool {
        matches!(self, Self::Loopback | Self::Private | Self::CarrierGrade)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Loopback => "loopback",
            Self::Private => "private network",
            Self::CarrierGrade => "carrier-grade shared address",
            Self::LinkLocal => "link-local",
            Self::Unusable => "not a usable destination",
        }
    }
}

impl fmt::Display for AddressClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The class of `address`, by the ranges the internet standards set aside.
pub fn classify(address: IpAddr) -> AddressClass {
    match address {
        IpAddr::V4(address) => classify_v4(address),
        IpAddr::V6(address) => classify_v6(address),
    }
}

fn classify_v4(address: Ipv4Addr) -> AddressClass {
    let [first, second, third, _] = address.octets();
    match (first, second, third) {
        // "This network", and the unspecified address in it.
        (0, _, _) => AddressClass::Unusable,
        (10, _, _) => AddressClass::Private,
        (100, 64..=127, _) => AddressClass::CarrierGrade,
        (127, _, _) => AddressClass::Loopback,
        (169, 254, _) => AddressClass::LinkLocal,
        (172, 16..=31, _) => AddressClass::Private,
        // Protocol assignments, and the three documentation ranges.
        (192, 0, 0 | 2) | (198, 51, 100) | (203, 0, 113) => AddressClass::Unusable,
        (192, 168, _) => AddressClass::Private,
        // Benchmarking between networks.
        (198, 18..=19, _) => AddressClass::Unusable,
        // Multicast, reserved, and the broadcast address.
        (224..=255, _, _) => AddressClass::Unusable,
        _ => AddressClass::Public,
    }
}

fn classify_v6(address: Ipv6Addr) -> AddressClass {
    let segments = address.segments();
    if address.is_unspecified() {
        return AddressClass::Unusable;
    }
    if address.is_loopback() {
        return AddressClass::Loopback;
    }
    // An IPv4 address written as IPv6 is the IPv4 address.
    if let Some(mapped) = address.to_ipv4_mapped() {
        return classify_v4(mapped);
    }
    match segments[0] {
        // Translation prefixes carry an IPv4 address: 64:ff9b::/96, and 6to4 in 2002::/16.
        0x0064 if segments[1] == 0xFF9B && segments[2..6] == [0, 0, 0, 0] => {
            classify_v4(v4_from(segments[6], segments[7]))
        }
        0x2002 => classify_v4(v4_from(segments[1], segments[2])),
        // Old "IPv4-compatible" addresses and the rest of ::/8 are not destinations.
        0x0000..=0x00FF => AddressClass::Unusable,
        // Documentation.
        0x2001 if segments[1] == 0x0DB8 => AddressClass::Unusable,
        0xFC00..=0xFDFF => AddressClass::Private,
        0xFE80..=0xFEBF => AddressClass::LinkLocal,
        // Site-local, deprecated, was never routable.
        0xFEC0..=0xFEFF => AddressClass::Private,
        0xFF00..=0xFFFF => AddressClass::Unusable,
        _ => AddressClass::Public,
    }
}

fn v4_from(high: u16, low: u16) -> Ipv4Addr {
    let [first, second] = high.to_be_bytes();
    let [third, fourth] = low.to_be_bytes();
    Ipv4Addr::new(first, second, third, fourth)
}

/// Who asked for the download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOrigin {
    /// The user typed or pasted the address.
    Typed,
    /// It was captured from a web page.
    Captured,
}

/// How the address being judged was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hop {
    /// It is the address the download was given.
    First,
    /// A redirect led to it, from a host at an address of this class.
    RedirectFrom(AddressClass),
}

/// Why an address is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The address cannot be a destination.
    Unusable,
    /// A link-local address, which includes the metadata services of cloud providers.
    LinkLocal,
    /// A public host redirected into the local network.
    LocalAfterPublicRedirect(AddressClass),
    /// A page on the web pointed into the local network; the user has to confirm the target.
    NeedsConfirmation(AddressClass),
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unusable => formatter.write_str("the address is not a usable destination"),
            Self::LinkLocal => formatter.write_str("link-local addresses are not allowed"),
            Self::LocalAfterPublicRedirect(class) => {
                write!(formatter, "a public host redirected to a {class} address")
            }
            Self::NeedsConfirmation(class) => {
                write!(
                    formatter,
                    "a {class} address that was not typed by the user needs confirmation"
                )
            }
        }
    }
}

type Classifier = dyn Fn(IpAddr) -> AddressClass + Send + Sync;

/// The address rules of one download.
#[derive(Clone)]
pub struct AddressPolicy {
    pub origin: RequestOrigin,
    /// The Advanced setting that permits link-local targets for typed addresses.
    pub allow_link_local: bool,
    /// The user confirmed a local target for a captured download.
    pub local_target_confirmed: bool,
    /// The user's override, for this download, of the rule against redirects into the local network.
    pub allow_local_after_public_redirect: bool,
    classifier: Arc<Classifier>,
}

impl AddressPolicy {
    /// The rules for an address of that origin, with nothing overridden.
    pub fn new(origin: RequestOrigin) -> Self {
        Self {
            origin,
            allow_link_local: false,
            local_target_confirmed: false,
            allow_local_after_public_redirect: false,
            classifier: Arc::new(classify),
        }
    }

    /// Replaces the function that sorts addresses into classes. Tests run on the loopback interface
    /// only, so a test of the rules for public hosts has to say which loopback address plays one.
    #[must_use]
    pub fn with_classifier(
        mut self,
        classifier: impl Fn(IpAddr) -> AddressClass + Send + Sync + 'static,
    ) -> Self {
        self.classifier = Arc::new(classifier);
        self
    }

    pub fn class_of(&self, address: IpAddr) -> AddressClass {
        (self.classifier)(address)
    }

    /// Whether a connection to `address` is allowed.
    ///
    /// # Errors
    ///
    /// The reason it is not.
    pub fn judge(&self, address: IpAddr, hop: Hop) -> Result<AddressClass, Refusal> {
        let class = self.class_of(address);
        match class {
            AddressClass::Public => Ok(class),
            AddressClass::Unusable => Err(Refusal::Unusable),
            AddressClass::LinkLocal => {
                let typed_first_hop = self.origin == RequestOrigin::Typed && hop == Hop::First;
                if self.allow_link_local && typed_first_hop {
                    Ok(class)
                } else {
                    Err(Refusal::LinkLocal)
                }
            }
            AddressClass::Loopback | AddressClass::Private | AddressClass::CarrierGrade => {
                if hop == Hop::RedirectFrom(AddressClass::Public) && !self.allow_local_after_public_redirect {
                    return Err(Refusal::LocalAfterPublicRedirect(class));
                }
                if self.origin == RequestOrigin::Captured && !self.local_target_confirmed {
                    return Err(Refusal::NeedsConfirmation(class));
                }
                Ok(class)
            }
        }
    }
}

impl fmt::Debug for AddressPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AddressPolicy")
            .field("origin", &self.origin)
            .field("allow_link_local", &self.allow_link_local)
            .field("local_target_confirmed", &self.local_target_confirmed)
            .field(
                "allow_local_after_public_redirect",
                &self.allow_local_after_public_redirect,
            )
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(text: &str) -> AddressClass {
        classify(text.parse().unwrap())
    }

    #[test]
    fn sorts_ipv4_addresses_into_their_classes() {
        let expected = [
            ("93.184.216.34", AddressClass::Public),
            ("8.8.8.8", AddressClass::Public),
            ("1.1.1.1", AddressClass::Public),
            ("100.63.255.255", AddressClass::Public),
            ("100.128.0.0", AddressClass::Public),
            ("172.15.255.255", AddressClass::Public),
            ("172.32.0.0", AddressClass::Public),
            ("192.167.255.255", AddressClass::Public),
            ("198.17.255.255", AddressClass::Public),
            ("198.20.0.0", AddressClass::Public),
            ("223.255.255.255", AddressClass::Public),
            ("127.0.0.1", AddressClass::Loopback),
            ("127.255.255.254", AddressClass::Loopback),
            ("10.0.0.1", AddressClass::Private),
            ("10.255.255.255", AddressClass::Private),
            ("172.16.0.1", AddressClass::Private),
            ("172.31.255.255", AddressClass::Private),
            ("192.168.1.10", AddressClass::Private),
            ("100.64.0.1", AddressClass::CarrierGrade),
            ("100.127.255.255", AddressClass::CarrierGrade),
            ("169.254.169.254", AddressClass::LinkLocal),
            ("169.254.0.1", AddressClass::LinkLocal),
            ("0.0.0.0", AddressClass::Unusable),
            ("0.1.2.3", AddressClass::Unusable),
            ("192.0.0.8", AddressClass::Unusable),
            ("192.0.2.1", AddressClass::Unusable),
            ("198.51.100.7", AddressClass::Unusable),
            ("203.0.113.9", AddressClass::Unusable),
            ("198.18.0.1", AddressClass::Unusable),
            ("198.19.255.255", AddressClass::Unusable),
            ("224.0.0.1", AddressClass::Unusable),
            ("239.255.255.250", AddressClass::Unusable),
            ("240.0.0.1", AddressClass::Unusable),
            ("255.255.255.255", AddressClass::Unusable),
        ];
        for (address, expected) in expected {
            assert_eq!(class(address), expected, "{address}");
        }
    }

    #[test]
    fn sorts_ipv6_addresses_into_their_classes() {
        let expected = [
            ("2606:2800:220:1:248:1893:25c8:1946", AddressClass::Public),
            ("2001:4860:4860::8888", AddressClass::Public),
            ("::1", AddressClass::Loopback),
            ("fc00::1", AddressClass::Private),
            ("fd12:3456:789a::1", AddressClass::Private),
            ("fec0::1", AddressClass::Private),
            ("fe80::1", AddressClass::LinkLocal),
            ("febf::1", AddressClass::LinkLocal),
            ("::", AddressClass::Unusable),
            ("ff02::1", AddressClass::Unusable),
            ("2001:db8::1", AddressClass::Unusable),
            // IPv4-compatible, an old form that is not a destination.
            ("::7f00:1", AddressClass::Unusable),
        ];
        for (address, expected) in expected {
            assert_eq!(class(address), expected, "{address}");
        }
    }

    #[test]
    fn an_ipv4_address_inside_an_ipv6_address_is_judged_as_the_ipv4_address() {
        let expected = [
            ("::ffff:127.0.0.1", AddressClass::Loopback),
            ("::ffff:10.1.2.3", AddressClass::Private),
            ("::ffff:169.254.169.254", AddressClass::LinkLocal),
            ("::ffff:93.184.216.34", AddressClass::Public),
            ("::ffff:0.0.0.0", AddressClass::Unusable),
            // NAT64 and 6to4 carry the address in other positions.
            ("64:ff9b::7f00:1", AddressClass::Loopback),
            ("64:ff9b::a00:1", AddressClass::Private),
            ("64:ff9b::5db8:d822", AddressClass::Public),
            ("2002:7f00:1::1", AddressClass::Loopback),
            ("2002:c0a8:101::1", AddressClass::Private),
            ("2002:5db8:d822::1", AddressClass::Public),
        ];
        for (address, expected) in expected {
            assert_eq!(class(address), expected, "{address}");
        }
    }

    fn judge(policy: &AddressPolicy, address: &str, hop: Hop) -> Result<AddressClass, Refusal> {
        policy.judge(address.parse().unwrap(), hop)
    }

    #[test]
    fn a_typed_address_may_be_public_or_local_but_not_link_local() {
        let policy = AddressPolicy::new(RequestOrigin::Typed);
        assert_eq!(
            judge(&policy, "93.184.216.34", Hop::First),
            Ok(AddressClass::Public)
        );
        assert_eq!(
            judge(&policy, "192.168.1.10", Hop::First),
            Ok(AddressClass::Private)
        );
        assert_eq!(
            judge(&policy, "127.0.0.1", Hop::First),
            Ok(AddressClass::Loopback)
        );
        assert_eq!(
            judge(&policy, "100.64.0.1", Hop::First),
            Ok(AddressClass::CarrierGrade)
        );
        assert_eq!(
            judge(&policy, "169.254.169.254", Hop::First),
            Err(Refusal::LinkLocal)
        );
        assert_eq!(judge(&policy, "fe80::1", Hop::First), Err(Refusal::LinkLocal));
        assert_eq!(judge(&policy, "0.0.0.0", Hop::First), Err(Refusal::Unusable));
        assert_eq!(judge(&policy, "224.0.0.1", Hop::First), Err(Refusal::Unusable));
    }

    #[test]
    fn link_local_needs_the_advanced_setting_and_is_never_reached_by_redirect() {
        let mut policy = AddressPolicy::new(RequestOrigin::Typed);
        policy.allow_link_local = true;
        assert_eq!(
            judge(&policy, "169.254.169.254", Hop::First),
            Ok(AddressClass::LinkLocal)
        );
        assert_eq!(
            judge(
                &policy,
                "169.254.169.254",
                Hop::RedirectFrom(AddressClass::Public)
            ),
            Err(Refusal::LinkLocal)
        );
        assert_eq!(
            judge(
                &policy,
                "169.254.169.254",
                Hop::RedirectFrom(AddressClass::Private)
            ),
            Err(Refusal::LinkLocal)
        );

        // The setting is for addresses the user typed; a captured one stays blocked.
        let mut captured = AddressPolicy::new(RequestOrigin::Captured);
        captured.allow_link_local = true;
        assert_eq!(
            judge(&captured, "169.254.169.254", Hop::First),
            Err(Refusal::LinkLocal)
        );
    }

    #[test]
    fn a_public_host_may_not_redirect_into_the_local_network() {
        let policy = AddressPolicy::new(RequestOrigin::Typed);
        let from_public = Hop::RedirectFrom(AddressClass::Public);
        assert_eq!(
            judge(&policy, "192.168.1.10", from_public),
            Err(Refusal::LocalAfterPublicRedirect(AddressClass::Private))
        );
        assert_eq!(
            judge(&policy, "127.0.0.1", from_public),
            Err(Refusal::LocalAfterPublicRedirect(AddressClass::Loopback))
        );
        assert_eq!(
            judge(&policy, "93.184.216.34", from_public),
            Ok(AddressClass::Public)
        );

        // A host on the local network may redirect within it.
        assert_eq!(
            judge(&policy, "192.168.1.11", Hop::RedirectFrom(AddressClass::Private)),
            Ok(AddressClass::Private)
        );

        // The user's override for one download.
        let mut overridden = policy.clone();
        overridden.allow_local_after_public_redirect = true;
        assert_eq!(
            judge(&overridden, "192.168.1.10", from_public),
            Ok(AddressClass::Private)
        );
    }

    #[test]
    fn a_captured_address_in_the_local_network_needs_the_users_confirmation() {
        let mut policy = AddressPolicy::new(RequestOrigin::Captured);
        assert_eq!(
            judge(&policy, "93.184.216.34", Hop::First),
            Ok(AddressClass::Public)
        );
        assert_eq!(
            judge(&policy, "192.168.1.10", Hop::First),
            Err(Refusal::NeedsConfirmation(AddressClass::Private))
        );
        policy.local_target_confirmed = true;
        assert_eq!(
            judge(&policy, "192.168.1.10", Hop::First),
            Ok(AddressClass::Private)
        );
        // Confirmation does not lift the rule about redirects.
        assert_eq!(
            judge(&policy, "192.168.1.10", Hop::RedirectFrom(AddressClass::Public)),
            Err(Refusal::LocalAfterPublicRedirect(AddressClass::Private))
        );
    }

    #[test]
    fn a_test_can_say_which_loopback_address_plays_a_public_host() {
        let policy = AddressPolicy::new(RequestOrigin::Typed).with_classifier(|address| {
            if address == IpAddr::V4(Ipv4Addr::LOCALHOST) {
                AddressClass::Public
            } else {
                classify(address)
            }
        });
        assert_eq!(judge(&policy, "127.0.0.1", Hop::First), Ok(AddressClass::Public));
        assert_eq!(
            judge(&policy, "127.0.0.2", Hop::RedirectFrom(AddressClass::Public)),
            Err(Refusal::LocalAfterPublicRedirect(AddressClass::Loopback))
        );
        assert!(format!("{policy:?}").contains("Typed"));
    }
}
