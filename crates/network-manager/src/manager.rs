//! Permits: how many connections there may be, and who may have them.
//!
//! No connection is opened without a permit, and a permit is held for exactly as long as its
//! connection exists (docs/download-engine.md, section 12). A permit counts against three ceilings
//! at once:
//!
//! - all connections of the engine;
//! - the connections to one host, which here means a scheme, a host name and a port;
//! - the connections of one download.
//!
//! With several downloads the engine's ceiling is shared by weight, and so is a host's between the
//! downloads that use that host: $cap_d = \max(1, \lfloor C \cdot w_d / \sum w \rfloor)$. Nothing is
//! taken away from a download that holds more than its share. It is told so when it asks, and
//! gives a connection up when that connection has finished what it was doing.
//!
//! The manager also remembers what a host has shown: a ceiling learned when it turned a connection
//! away, how long it takes to answer, and whether it can be trusted with ranges. All of it lives in
//! memory for the life of the engine and is never stored.
//!
//! A connection that goes through a proxy needs the same permit, counted against the same three
//! ceilings: it is the source's patience that they respect, whichever way a connection takes
//! (docs/phase-4d-plan.md, section 4.3). What a proxy has shown is remembered for the proxy and
//! not for the sources behind it: a proxy that turns a connection away is held, for a while, to
//! the connections it has accepted, over all downloads and all sources that go through it.
//!
//! This file is arithmetic and bookkeeping. It opens nothing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::checked_url::Origin;

/// How many hosts without a connection the manager remembers at most.
const HOSTS_REMEMBERED: usize = 256;
/// How many proxies without a connection the manager remembers at most. A setting names one or
/// two; more than a few are only ever known to an engine whose setting was changed many times.
const PROXIES_REMEMBERED: usize = 16;

/// The three ceilings on connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ceilings {
    /// All connections of all downloads.
    pub engine: usize,
    /// Connections to one scheme, host and port.
    pub per_host: usize,
    /// Connections of one download.
    pub per_download: usize,
}

impl Ceilings {
    /// The initial values of the Balanced mode (docs/download-engine.md, section 16).
    pub const BALANCED: Self = Self {
        engine: 16,
        per_host: 8,
        per_download: 8,
    };
}

/// Which limit stands in the way of another connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// The engine has as many connections as it may have.
    Engine,
    /// The host has as many as it may have: its ceiling, or the lower one it taught the engine.
    Host,
    /// The download has as many as it may have: the mode's ceiling, its own limit, or its share of
    /// the engine's connections.
    Download,
    /// The download has its share of the connections to this host.
    HostShare,
    /// The proxy on the way to this host has as many connections as it had accepted when it
    /// last turned one away.
    Proxy,
}

/// Why a permit was not given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blocked {
    pub by: Limit,
    /// When the limit may give way by itself, because a ceiling a host taught the engine expires.
    /// Otherwise it gives way only when a connection is closed or a download ends.
    pub until: Option<Instant>,
}

/// Whether a host answers range requests as it should.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RangeTrust {
    /// Nothing is known yet.
    #[default]
    Unknown,
    /// It has, on more than one connection.
    Trusted,
    /// It has not: an answer to a range request was not the range that was asked for.
    Unreliable,
}

/// What a host has shown so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostFacts {
    /// How many connections to it are open, over all downloads.
    pub open: usize,
    /// A ceiling the host taught the engine by turning a connection away, while it lasts.
    pub learned_ceiling: Option<usize>,
    /// How long it took to answer, smoothed over its recent answers.
    pub time_to_first_byte: Option<Duration>,
    pub ranges: RangeTrust,
}

/// The connections of one download, counted by its permits.
///
/// A permit counts as a connection from the moment it is taken until it is given back: that is
/// what the ceilings are held against. So these numbers are never smaller than the sockets the
/// download had, and they are larger by every permit with which no socket came about: a
/// connection the server refused, and one the download gave up before it had opened it. A
/// server never sees more connections than these numbers say, which is what the tests hold
/// them to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConnectionCount {
    /// Held now: connections that are open or about to be opened.
    pub open: usize,
    /// The most that were held at the same moment.
    pub most_at_once: usize,
    /// How many were taken in all.
    pub opened: u64,
}

/// A download's share of `ceiling` connections: the part its weight is of all weights, rounded
/// down, and never less than one.
pub fn share(ceiling: usize, weight: u32, all_weights: u64) -> usize {
    if all_weights == 0 {
        return ceiling.max(1);
    }
    let part = ceiling as u128 * u128::from(weight) / u128::from(all_weights);
    usize::try_from(part).unwrap_or(usize::MAX).max(1)
}

#[derive(Debug, Clone, Copy)]
struct Learned {
    ceiling: usize,
    until: Instant,
}

#[derive(Debug, Default)]
struct Host {
    open: usize,
    learned: Option<Learned>,
    time_to_first_byte: Option<Duration>,
    ranges: RangeTrust,
    /// When something about the host was last noted, as a count of such notes: the host that was
    /// noted longest ago is the first to be forgotten.
    noted: u64,
}

impl Host {
    /// Whether anything is known about the host that is worth keeping.
    fn is_blank(&self) -> bool {
        self.open == 0
            && self.learned.is_none()
            && self.time_to_first_byte.is_none()
            && self.ranges == RangeTrust::Unknown
    }
}

/// What a proxy has shown: how many connections go through it, over all downloads, and the
/// ceiling it taught by turning one away.
#[derive(Debug, Default)]
struct Proxied {
    open: usize,
    learned: Option<Learned>,
    /// As for a host: the proxy that was noted longest ago is the first to be forgotten.
    noted: u64,
}

/// What one download has to do with one host.
#[derive(Debug, Default, Clone, Copy)]
struct Interest {
    open: usize,
    /// How many of its requests for a permit are waiting.
    waiting: usize,
}

#[derive(Debug)]
struct Download {
    weight: u32,
    /// A limit of the download's own, below the mode's ceiling.
    limit: Option<usize>,
    count: ConnectionCount,
    interests: HashMap<Origin, Interest>,
    /// The hosts this download reaches through a proxy, each with that proxy as its setting
    /// writes it. A host that is not here is reached directly.
    routes: HashMap<Origin, Arc<str>>,
    /// False once the download has ended. Its connections count until they are closed; its weight
    /// does not.
    registered: bool,
}

#[derive(Debug)]
struct State {
    ceilings: Ceilings,
    open: usize,
    hosts: HashMap<Origin, Host>,
    /// What the proxies have shown, each by its address as a setting writes it.
    proxies: HashMap<Arc<str>, Proxied>,
    downloads: HashMap<u64, Download>,
    next_download: u64,
    notes: u64,
}

impl State {
    /// The sum of the weights of the downloads that are running.
    fn all_weights(&self) -> u64 {
        self.downloads
            .values()
            .filter(|download| download.registered)
            .map(|download| u64::from(download.weight))
            .sum()
    }

    /// The sum of the weights of the running downloads that have a connection to `origin` or are
    /// waiting for one. `asking` counts whether it has one or not: it is asking now.
    fn weights_at(&self, origin: &Origin, asking: u64) -> u64 {
        self.downloads
            .iter()
            .filter(|(id, download)| {
                download.registered
                    && (**id == asking
                        || download
                            .interests
                            .get(origin)
                            .is_some_and(|interest| interest.open > 0 || interest.waiting > 0))
            })
            .map(|(_, download)| u64::from(download.weight))
            .sum()
    }

