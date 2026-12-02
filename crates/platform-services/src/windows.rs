//! The five calls to Windows that have no safe form in Rust's standard library
//! (docs/roadmap.md, decision D26).
//!
//! This is the only file of the project that contains `unsafe` code. The compiler refuses it in
//! every other crate, and in every other file of this one; `cargo xtask check-architecture` checks
//! that this file is the only one that allows it, and that the calls made here are these five:
//!
//! | Call | For |
//! |---|---|
//! | `GetVolumeInformationByHandleW` | Whether the volume of a file supports sparse files, and which filesystem it is |
//! | `DeviceIoControl` with `FSCTL_SET_SPARSE` | Marking a partial file sparse, so that a write far beyond its data does not zero-fill what lies between |
//! | `GetDiskFreeSpaceExW` | The free space of a volume, before a file is given its length |
//! | `GetProcessTimes` | The processor time this process has used |
//! | `GlobalMemoryStatusEx` | How much memory the system has, and how much of it is free |
//!
//! Each is behind a function that is safe to call, with the reason written at the call. None of
//! them opens a connection, reads the content of a file or starts a program. A sixth call, or
//! `unsafe` code in a second file, needs a new decision of the owner.
//!
//! The form of the `unsafe` blocks is fixed, so that a program can check it: each block is one of
//! the five calls and nothing else, each call is made in one place, and its arguments are names,
//! borrows and numbers that were prepared in safe code before it. Nothing is computed, called or
//! dereferenced inside a block.
#![allow(unsafe_code)]

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationByHandleW};
use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetProcessTimes;

/// The control code that sets or clears the sparse attribute of a file (`winioctl.h`).
const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

/// The flag with which a volume says that it supports sparse files (`winnt.h`).
pub(crate) const FILE_SUPPORTS_SPARSE_FILES: u32 = 0x0000_0040;

/// The longest name Windows writes into a name buffer, with its terminator (`MAX_PATH + 1`).
const NAME_LENGTH: usize = 261;

/// The pseudo handle that stands for the calling process wherever a process handle is asked for.
/// It is what `GetCurrentProcess` returns, a constant that needs no call and is never closed.
const THIS_PROCESS: HANDLE = std::ptr::without_provenance_mut(usize::MAX);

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

/// The bytes that the user of this process may still write to the volume that holds `folder`.
pub(crate) fn free_bytes(folder: &Path) -> io::Result<u64> {
    let mut wide: Vec<u16> = folder.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path contains a zero character",
        ));
    }
    wide.push(0);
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
    }
}
