//! What a request is held to before anything is done with it.
//!
//! The types say which fields a request has and which words they take. Here are the limits the
//! types cannot express: how many of something one request may name, how long a text may be, and
//! how large a number. A request beyond one of them is refused as a `bad_request` that names the
//! field and the limit and repeats nothing of what was sent.
//!
//! The lengths of the texts are those of the record a download is written to (docs/database.md,
//! section 3.1), so that no text reaches the engine that its record could not take. One text is
//! not held to a length here: an address. The engine reads it by its own rules and refuses it as
//! `url_invalid`, one address at a time, so that one address that is too long does not refuse
//! the batch it came in (docs/security.md, section 3).

use crate::{ErrorBody, MAX_SAFE_INTEGER};

/// The most rows one window of a list holds (docs/phase-5a-plan.md, section 4.4).
pub const LIST_WINDOW: u32 = 500;

/// The longest text a list is searched for, in bytes.
pub const LIST_TEXT_BYTES: usize = 1024;

/// The most downloads one request names, and the most addresses one batch holds.
pub const MANY: usize = 1_000;

/// The most entries of its history a download is asked for at once.
pub const HISTORY_ENTRIES: u32 = 200;

/// How many entries of its history a download gives when the request does not say.
pub const HISTORY_ENTRIES_DEFAULT: u32 = 20;

/// The longest text of a checksum file, in bytes (docs/phase-5a-plan.md, section 2.7, item 12).
pub const CHECKSUM_TEXT_BYTES: usize = 64 * 1024;

/// The longest file name, in bytes.
pub const FILE_NAME_BYTES: usize = 255;

/// The longest folder, in bytes.
pub const FOLDER_BYTES: usize = 32 * 1024;

/// The longest referrer, in bytes.
pub const REFERRER_BYTES: usize = 16 * 1024;

/// The longest digest as it is written, in bytes.
pub const DIGEST_BYTES: usize = 1024;

/// The longest user name and the longest password, in bytes.
pub const CREDENTIAL_BYTES: usize = 4 * 1024;

/// The most downloads at work at once that the settings can ask for: what the mode that allows
/// the most allows (docs/download-engine.md, section 16). A setting lowers a ceiling of the
/// mode, and raises none.
pub const ACTIVE_DOWNLOADS: u32 = 5;

/// The most connections of one download that the settings can ask for: what the mode that
/// allows the most allows.
pub const CONNECTIONS_PER_DOWNLOAD: u32 = 16;

/// The longest address of a proxy, in bytes: what the engine reads of one.
pub const PROXY_ADDRESS_BYTES: usize = 2048;

/// The longest list of the hosts that are reached without the proxy, in bytes: what the engine
/// reads of one.
pub const PROXY_EXCEPTIONS_BYTES: usize = 16 * 1024;

/// The longest the history of the downloads is kept, in days: ten years.
pub const HISTORY_DAYS: u32 = 3_650;

/// The most entries of the history of the downloads that are kept.
pub const HISTORY_KEPT: u32 = 1_000_000;

/// The most columns the settings of the interface remember (docs/phase-5b-plan.md, section
/// 4.9): more than the list has, so that a column can be added without a limit being moved.
pub const INTERFACE_COLUMNS: usize = 16;

/// The narrowest a column is remembered as, in the pixels the interface measures in.
pub const COLUMN_WIDTH_LEAST: u32 = 40;

/// The widest a column is remembered as.
pub const COLUMN_WIDTH_MOST: u32 = 2_000;

/// A number on the wire is exact as a JavaScript number (docs/api.md, section 1.3).
pub(crate) fn whole(field: &str, value: u64) -> Result<(), ErrorBody> {
    if value > MAX_SAFE_INTEGER {
        return Err(ErrorBody::bad_request(format!(
            "{field} must not exceed 2^53 - 1"
        )));
    }
    Ok(())
}

/// The number of a download.
pub(crate) fn id(value: u64) -> Result<(), ErrorBody> {
    whole("id", value)
}