    /// The ceiling on connections to `origin` at `now`: the mode's, or the lower one the host
    /// taught, with the moment that one expires.
    fn host_ceiling(&self, origin: &Origin, now: Instant) -> (usize, Option<Instant>) {
        match self.hosts.get(origin).and_then(|host| host.learned) {
            Some(learned) if learned.until > now && learned.ceiling < self.ceilings.per_host => {
                (learned.ceiling, Some(learned.until))
            }
            _ => (self.ceilings.per_host, None),
        }
    }

    /// The ceiling a proxy taught, with the moment it expires, while it is in force.
    fn proxy_ceiling(&self, proxy: &str, now: Instant) -> Option<(usize, Instant)> {
        self.proxies
            .get(proxy)
            .and_then(|proxied| proxied.learned)
            .filter(|learned| learned.until > now)
            .map(|learned| (learned.ceiling, learned.until))
    }

    /// How many connections to `origin` the download may have as far as the proxy on the way
    /// there is concerned: any number, unless the proxy taught a ceiling that is in force. Then it
    /// is what the proxy accepted, less what other downloads have through it, and never fewer
    /// than one.
    fn room_through_the_proxy(&self, download: &Download, origin: &Origin, now: Instant) -> usize {
        let Some(proxy) = download.routes.get(origin) else {
            return usize::MAX;
        };
        let Some((ceiling, _)) = self.proxy_ceiling(proxy, now) else {
            return usize::MAX;
        };
        let through_it = self.proxies.get(proxy).map_or(0, |proxied| proxied.open);
        let own: usize = download
            .interests
            .iter()
            .filter(|(host, _)| download.routes.get(*host) == Some(proxy))
            .map(|(_, interest)| interest.open)
            .sum();
        ceiling.saturating_sub(through_it.saturating_sub(own)).max(1)
    }

    /// How many connections the download may have in all.
    fn download_ceiling(&self, download: &Download) -> usize {
        let by_share = share(self.ceilings.engine, download.weight, self.all_weights());
        self.ceilings
            .per_download
            .min(download.limit.unwrap_or(usize::MAX))
            .min(by_share)
            .max(1)
    }

    /// How many connections to `origin` the download may have.
    fn host_share(&self, id: u64, download: &Download, origin: &Origin, now: Instant) -> usize {
        let (ceiling, _) = self.host_ceiling(origin, now);
        share(ceiling, download.weight, self.weights_at(origin, id))
    }

    /// What stands in the way of one more connection of download `id` to `origin`, if anything.
    fn blocked(&self, id: u64, origin: &Origin, now: Instant) -> Option<Blocked> {
        let download = self.downloads.get(&id)?;
        if self.open >= self.ceilings.engine {
            return Some(Blocked {
                by: Limit::Engine,
                until: None,
            });
        }
        let (host_ceiling, until) = self.host_ceiling(origin, now);
        let open_at_host = self.hosts.get(origin).map_or(0, |host| host.open);
        if open_at_host >= host_ceiling {
            return Some(Blocked {
                by: Limit::Host,
                until,
            });
        }
        if let Some(proxy) = download.routes.get(origin)
            && let Some((ceiling, until)) = self.proxy_ceiling(proxy, now)
            && self.proxies.get(proxy).map_or(0, |proxied| proxied.open) >= ceiling
        {
            return Some(Blocked {
                by: Limit::Proxy,
                until: Some(until),
            });
        }
        if download.count.open >= self.download_ceiling(download) {
            return Some(Blocked {
                by: Limit::Download,
                until: None,
            });
        }
        let own_at_host = download.interests.get(origin).map_or(0, |interest| interest.open);
        if own_at_host >= self.host_share(id, download, origin, now) {
            return Some(Blocked {
                by: Limit::HostShare,
                until,
            });
        }
        None
    }

    /// Counts a new connection of download `id` to `origin`, and returns the proxy it goes
    /// through, if it goes through one: the connection counts there as well.
    fn count_in(&mut self, id: u64, origin: &Origin) -> Option<Arc<str>> {
        self.open += 1;
        self.notes += 1;
        let host = self.hosts.entry(origin.clone()).or_default();
        host.open += 1;
        host.noted = self.notes;
        let mut via = None;
        if let Some(download) = self.downloads.get_mut(&id) {
            download.count.open += 1;
            download.count.opened += 1;
            download.count.most_at_once = download.count.most_at_once.max(download.count.open);
            download.interests.entry(origin.clone()).or_default().open += 1;
            via = download.routes.get(origin).cloned();
        }
        if let Some(proxy) = &via {
            let proxied = self.proxies.entry(Arc::clone(proxy)).or_default();
            proxied.open += 1;
            proxied.noted = self.notes;
        }
        via
    }

    /// Takes a closed connection out of the count: at its host, and at the proxy it went through.
    fn count_out(&mut self, id: u64, origin: &Origin, via: Option<&Arc<str>>) {
        self.open = self.open.saturating_sub(1);
        if let Some(host) = self.hosts.get_mut(origin) {
            host.open = host.open.saturating_sub(1);
        }
        if let Some(proxy) = via {
            if let Some(proxied) = self.proxies.get_mut(proxy) {
                proxied.open = proxied.open.saturating_sub(1);
            }
            self.forget_proxies_not_worth_keeping(proxy);
        }
        let gone = self.downloads.get_mut(&id).is_some_and(|download| {
            download.count.open = download.count.open.saturating_sub(1);
            if let Some(interest) = download.interests.get_mut(origin) {
                interest.open = interest.open.saturating_sub(1);
                if interest.open == 0 && interest.waiting == 0 {
                    download.interests.remove(origin);
                }
            }
            !download.registered && download.count.open == 0
        });
        if gone {
            self.downloads.remove(&id);
        }
        self.forget_what_is_not_worth_keeping(origin);
    }

    /// Drops the entry of a host about which nothing is known, and the oldest entries when there
    /// are more than the manager remembers.
    fn forget_what_is_not_worth_keeping(&mut self, origin: &Origin) {
        if self.hosts.get(origin).is_some_and(Host::is_blank) {
            self.hosts.remove(origin);
        }
        while self.hosts.len() > HOSTS_REMEMBERED {
            let oldest = self
                .hosts
                .iter()
                .filter(|(_, host)| host.open == 0)
                .min_by_key(|(_, host)| host.noted)
                .map(|(origin, _)| origin.clone());
            match oldest {
                Some(origin) => self.hosts.remove(&origin),
                // Every remembered host has a connection: none can be forgotten.
                None => break,
            };
        }
    }

    /// Drops the entry of a proxy about which nothing is known, and the oldest entries when
    /// there are more than the manager remembers.
    fn forget_proxies_not_worth_keeping(&mut self, proxy: &Arc<str>) {
        if self
            .proxies
            .get(proxy)
            .is_some_and(|proxied| proxied.open == 0 && proxied.learned.is_none())
        {
            self.proxies.remove(proxy);
        }
        while self.proxies.len() > PROXIES_REMEMBERED {
            let oldest = self
                .proxies
                .iter()
                .filter(|(_, proxied)| proxied.open == 0)
                .min_by_key(|(_, proxied)| proxied.noted)
                .map(|(proxy, _)| Arc::clone(proxy));
            match oldest {
                Some(proxy) => self.proxies.remove(&proxy),
                // Every remembered proxy has a connection: none can be forgotten.
                None => break,
            };
        }
    }

