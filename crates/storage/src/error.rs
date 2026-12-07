#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error(
        "the database was written by a newer version of the application (schema {found}; this build supports up to {supported})"
    )]
    SchemaTooNew { found: u32, supported: u32 },

    #[error("the database did not switch to write-ahead logging (journal mode is {0})")]
    JournalMode(String),

    #[error("the database is closed")]
    Closed,

    #[error("could not start a database thread: {0}")]
    Thread(#[from] std::io::Error),

    #[error("could not encode a value for storage: {0}")]
    Encode(#[from] serde_json::Error),

    #[error("`{column}` takes at most {limit} bytes; the value has {length}")]
    TooLong {
        column: &'static str,
        limit: usize,
        length: usize,
    },

    #[error("`{column}` cannot hold the number {value}")]
    OutOfRange { column: &'static str, value: u64 },

    #[error("`{column}` holds `{value}`, which this build does not understand")]
    Unreadable { column: &'static str, value: String },

    #[error("the damaged database could not be moved aside: {0}")]
    MoveAside(#[source] std::io::Error),

    /// The folder of the snapshots could not be read or made, or a snapshot that SQLite had
    /// written could not be handed to the disk or given its name. The database is as it was.
    #[error("the snapshot of the database could not be made: {0}")]
    Snapshot(#[source] std::io::Error),

    #[error("a window of a list holds at most {limit} rows; {length} were asked for")]
    WindowTooLong { limit: u32, length: u32 },

    #[error("a list is searched for a text of at most {limit} bytes; the text has {length}")]
    SearchTextTooLong { limit: usize, length: usize },

    /// A secret was to be sealed or opened, and the database has not been given a key. Nothing
    /// was written: a secret is stored sealed or not at all.
    #[error("the database has no key to seal a secret with")]
    NoKey,

    /// The cipher or the system's generator of random numbers failed. The text names what was
    /// being done, and nothing of a secret or of a key.
    #[error("a secret could not be sealed: {0}")]
    Sealing(&'static str),
}
