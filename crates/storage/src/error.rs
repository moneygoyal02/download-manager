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
}