    /// The entry of a host, for writing down something it has shown.
    fn note(&mut self, origin: &Origin) -> &mut Host {
        self.notes += 1;
        let noted = self.notes;
        let host = self.hosts.entry(origin.clone()).or_default();
        host.noted = noted;
        host
    }
}

struct Inner {
    state: Mutex<State>,
    /// Signalled whenever a permit may have become available.
    changed: Notify,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The permits of one engine. Every download of the engine registers with the same manager.
#[derive(Clone)]
pub struct ConnectionManager {
    inner: Arc<Inner>,
}

impl ConnectionManager {
    pub fn new(ceilings: Ceilings) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    ceilings,
                    open: 0,
                    hosts: HashMap::new(),
                    proxies: HashMap::new(),
                    downloads: HashMap::new(),
                    next_download: 0,
                    notes: 0,
                }),
                changed: Notify::new(),
            }),
        }
    }

    pub fn ceilings(&self) -> Ceilings {
        self.inner.state().ceilings
    }

    /// Puts other ceilings in force, as a change of mode does. No connection is closed for it:
    /// where more are open than may be now, none is added until enough have gone.
    pub fn set_ceilings(&self, ceilings: Ceilings) {
        self.inner.state().ceilings = ceilings;
        self.inner.changed.notify_waiters();
    }

    /// Registers a download. Its weight is its part in the sharing of connections; all weights
    /// are equal until downloads have priorities. The download counts until the returned value
    /// and every copy of it are dropped.
    pub fn register(&self, weight: u32) -> DownloadSlot {
        let id = {
            let mut state = self.inner.state();
            let id = state.next_download;
            state.next_download += 1;
            state.downloads.insert(
                id,
                Download {
                    weight: weight.max(1),
                    limit: None,
                    count: ConnectionCount::default(),
                    interests: HashMap::new(),
                    routes: HashMap::new(),
                    registered: true,
                },
            );
            id
        };
        // Every other download's share has just become smaller. Nobody has to be woken for that.
        DownloadSlot {
            registration: Arc::new(Registration {
                inner: Arc::clone(&self.inner),
                id,
            }),
        }
    }

    /// How many connections are open, over all downloads.
    pub fn open(&self) -> usize {
        self.inner.state().open
    }

    /// How many downloads are registered.
    pub fn downloads(&self) -> usize {
        self.inner
            .state()
            .downloads
            .values()
            .filter(|download| download.registered)
            .count()
    }

    /// What `origin` has shown so far.
    pub fn host(&self, origin: &Origin, now: Instant) -> HostFacts {
        let state = self.inner.state();
        let Some(host) = state.hosts.get(origin) else {
            return HostFacts::default();
        };
        HostFacts {
            open: host.open,
            learned_ceiling: host
                .learned
                .filter(|learned| learned.until > now)
                .map(|learned| learned.ceiling),
            time_to_first_byte: host.time_to_first_byte,
            ranges: host.ranges,
        }
    }

    /// The host turned a connection away: it refused it, or answered it with `429` or `503`. To be
    /// called when that connection has been closed. The connections that are open to the host
    /// now are what it accepts, and for `lasts` no more than that many are asked of it, and never
    /// fewer than one. Returns the ceiling.
    pub fn turned_away(&self, origin: &Origin, now: Instant, lasts: Duration) -> usize {
        let ceiling = {
            let mut state = self.inner.state();
            let host = state.note(origin);
            let standing = host.open.max(1);
            // A ceiling that is still in force is not raised by a refusal.
            let ceiling = match host.learned {
                Some(learned) if learned.until > now => learned.ceiling.min(standing),
                _ => standing,
            };
            host.learned = Some(Learned {
                ceiling,
                until: now + lasts,
            });
            ceiling
        };
        // Whoever waits for this host now has a moment at which to look again.
        self.inner.changed.notify_waiters();
        ceiling
    }

    /// A proxy turned a connection away: it refused it, or answered the request for a tunnel
    /// with `429` or `503`. `proxy` is its address as a setting writes it, without a user and a
    /// password. To be called when that connection has been closed. The connections that go
    /// through the proxy now are what it accepts, and for `lasts` no more than that many are
    /// asked of it, over all downloads and all sources, and never fewer than one. Returns the
    /// ceiling.
    ///
    /// Nothing is remembered about the source that was to be reached: it has shown nothing.
    pub fn proxy_turned_away(&self, proxy: &str, now: Instant, lasts: Duration) -> usize {
        let ceiling = {
            let mut state = self.inner.state();
            state.notes += 1;
            let noted = state.notes;
            let proxied = state.proxies.entry(Arc::from(proxy)).or_default();
            proxied.noted = noted;
            let standing = proxied.open.max(1);
            // A ceiling that is still in force is not raised by a refusal.
            let ceiling = match proxied.learned {
                Some(learned) if learned.until > now => learned.ceiling.min(standing),
                _ => standing,
            };
            proxied.learned = Some(Learned {
                ceiling,
                until: now + lasts,
            });
            ceiling
        };
        // Whoever waits for a connection through this proxy has a moment at which to look again.
        self.inner.changed.notify_waiters();
        ceiling
    }

    /// What a proxy has shown so far: how many connections go through it, over all downloads,
    /// and the ceiling it taught by turning one away, while that lasts. `proxy` is its address
    /// as a setting writes it. The other facts are kept for hosts only.
    pub fn proxy(&self, proxy: &str, now: Instant) -> HostFacts {
        let state = self.inner.state();
        HostFacts {
            open: state.proxies.get(proxy).map_or(0, |proxied| proxied.open),
            learned_ceiling: state.proxy_ceiling(proxy, now).map(|(ceiling, _)| ceiling),
            ..HostFacts::default()
        }
    }

    /// The host answered a request after this long. Kept as a smoothed value.
    pub fn answered_after(&self, origin: &Origin, time_to_first_byte: Duration) {
        let mut state = self.inner.state();
        let host = state.note(origin);
        host.time_to_first_byte = Some(match host.time_to_first_byte {
            // Three parts of what was known and one of what was just seen.
            Some(known) => (known * 3 + time_to_first_byte) / 4,
            None => time_to_first_byte,
        });
    }

    /// The host answered a range request on a further connection with exactly the range.
    pub fn ranges_held(&self, origin: &Origin) {
        let mut state = self.inner.state();
        let host = state.note(origin);
        // One good answer does not clear a host that has given a wrong one.
        if host.ranges == RangeTrust::Unknown {
            host.ranges = RangeTrust::Trusted;
        }
    }

    /// The host answered a range request with something else than the range.
    pub fn ranges_failed(&self, origin: &Origin) {
        self.inner.state().note(origin).ranges = RangeTrust::Unreliable;
    }
}

impl std::fmt::Debug for ConnectionManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.inner.state();
        formatter
            .debug_struct("ConnectionManager")
            .field("ceilings", &state.ceilings)
            .field("open", &state.open)
            .field("downloads", &state.downloads.len())
            .field("hosts", &state.hosts.len())
            .finish()
    }
}

