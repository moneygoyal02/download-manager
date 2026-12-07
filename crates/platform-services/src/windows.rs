//! The nine calls to Windows that have no safe form in Rust's standard library, and the one
//! read of what two of them hand out (docs/roadmap.md, decisions D26, D41, D50 and D65).
//!
//! This is the only file of the project that contains `unsafe` code. The compiler refuses it in
//! every other crate, and in every other file of this one; `cargo xtask check-architecture` checks
//! that this file is the only one that allows it, and that the calls made here are these nine:
//!
//! | Call | For |
//! |---|---|
//! | `GetVolumeInformationByHandleW` | Whether the volume of a file supports sparse files, and which filesystem it is |
//! | `DeviceIoControl` with `FSCTL_SET_SPARSE` | Marking a partial file sparse, so that a write far beyond its data does not zero-fill what lies between |
//! | `GetDiskFreeSpaceExW` | The free space of a volume, before a file is given its length |
//! | `GetProcessTimes` | The processor time this process has used |
//! | `GlobalMemoryStatusEx` | How much memory the system has, and how much of it is free |
//! | `RegGetValueW` | One value of the user's settings in the registry: the system's proxy setting is kept there (D41) |
//! | `CryptProtectData` | Sealing the key of the stored credentials for the user who runs the program (D50) |
//! | `CryptUnprotectData` | Opening that key again |
//! | `LocalFree` | Giving back the memory in which the two calls above hand out their result |
//!
//! Each is behind a function that is safe to call, with the reason written at the call. None of
//! them opens a connection, reads the content of a file or starts a program, and none writes a
//! setting of the system. A tenth call, or `unsafe` code in a second file, needs a new decision
//! of the owner.
//!
//! The form of the `unsafe` blocks is fixed, so that a program can check it: each block is one of
//! the nine calls and nothing else, each call is made in one place, and its arguments are names,
//! borrows and numbers that were prepared in safe code before it. Nothing is computed, called or
//! dereferenced inside a block.
//!
//! **One block is of a second form, and there is one of it** (D65). The two data-protection
//! calls hand out their result in memory the system allocates, as an address and a length, and
//! reading those bytes is no call to Windows. `taken_over` reads them with
//! `std::slice::from_raw_parts_mut(address, length)`, whose two arguments are names; safe code
//! copies the bytes and wipes the system's copy, and the memory is given back. The check holds
//! the file to that one read in that one form: a second read, another function, or an argument
//! that is computed fails it.
//!
//! The last three calls and the read are compiled with the feature `secrets` of this crate
//! (`Cargo.toml`).
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
#[cfg(feature = "secrets")]
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
#[cfg(feature = "secrets")]
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_PROMPTSTRUCT, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    CryptUnprotectData,
};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationByHandleW};
use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_ANY, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetProcessTimes;
#[cfg(feature = "secrets")]
use zeroize::{Zeroize, Zeroizing};

/// The control code that sets or clears the sparse attribute of a file (`winioctl.h`).
const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

/// The flag with which a volume says that it supports sparse files (`winnt.h`).
pub(crate) const FILE_SUPPORTS_SPARSE_FILES: u32 = 0x0000_0040;

/// The longest name Windows writes into a name buffer, with its terminator (`MAX_PATH + 1`).
const NAME_LENGTH: usize = 261;

/// The pseudo handle that stands for the calling process wherever a process handle is asked for.
/// It is what `GetCurrentProcess` returns, a constant that needs no call and is never closed.
const THIS_PROCESS: HANDLE = std::ptr::without_provenance_mut(usize::MAX);

/// What `RegGetValueW` answers that is told apart here (`winerror.h`): the value was read; the
/// key or the value is not there; the value is larger than the room it was given.
const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;

/// The room a value is given at first, and the largest value that is read at all. The values
/// that are asked for are a number, three short texts and a few dozen bytes.
const FIRST_ROOM: usize = 512;
const LARGEST_VALUE: usize = 64 * 1024;

