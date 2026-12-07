//! The cipher that seals the secrets of the database: AES-256-GCM as `ring` provides it, the
//! library that does the cryptography of TLS in this program (docs/phase-5a-plan.md, section
//! 4.6; docs/security.md, section 8).
//!
//! - **The key** is 256 bits from the system's generator. Whoever keeps it (docs/roadmap.md,
//!   D50) hands it to the database; it is never in the database. The value that holds it does
//!   not print and is wiped when it is let go of.
//! - **Every sealing has a nonce of its own,** 96 bits from the system's generator.
//! - **The row a secret belongs to is authenticated with it:** the table and the key of the
//!   row, as `secrets.rs` names them. A sealed value that is moved to another row does not
//!   open.
//! - **What is sealed** is a byte that says which form this is, and the user and the password,
//!   each with its length in front of it. It is held in memory that is wiped.
//!
//! This file is compiled with the feature `secrets` of this crate, and with it `ring`.
//!
//! A limit that is ring's: the key as the cipher has prepared it for use lies in ring's own
//! value for as long as the database has the key, and ring does not wipe it.

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::{Zeroize, Zeroizing};

use crate::StorageError;
use crate::secrets::{Credentials, SECRET_FIELD_LIMIT, Seal, Sealed};

/// The form of what is sealed, as this build writes it.
const FORM: u8 = 1;

/// The key the secrets are sealed under: 256 bits.
pub struct SecretKey {
    bytes: [u8; Self::LENGTH],
}

impl SecretKey {
    /// How many bytes a key has.
    pub const LENGTH: usize = 32;

    /// A new key, from the generator of the operating system.
    ///
    /// # Errors
    ///
    /// If the system gives no random numbers.
    pub fn generate() -> Result<Self, StorageError> {
        let mut bytes = [0_u8; Self::LENGTH];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| StorageError::Sealing("the system gave no random numbers for a key"))?;
        Ok(Self { bytes })
    }

    /// The key that was kept as these bytes.
    ///
    /// # Errors
    ///
    /// If they are not as many as a key has.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, StorageError> {
        let bytes = <[u8; Self::LENGTH]>::try_from(bytes)
            .map_err(|_| StorageError::Sealing("a key of the secrets has 32 bytes"))?;
        Ok(Self { bytes })
    }

    /// The bytes of the key, for whoever keeps it to seal them for the user of this machine.
    /// They are written nowhere as they are.
    pub const fn expose(&self) -> &[u8; Self::LENGTH] {
        &self.bytes
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretKey(..)")
    }
}

/// The cipher under one key.
pub(crate) struct Sealer {
    key: LessSafeKey,
    random: SystemRandom,
}

impl Sealer {
    pub(crate) fn new(key: &SecretKey) -> Result<Self, StorageError> {
        let unbound = UnboundKey::new(&AES_256_GCM, key.expose())
            .map_err(|_| StorageError::Sealing("the cipher did not take the key"))?;
        Ok(Self {
            key: LessSafeKey::new(unbound),
            random: SystemRandom::new(),
        })
    }

    /// Seals `credentials` for the row that `bound_to` names, with this nonce. A nonce is used
    /// once under a key: [`Seal::seal`] takes a fresh one from the system each time.
    fn seal_with(
        &self,
        bound_to: &[u8],
        credentials: &Credentials,
        nonce: [u8; NONCE_LEN],
    ) -> Result<Sealed, StorageError> {
        let mut data = plain_of(credentials)?;
        let tag = self
            .key
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(bound_to),
                &mut data,
            )
            .map_err(|_| StorageError::Sealing("the cipher could not seal"))?;
        // Sealed in place: what `data` holds now is no secret.
        let mut ciphertext = Vec::with_capacity(data.len() + tag.as_ref().len());
        ciphertext.extend_from_slice(&data);
        ciphertext.extend_from_slice(tag.as_ref());
        Ok(Sealed {
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }
}

impl Seal for Sealer {
    fn seal(&self, bound_to: &[u8], credentials: &Credentials) -> Result<Sealed, StorageError> {
        let mut nonce = [0_u8; NONCE_LEN];
        self.random
            .fill(&mut nonce)
            .map_err(|_| StorageError::Sealing("the system gave no random numbers for a nonce"))?;
        self.seal_with(bound_to, credentials, nonce)
    }

    fn open(&self, bound_to: &[u8], sealed: &Sealed) -> Option<Credentials> {
        let nonce = <[u8; NONCE_LEN]>::try_from(sealed.nonce.as_slice()).ok()?;
        // Opened in place, in memory that is wiped.
        let mut data = Zeroizing::new(sealed.ciphertext.clone());
        let plain = self
            .key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(bound_to),
                &mut data,
            )
            .ok()?;
        credentials_of(plain)
    }
}