struct Registration {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state();
            let ended = state.downloads.get_mut(&self.id).is_some_and(|download| {
                download.registered = false;
                download.count.open == 0
            });
            if ended {
                state.downloads.remove(&self.id);
            }
        }
        // The shares of the others have grown.
        self.inner.changed.notify_waiters();
    }
}

/// The place of one download among the downloads of the engine. Permits are asked for through it.
#[derive(Clone)]
pub struct DownloadSlot {
    registration: Arc<Registration>,
}

impl DownloadSlot {
    fn inner(&self) -> &Arc<Inner> {
        &self.registration.inner
    }

    fn id(&self) -> u64 {
        self.registration.id
    }

    /// The manager this download is registered with.
    pub fn manager(&self) -> ConnectionManager {
        ConnectionManager {
            inner: Arc::clone(self.inner()),
        }
    }

    /// Sets a limit of the download's own, below the ceiling of the mode. `None` takes it away.
    pub fn set_limit(&self, limit: Option<usize>) {
        self.limit_handle().set(limit);
    }

    /// A way to set the download's own limit that is no part of the download: it can be held
    /// by whoever follows the download from outside, and does not keep the download registered.
    pub fn limit_handle(&self) -> LimitHandle {
        LimitHandle {
            inner: Arc::clone(self.inner()),
            download: self.id(),
        }
    }

    /// The connections of this download: open now, the most at once, and opened in all.
    pub fn connections(&self) -> ConnectionCount {
        self.inner()
            .state()
            .downloads
            .get(&self.id())
            .map(|download| download.count)
            .unwrap_or_default()
    }

    /// How many connections to `origin` this download may have in all, as things stand: the least
    /// of the mode's ceilings, its own limit, its share of the engine's connections, and its share
    /// of the host's, which is lower while a ceiling the host taught is in force. If the download
    /// reaches the host through a proxy that taught a ceiling, no more than the proxy has room for.
    pub fn entitlement(&self, origin: &Origin, now: Instant) -> usize {
        let state = self.inner().state();
        let Some(download) = state.downloads.get(&self.id()) else {
            return 1;
        };
        state
            .download_ceiling(download)
            .min(state.host_share(self.id(), download, origin, now))
            .min(state.room_through_the_proxy(download, origin, now))
    }

    /// Says which way this download reaches `origin` from now on: through `proxy`, given by its
    /// address as a setting writes it, or directly. A permit for the host then counts as a
    /// connection through that proxy as well, and is not given while the proxy has as many as it
    /// accepted when it last turned one away. Whoever opens the connections of the download
    /// says this before it asks for the first permit for the host.
    pub fn goes_through(&self, origin: &Origin, proxy: Option<&str>) {
        let mut state = self.inner().state();
        let Some(download) = state.downloads.get_mut(&self.id()) else {
            return;
        };
        match proxy {
            Some(proxy) if download.routes.get(origin).is_some_and(|known| &**known == proxy) => {}
            Some(proxy) => {
                download.routes.insert(origin.clone(), Arc::from(proxy));
            }
            None => {
                download.routes.remove(origin);
            }
        }
    }

    /// The proxy through which this download reaches `origin` turned a connection away. See
    /// [`ConnectionManager::proxy_turned_away`]. Returns the ceiling the proxy is held to, or
    /// `None` if the download reaches the host directly: then no proxy can have done so.
    pub fn turned_away_by_the_proxy(&self, origin: &Origin, now: Instant, lasts: Duration) -> Option<usize> {
        let proxy = self
            .inner()
            .state()
            .downloads
            .get(&self.id())
            .and_then(|download| download.routes.get(origin).cloned())?;
        Some(self.manager().proxy_turned_away(&proxy, now, lasts))
    }

    /// Whether this download holds more connections than it may have. It then gives one up when
    /// that connection has finished what it is doing; nothing is taken from it.
    pub fn holds_too_many(&self, origin: &Origin, now: Instant) -> bool {
        let state = self.inner().state();
        let Some(download) = state.downloads.get(&self.id()) else {
            return false;
        };
        let at_host = download.interests.get(origin).map_or(0, |interest| interest.open);
        download.count.open > state.download_ceiling(download)
            || at_host > state.host_share(self.id(), download, origin, now)
    }

    /// A permit for one more connection to `origin`, if every ceiling leaves room for it.
    ///
    /// # Errors
    ///
    /// The limit that stands in the way.
    pub fn try_acquire(&self, origin: &Origin, now: Instant) -> Result<Permit, Blocked> {
        let mut state = self.inner().state();
        if let Some(blocked) = state.blocked(self.id(), origin, now) {
            return Err(blocked);
        }
        let via = state.count_in(self.id(), origin);
        Ok(Permit {
            inner: Arc::clone(self.inner()),
            download: self.id(),
            origin: origin.clone(),
            via,
        })
    }

    /// Waits for a permit for one more connection to `origin`. While this waits, the download
    /// counts among those that want the host, so that the others' shares of it shrink.
    pub async fn acquire(&self, origin: &Origin) -> Permit {
        let _waiting = Waiting::begin(self, origin);
        loop {
            // The signal is listened for before the look, so that none is missed between the two.
            let changed = self.inner().changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();

            match self.try_acquire(origin, Instant::now()) {
                Ok(permit) => return permit,
                Err(Blocked { until: Some(at), .. }) => {
                    // A ceiling a host or a proxy taught expires by itself; nobody signals that.
                    let expiry = tokio::time::Instant::from_std(at);
                    let _ = tokio::time::timeout_at(expiry, &mut changed).await;
                }
                Err(Blocked { until: None, .. }) => changed.await,
            }
        }
    }
}

/// The limit on connections that one download has of its own, as something that can be set
/// from outside the download ([`DownloadSlot::limit_handle`]).
///
/// Holding it holds nothing of the download: a download whose slot and every copy of it are
/// gone is registered no more, whoever still has this, and setting its limit then does nothing.
#[derive(Clone)]
pub struct LimitHandle {
    inner: Arc<Inner>,
    download: u64,
}

impl LimitHandle {
    /// Sets the limit, below the ceiling of the mode. `None` takes it away. A lower limit takes
    /// no connection from the download: it gives up what it has too many of as each finishes
    /// what it is doing ([`DownloadSlot::holds_too_many`]). A higher one is heard by whoever
    /// waits for a permit.
    pub fn set(&self, limit: Option<usize>) {
        if let Some(download) = self.inner.state().downloads.get_mut(&self.download) {
            download.limit = limit.map(|limit| limit.max(1));
        }
        self.inner.changed.notify_waiters();
    }
}

impl std::fmt::Debug for LimitHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LimitHandle")
            .field("download", &self.download)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DownloadSlot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DownloadSlot")
            .field("id", &self.id())
            .field("connections", &self.connections())
            .finish()
    }
}

/// Counts a request for a permit as waiting, for as long as it waits.
struct Waiting<'slot> {
    slot: &'slot DownloadSlot,
    origin: Origin,
}

