//! The three resource modes (docs/download-engine.md, section 16).
//!
//! A mode is a set of ceilings and budgets, and nothing else: it changes how many connections and
//! how much memory the engine may use, never how a download is carried out. The numbers are the
//! approved initial values; Phase 10 replaces them with measured ones.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// How much of the machine the engine may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// As little as a download can do with.
    Economy,
    /// Connections where they pay.
    #[default]
    Balanced,
    /// More connections for smaller gains, within ceilings that still hold.
    Performance,
}

/// What a mode sets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeSettings {
    /// How many downloads may be at work at once. The engine itself holds nobody to this number:
    /// whoever runs it gives the places. The download service does since Phase 5A, by priority
    /// and then in the order of asking (docs/roadmap.md, D51); the queues of Phase 6 take the
    /// rule over.
    pub active_downloads: u32,
    /// The most connections one download may have.
    pub connections_per_download: u32,
    /// The most connections to one host: one scheme, name and port.
    pub connections_per_host: u32,
    /// The most connections of the engine, over all downloads.
    pub connections_in_all: u32,
    /// How many connections a download begins with.
    pub starting_connections: u32,
    /// What an added connection must bring to be kept: the gain in speed, as a share of the gain
    /// in connections. At 0.35, doubling the connections must make the download at least 35 %
    /// faster.
    pub required_gain: f64,
    /// How often the controller decides.
    pub epoch: Duration,
    /// The memory of the engine's buffer pool: all the memory the engine uses for file content.
    pub pool_bytes: usize,
    /// The size of one buffer of the pool, and of one write to the disk.
    pub block_bytes: usize,
    /// Progress is published at most this often.
    pub progress_interval: Duration,
    /// How often the engine puts the files of its downloads on the disk and records how far they
    /// have come. What a stop without warning costs is what arrives in one such interval.
    pub checkpoint_interval: Duration,
    /// The share of one logical processor the engine's process may use before the controller stops
    /// adding connections. The design names this ceiling without a number; these are the initial
    /// values of Phase 4B, chosen from the cost measured in Phase 4A (about one second of
    /// processor time for a gibibyte, one and a half over TLS).
    pub processor_ceiling: f64,
}

impl ModeSettings {
    /// How many buffers the pool has.
    pub const fn pool_blocks(&self) -> usize {
        self.pool_bytes / self.block_bytes
    }
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Economy, Self::Balanced, Self::Performance];

    /// The table of section 16, as far as Phases 4B and 4C enforce it.
    pub const fn settings(self) -> ModeSettings {
        match self {
            Self::Economy => ModeSettings {
                active_downloads: 1,
                connections_per_download: 2,
                connections_per_host: 2,
                connections_in_all: 4,
                starting_connections: 1,
                required_gain: 0.60,
                epoch: Duration::from_secs(5),
                pool_bytes: 4 * MIB,
                block_bytes: 256 * KIB,
                progress_interval: Duration::from_millis(500),
                checkpoint_interval: Duration::from_secs(30),
                processor_ceiling: 0.25,
            },
            Self::Balanced => ModeSettings {
                active_downloads: 3,
                connections_per_download: 8,
                connections_per_host: 8,
                connections_in_all: 16,
                starting_connections: 1,
                required_gain: 0.35,
                epoch: Duration::from_secs(3),
                pool_bytes: 16 * MIB,
                block_bytes: MIB,
                progress_interval: Duration::from_millis(250),
                checkpoint_interval: Duration::from_secs(10),
                processor_ceiling: 0.50,
            },
            Self::Performance => ModeSettings {
                active_downloads: 5,
                connections_per_download: 16,
                connections_per_host: 16,
                connections_in_all: 32,
                starting_connections: 1,
                required_gain: 0.15,
                epoch: Duration::from_secs(3),
                pool_bytes: 48 * MIB,
                block_bytes: MIB,
                progress_interval: Duration::from_millis(250),
                checkpoint_interval: Duration::from_secs(10),
                processor_ceiling: 1.00,
            },
        }
    }

    /// The name of the mode as it is written in settings and on a command line.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Economy => "economy",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A name that is not the name of a mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMode(pub String);

impl fmt::Display for UnknownMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "`{}` is not a mode: economy, balanced or performance",
            self.0
        )
    }
}

