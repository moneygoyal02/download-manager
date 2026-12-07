//! The vocabulary of a download: its state, what it is waiting for, how far it can be trusted, and
//! the other words a request or an answer about a download is made of.
//!
//! The names are the ones `docs/download-engine.md` and `docs/database.md` use, and they are what
//! is stored and sent: a word that is both is defined here, once. Phase 4A defined the first of
//! them because the engine needed them; the methods and events that carry them are those of
//! Phase 5A (`records.rs`, `adding.rs`, `commands.rs`, `events.rs`; docs/roadmap.md, D31).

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

// The words of the settings are declared the same way (`settings.rs`).
pub(crate) use vocabulary;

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
        /// What the download holds cannot be continued: its partial file is gone, or the
        /// server's answers cannot be taken while part of the file is on the disk. The answer is
        /// to start over.
        CannotContinue => "cannot_continue",
        /// The finished file does not have the digest it should have. It stays a partial file
        /// until the user says whether to download it again or to keep it all the same.
        DigestMismatch => "digest_mismatch",
    }
}

vocabulary! {
    /// What a download that waits for the user can be answered with (`downloads.resolve`).
    pub enum AnswerKind {
        /// Ask again, with what the download holds.
        TryAgain => "try_again",
        /// A user and a password for the server.
        Credentials => "credentials",
        /// Give the file a free name by adding a number.
        Rename => "rename",
        /// Replace the file that is there.
        Overwrite => "overwrite",
        /// Leave the file that is there, and do not download.
        Skip => "skip",
        /// Give up what was fetched and begin with the first byte.
        StartOver => "start_over",
        /// Let this one download reach the local network.
        AllowPrivate => "allow_private",
        /// Keep the file although its digest is not the one it should have.
        KeepAnyway => "keep_anyway",
    }
}

