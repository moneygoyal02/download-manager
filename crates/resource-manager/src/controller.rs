//! The controller: how many connections a download should have
//! (docs/download-engine.md, section 13).
//!
//! A download begins on one connection. Once an epoch the controller is told what the download
//! did in that epoch and answers with a target. It adds connections only to try them, judges every
//! addition by the speed it brought, takes back what did not pay and then waits longer before it
//! tries again, and halves at once when a server pushes back. It never adds a connection because
//! the processor has time to spare.
//!
//! The controller is a state machine and nothing else. Everything it judges by comes in with the
//! call, the time included, so a test tells it what happened and needs neither a network nor a
//! clock that really runs.
//!
//! The order of the rules is the order of the design:
//!
//! 1. **Errors** (a connection turned away, or two that failed): the target is halved, the host is
//!    held to one connection fewer than the download had, and a cool-down begins. Each cool-down
//!    is twice as long as the one before, from 30 seconds to 10 minutes.
//! 2. **The speed limit is the slow side**: one connection fewer.
//! 3. **The disk is the slow side**, for two epochs in a row: one connection fewer.
//! 4. **An addition is being judged**: kept if the gain reached the mode's threshold, taken back
//!    otherwise. After a failure a hold-down begins, twice as long each time, from 30 seconds to
//!    5 minutes.
//! 5. **An addition is tried**, if nothing speaks against it: from 1 to 2 to 4, then two at a time.
//!
//! What the design leaves open, and how it is settled here:
//!
//! - *Which connections count.* `active` is the number of connections the download has or is
//!   trying to have. A connection that a server turned away still counts in the epoch in which it
//!   was turned away, so that "one fewer than the download had" is what the server accepted.
//! - *An addition that never happened* (no permit, nothing left to split) is not judged. The
//!   target goes back to what the download has, without a hold-down, so that every connection
//!   that is added is added under judgement.
//! - *A rule that takes a connection away while an addition is being judged* ends the judgement.
//!   For the limiter and the disk this counts as a failed addition, with its hold-down; otherwise
//!   a download under a speed limit would add and shed without end.
//! - *A rate that changed by less than a tenth* is read as unchanged: the dead band of the design.
//! - *Without a rate there is nothing to compare with*, so nothing is added while the download
//!   has not delivered a byte in an epoch.
//! - *A ceiling that falls below the target* (another download has started, a host has pushed
//!   back) lowers the target at the next decision.

use std::time::{Duration, Instant};

use crate::modes::ModeSettings;

/// The numbers of the state machine: the initial values of the design. Phase 10 tunes them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tuning {
    /// How many connections a download begins with.
    pub starting_connections: u32,
    /// What an addition must bring to be kept: the gain in speed as a share of the gain in
    /// connections.
    pub required_gain: f64,
    /// A change of the rate smaller than this share of it is read as no change.
    pub dead_band: f64,
    /// The first cool-down after errors, and the longest. Each is twice the one before.
    pub first_cool_down: Duration,
    pub longest_cool_down: Duration,
    /// The first hold-down after an addition that did not pay, and the longest.
    pub first_hold_down: Duration,
    pub longest_hold_down: Duration,
    /// This many connections that failed to open or were reset in one epoch are an error. One
    /// alone is not: connections break. A connection that was turned away is always one.
    pub failures_that_count: u32,
    /// Above this share of time spent waiting for the speed limiter, a connection is given up.
    pub limiter_wait_that_sheds: f64,
    /// Above this share of time spent waiting for the disk ...
    pub disk_wait_that_sheds: f64,
    /// ... for this many epochs in a row, a connection is given up.
    pub disk_epochs_that_shed: u32,
    /// Above this share of time spent waiting for the disk, no connection is added.
    pub disk_wait_that_forbids_growth: f64,
    /// A download that will be finished sooner than this is left as it is.
    pub least_remaining_time: Duration,
    /// The smallest part of a file that is worth a connection of its own. A connection is added
    /// only if a part twice as large has not been asked for yet.
    pub smallest_segment: u64,
    /// The share of one logical processor the process may use before nothing more is added.
    pub processor_ceiling: f64,
    /// The share of the system's memory that must be available before anything is added. The
    /// design names this veto without a number; one twentieth is the initial value of Phase 4B.
    pub least_available_memory: f64,
}

impl Tuning {
    /// The design's numbers with the mode's threshold and ceilings.
    pub const fn for_mode(settings: &ModeSettings) -> Self {
        Self {
            starting_connections: settings.starting_connections,
            required_gain: settings.required_gain,
            dead_band: 0.10,
            first_cool_down: Duration::from_secs(30),
            longest_cool_down: Duration::from_secs(600),
            first_hold_down: Duration::from_secs(30),
            longest_hold_down: Duration::from_secs(300),
            failures_that_count: 2,
            limiter_wait_that_sheds: 0.20,
            disk_wait_that_sheds: 0.50,
            disk_epochs_that_shed: 2,
            disk_wait_that_forbids_growth: 0.20,
            least_remaining_time: Duration::from_secs(15),
            smallest_segment: 2 * 1024 * 1024,
            processor_ceiling: settings.processor_ceiling,
            least_available_memory: 0.05,
        }
    }
}

/// What a download did in one epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Epoch {
    /// The moment the epoch ended, on whatever clock the caller keeps.
    pub now: Instant,
    /// The connections the download has or is trying to have.
    pub active: u32,
    /// The speed of the whole download in bytes per second, smoothed.
    pub rate: f64,
    /// Connections a server turned away in this epoch: `429`, `503`, or a refusal to connect.
    pub turned_away: u32,
    /// Connections that failed to open or were reset in this epoch.
    pub failures: u32,
    /// The share of the epoch the connections spent waiting for the speed limiter, from 0 to 1.
    pub limiter_wait: f64,
    /// The share of the epoch the connections spent waiting for a buffer or for the writer:
    /// waiting for the disk.
    pub disk_wait: f64,
    /// Bytes still to fetch.
    pub remaining: u64,
    /// The largest part of the file that nobody has asked a server for yet.
    pub unrequested: u64,
    /// The most connections the download may have now: the least of its own ceiling, the host's,
    /// what the host has shown, and the download's share of the engine's.
    pub ceiling: u32,
    /// The share of one logical processor the process used in this epoch, where it is known.
    pub processor: Option<f64>,
    /// The share of the system's memory that is available, where it is known.
    pub memory_available: Option<f64>,
}

impl Epoch {
    /// An epoch in which nothing stood in the way: no error, no waiting, a large file of which
    /// little has been asked for, and readings of the system that are not known.
    pub const fn untroubled(now: Instant, active: u32, rate: f64, ceiling: u32) -> Self {
        Self {
            now,
            active,
            rate,
            turned_away: 0,
            failures: 0,
            limiter_wait: 0.0,
            disk_wait: 0.0,
            remaining: u64::MAX,
            unrequested: u64::MAX,
            ceiling,
            processor: None,
            memory_available: None,
        }
    }
}

/// What a host should be held to after it pushed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostCeiling {
    pub connections: u32,
    /// How long the ceiling lasts: the cool-down that began with it.
    pub lasts: Duration,
}