/// A text of at most `limit` bytes. It may be empty.
pub(crate) fn text_within(field: &str, value: &str, limit: usize) -> Result<(), ErrorBody> {
    if value.len() > limit {
        return Err(ErrorBody::bad_request(format!(
            "{field} must not be longer than {limit} bytes"
        )));
    }
    Ok(())
}

/// A text that says something: at least one byte and at most `limit`.
pub(crate) fn text(field: &str, value: &str, limit: usize) -> Result<(), ErrorBody> {
    if value.is_empty() {
        return Err(ErrorBody::bad_request(format!(
            "{field} must not be empty; leave it out instead"
        )));
    }
    text_within(field, value, limit)
}

/// A text that may be left out, and says something where it is there.
pub(crate) fn optional_text(field: &str, value: Option<&str>, limit: usize) -> Result<(), ErrorBody> {
    value.map_or(Ok(()), |value| text(field, value, limit))
}

/// A number between 1 and `most`, where one is given.
pub(crate) fn between_one_and(field: &str, value: Option<u32>, most: u32) -> Result<(), ErrorBody> {
    match value {
        Some(value) if value == 0 || value > most => Err(ErrorBody::bad_request(format!(
            "{field} must be between 1 and {most}"
        ))),
        _ => Ok(()),
    }
}

/// Between one and [`MANY`] of something, each a number that is exact on the wire.
pub(crate) fn many_ids(field: &str, values: &[u64]) -> Result<(), ErrorBody> {
    many(field, values.len())?;
    values.iter().try_for_each(|value| whole(field, *value))
}

/// Between one and [`MANY`] of something.
pub(crate) fn many(field: &str, count: usize) -> Result<(), ErrorBody> {
    if count == 0 || count > MANY {
        return Err(ErrorBody::bad_request(format!(
            "{field} must name between 1 and {MANY}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;

    #[test]
    fn a_number_is_taken_up_to_the_largest_that_is_exact() {
        assert!(whole("size_cap", 0).is_ok());
        assert!(whole("size_cap", MAX_SAFE_INTEGER).is_ok());
        let refused = whole("size_cap", MAX_SAFE_INTEGER + 1).unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest);
        assert_eq!(refused.message, "size_cap must not exceed 2^53 - 1");
        assert_eq!(id(u64::MAX).unwrap_err().message, "id must not exceed 2^53 - 1");
    }

    #[test]
    fn a_text_is_measured_in_bytes_and_never_repeated() {
        // Three bytes for each of these characters: 85 of them are 255 bytes, 86 are 258.
        let fits = "\u{20ac}".repeat(85);
        let too_long = "\u{20ac}".repeat(86);
        assert!(text("file_name", &fits, FILE_NAME_BYTES).is_ok());
        let refused = text("file_name", &too_long, FILE_NAME_BYTES).unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest);
        assert_eq!(refused.message, "file_name must not be longer than 255 bytes");

        let empty = text("folder", "", FOLDER_BYTES).unwrap_err();
        assert_eq!(empty.message, "folder must not be empty; leave it out instead");
        assert!(text_within("text", "", LIST_TEXT_BYTES).is_ok());
        assert!(optional_text("folder", None, FOLDER_BYTES).is_ok());
        assert!(optional_text("folder", Some(""), FOLDER_BYTES).is_err());
    }

    #[test]
    fn many_is_at_least_one_and_at_most_a_thousand() {
        assert!(many("ids", 1).is_ok());
        assert!(many("ids", MANY).is_ok());
        for count in [0, MANY + 1] {
            let refused = many("ids", count).unwrap_err();
            assert_eq!(refused.code, ErrorCode::BadRequest);
            assert_eq!(refused.message, "ids must name between 1 and 1000");
        }
        assert!(many_ids("ids", &[1, MAX_SAFE_INTEGER]).is_ok());
        assert!(many_ids("ids", &[1, MAX_SAFE_INTEGER + 1]).is_err());
        assert!(many_ids("ids", &[]).is_err());
    }
}