/// The flags of the volume that holds `file`, and the name of its filesystem, for example `NTFS`.
pub(crate) fn volume_information(file: &File) -> io::Result<(u32, String)> {
    let mut flags = 0_u32;
    let mut name = [0_u16; NAME_LENGTH];
    let handle = file.as_raw_handle();
    let name_buffer = name.as_mut_ptr();
    let name_length = NAME_LENGTH as u32;
    let no_text: *mut u16 = std::ptr::null_mut();
    let no_number: *mut u32 = std::ptr::null_mut();
    // SAFETY: the handle is that of `file`, which is borrowed for the whole call. The two outputs
    // that are wanted point to locals that live across the call, the name buffer with its true
    // length. The outputs that are not wanted are null, which the function documents as allowed.
    let succeeded = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            no_text,
            0,
            no_number,
            no_number,
            &raw mut flags,
            name_buffer,
            name_length,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    let length = name.iter().position(|unit| *unit == 0).unwrap_or(NAME_LENGTH);
    Ok((flags, String::from_utf16_lossy(&name[..length])))
}

/// Marks `file` as sparse: the parts of it that were never written take no space on the disk,
/// and a write beyond the end of its data does not have to fill what lies between with zeros.
pub(crate) fn set_sparse(file: &File) -> io::Result<()> {
    let mut returned = 0_u32;
    let handle = file.as_raw_handle();
    let no_input: *const core::ffi::c_void = std::ptr::null();
    let no_output: *mut core::ffi::c_void = std::ptr::null_mut();
    let not_overlapped: *mut OVERLAPPED = std::ptr::null_mut();
    // SAFETY: the handle is that of `file`, which is borrowed for the whole call. This control
    // code takes no input, where a missing input means "set", and gives no output, so both
    // buffers are null with a length of zero. The count of bytes returned must not be null for a
    // call that is not overlapped, and points to a local. A `File` of the standard library is
    // opened for synchronous use, so no overlapped structure is given.
    let succeeded = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_SPARSE,
            no_input,
            0,
            no_output,
            0,
            &raw mut returned,
            not_overlapped,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A text as Windows takes it: in 16-bit units, with a zero at its end.
fn wide(text: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the text contains a zero character",
        ));
    }
    wide.push(0);
    Ok(wide)
}

/// The bytes that the user of this process may still write to the volume that holds `folder`.
pub(crate) fn free_bytes(folder: &Path) -> io::Result<u64> {
    let wide = wide(folder.as_os_str())?;
    let mut available = 0_u64;
    let path = wide.as_ptr();
    let no_number: *mut u64 = std::ptr::null_mut();
    // SAFETY: the path is a string of 16-bit units that ends in a zero and lives across the call.
    // The one output that is wanted points to a local; the two others are null, which the function
    // documents as allowed.
    let succeeded = unsafe { GetDiskFreeSpaceExW(path, &raw mut available, no_number, no_number) };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

/// The processor time this process has used since it started: in its own code, and in the
/// system's on its behalf.
pub(crate) fn process_times() -> io::Result<(Duration, Duration)> {
    const NO_TIME: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (NO_TIME, NO_TIME, NO_TIME, NO_TIME);
    // SAFETY: the pseudo handle of the calling process is valid for as long as the process runs.
    // The four outputs point to locals of the type the function writes, which live across the call.
    let succeeded = unsafe {
        GetProcessTimes(
            THIS_PROCESS,
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((span_of(user), span_of(kernel)))
}

/// A span of time as Windows counts it: in units of 100 nanoseconds, in two halves.
fn span_of(time: FILETIME) -> Duration {
    let units = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Duration::from_nanos(units.saturating_mul(100))
}

/// One value of the settings of the user who runs this process, in the registry: its kind, as
/// Windows numbers them, and its bytes. `None` if the key or the value is not there.
///
/// The value is read. Nothing is written or created, no key is left open, and nothing but the
/// registry of this machine is asked.
pub(crate) fn user_registry_value(key: &str, name: &str) -> io::Result<Option<(u32, Vec<u8>)>> {
    user_registry_value_in(key, name, FIRST_ROOM)
}

/// The same, with `room` bytes for the value at the first try.
fn user_registry_value_in(key: &str, name: &str, room: usize) -> io::Result<Option<(u32, Vec<u8>)>> {
    let key = wide(key.as_ref())?;
    let name = wide(name.as_ref())?;
    let mut bytes = vec![0_u8; room];
    loop {
        let mut kind = 0_u32;
        let mut length = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let key_text = key.as_ptr();
        let name_text = name.as_ptr();
        let data: *mut core::ffi::c_void = bytes.as_mut_ptr().cast();
        // SAFETY: the key of the current user is a constant that is always open and never closed.
        // The two names are strings of 16-bit units that end in a zero and live across the call.
        // The kind and the length point to locals; the length holds the true size of the buffer
        // the data pointer leads to, which lives across the call, so that no more is written
        // than it has room for. The function reads the registry and changes nothing.
        let outcome = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key_text,
                name_text,
                RRF_RT_ANY,
                &raw mut kind,
                data,
                &raw mut length,
            )
        };
        let length = length as usize;
        match outcome {
            ERROR_SUCCESS => {
                bytes.truncate(length.min(bytes.len()));
                return Ok(Some((kind, bytes)));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            // The function has said how much room the value needs. It is asked once more with
            // that much, in the same place.
            ERROR_MORE_DATA if length > bytes.len() && length <= LARGEST_VALUE => bytes.resize(length, 0),
            ERROR_MORE_DATA => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "a value of the registry is larger than any that is read here",
                ));
            }
            other => {
                return Err(io::Error::from_raw_os_error(
                    i32::try_from(other).unwrap_or(i32::MAX),
                ));
            }
        }
    }
}