impl<'slot> Waiting<'slot> {
    fn begin(slot: &'slot DownloadSlot, origin: &Origin) -> Self {
        if let Some(download) = slot.inner().state().downloads.get_mut(&slot.id()) {
            download.interests.entry(origin.clone()).or_default().waiting += 1;
        }
        Self {
            slot,
            origin: origin.clone(),
        }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut state = self.slot.inner().state();
        if let Some(download) = state.downloads.get_mut(&self.slot.id())
            && let Some(interest) = download.interests.get_mut(&self.origin)
        {
            interest.waiting = interest.waiting.saturating_sub(1);
            if interest.open == 0 && interest.waiting == 0 {
                download.interests.remove(&self.origin);
            }
        }
    }
}

/// The right to have one connection. It is held for as long as the connection exists, and given
/// back by being dropped.
#[must_use = "a permit that is dropped at once permits nothing"]
pub struct Permit {
    inner: Arc<Inner>,
    download: u64,
    origin: Origin,
    /// The proxy the connection goes through, where it was counted as well.
    via: Option<Arc<str>>,
}

impl Permit {
    /// The host this permit is for.
    pub const fn origin(&self) -> &Origin {
        &self.origin
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.inner
            .state()
            .count_out(self.download, &self.origin, self.via.as_ref());
        self.inner.changed.notify_waiters();
    }
}

