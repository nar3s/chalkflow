//! Per-sharing-session wakeup. The anonymous owner of a new event can be
//! Administrators, so build the DACL from TokenUser explicitly.
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree, WAIT_OBJECT_0},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    System::Threading::{
        CreateEventW, GetCurrentProcess, OpenEventW, OpenProcessToken, SetEvent,
        WaitForSingleObject, EVENT_MODIFY_STATE,
    },
};

pub struct Signal(OwnedHandle);

fn name(session: &str) -> Vec<u16> {
    format!("Local\\ProofCompanion-{session}\0")
        .encode_utf16()
        .collect()
}

fn current_sid() -> io::Result<String> {
    // SAFETY: the aligned token buffer owns the SID until conversion completes.
    // Both the token and the string allocation are released on all paths.
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = [0usize; 128];
        let mut size = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of::<[usize; 128]>() as u32,
            &mut size,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut raw = ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
        LocalFree(raw.cast());
        Ok(sid)
    }
}

impl Signal {
    pub fn create(session: &str) -> io::Result<Self> {
        let acl: Vec<_> = format!("D:P(A;;GA;;;{})\0", current_sid()?)
            .encode_utf16()
            .collect();
        // SAFETY: CreateEvent copies the descriptor before LocalFree. The
        // handle is non-inheritable and owned exactly once.
        unsafe {
            let mut descriptor = ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let attr = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateEventW(&attr, 0, 0, name(session).as_ptr());
            let err = io::Error::last_os_error();
            LocalFree(descriptor);
            if handle.is_null() {
                return Err(err);
            }
            Ok(Self(OwnedHandle::from_raw_handle(handle)))
        }
    }
    pub fn wait(&self, ms: u32) -> bool {
        // SAFETY: self keeps the event alive until the wait returns.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), ms) == WAIT_OBJECT_0 }
    }
    pub fn wake(session: &str) {
        // SAFETY: OpenEvent returns a new handle closed after the signal.
        unsafe {
            let handle = OpenEventW(EVENT_MODIFY_STATE, 0, name(session).as_ptr());
            if !handle.is_null() {
                SetEvent(handle);
                CloseHandle(handle);
            }
        }
    }
}