/// The size of the structure `GlobalMemoryStatusEx` fills, which it wants to be told.
const STATUS_SIZE: u32 = size_of::<MEMORYSTATUSEX>() as u32;

/// The physical memory of the system in bytes: all of it, and what is free to be used now.
pub(crate) fn memory_status() -> io::Result<(u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: STATUS_SIZE,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    // SAFETY: the output points to a local of exactly the type the function fills, whose first
    // field holds its size as the function requires, and which lives across the call.
    let succeeded = unsafe { GlobalMemoryStatusEx(&raw mut status) };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((status.ullTotalPhys, status.ullAvailPhys))
}

/// Bytes as the two data-protection calls are given them: a length and an address. The calls
/// read what they are given in this way, and write nothing to it.
#[cfg(feature = "secrets")]
fn given(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    let length = u32::try_from(bytes.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "more bytes than Windows seals at once",
        )
    })?;
    Ok(CRYPT_INTEGER_BLOB {
        cbData: length,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Where a data-protection call writes what it hands out: nothing, until it has.
#[cfg(feature = "secrets")]
const NOTHING_YET: CRYPT_INTEGER_BLOB = CRYPT_INTEGER_BLOB {
    cbData: 0,
    pbData: std::ptr::null_mut(),
};

/// Seals `bytes` for the user who runs this process, on this machine. What comes back can be
/// opened by [`unprotect`] in a program that runs as the same user on the same machine, and by
/// nobody else: not by another user, and not on another machine that has a copy of it.
///
/// `further_secret` is something that has to be given again for the seal to open. The product
/// gives none; a test seals with one to have a seal that does not open.
///
/// Windows shows nothing to the user for it, and fails where it would have to.
#[cfg(feature = "secrets")]
pub(crate) fn protect(bytes: &[u8], further_secret: Option<&[u8]>) -> io::Result<Vec<u8>> {
    if bytes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "there is nothing to seal",
        ));
    }
    let input = given(bytes)?;
    let secret = further_secret.map(given).transpose()?;
    let secret_given: *const CRYPT_INTEGER_BLOB =
        secret.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
    let no_description: *const u16 = std::ptr::null();
    let reserved: *const core::ffi::c_void = std::ptr::null();
    let no_prompt: *const CRYPTPROTECT_PROMPTSTRUCT = std::ptr::null();
    let mut output = NOTHING_YET;
    // SAFETY: the input, and the further secret if there is one, are an address and the true
    // length of bytes that are borrowed for the whole call; the function reads them and writes
    // nothing to them. The description, the reserved argument and the prompt are null, which
    // the function documents as allowed. The output points to a local that lives across the
    // call; the function writes into it the address and the length of memory it has allocated,
    // which `taken_over` reads and gives back.
    let succeeded = unsafe {
        CryptProtectData(
            &raw const input,
            no_description,
            secret_given,
            reserved,
            no_prompt,
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(taken_over(output).to_vec())
}

/// Opens what [`protect`] sealed, for the same user on the same machine, and with the same
/// further secret if one was given then. What comes back is wiped when it is let go of.
///
/// # Errors
///
/// If Windows does not open it: it was sealed for another user or on another machine, with
/// another further secret, or it is not a seal of Windows, or not a whole one.
#[cfg(feature = "secrets")]
pub(crate) fn unprotect(sealed: &[u8], further_secret: Option<&[u8]>) -> io::Result<Zeroizing<Vec<u8>>> {
    if sealed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "there is nothing to open",
        ));
    }
    let input = given(sealed)?;
    let secret = further_secret.map(given).transpose()?;
    let secret_given: *const CRYPT_INTEGER_BLOB =
        secret.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
    let no_description: *mut *mut u16 = std::ptr::null_mut();
    let reserved: *const core::ffi::c_void = std::ptr::null();
    let no_prompt: *const CRYPTPROTECT_PROMPTSTRUCT = std::ptr::null();
    let mut output = NOTHING_YET;
    // SAFETY: as for `CryptProtectData` above. The input and the further secret are read and
    // not written; the description that was sealed with the data is not asked for, so its
    // output is null, as are the reserved argument and the prompt; the output points to a local
    // that lives across the call.
    let succeeded = unsafe {
        CryptUnprotectData(
            &raw const input,
            no_description,
            secret_given,
            reserved,
            no_prompt,
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(taken_over(output))
}

/// Takes over what a data-protection call has handed out: the bytes are copied into memory of
/// this program that is wiped when it is let go of, the system's copy is wiped, and the memory
/// is given back to the system.
///
/// This holds the one `unsafe` block of the project that is not a call to Windows (D65). What
/// makes it sound is what this function is given: the output of a call that succeeded, or the
/// output as it was before any call, and nothing else. It is private to this file, and the two
/// functions above are its only callers.
#[cfg(feature = "secrets")]
fn taken_over(handed_out: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
    let address = handed_out.pbData;
    if address.is_null() {
        return Zeroizing::new(Vec::new());
    }
    // No allocation is longer than this. What is handed out here is a few hundred bytes.
    let length = (handed_out.cbData as usize).min(isize::MAX.unsigned_abs());
    // SAFETY: `address` and `length` are what a data-protection call that succeeded has just
    // written into its output: one allocation of the system's, of at least `length` bytes,
    // which the call has filled. The address is not null. From the call's return until
    // `LocalFree` below the memory belongs to this function alone: nothing else holds its
    // address, so nothing reads or writes it meanwhile, and the slice is not used after the
    // memory is given back.
    let bytes = unsafe { std::slice::from_raw_parts_mut(address, length) };
    let copy = Zeroizing::new(bytes.to_vec());
    bytes.zeroize();
    let memory: HLOCAL = address.cast();
    // SAFETY: the memory was allocated by the system for the output of the call, which says
    // that it is given back with this function. It is given back once, here, and no reference
    // into it is left. If the function fails there is nothing to be done about it: the bytes
    // have been wiped.
    let _ = unsafe { LocalFree(memory) };
    copy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_of_windows_time_is_counted_in_tenths_of_a_microsecond() {
        let one_second = FILETIME {
            dwLowDateTime: 10_000_000,
            dwHighDateTime: 0,
        };
        assert_eq!(span_of(one_second), Duration::from_secs(1));
        // The high half counts 2^32 units: 429.4967296 seconds.
        let high = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 1,
        };
        assert_eq!(span_of(high), Duration::from_nanos(429_496_729_600));
    }

    #[test]
    fn the_constants_are_the_ones_windows_documents() {
        // CTL_CODE(FILE_DEVICE_FILE_SYSTEM = 9, function 49, METHOD_BUFFERED = 0, FILE_SPECIAL_ACCESS = 0).
        assert_eq!(FSCTL_SET_SPARSE, (9 << 16) | (49 << 2));
        assert_eq!(FILE_SUPPORTS_SPARSE_FILES, 64);
        assert_eq!(THIS_PROCESS.addr(), usize::MAX);
        // What `RegGetValueW` answers, as the declarations of Windows number it.
        use windows_sys::Win32::Foundation as foundation;
        assert_eq!(
            (ERROR_SUCCESS, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA),
            (
                foundation::ERROR_SUCCESS,
                foundation::ERROR_FILE_NOT_FOUND,
                foundation::ERROR_MORE_DATA
            )
        );
    }

    /// The text of a value that is text: 16-bit units up to the zero at its end.
    fn text_of(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|unit| *unit != 0)
            .collect();
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn a_value_of_the_users_settings_is_read_and_one_that_is_not_there_is_no_error() {
        // Every user of Windows has this value: where the user's temporary files go. It is kept
        // with the name of another variable in it, and comes with that name filled in.
        let (kind, bytes) = user_registry_value("Environment", "TEMP")
            .unwrap()
            .expect("the user has a folder for temporary files");
        assert_eq!(kind, windows_sys::Win32::System::Registry::REG_SZ);
        let folder = text_of(&bytes);
        assert!(!folder.is_empty() && !folder.contains('%'), "{folder}");

        // The same value with room for two bytes at first: the function is asked again with the
        // room the value needs, and what comes back is the same.
        let (again_kind, again) = user_registry_value_in("Environment", "TEMP", 2).unwrap().unwrap();
        assert_eq!((again_kind, text_of(&again)), (kind, folder));

        // A value that is not there, and a key that is not there: neither is a failure.
        assert_eq!(
            user_registry_value(
                "Environment",
                "no value of this name, the tests of dlm ask for it"
            )
            .unwrap(),
            None
        );
        assert_eq!(
            user_registry_value("Software\\no key of this name\\the tests of dlm", "Anything").unwrap(),
            None
        );
        // A name that cannot be a name is refused before Windows is asked.
        assert_eq!(
            user_registry_value("Environment", "TE\0MP").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    /// Bytes that stand for a key in these tests.
    #[cfg(feature = "secrets")]
    fn a_key() -> Vec<u8> {
        (0..32_u8).map(|place| 0xa0 ^ place).collect()
    }

    #[cfg(feature = "secrets")]
    #[test]
    fn what_windows_seals_for_this_user_it_opens_again() {
        let key = a_key();
        let sealed = protect(&key, None).unwrap();
        // What is sealed is longer than the key, and the key is not in it.
        assert!(sealed.len() > key.len(), "{} bytes", sealed.len());
        assert!(!sealed.windows(key.len()).any(|window| window == key));
        assert_eq!(*unprotect(&sealed, None).unwrap(), key);

        // Sealed a second time, the same bytes are another seal, and each opens.
        let again = protect(&key, None).unwrap();
        assert_ne!(again, sealed);
        assert_eq!(*unprotect(&again, None).unwrap(), key);

        // One byte, and many: what comes back is as long as what was sealed.
        for length in [1, 31, 33, 4_096] {
            let bytes: Vec<u8> = (0..length).map(|place| (place % 251) as u8).collect();
            let sealed = protect(&bytes, None).unwrap();
            assert_eq!(*unprotect(&sealed, None).unwrap(), bytes, "{length} bytes");
        }
    }

    #[cfg(feature = "secrets")]
    #[test]
    fn a_seal_does_not_open_without_the_further_secret_it_was_made_with() {
        let key = a_key();
        let sealed = protect(&key, Some(b"another secret")).unwrap();
        assert_eq!(*unprotect(&sealed, Some(b"another secret")).unwrap(), key);
        // Not without the secret, and not with another one.
        assert!(unprotect(&sealed, None).is_err());
        assert!(unprotect(&sealed, Some(b"a third secret")).is_err());
        // And one that was made without a secret does not open with one.
        let plain = protect(&key, None).unwrap();
        assert!(unprotect(&plain, Some(b"another secret")).is_err());
    }

    #[cfg(feature = "secrets")]
    #[test]
    fn what_is_no_whole_seal_of_windows_does_not_open_and_nothing_is_sealed_of_nothing() {
        let sealed = protect(&a_key(), None).unwrap();
        // One bit of it, at its start, in its middle and at its end.
        for at in [0, sealed.len() / 2, sealed.len() - 1] {
            let mut changed = sealed.clone();
            changed[at] ^= 0x01;
            assert!(unprotect(&changed, None).is_err(), "byte {at}");
        }
        // Half of it, bytes that are no seal, and nothing at all.
        assert!(unprotect(&sealed[..sealed.len() / 2], None).is_err());
        assert!(unprotect(b"no seal of Windows", None).is_err());
        assert_eq!(
            unprotect(&[], None).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            protect(&[], None).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[cfg(feature = "secrets")]
    #[test]
    fn what_was_handed_out_of_nothing_is_nothing() {
        // A call that wrote no address has handed out nothing: nothing is read, and nothing is
        // given back.
        assert!(taken_over(NOTHING_YET).is_empty());
    }
}