/// What is sealed: the form, and the two fields, each with its length before it as two bytes,
/// the higher first.
fn plain_of(credentials: &Credentials) -> Result<Zeroizing<Vec<u8>>, StorageError> {
    let fields = [
        ("user", credentials.user.as_bytes()),
        ("password", credentials.password.as_bytes()),
    ];
    let mut plain = Zeroizing::new(Vec::with_capacity(
        1 + fields.iter().map(|(_, field)| 2 + field.len()).sum::<usize>(),
    ));
    plain.push(FORM);
    for (column, field) in fields {
        let length = u16::try_from(field.len())
            .ok()
            .filter(|length| usize::from(*length) <= SECRET_FIELD_LIMIT)
            .ok_or(StorageError::TooLong {
                column,
                limit: SECRET_FIELD_LIMIT,
                length: field.len(),
            })?;
        plain.extend_from_slice(&length.to_be_bytes());
        plain.extend_from_slice(field);
    }
    Ok(plain)
}

/// The two fields of what was sealed. `None` if it is not of the form this build writes:
/// another form, a length that reaches beyond the end, bytes left over, or a field that is no
/// text.
fn credentials_of(plain: &[u8]) -> Option<Credentials> {
    let (form, mut rest) = plain.split_first()?;
    if *form != FORM {
        return None;
    }
    let mut field = || {
        let (length, after) = rest.split_first_chunk::<2>()?;
        let length = usize::from(u16::from_be_bytes(*length));
        if length > SECRET_FIELD_LIMIT || length > after.len() {
            return None;
        }
        let (field, after) = after.split_at(length);
        rest = after;
        std::str::from_utf8(field).ok().map(str::to_owned)
    };
    // The first field is in a value that wipes it from the moment it is read: if the rest
    // turns out to be no secret of this form, nothing of it is left behind.
    let mut credentials = Credentials {
        user: field()?,
        password: String::new(),
    };
    credentials.password = field()?;
    rest.is_empty().then_some(credentials)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::secrets::{EngineSecret, Place};

    fn key(first: u8) -> SecretKey {
        let mut bytes = [0_u8; SecretKey::LENGTH];
        for (place, byte) in bytes.iter_mut().enumerate() {
            *byte = first.wrapping_add(place as u8);
        }
        SecretKey::from_bytes(&bytes).unwrap()
    }

    fn carol() -> Credentials {
        Credentials::new("carol", "pa55word-7f3a")
    }

    #[test]
    fn a_key_has_32_bytes_and_does_not_print() {
        let made = SecretKey::generate().unwrap();
        assert_eq!(format!("{made:?}"), "SecretKey(..)");
        // Two keys from the system are two keys.
        assert_ne!(made.expose(), SecretKey::generate().unwrap().expose());
        let kept = SecretKey::from_bytes(made.expose()).unwrap();
        assert_eq!(kept.expose(), made.expose());
        for length in [0, 16, 31, 33, 64] {
            assert!(SecretKey::from_bytes(&vec![7; length]).is_err(), "{length} bytes");
        }
    }

    #[test]
    fn what_is_sealed_opens_under_its_key_for_its_row_and_nowhere_else() {
        let sealer = Sealer::new(&key(1)).unwrap();
        let place = &Place::Download(17).bound_to();
        let sealed = sealer.seal(place, &carol()).unwrap();
        assert_eq!(sealed.nonce.len(), 12);
        // The form, two lengths, the two fields, and the tag of sixteen bytes.
        assert_eq!(sealed.ciphertext.len(), 1 + 2 + 5 + 2 + 13 + 16);
        for secret in [&b"carol"[..], b"pa55word-7f3a"] {
            assert!(
                !sealed
                    .ciphertext
                    .windows(secret.len())
                    .any(|window| window == secret)
            );
        }
        assert_eq!(sealer.open(place, &sealed), Some(carol()));

        // Another key; another download; the other table.
        assert_eq!(Sealer::new(&key(2)).unwrap().open(place, &sealed), None);
        assert_eq!(sealer.open(&Place::Download(18).bound_to(), &sealed), None);
        assert_eq!(
            sealer.open(&Place::Engine(EngineSecret::Proxy).bound_to(), &sealed),
            None
        );
        // No row at all, and a row that only begins as this one does.
        assert_eq!(sealer.open(b"", &sealed), None);
        assert_eq!(sealer.open(&Place::Download(170).bound_to(), &sealed), None);

        // One bit of the sealed bytes, of the tag, or of the nonce.
        for at in [0, sealed.ciphertext.len() / 2, sealed.ciphertext.len() - 1] {
            let mut changed = sealed.clone();
            changed.ciphertext[at] ^= 0x01;
            assert_eq!(sealer.open(place, &changed), None, "byte {at}");
        }
        let mut changed = sealed.clone();
        changed.nonce[0] ^= 0x80;
        assert_eq!(sealer.open(place, &changed), None);
        // A nonce of another length, and sealed bytes that are cut short or longer.
        for nonce in [Vec::new(), vec![0; 11], vec![0; 13], vec![0; 32]] {
            let odd = Sealed {
                nonce,
                ciphertext: sealed.ciphertext.clone(),
            };
            assert_eq!(sealer.open(place, &odd), None);
        }
        for length in [0, 15, 16, sealed.ciphertext.len() - 1] {
            let cut = Sealed {
                nonce: sealed.nonce.clone(),
                ciphertext: sealed.ciphertext[..length].to_vec(),
            };
            assert_eq!(sealer.open(place, &cut), None, "{length} bytes");
        }
        let mut longer = sealed.clone();
        longer.ciphertext.push(0);
        assert_eq!(sealer.open(place, &longer), None);
    }

    #[test]
    fn every_sealing_has_a_nonce_of_its_own() {
        let sealer = Sealer::new(&key(1)).unwrap();
        let mut nonces = std::collections::BTreeSet::new();
        let mut sealings = std::collections::BTreeSet::new();
        for _ in 0..64 {
            let sealed = sealer.seal(&Place::Download(1).bound_to(), &carol()).unwrap();
            nonces.insert(sealed.nonce);
            sealings.insert(sealed.ciphertext);
        }
        // The same secret for the same row, sixty-four times: no nonce twice, and so no two
        // sealings alike.
        assert_eq!((nonces.len(), sealings.len()), (64, 64));
    }

    /// The form of a sealed secret, held to what the documents say of it by sealing the same
    /// bytes with the library directly: AES-256-GCM under the key, the nonce as given, the
    /// table and the row as what is authenticated beside it, and the tag behind the sealed
    /// bytes (docs/database.md, section 3.4).
    #[test]
    fn a_sealed_secret_is_what_the_documents_say_it_is() {
        let key = key(0x40);
        let nonce = [9_u8; NONCE_LEN];
        let sealed = Sealer::new(&key)
            .unwrap()
            .seal_with(
                &Place::Download(17).bound_to(),
                &Credentials::new("me", "secret"),
                nonce,
            )
            .unwrap();

        let mut expected = b"\x01\x00\x02me\x00\x06secret".to_vec();
        let by_hand = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key.expose()).unwrap());
        by_hand
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&b"download_secrets\x0017"[..]),
                &mut expected,
            )
            .unwrap();
        assert_eq!(sealed.nonce, nonce);
        assert_eq!(sealed.ciphertext, expected);

        // And the secret of the engine, under its name.
        let sealed = Sealer::new(&key)
            .unwrap()
            .seal_with(
                &Place::Engine(EngineSecret::Proxy).bound_to(),
                &Credentials::new("", "only a password"),
                nonce,
            )
            .unwrap();
        let mut expected = b"\x01\x00\x00\x00\x0fonly a password".to_vec();
        by_hand
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&b"engine_secrets\x00proxy"[..]),
                &mut expected,
            )
            .unwrap();
        assert_eq!(sealed.ciphertext, expected);
    }

    #[test]
    fn a_field_that_is_too_long_is_refused_and_one_at_the_limit_is_taken() {
        let sealer = Sealer::new(&key(1)).unwrap();
        let place = &Place::Download(1).bound_to();
        let at_the_limit = Credentials::new("u".repeat(SECRET_FIELD_LIMIT), "p".repeat(SECRET_FIELD_LIMIT));
        let sealed = sealer.seal(place, &at_the_limit).unwrap();
        // Within what a row takes (docs/database.md, section 3.1).
        assert!(sealed.ciphertext.len() <= 64 * 1024);
        assert_eq!(sealer.open(place, &sealed), Some(at_the_limit));

        for (credentials, column) in [
            (Credentials::new("u".repeat(SECRET_FIELD_LIMIT + 1), ""), "user"),
            (
                Credentials::new("", "p".repeat(SECRET_FIELD_LIMIT + 1)),
                "password",
            ),
            (Credentials::new("", "p".repeat(70_000)), "password"),
        ] {
            match sealer.seal(place, &credentials) {
                Err(StorageError::TooLong {
                    column: named, limit, ..
                }) => assert_eq!((named, limit), (column, SECRET_FIELD_LIMIT)),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn what_was_sealed_in_another_form_does_not_open_as_something_else() {
        // What each of these opens to under the cipher is not what this build writes.
        for plain in [
            &b""[..],
            b"\x02\x00\x02me\x00\x06secret",
            b"\x01\x00\x02me\x00\x06secre",
            b"\x01\x00\x02me\x00\x06secret!",
            b"\x01\x00\x02me",
            b"\x01\x00",
            b"\x01\x00\x02\xff\xfe\x00\x00",
            b"\x01\xff\xff",
        ] {
            assert_eq!(credentials_of(plain), None, "{plain:?}");
        }
        assert_eq!(
            credentials_of(b"\x01\x00\x02me\x00\x06secret"),
            Some(Credentials::new("me", "secret"))
        );
        assert_eq!(
            credentials_of(b"\x01\x00\x00\x00\x00"),
            Some(Credentials::new("", ""))
        );
    }

    proptest! {
        /// Any user and any password, of any characters, open as what was sealed.
        #[test]
        fn any_user_and_password_open_as_they_were_sealed(
            user in ".{0,40}",
            password in ".{0,80}",
            id in any::<i64>(),
            first in any::<u8>(),
        ) {
            let sealer = Sealer::new(&key(first)).unwrap();
            let credentials = Credentials::new(user, password);
            let place = Place::Download(id).bound_to();
            let sealed = sealer.seal(&place, &credentials).unwrap();
            prop_assert_eq!(sealer.open(&place, &sealed), Some(credentials));
        }
    }
}