impl std::fmt::Debug for Permit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Permit")
            .field("download", &self.download)
            .field("origin", &self.origin)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::checked_url::Scheme;

    fn origin(host: &str) -> Origin {
        Origin {
            scheme: Scheme::Https,
            host: host.to_owned(),
            port: 443,
        }
    }

    fn ceilings(engine: usize, per_host: usize, per_download: usize) -> Ceilings {
        Ceilings {
            engine,
            per_host,
            per_download,
        }
    }

    /// Takes permits for `origin` until one is refused, and says what refused it.
    fn take_all(slot: &DownloadSlot, origin: &Origin, now: Instant) -> (Vec<Permit>, Blocked) {
        let mut permits = Vec::new();
        loop {
            match slot.try_acquire(origin, now) {
                Ok(permit) => permits.push(permit),
                Err(blocked) => return (permits, blocked),
            }
        }
    }

    #[test]
    fn a_share_is_the_weights_part_rounded_down_and_never_less_than_one() {
        // (ceiling, weight, all weights, share)
        let table = [
            (16, 1, 1, 16),
            (16, 1, 2, 8),
            (16, 1, 3, 5),
            (16, 1, 4, 4),
            (16, 1, 5, 3),
            (16, 1, 16, 1),
            // More downloads than connections: each may still have one.
            (16, 1, 17, 1),
            (4, 1, 5, 1),
            // Unequal weights: 3 of 4 parts, and 1 of 4.
            (16, 3, 4, 12),
            (16, 1, 4, 4),
            (8, 2, 3, 5),
            (8, 1, 3, 2),
            // Nothing to share with.
            (8, 1, 0, 8),
            (0, 1, 1, 1),
            (32, 1, 1, 32),
        ];
        for (ceiling, weight, all_weights, expected) in table {
            assert_eq!(
                share(ceiling, weight, all_weights),
                expected,
                "share({ceiling}, {weight}, {all_weights})"
            );
        }
    }

    #[test]
    fn each_of_the_three_ceilings_holds_and_says_that_it_was_the_one() {
        let now = Instant::now();
        let files = origin("files.test");
        let mirror = origin("mirror.test");

        // The download's ceiling is the lowest.
        let manager = ConnectionManager::new(ceilings(16, 8, 3));
        let slot = manager.register(1);
        let (permits, blocked) = take_all(&slot, &files, now);
        assert_eq!((permits.len(), blocked.by), (3, Limit::Download));
        assert_eq!(manager.open(), 3);
        drop(permits);
        assert_eq!(manager.open(), 0);

        // The host's ceiling is the lowest. Another host still has room.
        let manager = ConnectionManager::new(ceilings(16, 2, 8));
        let slot = manager.register(1);
        let (at_files, blocked) = take_all(&slot, &files, now);
        assert_eq!((at_files.len(), blocked.by), (2, Limit::Host));
        let (at_mirror, _) = take_all(&slot, &mirror, now);
        assert_eq!(at_mirror.len(), 2);
        assert_eq!(manager.host(&files, now).open, 2);

        // The engine's ceiling is the lowest.
        let manager = ConnectionManager::new(ceilings(5, 4, 8));
        let slot = manager.register(1);
        let (at_files, _) = take_all(&slot, &files, now);
        let (at_mirror, blocked) = take_all(&slot, &mirror, now);
        assert_eq!((at_files.len(), at_mirror.len()), (4, 1));
        assert_eq!(blocked.by, Limit::Engine);
        assert_eq!(blocked.until, None);
    }

    #[test]
    fn a_download_can_be_given_a_limit_of_its_own() {
        let now = Instant::now();
        let files = origin("files.test");
        let manager = ConnectionManager::new(Ceilings::BALANCED);
        let slot = manager.register(1);
        assert_eq!(slot.entitlement(&files, now), 8);

        slot.set_limit(Some(4));
        assert_eq!(slot.entitlement(&files, now), 4);
        let (permits, blocked) = take_all(&slot, &files, now);
        assert_eq!((permits.len(), blocked.by), (4, Limit::Download));

        // A limit of nothing is a limit of one: a download needs a connection.
        slot.set_limit(Some(0));
        assert_eq!(slot.entitlement(&files, now), 1);
        assert!(slot.holds_too_many(&files, now));

        slot.set_limit(None);
        assert_eq!(slot.entitlement(&files, now), 8);
        assert!(!slot.holds_too_many(&files, now));
    }

    #[test]
    fn a_limit_can_be_set_from_outside_a_download_and_keeps_nothing_of_it() {
        let now = Instant::now();
        let files = origin("files.test");
        let manager = ConnectionManager::new(Ceilings::BALANCED);
        let slot = manager.register(1);
        let limit = slot.limit_handle();

        limit.set(Some(3));
        assert_eq!(slot.entitlement(&files, now), 3);
        let (held, blocked) = take_all(&slot, &files, now);
        assert_eq!((held.len(), blocked.by), (3, Limit::Download));
        // A lower limit takes nothing: the download is told that it holds too many.
        limit.set(Some(1));
        assert_eq!(slot.connections().open, 3);
        assert!(slot.holds_too_many(&files, now));
        limit.set(None);
        assert_eq!(slot.entitlement(&files, now), 8);

        // The handle is no part of the download: with the slot gone, the download is registered
        // no more ...
        drop(held);
        drop(slot);
        assert_eq!(manager.downloads(), 0);
        // ... and a limit that is set then is set for nobody.
        limit.set(Some(2));
        let next = manager.register(1);
        assert_eq!(next.entitlement(&files, now), 8);
    }

    #[test]
    fn the_engines_connections_are_shared_between_its_downloads() {
        let now = Instant::now();
        let manager = ConnectionManager::new(ceilings(16, 16, 16));
        let first = manager.register(1);
        // Alone, a download may have everything.
        let (held, _) = take_all(&first, &origin("a.test"), now);
        assert_eq!(held.len(), 16);
        assert!(!first.holds_too_many(&origin("a.test"), now));

        // A second download halves the share. Nothing is taken from the first: it is told that it
        // holds too many, and the second waits.
        let second = manager.register(1);
        assert_eq!(manager.downloads(), 2);
        assert_eq!(first.entitlement(&origin("a.test"), now), 8);
        assert!(first.holds_too_many(&origin("a.test"), now));
        assert_eq!(
            second.try_acquire(&origin("b.test"), now).unwrap_err().by,
            Limit::Engine
        );

        // The first gives up what is beyond its share, connection by connection.
        let mut held = held;
        while first.holds_too_many(&origin("a.test"), now) {
            held.pop();
        }
        assert_eq!(held.len(), 8);
        // The second takes its eight, and with that the engine is full.
        let (other, blocked) = take_all(&second, &origin("b.test"), now);
        assert_eq!((other.len(), blocked.by), (8, Limit::Engine));

        // With four downloads each has four; when one ends, the others have five.
        let _third = manager.register(1);
        let fourth = manager.register(1);
        assert_eq!(first.entitlement(&origin("a.test"), now), 4);
        drop(fourth);
        assert_eq!(manager.downloads(), 3);
        assert_eq!(first.entitlement(&origin("a.test"), now), 5);
    }

    #[test]
    fn a_heavier_download_gets_the_larger_share() {
        let now = Instant::now();
        let manager = ConnectionManager::new(ceilings(16, 32, 32));
        let heavy = manager.register(3);
        let light = manager.register(1);
        assert_eq!(heavy.entitlement(&origin("a.test"), now), 12);
        assert_eq!(light.entitlement(&origin("b.test"), now), 4);
    }

    #[tokio::test]
    async fn a_host_is_shared_between_the_downloads_that_want_it() {
        let now = Instant::now();
        let files = origin("files.test");
        let manager = ConnectionManager::new(ceilings(32, 8, 8));
        let first = manager.register(1);
        let second = manager.register(1);

        // The second download has nothing to do with this host yet: the first may fill it.
        let (mut held, blocked) = take_all(&first, &files, now);
        assert_eq!((held.len(), blocked.by), (8, Limit::Host));
        assert!(!first.holds_too_many(&files, now));

        // Now the second wants the host. From that moment each has half of it, and the first
        // holds too many.
        let waiting = tokio::spawn({
            let second = second.clone();
            let files = files.clone();
            async move { second.acquire(&files).await }
        });
        while !first.holds_too_many(&files, Instant::now()) {
            tokio::task::yield_now().await;
        }
        assert_eq!(first.entitlement(&files, Instant::now()), 4);
        assert!(!waiting.is_finished());

        // One connection given up is enough for the second to get in.
        held.pop();
        let permit = waiting.await.unwrap();
        assert_eq!(permit.origin(), &files);
        assert_eq!(second.connections().open, 1);
        // The first still holds seven where four are its share, and gives up three more.
        while first.holds_too_many(&files, Instant::now()) {
            held.pop();
        }
        assert_eq!(held.len(), 4);
    }

    #[tokio::test]
    async fn a_host_that_turned_a_connection_away_is_asked_for_no_more_until_that_expires() {
        let files = origin("files.test");
        let manager = ConnectionManager::new(Ceilings::BALANCED);
        let slot = manager.register(1);
        let now = Instant::now();

        // Three connections stand; the fourth was turned away and has been closed.
        let held: Vec<Permit> = (0..3).map(|_| slot.try_acquire(&files, now).unwrap()).collect();
        let turned_away = slot.try_acquire(&files, now).unwrap();
        drop(turned_away);
        assert_eq!(manager.turned_away(&files, now, Duration::from_millis(150)), 3);
        assert_eq!(manager.host(&files, now).learned_ceiling, Some(3));
        assert_eq!(slot.entitlement(&files, now), 3);

        // No fourth while the ceiling lasts, and the refusal says when to look again.
        let blocked = slot.try_acquire(&files, now).unwrap_err();
        assert_eq!(blocked.by, Limit::Host);
        assert_eq!(blocked.until, Some(now + Duration::from_millis(150)));
        // Another host is not affected.
        assert!(slot.try_acquire(&origin("mirror.test"), now).is_ok());

        // Waiting for a permit ends by itself when the ceiling expires.
        let started = Instant::now();
        let fourth = slot.acquire(&files).await;
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        assert_eq!(manager.host(&files, Instant::now()).learned_ceiling, None);
        drop((held, fourth));

        // Turned away with nothing standing: one connection is still asked for.
        assert_eq!(
            manager.turned_away(&files, Instant::now(), Duration::from_secs(60)),
            1
        );
        // And a ceiling that is in force is not raised by a second refusal.
        let later = Instant::now();
        let _one = slot.try_acquire(&files, later).unwrap();
        assert_eq!(slot.try_acquire(&files, later).unwrap_err().by, Limit::Host);
        assert_eq!(manager.turned_away(&files, later, Duration::from_secs(60)), 1);
    }

    const PROXY: &str = "http://proxy.test:3128";

    #[test]
    fn a_connection_through_a_proxy_counts_at_its_host_as_before_and_at_the_proxy_as_well() {
        let now = Instant::now();
        let manager = ConnectionManager::new(ceilings(16, 4, 8));
        let slot = manager.register(1);
        let (files, mirror, intranet) = (
            origin("files.test"),
            origin("mirror.test"),
            origin("intranet.test"),
        );
        slot.goes_through(&files, Some(PROXY));
        slot.goes_through(&mirror, Some(PROXY));

        // The host's ceiling holds through a proxy as it does without one: it is the source's
        // patience that the ceilings respect.
        let (at_files, blocked) = take_all(&slot, &files, now);
        assert_eq!((at_files.len(), blocked.by), (4, Limit::Host));
        let at_mirror = slot.try_acquire(&mirror, now).unwrap();
        let direct = slot.try_acquire(&intranet, now).unwrap();
        assert_eq!(manager.open(), 6);
        assert_eq!(manager.host(&files, now).open, 4);
        // Five of the six go through the proxy, to two hosts; the sixth goes to its source.
        assert_eq!(manager.proxy(PROXY, now).open, 5);
        assert_eq!(
            manager.proxy("socks5://other.test:1080", now),
            HostFacts::default()
        );

        // A proxy that has taught nothing limits nothing.
        assert_eq!(manager.proxy(PROXY, now).learned_ceiling, None);
        assert_eq!(slot.entitlement(&mirror, now), 4);

        // Each permit that comes back is counted out where it was counted in.
        drop(at_files);
        assert_eq!(manager.proxy(PROXY, now).open, 1);
        drop(direct);
        assert_eq!(manager.proxy(PROXY, now).open, 1);
        drop(at_mirror);
        assert_eq!(manager.proxy(PROXY, now), HostFacts::default());
        assert_eq!(manager.open(), 0);
        // A proxy about which nothing was learned leaves no entry behind.
        assert!(manager.inner.state().proxies.is_empty());

        // The way to a host can be said anew: a connection that is opened afterwards goes the
        // new way, and one that exists stays counted where it went.
        let through = slot.try_acquire(&files, now).unwrap();
        slot.goes_through(&files, None);
        let straight = slot.try_acquire(&files, now).unwrap();
        assert_eq!(manager.proxy(PROXY, now).open, 1);
        drop(through);
        assert_eq!(manager.proxy(PROXY, now).open, 0);
        drop(straight);
        assert_eq!(manager.host(&files, now).open, 0);
    }

    #[tokio::test]
    async fn a_proxy_that_turned_a_connection_away_is_asked_for_no_more_until_that_expires() {
        let (files, mirror, intranet) = (
            origin("files.test"),
            origin("mirror.test"),
            origin("intranet.test"),
        );
        let manager = ConnectionManager::new(Ceilings::BALANCED);
        let slot = manager.register(1);
        let other = manager.register(1);
        let now = Instant::now();
        slot.goes_through(&files, Some(PROXY));
        other.goes_through(&mirror, Some(PROXY));

        // Three connections go through the proxy, of two downloads to two hosts; the fourth was
        // turned away by the proxy and has been closed.
        let held: Vec<Permit> = (0..2).map(|_| slot.try_acquire(&files, now).unwrap()).collect();
        let of_the_other = other.try_acquire(&mirror, now).unwrap();
        drop(slot.try_acquire(&files, now).unwrap());
        assert_eq!(
            slot.turned_away_by_the_proxy(&files, now, Duration::from_millis(150)),
            Some(3)
        );
        assert_eq!(manager.proxy(PROXY, now).learned_ceiling, Some(3));
        // Nothing was learned about the host: it was the proxy that turned the connection away.
        assert_eq!(manager.host(&files, now).learned_ceiling, None);

        // No fourth through the proxy while the ceiling lasts, for either download and to
        // either host, and the refusal says when to look again.
        for (asking, host) in [(&slot, &files), (&other, &mirror)] {
            let blocked = asking.try_acquire(host, now).unwrap_err();
            assert_eq!(blocked.by, Limit::Proxy);
            assert_eq!(blocked.until, Some(now + Duration::from_millis(150)));
        }
        // Each download may have what it has, and what the other does not use of the three.
        assert_eq!(slot.entitlement(&files, now), 2);
        assert_eq!(other.entitlement(&mirror, now), 1);
        // A host that is reached without the proxy is not affected, and neither is the same
        // host for a download that reaches it directly.
        assert!(slot.try_acquire(&intranet, now).is_ok());
        let direct = manager.register(1);
        assert!(direct.try_acquire(&files, now).is_ok());
        // A download that reaches a host directly has no proxy that could have turned it away.
        assert_eq!(
            direct.turned_away_by_the_proxy(&files, now, Duration::from_secs(60)),
            None
        );

        // A connection that goes makes room for another through the proxy.
        drop(of_the_other);
        assert_eq!(slot.entitlement(&files, now), 3);
        let third = slot.try_acquire(&files, now).unwrap();
        assert_eq!(slot.try_acquire(&files, now).unwrap_err().by, Limit::Proxy);

        // Waiting for a permit ends by itself when the ceiling expires.
        let started = Instant::now();
        let fourth = slot.acquire(&files).await;
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        assert_eq!(manager.proxy(PROXY, Instant::now()).learned_ceiling, None);
        assert_eq!(manager.proxy(PROXY, Instant::now()).open, 4);
        drop((held, third, fourth));

        // Turned away with nothing standing, as a proxy that is not there turns everything
        // away: one connection is still asked for.
        assert_eq!(
            manager.proxy_turned_away(PROXY, Instant::now(), Duration::from_secs(60)),
            1
        );
        // And a ceiling that is in force is not raised by a second refusal.
        let later = Instant::now();
        let _one = slot.try_acquire(&files, later).unwrap();
        assert_eq!(slot.try_acquire(&files, later).unwrap_err().by, Limit::Proxy);
        assert_eq!(
            manager.proxy_turned_away(PROXY, later, Duration::from_secs(60)),
            1
        );
        // The room a download has through a proxy is never less than one.
        assert_eq!(other.entitlement(&mirror, later), 1);
    }

    #[test]
    fn only_so_many_proxies_are_remembered_and_none_that_has_a_connection_is_forgotten() {
        let manager = ConnectionManager::new(ceilings(1_000, 8, 1_000));
        let slot = manager.register(1);
        let now = Instant::now();
        let busy = origin("busy.test");
        slot.goes_through(&busy, Some("http://busy-proxy.test:1"));
        let held = slot.try_acquire(&busy, now).unwrap();

        for index in 0..PROXIES_REMEMBERED + 10 {
            let proxy = format!("http://proxy-{index}.test:3128");
            let host = origin(&format!("host-{index}.test"));
            slot.goes_through(&host, Some(&proxy));
            manager.proxy_turned_away(&proxy, now, Duration::from_secs(600));
            // Taking and returning a permit is what lets the manager tidy up.
            drop(slot.try_acquire(&host, now).unwrap());
        }
        let remembered = manager.inner.state().proxies.len();
        assert!(remembered <= PROXIES_REMEMBERED, "{remembered}");
        // The first were forgotten, the last is known, and the one in use never left.
        assert_eq!(
            manager.proxy("http://proxy-0.test:3128", now).learned_ceiling,
            None
        );
        assert_eq!(
            manager
                .proxy(&format!("http://proxy-{}.test:3128", PROXIES_REMEMBERED + 9), now)
                .learned_ceiling,
            Some(1)
        );
        assert_eq!(manager.proxy("http://busy-proxy.test:1", now).open, 1);
        drop(held);
    }

    #[test]
    fn what_a_host_has_shown_is_kept() {
        let files = origin("files.test");
        let manager = ConnectionManager::new(Ceilings::BALANCED);
        let now = Instant::now();
        assert_eq!(manager.host(&files, now), HostFacts::default());

        manager.answered_after(&files, Duration::from_millis(100));
        assert_eq!(
            manager.host(&files, now).time_to_first_byte,
            Some(Duration::from_millis(100))
        );
        // Smoothed: three parts of the old value and one of the new.
        manager.answered_after(&files, Duration::from_millis(500));
        assert_eq!(
            manager.host(&files, now).time_to_first_byte,
            Some(Duration::from_millis(200))
        );

        assert_eq!(manager.host(&files, now).ranges, RangeTrust::Unknown);
        manager.ranges_held(&files);
        assert_eq!(manager.host(&files, now).ranges, RangeTrust::Trusted);
        manager.ranges_failed(&files);
        assert_eq!(manager.host(&files, now).ranges, RangeTrust::Unreliable);
        // A good answer afterwards does not clear it.
        manager.ranges_held(&files);
        assert_eq!(manager.host(&files, now).ranges, RangeTrust::Unreliable);
    }

    #[test]
    fn only_so_many_hosts_are_remembered_and_none_that_has_a_connection_is_forgotten() {
        let manager = ConnectionManager::new(ceilings(1_000, 8, 1_000));
        let slot = manager.register(1);
        let now = Instant::now();
        let busy = origin("busy.test");
        let held = slot.try_acquire(&busy, now).unwrap();
        manager.ranges_failed(&busy);

        for index in 0..HOSTS_REMEMBERED + 50 {
            let host = origin(&format!("host-{index}.test"));
            manager.ranges_failed(&host);
            // Taking and returning a permit is what lets the manager tidy up.
            drop(slot.try_acquire(&host, now).unwrap());
        }
        let remembered = manager.inner.state().hosts.len();
        assert!(remembered <= HOSTS_REMEMBERED, "{remembered}");
        // The first hosts were forgotten, the last are known, and the one in use never left.
        assert_eq!(
            manager.host(&origin("host-0.test"), now).ranges,
            RangeTrust::Unknown
        );
        assert_eq!(
            manager
                .host(&origin(&format!("host-{}.test", HOSTS_REMEMBERED + 49)), now)
                .ranges,
            RangeTrust::Unreliable
        );
        assert_eq!(manager.host(&busy, now).ranges, RangeTrust::Unreliable);
        drop(held);

        // A host about which nothing was learned leaves no entry behind.
        let plain = ConnectionManager::new(Ceilings::BALANCED);
        let slot = plain.register(1);
        drop(slot.try_acquire(&origin("once.test"), now).unwrap());
        assert!(plain.inner.state().hosts.is_empty());
    }

    #[test]
    fn the_connections_of_a_download_are_counted() {
        let now = Instant::now();
        let files = origin("files.test");
        let manager = ConnectionManager::new(Ceilings::BALANCED);
        let slot = manager.register(1);
        assert_eq!(slot.connections(), ConnectionCount::default());

        let first = slot.try_acquire(&files, now).unwrap();
        let second = slot.try_acquire(&files, now).unwrap();
        drop(first);
        let third = slot.try_acquire(&files, now).unwrap();
        assert_eq!(
            slot.connections(),
            ConnectionCount {
                open: 2,
                most_at_once: 2,
                opened: 3
            }
        );
        drop((second, third));
        assert_eq!(slot.connections().open, 0);
        assert_eq!(slot.connections().most_at_once, 2);
    }

    #[test]
    fn a_download_that_ended_counts_until_its_last_connection_is_closed() {
        let now = Instant::now();
        let files = origin("files.test");
        let manager = ConnectionManager::new(ceilings(4, 4, 4));
        let ending = manager.register(1);
        let staying = manager.register(1);
        let held: Vec<Permit> = (0..2).map(|_| ending.try_acquire(&files, now).unwrap()).collect();

        drop(ending);
        // Its weight is gone at once, so the other has the whole engine as its share...
        assert_eq!(manager.downloads(), 1);
        assert_eq!(staying.entitlement(&files, now), 4);
        // ...but its two connections are still open, and count.
        assert_eq!(manager.open(), 2);
        let (taken, blocked) = take_all(&staying, &files, now);
        assert_eq!((taken.len(), blocked.by), (2, Limit::Engine));

        drop(held);
        assert_eq!(manager.open(), 2);
        assert!(staying.try_acquire(&files, now).is_ok());
        assert_eq!(manager.inner.state().downloads.len(), 1);
    }

    #[tokio::test]
    async fn waiting_for_a_permit_ends_when_one_is_given_back_or_the_ceilings_rise() {
        let files = origin("files.test");
        let manager = ConnectionManager::new(ceilings(1, 1, 1));
        let slot = manager.register(1);
        let held = slot.try_acquire(&files, Instant::now()).unwrap();

        let waiting = tokio::spawn({
            let slot = slot.clone();
            let files = files.clone();
            async move { slot.acquire(&files).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        drop(held);
        let permit = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("a permit that was given back went to nobody")
            .unwrap();

        // The same when another mode puts higher ceilings in force.
        let waiting = tokio::spawn({
            let slot = slot.clone();
            let files = files.clone();
            async move { slot.acquire(&files).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        manager.set_ceilings(ceilings(2, 2, 2));
        let second = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("higher ceilings woke nobody")
            .unwrap();
        assert_eq!(manager.open(), 2);

        // Lower ceilings close nothing. They only keep anything from being added.
        manager.set_ceilings(ceilings(1, 1, 1));
        assert_eq!(manager.open(), 2);
        assert!(slot.holds_too_many(&files, Instant::now()));
        drop(permit);
        assert_eq!(
            slot.try_acquire(&files, Instant::now()).unwrap_err().by,
            Limit::Engine
        );
        drop(second);
        assert!(slot.try_acquire(&files, Instant::now()).is_ok());
    }

    #[tokio::test]
    async fn a_wait_that_is_given_up_leaves_nothing_behind() {
        let files = origin("files.test");
        let manager = ConnectionManager::new(ceilings(8, 1, 8));
        let holder = manager.register(1);
        let other = manager.register(1);
        let _held = holder.try_acquire(&files, Instant::now()).unwrap();

        let waiting = tokio::spawn({
            let other = other.clone();
            let files = files.clone();
            async move { other.acquire(&files).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        // While the other download waits for the host, it counts among those that want it.
        assert_eq!(manager.inner.state().weights_at(&files, u64::MAX), 2);

        waiting.abort();
        let _ = waiting.await;
        assert_eq!(manager.inner.state().weights_at(&files, u64::MAX), 1);
        assert_eq!(other.connections().open, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn under_contention_no_ceiling_is_ever_exceeded_and_every_permit_comes_back() {
        const ENGINE: usize = 6;
        const PER_HOST: usize = 4;
        const PER_DOWNLOAD: usize = 3;
        let manager = ConnectionManager::new(ceilings(ENGINE, PER_HOST, PER_DOWNLOAD));
        let hosts = [origin("a.test"), origin("b.test")];

        // What the tasks themselves count while they hold a permit.
        let in_engine = Arc::new(AtomicUsize::new(0));
        let at_host: Arc<[AtomicUsize; 2]> = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
        let exceeded = Arc::new(AtomicUsize::new(0));

        let mut tasks = Vec::new();
        for download in 0..4_usize {
            let slot = manager.register(1);
            let of_download = Arc::new(AtomicUsize::new(0));
            for worker in 0..8_usize {
                let slot = slot.clone();
                let host_index = (download + worker) % 2;
                let host = hosts[host_index].clone();
                let in_engine = Arc::clone(&in_engine);
                let at_host = Arc::clone(&at_host);
                let of_download = Arc::clone(&of_download);
                let exceeded = Arc::clone(&exceeded);
                tasks.push(tokio::spawn(async move {
                    for round in 0..60_usize {
                        let permit = slot.acquire(&host).await;
                        let counts = [
                            (in_engine.fetch_add(1, Ordering::SeqCst) + 1, ENGINE),
                            (at_host[host_index].fetch_add(1, Ordering::SeqCst) + 1, PER_HOST),
                            (of_download.fetch_add(1, Ordering::SeqCst) + 1, PER_DOWNLOAD),
                        ];
                        if counts.iter().any(|(count, ceiling)| count > ceiling) {
                            exceeded.fetch_add(1, Ordering::SeqCst);
                        }
                        if (round + worker) % 3 == 0 {
                            tokio::time::sleep(Duration::from_micros(200)).await;
                        } else {
                            tokio::task::yield_now().await;
                        }
                        in_engine.fetch_sub(1, Ordering::SeqCst);
                        at_host[host_index].fetch_sub(1, Ordering::SeqCst);
                        of_download.fetch_sub(1, Ordering::SeqCst);
                        drop(permit);
                    }
                }));
            }
        }
        for task in tasks {
            tokio::time::timeout(Duration::from_secs(60), task)
                .await
                .expect("a task waited for a permit that never came")
                .unwrap();
        }

        assert_eq!(exceeded.load(Ordering::SeqCst), 0);
        assert_eq!(manager.open(), 0);
        assert_eq!(manager.downloads(), 0);
        let state = manager.inner.state();
        assert!(state.hosts.is_empty() && state.downloads.is_empty());
    }
}