/// What kept the controller from adding a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// A server pushed back not long ago.
    CoolDown,
    /// An addition did not pay not long ago.
    HoldDown,
    /// The process uses more of the processor than the mode allows.
    Processor,
    /// The system is short of memory.
    Memory,
    /// The connections wait for the disk too much of the time.
    Disk,
    /// The download delivered nothing in this epoch.
    NoRate,
    /// The download will be finished before an addition could pay.
    NearlyDone,
    /// No part of the file that nobody has asked for is large enough for two.
    NothingToSplit,
    /// The download has as many connections as it may have.
    AtCeiling,
}

/// Why the target is what it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reason {
    /// Nothing changes, and this is what kept the controller from adding a connection.
    Steady(Held),
    /// The download may not have as many connections as it was aiming at.
    Ceiling,
    /// A server pushed back, or connections broke.
    Errors,
    /// The speed limit is the slow side.
    Limiter,
    /// The disk is the slow side.
    Disk,
    /// An addition was judged and kept. `gain` is what it brought.
    Kept { gain: f64 },
    /// An addition was judged and taken back.
    TakenBack { gain: f64 },
    /// An addition was decided and did not happen, so there was nothing to judge.
    NothingToJudge,
    /// An addition is tried.
    Trying,
}

/// The controller's answer for one epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decision {
    /// How many connections the download should have.
    pub target: u32,
    pub reason: Reason,
    /// After errors: what the host should be held to, for the connection manager, which holds
    /// every download to it.
    pub host_ceiling: Option<HostCeiling>,
}

/// An addition that is being judged: what the download had before it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Probe {
    connections: u32,
    rate: f64,
}

/// The state machine for one download.
#[derive(Debug, Clone, PartialEq)]
pub struct Controller {
    tuning: Tuning,
    target: u32,
    probe: Option<Probe>,
    /// How long the next cool-down will last, and when the one in force ends.
    next_cool_down: Duration,
    cool_until: Option<Instant>,
    next_hold_down: Duration,
    hold_until: Option<Instant>,
    /// Epochs in a row in which the disk was the slow side.
    disk_epochs: u32,
}

impl Controller {
    pub fn new(tuning: Tuning) -> Self {
        Self {
            tuning,
            target: tuning.starting_connections.max(1),
            probe: None,
            next_cool_down: tuning.first_cool_down,
            cool_until: None,
            next_hold_down: tuning.first_hold_down,
            hold_until: None,
            disk_epochs: 0,
        }
    }

    /// How many connections the download should have.
    pub const fn target(&self) -> u32 {
        self.target
    }

    /// Whether an addition is waiting to be judged.
    pub const fn is_judging(&self) -> bool {
        self.probe.is_some()
    }

    /// How long a host that pushes back now should be held to what it accepted: the cool-down
    /// that would begin.
    pub const fn cool_down(&self) -> Duration {
        self.next_cool_down
    }

    pub const fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    /// Gives the controller other numbers while its download is at work, as a change of the
    /// resource mode does (docs/download-engine.md, section 16).
    ///
    /// What the controller has learned of this download stays: its target, an addition that is
    /// being judged, a cool-down and a hold-down that are in force, and how long the next ones
    /// will last, as far as the new numbers allow such a length. From the next decision on an
    /// addition is judged by the new threshold, and forbidden by the new ceilings.
    pub fn retune(&mut self, tuning: Tuning) {
        self.tuning = tuning;
        self.next_cool_down = self
            .next_cool_down
            .max(tuning.first_cool_down)
            .min(tuning.longest_cool_down);
        self.next_hold_down = self
            .next_hold_down
            .max(tuning.first_hold_down)
            .min(tuning.longest_hold_down);
    }

    /// Decides at the end of an epoch.
    pub fn decide(&mut self, epoch: &Epoch) -> Decision {
        let now = epoch.now;
        let active = epoch.active.max(1);
        let ceiling = epoch.ceiling.max(1);

        // 1. Errors: at once, whatever else is going on.
        if epoch.turned_away > 0 || epoch.failures >= self.tuning.failures_that_count.max(1) {
            let lasts = self.next_cool_down;
            self.cool_until = Some(now + lasts);
            self.next_cool_down = (lasts * 2).min(self.tuning.longest_cool_down);
            // What the host accepted. The controller keeps no copy: for as long as this ceiling
            // lasts, the cool-down forbids every addition anyway. It is for the connection
            // manager, which holds the other downloads to it too.
            let accepted = active.saturating_sub(1).max(1);
            self.target = (active / 2).min(ceiling).max(1);
            self.probe = None;
            return Decision {
                target: self.target,
                reason: Reason::Errors,
                host_ceiling: Some(HostCeiling {
                    connections: accepted,
                    lasts,
                }),
            };
        }

        // 2. The speed limit is the slow side.
        if epoch.limiter_wait > self.tuning.limiter_wait_that_sheds {
            return self.shed(now, active, ceiling, Reason::Limiter);
        }

        // 3. The disk is the slow side, and has been for a while.
        if epoch.disk_wait > self.tuning.disk_wait_that_sheds {
            self.disk_epochs += 1;
        } else {
            self.disk_epochs = 0;
        }
        if self.disk_epochs >= self.tuning.disk_epochs_that_shed.max(1) {
            return self.shed(now, active, ceiling, Reason::Disk);
        }

        // 4. An addition is judged.
        if let Some(probe) = self.probe.take() {
            if active <= probe.connections {
                self.target = active.min(ceiling);
                return self.answer(Reason::NothingToJudge);
            }
            let gain = self.gain(&probe, active, epoch.rate);
            if gain >= self.tuning.required_gain {
                self.target = active.min(ceiling);
                return self.answer(Reason::Kept { gain });
            }
            self.target = probe.connections.min(ceiling);
            self.begin_hold_down(now);
            return self.answer(Reason::TakenBack { gain });
        }

        // 5. An addition is tried, if nothing speaks against it.
        let lowered = self.target > ceiling;
        self.target = self.target.min(ceiling);
        match self.held(epoch, active, ceiling) {
            Some(_) if lowered => self.answer(Reason::Ceiling),
            Some(held) => self.answer(Reason::Steady(held)),
            None => {
                self.probe = Some(Probe {
                    connections: active,
                    rate: epoch.rate,
                });
                let more = if active < 4 { active * 2 } else { active + 2 };
                self.target = more.min(ceiling);
                self.answer(Reason::Trying)
            }
        }
    }

    const fn answer(&self, reason: Reason) -> Decision {
        Decision {
            target: self.target,
            reason,
            host_ceiling: None,
        }
    }

    /// One connection fewer. An addition that was being judged has failed with that.
    fn shed(&mut self, now: Instant, active: u32, ceiling: u32, reason: Reason) -> Decision {
        self.target = active.saturating_sub(1).min(ceiling).max(1);
        if self.probe.take().is_some() {
            self.begin_hold_down(now);
        }
        self.answer(reason)
    }