impl AttentionKind {
    /// What `downloads.resolve` can answer a download that waits under this kind
    /// (docs/phase-5a-plan.md, section 4.5). Every other answer is refused. Removing the download
    /// is always possible, and so is a new address for it (`downloads.refresh_url`), which is
    /// what a download whose address has expired is usually given.
    pub const fn answers(self) -> &'static [AnswerKind] {
        match self {
            Self::UrlExpired | Self::DiskFull | Self::ProxySetting => &[AnswerKind::TryAgain],
            Self::Credentials => &[AnswerKind::Credentials],
            Self::FileExists => &[AnswerKind::Rename, AnswerKind::Overwrite, AnswerKind::Skip],
            Self::SourceChanged | Self::CannotContinue => &[AnswerKind::StartOver],
            Self::PrivateTarget => &[AnswerKind::AllowPrivate],
            Self::DigestMismatch => &[AnswerKind::StartOver, AnswerKind::KeepAnyway],
        }
    }

    /// Whether `answer` is one a download that waits under this kind can be given.
    pub fn takes(self, answer: AnswerKind) -> bool {
        self.answers().contains(&answer)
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

vocabulary! {
    /// Where the digest came from that the finished file must have (docs/database.md,
    /// section 3.4).
    pub enum DigestOrigin {
        /// The user gave it.
        User => "user",
        /// A server stated it with the file.
        Server => "server",
        /// It was found in the text of a checksum file the user supplied.
        ChecksumText => "checksum_text",
    }
}

vocabulary! {
    /// What an entry of a download's history says happened. The table `events` lists the same
    /// words (docs/database.md, section 3.4).
    pub enum HistoryKind {
        /// The download was put on record.
        Added => "added",
        /// Its state changed.
        State => "state",
        /// It was taken up again with what it held.
        TakenUp => "taken_up",
        /// Its file was begun again from the first byte.
        StartedOver => "started_over",
        /// The user answered what it was waiting for.
        Answered => "answered",
        /// It was given a new address.
        NewAddress => "new_address",
        /// Its finished file was checked.
        Verified => "verified",
    }
}

vocabulary! {
    /// Which of the downloads that wait for a place is given the next one. Among downloads of
    /// one priority the one that asked first goes first (docs/roadmap.md, D51).
    #[derive(Default)]
    pub enum Priority {
        Low => "low",
        #[default]
        Normal => "normal",
        High => "high",
    }
}

vocabulary! {
    /// What `downloads.update` can take away from a download, so that it has none of its own.
    pub enum UpdateClear {
        /// Its own number of connections: it may have as many as the mode allows.
        MaxConnections => "max_connections",
        /// The digest the finished file must have.
        Digest => "digest",
        /// The name the user gave the file: the server's proposal, or the address, decides.
        FileName => "file_name",
    }
}

vocabulary! {
    /// What a list of downloads is sorted by. Downloads that are alike in it follow each other
    /// in the order of their numbers.
    #[derive(Default)]
    pub enum ListSort {
        /// When the download was added.
        #[default]
        Added => "added",
        /// The name of the file, a letter in either case being the same letter.
        Name => "name",
        /// The size of the file. A size that is not known comes before every size that is.
        Size => "size",
        /// The state, by its word in the order of the alphabet.
        State => "state",
        /// When the download was completed. One that is not complete comes before every one
        /// that is.
        Completed => "completed",
    }
}

vocabulary! {
    /// The direction of a list.
    #[derive(Default)]
    pub enum ListOrder {
        #[default]
        Ascending => "ascending",
        Descending => "descending",
    }
}

vocabulary! {
    /// How much of the machine the engine may use (docs/download-engine.md, section 16). A mode
    /// is a set of ceilings and budgets: it changes how many downloads and connections there
    /// are and how much memory is used, never how a download is carried out.
    #[derive(Default)]
    pub enum ResourceMode {
        /// As little as a download can do with.
        Economy => "economy",
        /// Connections where they pay.
        #[default]
        Balanced => "balanced",
        /// More connections for smaller gains, within ceilings that still hold.
        Performance => "performance",
    }
}

vocabulary! {
    /// How the engine is told to end (`engine.shutdown`).
    pub enum ShutdownMode {
        /// Now: every download at work is ended in order and queued again for the next start.
        PauseAll => "pause_all",
        /// Once no download is at work or waiting for a place.
        WhenIdle => "when_idle",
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

    #[test]
    fn every_kind_of_wait_has_its_answers_and_every_answer_its_kind() {
        // The table of docs/phase-5a-plan.md, section 4.5, word for word.
        let table: Vec<(&str, Vec<&str>)> = AttentionKind::ALL
            .iter()
            .map(|kind| {
                (
                    kind.as_str(),
                    kind.answers().iter().map(|answer| answer.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            table,
            [
                ("url_expired", vec!["try_again"]),
                ("credentials", vec!["credentials"]),
                ("file_exists", vec!["rename", "overwrite", "skip"]),
                ("disk_full", vec!["try_again"]),
                ("source_changed", vec!["start_over"]),
                ("private_target", vec!["allow_private"]),
                ("proxy_setting", vec!["try_again"]),
                ("cannot_continue", vec!["start_over"]),
                ("digest_mismatch", vec!["start_over", "keep_anyway"]),
            ]
        );

        for kind in AttentionKind::ALL {
            assert!(!kind.answers().is_empty(), "{kind} can be answered");
            for answer in AnswerKind::ALL {
                assert_eq!(
                    kind.takes(*answer),
                    kind.answers().contains(answer),
                    "{kind}, {answer}"
                );
            }
        }
        // No answer is in the vocabulary that no kind of wait takes.
        for answer in AnswerKind::ALL {
            assert!(
                AttentionKind::ALL.iter().any(|kind| kind.takes(*answer)),
                "{answer} answers nothing"
            );
        }
    }

    #[test]
    fn what_is_left_out_of_a_request_has_a_value() {
        assert_eq!(Priority::default(), Priority::Normal);
        assert_eq!(ListSort::default(), ListSort::Added);
        assert_eq!(ListOrder::default(), ListOrder::Ascending);
        assert_eq!(ResourceMode::default(), ResourceMode::Balanced);
    }
}
