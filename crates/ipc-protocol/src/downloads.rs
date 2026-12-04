//! The vocabulary of a download: its state, what it is waiting for, and how far it can be trusted.
//!
//! The names are the ones `docs/download-engine.md` and `docs/database.md` use, and they are what
//! is stored and sent. Phase 4A defines the types because the engine needs them; the methods and
//! events that carry them arrive with Phase 5A (docs/roadmap.md, D31).

use serde::{Deserialize, Serialize};

/// Declares an enumeration of plain names, with its wire names in one place: the serde attributes
/// and `as_str` are generated from the same list.
macro_rules! vocabulary {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident => $text:literal, )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
        pub enum $name {
            $( $(#[$variant_meta])* #[serde(rename = $text)] $variant, )+
        }

        impl $name {
            /// Every value, in the order of the enumeration.
            pub const ALL: &'static [Self] = &[ $( Self::$variant, )+ ];

            /// The value as it is stored and sent.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $text, )+
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

vocabulary! {
    /// Where a download is in its life (`docs/download-engine.md`, section 3).
    pub enum DownloadState {
        /// Waiting for a download slot.
        Queued => "queued",
        /// The first request is out and no valid response has arrived yet.
        Connecting => "connecting",
        /// Bytes are arriving.
        Downloading => "downloading",
        /// A transient failure; an automatic retry is scheduled.
        WaitingRetry => "waiting_retry",
        /// Blocked on a decision by the user.
        NeedsAttention => "needs_attention",
        /// Halted by the user; partial data kept.
        Paused => "paused",
        /// Halted by the user and excluded from automatic starts; partial data kept.
        Stopped => "stopped",
        /// The final integrity check is running.
        Verifying => "verifying",
        /// Media merge or a conversion the user asked for.
        Processing => "processing",
        Completed => "completed",
        Failed => "failed",
    }
}

impl DownloadState {
    /// Whether nothing more happens to the download until the user acts.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::NeedsAttention | Self::Paused | Self::Stopped | Self::Completed | Self::Failed
        )
    }
}

vocabulary! {
    /// The decision a download in `needs_attention` is waiting for.
    pub enum AttentionKind {
        /// The address stopped working; the user can supply a new one and keep the partial data.
        UrlExpired => "url_expired",
        /// The server or a proxy asks for credentials.
        Credentials => "credentials",
        /// A file of that name exists at the destination.
        FileExists => "file_exists",
        /// The destination volume is full.
        DiskFull => "disk_full",
        /// The file on the server changed, and the user asked to be consulted first.
        SourceChanged => "source_changed",
        /// The address leads to a private network and was not typed by the user.
        PrivateTarget => "private_target",
        /// The system's proxy setting cannot be followed: it names a proxy script, which the
        /// engine does not run, or it is in a form the engine does not read. The user names a
        /// proxy, or chooses a direct connection.
        ProxySetting => "proxy_setting",
    }
}

vocabulary! {
    /// What the server has shown about byte ranges. Only a correct answer to a range request counts.
    pub enum RangeSupport {
        Unknown => "unknown",
        Yes => "yes",
        No => "no",
    }
}

vocabulary! {
    /// How firmly the file on the server can be recognised as the same one later.
    pub enum IdentityStrength {
        /// A strong entity tag.
        Strong => "strong",
        /// A weak entity tag, or a modification date only.
        Weak => "weak",
        /// The size at most.
        None => "none",
    }
}

vocabulary! {
    /// What to do when a file of the same name exists at the destination.
    pub enum ConflictPolicy {
        /// Stop and ask.
        Ask => "ask",
        /// Choose a free name by adding a number.
        Rename => "rename",
        /// Replace the existing file.
        Overwrite => "overwrite",
        /// Leave the existing file and do not download.
        Skip => "skip",
    }
}

vocabulary! {
    /// The integrity a completed download actually reached (`docs/download-engine.md`, section 11).
    pub enum IntegrityLevel {
        /// Not finished, so nothing can be said yet.
        Pending => "pending",
        /// The digest of the whole file equals a reference digest.
        HashVerified => "hash_verified",
        /// Every byte was written once and the count equals the length the server declared.
        SizeVerified => "size_verified",
        /// The server declared no length; only a clean end of the stream was seen.
        Unverified => "unverified",
        /// A check failed. The file stays a partial file.
        Mismatch => "mismatch",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_states_are_the_ones_that_wait_for_the_user() {
        let terminal: Vec<&str> = DownloadState::ALL
            .iter()
            .filter(|state| state.is_terminal())
            .map(|state| state.as_str())
            .collect();
        assert_eq!(
            terminal,
            ["needs_attention", "paused", "stopped", "completed", "failed"]
        );
    }

    #[test]
    fn values_print_as_their_wire_names() {
        assert_eq!(DownloadState::WaitingRetry.to_string(), "waiting_retry");
        assert_eq!(IntegrityLevel::HashVerified.to_string(), "hash_verified");
        assert_eq!(IdentityStrength::None.to_string(), "none");
    }
}