    fn begin_hold_down(&mut self, now: Instant) {
        let lasts = self.next_hold_down;
        self.hold_until = Some(now + lasts);
        self.next_hold_down = (lasts * 2).min(self.tuning.longest_hold_down);
    }

    /// What an addition brought: the gain in speed as a share of the gain in connections.
    fn gain(&self, probe: &Probe, active: u32, rate: f64) -> f64 {
        // An addition is only tried at a rate above zero, and only judged with more connections.
        let more_speed = (rate - probe.rate) / probe.rate;
        let more_speed = if more_speed.abs() < self.tuning.dead_band {
            0.0
        } else {
            more_speed
        };
        let more_connections = f64::from(active - probe.connections) / f64::from(probe.connections);
        more_speed / more_connections
    }

    /// The first thing that speaks against adding a connection now.
    fn held(&self, epoch: &Epoch, active: u32, ceiling: u32) -> Option<Held> {
        let tuning = &self.tuning;
        if self.cool_until.is_some_and(|until| epoch.now < until) {
            return Some(Held::CoolDown);
        }
        if self.hold_until.is_some_and(|until| epoch.now < until) {
            return Some(Held::HoldDown);
        }
        if epoch
            .processor
            .is_some_and(|share| share > tuning.processor_ceiling)
        {
            return Some(Held::Processor);
        }
        if epoch
            .memory_available
            .is_some_and(|share| share < tuning.least_available_memory)
        {
            return Some(Held::Memory);
        }
        if epoch.disk_wait > tuning.disk_wait_that_forbids_growth {
            return Some(Held::Disk);
        }
        // A rate that is not a positive number is no rate.
        if epoch.rate.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Some(Held::NoRate);
        }
        let remaining_time = epoch.remaining as f64 / epoch.rate;
        if remaining_time <= tuning.least_remaining_time.as_secs_f64() {
            return Some(Held::NearlyDone);
        }
        if epoch.unrequested / 2 < tuning.smallest_segment {
            return Some(Held::NothingToSplit);
        }
        if active >= ceiling {
            return Some(Held::AtCeiling);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::modes::Mode;

    const MIB: f64 = 1024.0 * 1024.0;

    fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    fn tuning(mode: Mode) -> Tuning {
        Tuning::for_mode(&mode.settings())
    }

    /// A download as the controller sees it. The world says what an epoch looked like with the
    /// connections the download had; the download always has as many as the controller last
    /// asked for, as the engine would see to.
    struct Download {
        controller: Controller,
        start: Instant,
        epoch: Duration,
        /// Epochs that have ended.
        epochs: u32,
        active: u32,
    }

    impl Download {
        fn new(mode: Mode) -> Self {
            Self::with(tuning(mode), mode.settings().epoch)
        }

        fn with(tuning: Tuning, epoch: Duration) -> Self {
            let controller = Controller::new(tuning);
            Self {
                active: controller.target(),
                controller,
                start: Instant::now(),
                epoch,
                epochs: 0,
            }
        }

        /// The time since the download began, at the end of the epoch that ended last.
        fn elapsed(&self) -> Duration {
            self.epoch * self.epochs
        }

        /// Lets one epoch pass. `world` is given the moment it ends and the connections the
        /// download had, and describes it.
        fn step(&mut self, world: impl FnOnce(Instant, u32) -> Epoch) -> Decision {
            self.epochs += 1;
            let now = self.start + self.elapsed();
            let decision = self.controller.decide(&world(now, self.active));
            self.active = decision.target;
            decision
        }

        /// Lets `count` epochs pass and returns the targets.
        fn run(&mut self, count: usize, world: impl Fn(Instant, u32) -> Epoch) -> Vec<u32> {
            (0..count).map(|_| self.step(&world).target).collect()
        }
    }

    /// A world without trouble in which `rate` says how fast the download is with a number of
    /// connections, and the ceiling is the mode's.
    fn steady(ceiling: u32, rate: impl Fn(u32) -> f64) -> impl Fn(Instant, u32) -> Epoch {
        move |now, active| Epoch::untroubled(now, active, rate(active), ceiling)
    }

    // -----------------------------------------------------------------------------------------
    // The six scenarios of the design
    // -----------------------------------------------------------------------------------------

    #[test]
    fn a_server_that_limits_each_connection_is_met_with_more_of_them_up_to_the_ceiling() {
        // Every connection brings 2 MiB/s.
        let per_connection = |active: u32| f64::from(active) * 2.0 * MIB;

        let mut balanced = Download::new(Mode::Balanced);
        let targets = balanced.run(10, steady(8, per_connection));
        // Each addition is tried in one epoch and kept in the next: 1, 2, 4, then two at a time.
        assert_eq!(targets, [2, 2, 4, 4, 6, 6, 8, 8, 8, 8]);
        // Eight connections after seven epochs of three seconds.
        assert_eq!(targets.iter().position(|target| *target == 8), Some(6));
        assert_eq!(
            balanced.step(steady(8, per_connection)).reason,
            Reason::Steady(Held::AtCeiling)
        );

        let mut performance = Download::new(Mode::Performance);
        let targets = performance.run(17, steady(16, per_connection));
        assert_eq!(
            targets,
            [2, 2, 4, 4, 6, 6, 8, 8, 10, 10, 12, 12, 14, 14, 16, 16, 16]
        );

        // Economy may have two and stops there.
        let mut economy = Download::new(Mode::Economy);
        assert_eq!(economy.run(4, steady(2, per_connection)), [2, 2, 2, 2]);
        assert_eq!(economy.epoch, seconds(5));
    }

    #[test]
    fn when_the_link_is_the_slow_side_a_second_connection_is_taken_back_and_tried_rarely() {
        // 8 MiB/s, however many connections share it.
        let link = |_: u32| 8.0 * MIB;
        let mut download = Download::new(Mode::Balanced);

        let mut tried_at = Vec::new();
        let mut taken_back_at = Vec::new();
        // Half an hour.
        for _ in 0..600 {
            let decision = download.step(steady(8, link));
            // It stays at one or two.
            assert!((1..=2).contains(&decision.target), "{decision:?}");
            match decision.reason {
                Reason::Trying => tried_at.push(download.elapsed().as_secs()),
                Reason::TakenBack { gain } => {
                    assert_eq!(gain, 0.0);
                    assert_eq!(decision.target, 1);
                    taken_back_at.push(download.elapsed().as_secs());
                }
                Reason::Steady(Held::HoldDown) => assert_eq!(decision.target, 1),
                other => panic!("{other:?}"),
            }
        }
        // The first attempt comes with the first epoch. After each failure the wait is twice as
        // long: 30 s, 60 s, 120 s, 240 s, and then five minutes each time.
        assert_eq!(tried_at, [3, 36, 99, 222, 465, 768, 1071, 1374, 1677]);
        let waits: Vec<u64> = taken_back_at
            .iter()
            .zip(&tried_at[1..])
            .map(|(taken_back, tried)| tried - taken_back)
            .collect();
        assert_eq!(waits, [30, 60, 120, 240, 300, 300, 300, 300]);
    }

    #[test]
    fn a_server_that_caps_connections_is_settled_below_what_it_accepted() {
        // The server accepts three connections and turns every other away. Each brings 2 MiB/s.
        const ACCEPTED: u32 = 3;
        let world = |now: Instant, active: u32| Epoch {
            turned_away: active.saturating_sub(ACCEPTED),
            ..Epoch::untroubled(now, active, f64::from(active.min(ACCEPTED)) * 2.0 * MIB, 8)
        };
        let mut download = Download::new(Mode::Balanced);

        // 1 to 2 is kept; 2 to 4 runs into the cap.
        assert_eq!(download.run(3, world), [2, 2, 4]);
        let pushed_back = download.step(world);
        assert_eq!(pushed_back.reason, Reason::Errors);
        // Half of the four it tried, and the host is held to the three it accepted for as long as
        // the cool-down lasts.
        assert_eq!(pushed_back.target, 2);
        assert_eq!(
            pushed_back.host_ceiling,
            Some(HostCeiling {
                connections: 3,
                lasts: seconds(30)
            })
        );

        let mut pushed_back_at = vec![download.elapsed().as_secs()];
        let mut ceilings = vec![30];
        for _ in 0..400 {
            let decision = download.step(world);
            match decision.reason {
                // While the cool-down lasts the download stays at two: below what the host
                // accepted, and without asking it for more.
                Reason::Steady(Held::CoolDown) => assert_eq!(decision.target, 2),
                Reason::Trying => assert_eq!(decision.target, 4),
                Reason::Errors => {
                    assert_eq!(decision.target, 2);
                    let ceiling = decision.host_ceiling.unwrap();
                    assert_eq!(ceiling.connections, 3);
                    pushed_back_at.push(download.elapsed().as_secs());
                    ceilings.push(ceiling.lasts.as_secs());
                }
                other => panic!("{other:?}"),
            }
        }
        // The host is asked for a fourth connection again only after each cool-down, and each
        // cool-down is twice as long as the one before, up to ten minutes.
        assert_eq!(ceilings, [30, 60, 120, 240, 480, 600]);
        let between: Vec<u64> = pushed_back_at.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert_eq!(between, [33, 63, 123, 243, 483]);
    }

    #[test]
    fn under_a_speed_limit_connections_are_given_up_until_the_limiter_is_not_the_slow_side() {
        // Each connection could bring 2 MiB/s; the user allows 4 MiB/s in all. With more than
        // two connections the rest of their time is spent waiting for the limiter.
        const LIMIT: f64 = 4.0 * MIB;
        let world = |now: Instant, active: u32| {
            let could = f64::from(active) * 2.0 * MIB;
            Epoch {
                limiter_wait: (1.0 - LIMIT / could).max(0.0),
                ..Epoch::untroubled(now, active, could.min(LIMIT), 8)
            }
        };
        // The limit is set while the download has eight connections.
        let mut download = Download::with(
            Tuning {
                starting_connections: 8,
                ..tuning(Mode::Balanced)
            },
            seconds(3),
        );

        let shed: Vec<(u32, Reason)> = (0..6)
            .map(|_| {
                let decision = download.step(world);
                (decision.target, decision.reason)
            })
            .collect();
        assert_eq!(shed, [7, 6, 5, 4, 3, 2].map(|target| (target, Reason::Limiter)));

        // With two the limiter no longer holds anything back. A further connection is tried now
        // and then; it runs into the limiter, is given up, and the next attempt waits longer.
        let mut tried_at = Vec::new();
        for _ in 0..300 {
            let decision = download.step(world);
            assert!((2..=4).contains(&decision.target), "{decision:?}");
            match decision.reason {
                Reason::Trying => tried_at.push(download.elapsed().as_secs()),
                Reason::Limiter | Reason::Steady(Held::HoldDown) => {}
                other => panic!("{other:?}"),
            }
        }
        let between: Vec<u64> = tried_at.windows(2).map(|pair| pair[1] - pair[0]).collect();
        // One epoch to run into the limiter, then the hold-down: 30 s, 60 s, 120 s, ...
        assert_eq!(between, [33, 63, 123, 243, 303]);
    }

    #[test]
    fn a_rate_that_only_wavers_changes_nothing_but_once_in_each_hold_down() {
        // The rate wavers by up to 4.5 % around 8 MiB/s, whatever the connections. The numbers
        // come from a fixed sequence, so that the test is the same every time.
        let noise = |epoch: u64| {
            let mixed = epoch
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            // The top bits as a number from -1 to 1.
            ((mixed >> 33) as f64 / f64::from(u32::MAX >> 1)) - 1.0
        };
        let mut download = Download::new(Mode::Balanced);
        let start = download.start;
        let world = |now: Instant, active: u32| {
            let epoch = now.duration_since(start).as_secs() / 3;
            Epoch::untroubled(now, active, 8.0 * MIB * (1.0 + 0.045 * noise(epoch)), 8)
        };

        let mut changes = Vec::new();
        let mut last = download.controller.target();
        for _ in 0..600 {
            let decision = download.step(world);
            if let Reason::TakenBack { gain } = decision.reason {
                // Two rates within the dead band are the same rate.
                assert_eq!(gain, 0.0);
            }
            assert!(!matches!(decision.reason, Reason::Kept { .. }), "{decision:?}");
            if decision.target != last {
                changes.push((download.elapsed().as_secs(), decision.target));
                last = decision.target;
            }
        }
        // Up for one epoch and down again, and then nothing for the length of a hold-down.
        assert_eq!(
            changes,
            [
                (3, 2),
                (6, 1),
                (36, 2),
                (39, 1),
                (99, 2),
                (102, 1),
                (222, 2),
                (225, 1),
                (465, 2),
                (468, 1),
                (768, 2),
                (771, 1),
                (1071, 2),
                (1074, 1),
                (1374, 2),
                (1377, 1),
                (1677, 2),
                (1680, 1)
            ]
        );
    }

    #[test]
    fn a_small_or_nearly_finished_file_is_left_on_the_connections_it_has() {
        // Ten seconds of download left at 2 MiB/s.
        let mut nearly_done = Download::new(Mode::Balanced);
        for _ in 0..5 {
            let decision = nearly_done.step(|now, active| Epoch {
                remaining: 20 * 1024 * 1024,
                ..Epoch::untroubled(now, active, 2.0 * MIB, 8)
            });
            assert_eq!(
                (decision.target, decision.reason),
                (1, Reason::Steady(Held::NearlyDone))
            );
        }

        // A file of which less than two smallest segments have not been asked for.
        let mut small = Download::new(Mode::Balanced);
        let decision = small.step(|now, active| Epoch {
            unrequested: 4 * 1024 * 1024 - 1,
            ..Epoch::untroubled(now, active, 100.0 * 1024.0, 8)
        });
        assert_eq!(
            (decision.target, decision.reason),
            (1, Reason::Steady(Held::NothingToSplit))
        );
        // Exactly two smallest segments are enough.
        let decision = small.step(|now, active| Epoch {
            unrequested: 4 * 1024 * 1024,
            ..Epoch::untroubled(now, active, 100.0 * 1024.0, 8)
        });
        assert_eq!((decision.target, decision.reason), (2, Reason::Trying));

        // A download that grew and then nears its end keeps what it has: nothing is added and
        // nothing is given up.
        let mut grown = Download::new(Mode::Balanced);
        let per_connection = |active: u32| f64::from(active) * 2.0 * MIB;
        assert_eq!(grown.run(4, steady(8, per_connection)), [2, 2, 4, 4]);
        for _ in 0..3 {
            let decision = grown.step(|now, active| Epoch {
                remaining: 64 * 1024 * 1024,
                ..Epoch::untroubled(now, active, per_connection(active), 8)
            });
            assert_eq!(
                (decision.target, decision.reason),
                (4, Reason::Steady(Held::NearlyDone))
            );
        }
    }

    // -----------------------------------------------------------------------------------------
    // The rules one by one
    // -----------------------------------------------------------------------------------------

    #[test]
    fn a_new_controller_asks_for_the_starting_connections() {
        for mode in Mode::ALL {
            let controller = Controller::new(tuning(mode));
            assert_eq!(controller.target(), 1, "{mode}");
            assert!(!controller.is_judging());
            assert_eq!(controller.cool_down(), seconds(30));
            assert_eq!(controller.tuning().required_gain, mode.settings().required_gain);
        }
        // A setting of nothing is read as one connection.
        let none = Tuning {
            starting_connections: 0,
            ..tuning(Mode::Balanced)
        };
        assert_eq!(Controller::new(none).target(), 1);
    }

    #[test]
    fn what_an_addition_must_bring_depends_on_the_mode() {
        // A second connection makes the download half as fast again: a gain of 0.5.
        let half_more = |active: u32| if active == 1 { 10.0 * MIB } else { 15.0 * MIB };
        for (mode, kept) in [
            (Mode::Economy, false),
            (Mode::Balanced, true),
            (Mode::Performance, true),
        ] {
            let mut download = Download::new(mode);
            let ceiling = mode.settings().connections_per_download;
            assert_eq!(download.step(steady(ceiling, half_more)).reason, Reason::Trying);
            let judged = download.step(steady(ceiling, half_more));
            if kept {
                assert_eq!(
                    (judged.target, judged.reason),
                    (2, Reason::Kept { gain: 0.5 }),
                    "{mode}"
                );
            } else {
                assert_eq!(
                    (judged.target, judged.reason),
                    (1, Reason::TakenBack { gain: 0.5 }),
                    "{mode}"
                );
            }
        }

        // The gain is measured against the share of connections that was added: from four to six
        // is half as many again, so 11 % more speed is a gain of 0.22.
        let mut download = Download::with(
            Tuning {
                starting_connections: 4,
                ..tuning(Mode::Performance)
            },
            seconds(3),
        );
        let rate = |active: u32| if active == 4 { 100.0 * MIB } else { 111.0 * MIB };
        assert_eq!(download.step(steady(16, rate)).target, 6);
        let judged = download.step(steady(16, rate));
        let Reason::Kept { gain } = judged.reason else {
            panic!("{judged:?}");
        };
        assert!((gain - 0.22).abs() < 1e-9, "{gain}");
        assert_eq!(judged.target, 6);
    }

    #[test]
    fn a_change_of_less_than_a_tenth_is_no_change() {
        // From four to six with 9 % more speed would be a gain of 0.18, enough for Performance.
        // It is within the dead band, and so it is nothing.
        let mut download = Download::with(
            Tuning {
                starting_connections: 4,
                ..tuning(Mode::Performance)
            },
            seconds(3),
        );
        let rate = |active: u32| if active == 4 { 100.0 * MIB } else { 109.0 * MIB };
        assert_eq!(download.step(steady(16, rate)).target, 6);
        let judged = download.step(steady(16, rate));
        assert_eq!(
            (judged.target, judged.reason),
            (4, Reason::TakenBack { gain: 0.0 })
        );

        // A rate that fell is a loss, and the addition is taken back.
        let mut download = Download::new(Mode::Performance);
        let slower = |active: u32| if active == 1 { 10.0 * MIB } else { 7.0 * MIB };
        download.step(steady(16, slower));
        let judged = download.step(steady(16, slower));
        let Reason::TakenBack { gain } = judged.reason else {
            panic!("{judged:?}");
        };
        assert!((gain + 0.3).abs() < 1e-9, "{gain}");
        assert_eq!(judged.target, 1);
    }

    #[test]
    fn an_addition_that_never_happened_is_not_judged() {
        let rate = |_: u32| 5.0 * MIB;
        let mut download = Download::new(Mode::Balanced);
        assert_eq!(download.step(steady(8, rate)).target, 2);
        assert!(download.controller.is_judging());
        // No permit could be had: the download still has one connection.
        download.active = 1;
        let decision = download.step(steady(8, rate));
        assert_eq!((decision.target, decision.reason), (1, Reason::NothingToJudge));
        assert!(!download.controller.is_judging());
        // Nothing was held against the download for it: the next epoch tries again.
        assert_eq!(download.step(steady(8, rate)).reason, Reason::Trying);

        // Of two connections that were to be added, one came. It is judged for what it is: a
        // quarter more connections that brought a quarter more speed.
        let mut download = Download::with(
            Tuning {
                starting_connections: 4,
                ..tuning(Mode::Balanced)
            },
            seconds(3),
        );
        let per_connection = |active: u32| f64::from(active) * MIB;
        assert_eq!(download.step(steady(8, per_connection)).target, 6);
        download.active = 5;
        let judged = download.step(steady(8, per_connection));
        assert_eq!((judged.target, judged.reason), (5, Reason::Kept { gain: 1.0 }));
    }

    #[test]
    fn one_broken_connection_is_no_error_two_are_and_one_turned_away_is() {
        let rate = 4.0 * MIB;
        let four = Tuning {
            starting_connections: 4,
            ..tuning(Mode::Balanced)
        };

        let mut download = Download::with(four, seconds(3));
        let decision = download.step(|now, active| Epoch {
            failures: 1,
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!(decision.reason, Reason::Trying);

        let mut download = Download::with(four, seconds(3));
        let decision = download.step(|now, active| Epoch {
            failures: 2,
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!((decision.target, decision.reason), (2, Reason::Errors));
        assert_eq!(
            decision.host_ceiling,
            Some(HostCeiling {
                connections: 3,
                lasts: seconds(30)
            })
        );
        // The next cool-down would be twice as long.
        assert_eq!(download.controller.cool_down(), seconds(60));

        let mut download = Download::with(four, seconds(3));
        let decision = download.step(|now, active| Epoch {
            turned_away: 1,
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!((decision.target, decision.reason), (2, Reason::Errors));

        // One connection cannot be halved, and the host is held to one at least.
        let mut download = Download::new(Mode::Balanced);
        let decision = download.step(|now, active| Epoch {
            turned_away: 1,
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!(decision.target, 1);
        assert_eq!(decision.host_ceiling.unwrap().connections, 1);
    }

    #[test]
    fn errors_end_a_judgement_and_nothing_is_added_while_the_cool_down_lasts() {
        let per_connection = |active: u32| f64::from(active) * MIB;
        let mut download = Download::with(
            Tuning {
                starting_connections: 4,
                ..tuning(Mode::Balanced)
            },
            seconds(3),
        );
        assert_eq!(download.step(steady(8, per_connection)).target, 6);
        // The sixth connection is turned away.
        let decision = download.step(|now, active| Epoch {
            turned_away: 1,
            ..Epoch::untroubled(now, active, per_connection(5), 8)
        });
        assert_eq!((decision.target, decision.reason), (3, Reason::Errors));
        assert_eq!(decision.host_ceiling.unwrap().connections, 5);
        assert!(!download.controller.is_judging());

        // Nine epochs of cool-down, and then the next attempt.
        let reasons: Vec<Reason> = (0..10)
            .map(|_| download.step(steady(8, per_connection)).reason)
            .collect();
        assert_eq!(reasons[..9], [Reason::Steady(Held::CoolDown); 9]);
        assert_eq!(reasons[9], Reason::Trying);
        assert_eq!(download.controller.target(), 6);
    }

    #[test]
    fn a_disk_that_is_the_slow_side_first_forbids_more_and_then_costs_a_connection() {
        let rate = 50.0 * MIB;
        let waiting = |share: f64| {
            move |now: Instant, active: u32| Epoch {
                disk_wait: share,
                ..Epoch::untroubled(now, active, rate, 8)
            }
        };
        let four = Tuning {
            starting_connections: 4,
            ..tuning(Mode::Balanced)
        };

        // A fifth of the time is allowed.
        let mut download = Download::with(four, seconds(3));
        assert_eq!(download.step(waiting(0.20)).reason, Reason::Trying);

        // More than that: nothing is added, and nothing is given up yet.
        let mut download = Download::with(four, seconds(3));
        for _ in 0..5 {
            let decision = download.step(waiting(0.35));
            assert_eq!(
                (decision.target, decision.reason),
                (4, Reason::Steady(Held::Disk))
            );
        }

        // More than half of the time: one epoch is not enough, two are, and then one connection
        // goes with every epoch until one is left.
        let mut download = Download::with(four, seconds(3));
        let decisions: Vec<(u32, Reason)> = (0..6)
            .map(|_| {
                let decision = download.step(waiting(0.6));
                (decision.target, decision.reason)
            })
            .collect();
        assert_eq!(
            decisions,
            [
                (4, Reason::Steady(Held::Disk)),
                (3, Reason::Disk),
                (2, Reason::Disk),
                (1, Reason::Disk),
                (1, Reason::Disk),
                (1, Reason::Disk)
            ]
        );

        // An epoch in which the disk kept up starts the count again.
        let mut download = Download::with(four, seconds(3));
        download.step(waiting(0.6));
        download.step(waiting(0.3));
        assert_eq!(download.step(waiting(0.6)).reason, Reason::Steady(Held::Disk));
        assert_eq!(download.step(waiting(0.6)).reason, Reason::Disk);

        // A download on one connection whose disk is the slow side never grows.
        let mut download = Download::new(Mode::Balanced);
        assert_eq!(download.run(20, waiting(0.9)), [1; 20]);
    }

    #[test]
    fn a_busy_processor_or_a_system_short_of_memory_forbids_more() {
        let rate = 300.0 * MIB;
        let mut download = Download::new(Mode::Balanced);

        // Balanced allows half a processor.
        let decision = download.step(|now, active| Epoch {
            processor: Some(0.51),
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!(
            (decision.target, decision.reason),
            (1, Reason::Steady(Held::Processor))
        );
        // Less than a twentieth of the memory is available.
        let decision = download.step(|now, active| Epoch {
            processor: Some(0.10),
            memory_available: Some(0.04),
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!(
            (decision.target, decision.reason),
            (1, Reason::Steady(Held::Memory))
        );
        // At the thresholds themselves nothing is forbidden.
        let decision = download.step(|now, active| Epoch {
            processor: Some(0.50),
            memory_available: Some(0.05),
            ..Epoch::untroubled(now, active, rate, 8)
        });
        assert_eq!(decision.reason, Reason::Trying);

        // Performance allows a whole processor, Economy a quarter of one.
        for (mode, share, held) in [
            (Mode::Performance, 0.99, false),
            (Mode::Performance, 1.01, true),
            (Mode::Economy, 0.24, false),
            (Mode::Economy, 0.26, true),
        ] {
            let mut download = Download::new(mode);
            let decision = download.step(|now, active| Epoch {
                processor: Some(share),
                ..Epoch::untroubled(now, active, rate, 2)
            });
            let expected = if held {
                Reason::Steady(Held::Processor)
            } else {
                Reason::Trying
            };
            assert_eq!(decision.reason, expected, "{mode} at {share}");
        }

        // Spare time on the processor is never a reason: with every veto silent, what decides is
        // the gain, and a download without a rate gets nothing.
        let mut idle = Download::new(Mode::Performance);
        let decision = idle.step(|now, active| Epoch {
            processor: Some(0.0),
            memory_available: Some(0.9),
            ..Epoch::untroubled(now, active, 0.0, 16)
        });
        assert_eq!(
            (decision.target, decision.reason),
            (1, Reason::Steady(Held::NoRate))
        );
        let decision = idle.step(|now, active| Epoch::untroubled(now, active, f64::NAN, 16));
        assert_eq!(decision.reason, Reason::Steady(Held::NoRate));
    }

    #[test]
    fn a_ceiling_that_falls_takes_the_target_with_it() {
        let per_connection = |active: u32| f64::from(active) * MIB;
        let mut download = Download::with(
            Tuning {
                starting_connections: 8,
                ..tuning(Mode::Balanced)
            },
            seconds(3),
        );
        assert_eq!(
            download.step(steady(8, per_connection)).reason,
            Reason::Steady(Held::AtCeiling)
        );
        // Another download has started: this one's share of the engine's connections is four.
        let decision = download.step(steady(4, per_connection));
        assert_eq!((decision.target, decision.reason), (4, Reason::Ceiling));
        assert_eq!(
            download.step(steady(4, per_connection)).reason,
            Reason::Steady(Held::AtCeiling)
        );
        // A ceiling of nothing is read as one connection.
        let decision = download.step(steady(0, per_connection));
        assert_eq!((decision.target, decision.reason), (1, Reason::Ceiling));

        // An addition never goes beyond the ceiling: from four, two more would be six.
        let mut download = Download::with(
            Tuning {
                starting_connections: 4,
                ..tuning(Mode::Balanced)
            },
            seconds(3),
        );
        assert_eq!(download.step(steady(5, per_connection)).target, 5);
    }

    #[test]
    fn cool_downs_and_hold_downs_grow_to_their_longest_and_no_further() {
        let mut download = Download::new(Mode::Balanced);
        let mut cool_downs = Vec::new();
        for _ in 0..8 {
            let decision = download.step(|now, active| Epoch {
                turned_away: 1,
                ..Epoch::untroubled(now, active, MIB, 8)
            });
            cool_downs.push(decision.host_ceiling.unwrap().lasts.as_secs());
        }
        assert_eq!(cool_downs, [30, 60, 120, 240, 480, 600, 600, 600]);
        assert_eq!(download.controller.cool_down(), seconds(600));
    }

    // -----------------------------------------------------------------------------------------
    // Other numbers while a download is at work
    // -----------------------------------------------------------------------------------------

    #[test]
    fn an_addition_that_is_under_way_is_judged_by_the_numbers_that_are_in_force_when_it_is_judged() {
        // A second connection that brings a third more: enough in Performance, not in Economy.
        let a_third_more = |active: u32| if active == 1 { 6.0 * MIB } else { 8.0 * MIB };

        let mut kept = Download::new(Mode::Performance);
        assert_eq!(kept.step(steady(16, a_third_more)).reason, Reason::Trying);
        let decision = kept.step(steady(16, a_third_more));
        assert!(matches!(decision.reason, Reason::Kept { .. }), "{decision:?}");

        let mut taken_back = Download::new(Mode::Performance);
        assert_eq!(taken_back.step(steady(16, a_third_more)).reason, Reason::Trying);
        // The mode changes between the addition and its judgement.
        taken_back.controller.retune(tuning(Mode::Economy));
        assert!(taken_back.controller.is_judging());
        assert_eq!(taken_back.controller.target(), 2);
        let decision = taken_back.step(steady(2, a_third_more));
        assert!(
            matches!(decision.reason, Reason::TakenBack { .. }),
            "{decision:?}"
        );
        assert_eq!(decision.target, 1);
        assert_eq!(taken_back.controller.tuning().required_gain, 0.60);
    }

    #[test]
    fn what_a_controller_has_learned_stays_when_it_is_given_other_numbers() {
        let per_connection = |active: u32| f64::from(active) * 2.0 * MIB;
        let mut download = Download::new(Mode::Balanced);
        assert_eq!(download.run(4, steady(8, per_connection)), [2, 2, 4, 4]);

        // A server turns a connection away: the first cool-down, of thirty seconds.
        let decision = download.step(|now, active| Epoch {
            turned_away: 1,
            ..Epoch::untroubled(now, active, per_connection(active), 8)
        });
        assert_eq!((decision.reason, decision.target), (Reason::Errors, 2));
        assert_eq!(download.controller.cool_down(), seconds(60));

        download.controller.retune(tuning(Mode::Performance));
        // The target, the cool-down that is in force, and the length of the next one.
        assert_eq!(download.controller.target(), 2);
        assert_eq!(download.controller.cool_down(), seconds(60));
        for _ in 0..9 {
            let decision = download.step(steady(16, per_connection));
            assert_eq!(
                (decision.reason, decision.target),
                (Reason::Steady(Held::CoolDown), 2)
            );
        }
        // Thirty seconds after the error it grows again, and now up to the new ceiling.
        assert_eq!(download.step(steady(16, per_connection)).reason, Reason::Trying);
        let targets = download.run(16, steady(16, per_connection));
        assert_eq!(targets.last(), Some(&16));
    }

    #[test]
    fn the_vetoes_of_the_new_numbers_hold_from_the_next_decision() {
        let per_connection = |active: u32| f64::from(active) * 2.0 * MIB;
        // Four tenths of a processor: within what Balanced allows, beyond what Economy does.
        let busy = |now: Instant, active: u32| Epoch {
            processor: Some(0.4),
            ..Epoch::untroubled(now, active, per_connection(active), 8)
        };
        let mut download = Download::new(Mode::Balanced);
        assert_eq!(download.step(busy).reason, Reason::Trying);
        assert!(matches!(download.step(busy).reason, Reason::Kept { .. }));

        download.controller.retune(tuning(Mode::Economy));
        assert_eq!(download.step(busy).reason, Reason::Steady(Held::Processor));
        // A ceiling that has fallen below the target is followed at the same decision.
        let decision = download.step(|now, active| Epoch {
            processor: Some(0.4),
            ..Epoch::untroubled(now, active, per_connection(active), 1)
        });
        assert_eq!((decision.reason, decision.target), (Reason::Ceiling, 1));
    }

    #[test]
    fn the_lengths_of_the_next_waits_are_brought_within_the_new_numbers() {
        let mut download = Download::new(Mode::Balanced);
        // Five errors in a row: 30, 60, 120, 240 and 480 seconds, and the next would be 600.
        for _ in 0..5 {
            download.step(|now, active| Epoch {
                turned_away: 1,
                ..Epoch::untroubled(now, active, MIB, 8)
            });
        }
        assert_eq!(download.controller.cool_down(), seconds(600));

        let mut shorter = tuning(Mode::Balanced);
        shorter.longest_cool_down = seconds(100);
        download.controller.retune(shorter);
        assert_eq!(download.controller.cool_down(), seconds(100));

        let mut longer = tuning(Mode::Balanced);
        longer.first_cool_down = seconds(200);
        download.controller.retune(longer);
        assert_eq!(download.controller.cool_down(), seconds(200));
    }

    // -----------------------------------------------------------------------------------------
    // Whatever happens
    // -----------------------------------------------------------------------------------------

    /// What one epoch looked like, apart from the time and the connections.
    #[derive(Debug, Clone)]
    struct Weather {
        /// How many of the connections it was aiming at the download has, in thousandths.
        materialised: u32,
        rate: f64,
        turned_away: u32,
        failures: u32,
        limiter_wait: f64,
        disk_wait: f64,
        remaining: u64,
        unrequested: u64,
        ceiling: u32,
        processor: Option<f64>,
        memory_available: Option<f64>,
    }

    fn weather() -> impl Strategy<Value = Weather> {
        (
            // Fair most of the time, so that downloads grow to many connections and every
            // rule is reached with more than one or two of them.
            (
                prop_oneof![9 => Just(1000_u32), 1 => 0_u32..=1000],
                prop_oneof![1 => Just(0.0), 30 => 1.0e3..1.0e9_f64],
                prop_oneof![40 => Just(0_u32), 1 => 1_u32..3],
                prop_oneof![30 => Just(0_u32), 4 => Just(1_u32), 1 => 2_u32..4],
            ),
            (
                prop_oneof![30 => Just(0.0), 1 => 0.0..1.0_f64],
                prop_oneof![12 => Just(0.0), 1 => 0.0..1.0_f64, 1 => 0.5..1.0_f64],
                prop_oneof![1 => 0_u64..100_000_000, 20 => Just(u64::MAX)],
                prop_oneof![1 => 0_u64..10_000_000, 20 => Just(u64::MAX)],
                prop_oneof![1 => 0_u32..20, 4 => 8_u32..33],
            ),
            (
                prop_oneof![8 => Just(None), 1 => (0.0..2.0_f64).prop_map(Some)],
                prop_oneof![8 => Just(None), 1 => (0.0..1.0_f64).prop_map(Some)],
            ),
        )
            .prop_map(
                |(
                    (materialised, rate, turned_away, failures),
                    (limiter_wait, disk_wait, remaining, unrequested, ceiling),
                    (processor, memory_available),
                )| Weather {
                    materialised,
                    rate,
                    turned_away,
                    failures,
                    limiter_wait,
                    disk_wait,
                    remaining,
                    unrequested,
                    ceiling,
                    processor,
                    memory_available,
                },
            )
    }

    proptest! {
        /// Whatever a download goes through: the target is at least one and never above the
        /// ceiling; it rises only when an addition is tried; and an addition is tried only when
        /// nothing of what the design names speaks against it.
        #[test]
        fn the_target_rises_only_under_judgement_and_never_against_a_veto(
            mode in prop_oneof![Just(Mode::Economy), Just(Mode::Balanced), Just(Mode::Performance)],
            epochs in proptest::collection::vec(weather(), 1..200),
        ) {
            let tuning = tuning(mode);
            let mut controller = Controller::new(tuning);
            let start = Instant::now();
            let epoch_length = mode.settings().epoch;
            // Until when a cool-down or a hold-down forbids an addition, as this test reckons it.
            let mut cool_until = start;
            let mut hold_until = start;
            let mut next_hold_down = tuning.first_hold_down;
            let mut next_cool_down = tuning.first_cool_down;
            // What the download had when the addition that is being judged was tried.
            let mut base: Option<(u32, f64)> = None;
            // Epochs in a row, of those in which the disk was looked at, in which it was slow.
            let mut slow_disk = 0_u32;

            for (index, weather) in epochs.iter().enumerate() {
                let now = start + epoch_length * (index as u32 + 1);
                let before = controller.target();
                let was_judging = controller.is_judging();
                // The engine never has more connections than the controller asked for.
                let active = (u64::from(before) * u64::from(weather.materialised)).div_ceil(1000).max(1) as u32;
                let epoch = Epoch {
                    now,
                    active,
                    rate: weather.rate,
                    turned_away: weather.turned_away,
                    failures: weather.failures,
                    limiter_wait: weather.limiter_wait,
                    disk_wait: weather.disk_wait,
                    remaining: weather.remaining,
                    unrequested: weather.unrequested,
                    ceiling: weather.ceiling,
                    processor: weather.processor,
                    memory_available: weather.memory_available,
                };
                let decision = controller.decide(&epoch);
                prop_assert_eq!(decision.target, controller.target());

                let ceiling = weather.ceiling.max(1);
                let erred = weather.turned_away > 0 || weather.failures >= 2;
                let limited = weather.limiter_wait > 0.20;
                if !erred && !limited {
                    slow_disk = if weather.disk_wait > 0.50 { slow_disk + 1 } else { 0 };
                }
                // The gain an addition brought, reckoned here from what was written down when
                // it was tried.
                let gain_of = |(connections, rate): (u32, f64)| {
                    let more_speed = (weather.rate - rate) / rate;
                    let more_speed = if more_speed.abs() < 0.10 { 0.0 } else { more_speed };
                    more_speed / (f64::from(active - connections) / f64::from(connections))
                };
                prop_assert!(decision.target >= 1);
                prop_assert!(decision.target <= ceiling, "{:?} with a ceiling of {}", decision, ceiling);

                if decision.target > before {
                    prop_assert_eq!(decision.reason, Reason::Trying);
                }
                match decision.reason {
                    Reason::Trying => {
                        prop_assert!(decision.target > active);
                        let most = if active < 4 { active * 2 } else { active + 2 };
                        prop_assert!(decision.target <= most);
                        prop_assert!(controller.is_judging());
                        // Nothing spoke against it.
                        prop_assert!(now >= cool_until && now >= hold_until);
                        prop_assert!(weather.turned_away == 0 && weather.failures < 2);
                        prop_assert!(weather.limiter_wait <= 0.20 && weather.disk_wait <= 0.20);
                        prop_assert!(weather.processor.is_none_or(|share| share <= tuning.processor_ceiling));
                        prop_assert!(weather.memory_available.is_none_or(|share| share >= 0.05));
                        prop_assert!(weather.rate > 0.0);
                        prop_assert!(weather.remaining as f64 / weather.rate > 15.0);
                        prop_assert!(weather.unrequested >= 4 * 1024 * 1024);
                        prop_assert!(active < ceiling);
                        prop_assert!(!erred && !limited && slow_disk < 2);
                        base = Some((active, weather.rate));
                    }
                    Reason::Errors => {
                        prop_assert!(erred);
                        let held = decision.host_ceiling.unwrap();
                        prop_assert_eq!(held.connections, active.saturating_sub(1).max(1));
                        prop_assert_eq!(held.lasts, next_cool_down);
                        prop_assert_eq!(decision.target, (active / 2).min(ceiling).max(1));
                        cool_until = now + held.lasts;
                        next_cool_down = (next_cool_down * 2).min(tuning.longest_cool_down);
                        prop_assert!(!controller.is_judging());
                    }
                    Reason::TakenBack { gain } => {
                        prop_assert!(was_judging && !erred && !limited && slow_disk < 2);
                        let (connections, _) = base.unwrap();
                        prop_assert!((gain - gain_of(base.unwrap())).abs() < 1e-9);
                        prop_assert!(gain < tuning.required_gain);
                        prop_assert_eq!(decision.target, connections.min(ceiling));
                        hold_until = now + next_hold_down;
                        next_hold_down = (next_hold_down * 2).min(tuning.longest_hold_down);
                    }
                    Reason::Limiter | Reason::Disk => {
                        prop_assert!(!erred);
                        if decision.reason == Reason::Limiter {
                            prop_assert!(limited);
                        } else {
                            // The disk was the slow side in this epoch and in the one before.
                            prop_assert!(!limited && slow_disk >= 2);
                        }
                        prop_assert_eq!(decision.target, active.saturating_sub(1).min(ceiling).max(1));
                        if was_judging {
                            hold_until = now + next_hold_down;
                            next_hold_down = (next_hold_down * 2).min(tuning.longest_hold_down);
                        }
                        prop_assert!(!controller.is_judging());
                    }
                    Reason::Kept { gain } => {
                        prop_assert!(was_judging && !erred && !limited && slow_disk < 2);
                        prop_assert!((gain - gain_of(base.unwrap())).abs() < 1e-9);
                        prop_assert!(gain >= tuning.required_gain);
                        prop_assert_eq!(decision.target, active.min(ceiling));
                    }
                    Reason::NothingToJudge => {
                        prop_assert!(was_judging && !erred && !limited && slow_disk < 2);
                        prop_assert!(active <= base.unwrap().0);
                        prop_assert_eq!(decision.target, active.min(ceiling));
                    }
                    Reason::Steady(_) | Reason::Ceiling => {
                        prop_assert!(!was_judging && !erred && !limited && slow_disk < 2);
                        prop_assert_eq!(decision.target, before.min(ceiling));
                        prop_assert_eq!(decision.reason == Reason::Ceiling, before > ceiling);
                    }
                }
                if !controller.is_judging() {
                    base = None;
                }
                if decision.reason != Reason::Errors {
                    prop_assert_eq!(decision.host_ceiling, None);
                }
            }
        }
    }
}
