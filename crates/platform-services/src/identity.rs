/// The application identifier, used as a folder name on every platform.
///
/// It is always passed in by the program that hosts the engine and never written into this crate, so
/// that the placeholder used during development can be replaced in one place when branding is
/// confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppIdentity {
    identifier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("the application identifier is empty")]
    Empty,
    #[error("the application identifier is longer than {max} characters")]
    TooLong { max: usize },
    #[error("the application identifier contains {0:?}; only letters, digits, '.' and '-' are allowed")]
    InvalidCharacter(char),
    #[error("the application identifier must not start or end with '.' or contain '..'")]
    MisplacedDot,
    #[error("the application identifier starts with {0:?}, which Windows reserves as a device name")]
    ReservedName(String),
}

/// Names Windows treats as devices, with or without an extension.
const RESERVED_DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

impl AppIdentity {
    pub const MAX_LENGTH: usize = 128;

    /// Accepts an identifier that is safe as a single folder name on Windows, macOS and Linux.
    ///
    /// The same rule applies on every platform, so an identifier accepted on one is valid on all.
    pub fn new(identifier: &str) -> Result<Self, IdentityError> {
        if identifier.is_empty() {
            return Err(IdentityError::Empty);
        }
        if identifier.len() > Self::MAX_LENGTH {
            return Err(IdentityError::TooLong {
                max: Self::MAX_LENGTH,
            });
        }
        if let Some(invalid) = identifier
            .chars()
            .find(|character| !(character.is_ascii_alphanumeric() || matches!(character, '.' | '-')))
        {
            return Err(IdentityError::InvalidCharacter(invalid));
        }
        if identifier.starts_with('.') || identifier.ends_with('.') || identifier.contains("..") {
            return Err(IdentityError::MisplacedDot);
        }
        let first_segment = identifier
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if RESERVED_DEVICE_NAMES.contains(&first_segment.as_str()) {
            return Err(IdentityError::ReservedName(first_segment));
        }
        Ok(Self {
            identifier: identifier.to_owned(),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.identifier
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_reverse_domain_identifiers() {
        for valid in [
            "org.example.downloads",
            "com.example.app",
            "single",
            "a-b.c-d",
            "A1.b2",
        ] {
            assert_eq!(AppIdentity::new(valid).unwrap().as_str(), valid);
        }
    }

    #[test]
    fn rejects_anything_that_could_leave_its_folder() {
        assert_eq!(AppIdentity::new(""), Err(IdentityError::Empty));
        assert_eq!(AppIdentity::new("a/b"), Err(IdentityError::InvalidCharacter('/')));
        assert_eq!(
            AppIdentity::new("a\\b"),
            Err(IdentityError::InvalidCharacter('\\'))
        );
        assert_eq!(AppIdentity::new("a b"), Err(IdentityError::InvalidCharacter(' ')));
        assert_eq!(AppIdentity::new("c:x"), Err(IdentityError::InvalidCharacter(':')));
        assert_eq!(AppIdentity::new(".."), Err(IdentityError::MisplacedDot));
        assert_eq!(AppIdentity::new(".hidden"), Err(IdentityError::MisplacedDot));
        assert_eq!(AppIdentity::new("trailing."), Err(IdentityError::MisplacedDot));
        assert_eq!(AppIdentity::new("a..b"), Err(IdentityError::MisplacedDot));
    }

    #[test]
    fn rejects_windows_device_names_on_every_platform() {
        assert_eq!(
            AppIdentity::new("con"),
            Err(IdentityError::ReservedName("con".into()))
        );
        assert_eq!(
            AppIdentity::new("NUL.app"),
            Err(IdentityError::ReservedName("nul".into()))
        );
        assert!(AppIdentity::new("console.app").is_ok());
    }

    #[test]
    fn enforces_the_length_limit() {
        assert!(AppIdentity::new(&"a".repeat(AppIdentity::MAX_LENGTH)).is_ok());
        assert_eq!(
            AppIdentity::new(&"a".repeat(AppIdentity::MAX_LENGTH + 1)),
            Err(IdentityError::TooLong {
                max: AppIdentity::MAX_LENGTH
            })
        );
    }
}
