//! A limited-query handle pins one process for capture or app activation.
use std::{
    ffi::OsString,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, WAIT_TIMEOUT},
    System::Threading::*,
};

pub struct Process(OwnedHandle);
impl Process {
    pub fn open(pid: u32) -> Option<Self> {
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return None;
        }
        Some(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    pub fn creation_time(&self) -> Option<u64> {
        let mut start = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if unsafe {
            GetProcessTimes(
                self.0.as_raw_handle(),
                &mut start,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        } == 0
        {
            return None;
        }
        Some((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
    }

    pub fn image(&self) -> Option<PathBuf> {
        let mut buffer = vec![0u16; 32768];
        let mut len = buffer.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(
                self.0.as_raw_handle(),
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &mut len,
            )
        } == 0
        {
            return None;
        }
        Some(OsString::from_wide(&buffer[..len as usize]).into())
    }

    pub fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}
