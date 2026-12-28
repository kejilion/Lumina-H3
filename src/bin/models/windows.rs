//! Kernel32 calls missing from stable std::fs on Windows.
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

#[repr(C)]
#[derive(Default)]
struct FileStandardInfo {
    allocation_size: i64,
    end_of_file: i64,
    links: u32,
    delete_pending: u8,
    directory: u8,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDiskFreeSpaceExW(
        path: *const u16,
        free: *mut u64,
        total: *mut u64,
        total_free: *mut u64,
    ) -> i32;
    fn GetFileInformationByHandleEx(
        file: *mut c_void,
        class: i32,
        info: *mut FileStandardInfo,
        size: u32,
    ) -> i32;
    fn MoveFileW(from: *const u16, to: *const u16) -> i32;
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub fn free_space(root: &Path) -> io::Result<u64> {
    let mut free = 0;
    if unsafe {
        GetDiskFreeSpaceExW(
            wide(root).as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

pub fn single_file(file: &File) -> io::Result<bool> {
    let mut info = FileStandardInfo::default();
    // FileStandardInfo = 1. Inspect the actual open handle, not a second path lookup.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            1,
            &mut info,
            size_of::<FileStandardInfo>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.links == 1 && info.directory == 0 && file.metadata()?.file_attributes() & 0x400 == 0)
}

pub fn publish(from: &Path, to: &Path) -> io::Result<()> {
    // MoveFileW fails if another download created the target during verification.
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