impl std::error::Error for UnknownMode {}

impl FromStr for Mode {
    type Err = UnknownMode;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.name().eq_ignore_ascii_case(name))
            .ok_or_else(|| UnknownMode(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modes_are_the_table_of_the_design() {
        let economy = Mode::Economy.settings();
        let balanced = Mode::Balanced.settings();
        let performance = Mode::Performance.settings();

        // Connections for one download; to one host; for the engine.
        let connections = |settings: ModeSettings| {
            (
                settings.connections_per_download,
                settings.connections_per_host,
                settings.connections_in_all,
            )
        };
        assert_eq!(connections(economy), (2, 2, 4));
        assert_eq!(connections(balanced), (8, 8, 16));
        assert_eq!(connections(performance), (16, 16, 32));
        for mode in Mode::ALL {
            assert_eq!(mode.settings().starting_connections, 1, "{mode}");
        }

        assert_eq!(
            [
                economy.required_gain,
                balanced.required_gain,
                performance.required_gain
            ],
            [0.60, 0.35, 0.15]
        );
        assert_eq!(
            [economy.epoch, balanced.epoch, performance.epoch],
            [5, 3, 3].map(Duration::from_secs)
        );

        // The pool of the engine and its buffers.
        assert_eq!((economy.pool_bytes, economy.block_bytes), (4 * MIB, 256 * KIB));
        assert_eq!((balanced.pool_bytes, balanced.block_bytes), (16 * MIB, MIB));
        assert_eq!((performance.pool_bytes, performance.block_bytes), (48 * MIB, MIB));
        assert_eq!(
            [
                economy.pool_blocks(),
                balanced.pool_blocks(),
                performance.pool_blocks()
            ],
            [16, 16, 48]
        );

        // Two progress events a second in Economy, four in the others.
        assert_eq!(
            [
                economy.progress_interval,
                balanced.progress_interval,
                performance.progress_interval
            ],
            [500, 250, 250].map(Duration::from_millis)
        );
        assert_eq!(
            [
                economy.active_downloads,
                balanced.active_downloads,
                performance.active_downloads
            ],
            [1, 3, 5]
        );
    }

    #[test]
    fn a_checkpoint_every_ten_seconds_and_every_thirty_in_economy() {
        assert_eq!(
            Mode::ALL.map(|mode| mode.settings().checkpoint_interval),
            [30, 10, 10].map(Duration::from_secs)
        );
    }

    #[test]
    fn a_mode_never_asks_for_more_than_the_next_one() {
        for pair in Mode::ALL.windows(2) {
            let (less, more) = (pair[0].settings(), pair[1].settings());
            assert!(less.connections_per_download <= more.connections_per_download);
            assert!(less.connections_per_host <= more.connections_per_host);
            assert!(less.connections_in_all <= more.connections_in_all);
            assert!(less.pool_bytes <= more.pool_bytes);
            assert!(less.active_downloads <= more.active_downloads);
            assert!(less.processor_ceiling <= more.processor_ceiling);
            // The thriftier mode asks more of every added connection.
            assert!(less.required_gain >= more.required_gain);
        }
        for mode in Mode::ALL {
            let settings = mode.settings();
            // One download may not have more connections than a host or the engine allows, and the
            // pool holds two buffers for every download the mode admits.
            assert!(settings.connections_per_download <= settings.connections_per_host);
            assert!(settings.connections_per_host <= settings.connections_in_all);
            assert!(settings.pool_blocks() >= 2 * settings.active_downloads as usize);
            assert_eq!(settings.pool_bytes % settings.block_bytes, 0);
        }
    }

    #[test]
    fn balanced_is_the_default_and_modes_have_names() {
        assert_eq!(Mode::default(), Mode::Balanced);
        for mode in Mode::ALL {
            assert_eq!(mode.name().parse::<Mode>(), Ok(mode));
            assert_eq!(mode.to_string(), mode.name());
        }
        assert_eq!("Performance".parse::<Mode>(), Ok(Mode::Performance));
        let unknown = "turbo".parse::<Mode>().unwrap_err();
        assert_eq!(unknown, UnknownMode("turbo".to_owned()));
        assert!(unknown.to_string().contains("economy, balanced or performance"));
    }
}
