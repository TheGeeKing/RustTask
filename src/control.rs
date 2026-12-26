//! What can be done to a process or a session beyond ending it.
use crate::sys::{EndError, Key, Process, from_wide_ptr, last_error, wide};
use std::{fs, io, mem, os::windows::io::AsRawHandle, path::PathBuf, ptr};
use windows_sys::Win32::{
    Foundation::*,
    Security::*,
    System::{LibraryLoader::*, RemoteDesktop::*, Threading::*},
    UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
};

/// Priority classes, highest first.
pub const PRIORITIES: [(&str, PROCESS_CREATION_FLAGS); 6] = [
    ("Realtime", REALTIME_PRIORITY_CLASS),
    ("High", HIGH_PRIORITY_CLASS),
    ("Above normal", ABOVE_NORMAL_PRIORITY_CLASS),
    ("Normal", NORMAL_PRIORITY_CLASS),
    ("Below normal", BELOW_NORMAL_PRIORITY_CLASS),
    ("Low", IDLE_PRIORITY_CLASS),
];

/// The priority class of a process, one of [`PRIORITIES`].
pub fn priority(key: Key) -> Option<u32> {
    let p = Process::open(key, 0).ok()?;
    // SAFETY: valid handle.
    Some(unsafe { GetPriorityClass(p.0) }).filter(|c| *c != 0)
}

/// # Errors
/// Fails when Windows won't let us change the process, or it is gone.
pub fn set_priority(key: Key, class: u32) -> Result<(), EndError> {
    let p = Process::open(key, PROCESS_SET_INFORMATION)?;
    // SAFETY: the handle has the right to change it.
    if unsafe { SetPriorityClass(p.0, class) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// The logical processors a process may use and those the PC has, as bit masks.
pub fn affinity(key: Key) -> Option<(usize, usize)> {
    let p = Process::open(key, 0).ok()?;
    let (mut own, mut all) = (0, 0);
    // SAFETY: valid handle and out pointers.
    let ok = unsafe { GetProcessAffinityMask(p.0, &mut own, &mut all) };
    // A process spread over several processor groups reports zero.
    (ok != 0 && own != 0).then_some((own, all))
}

/// # Errors
/// Fails when Windows won't let us change the process, or it is gone.
pub fn set_affinity(key: Key, mask: usize) -> Result<(), EndError> {
    let p = Process::open(key, PROCESS_SET_INFORMATION)?;
    // SAFETY: the handle has the right to change it.
    if unsafe { SetProcessAffinityMask(p.0, mask) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

/// `DOMAIN\user` without the domain, for a process we may ask about.
pub fn user_of(key: Key) -> Option<String> {
    let p = Process::open(key, 0).ok()?;
    let mut token = ptr::null_mut();
    let mut buf = [0u64; 32];
    // SAFETY: valid handles, closed once; the buffer fits a TOKEN_USER with the longest SID, and
    // the SID points into it.
    unsafe {
        if OpenProcessToken(p.0, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut n = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut n,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let (mut name, mut domain) = ([0u16; 257], [0u16; 257]);
        let (mut n, mut d, mut kind) = (257, 257, 0);
        let ok = LookupAccountSidW(
            ptr::null(),
            user.User.Sid,
            name.as_mut_ptr(),
            &mut n,
            domain.as_mut_ptr(),
            &mut d,
            &mut kind,
        );
        (ok != 0).then(|| from_wide_ptr(name.as_ptr()))
    }
}

/// Writes the whole memory of a process to a file in the temporary folder.
///
/// # Errors
/// Fails when Windows won't let us read the process, or the disk is full.
pub fn create_dump(key: Key, name: &str) -> io::Result<PathBuf> {
    type MiniDumpWriteDump =
        unsafe extern "system" fn(HANDLE, u32, HANDLE, i32, *const u8, *const u8, *const u8) -> i32;
    const FULL_MEMORY: i32 = 2;
    let p = Process::open(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let stem = name.strip_suffix(".exe").unwrap_or(name);
    let mut n = 1;
    let (file, path) = loop {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        let path = std::env::temp_dir().join(format!("{stem}{suffix}.DMP"));
        match fs::File::create_new(&path) {
            Ok(f) => break (f, path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    };
    // Loaded on demand: the library would slow down every start for a rare command.
    // SAFETY: the signature is the documented one; every handle outlives the call.
    let written = unsafe {
        let library = LoadLibraryExW(
            wide("dbghelp.dll").as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        match GetProcAddress(library, c"MiniDumpWriteDump".as_ptr().cast()) {
            Some(f) => {
                let write =
                    mem::transmute::<unsafe extern "system" fn() -> isize, MiniDumpWriteDump>(f);
                let none = ptr::null();
                let file = file.as_raw_handle();
                write(p.0, key.pid, file, FULL_MEMORY, none, none, none) != 0
            }
            None => false,
        }
    };
    if written {
        return Ok(path);
    }
    let error = io::Error::last_os_error();
    drop(file);
    // Half a dump is of no use; the error above matters more than failing to remove it.
    let _ = fs::remove_file(&path);
    Err(error)
}

/// Someone signed in to this PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: u32,
    pub user: String,
    pub connected: bool,
}

/// Every session with a user in it.
pub fn sessions() -> Vec<Session> {
    let (mut list, mut n) = (ptr::null_mut(), 0);
    // SAFETY: Windows allocates the list, which holds `n` entries until it is freed.
    unsafe {
        if WTSEnumerateSessionsW(ptr::null_mut(), 0, 1, &mut list, &mut n) == 0 {
            return Vec::new();
        }
        let out = std::slice::from_raw_parts(list, n as usize)
            .iter()
            .filter_map(|s| {
                let (mut text, mut bytes) = (ptr::null_mut(), 0);
                if WTSQuerySessionInformationW(
                    ptr::null_mut(),
                    s.SessionId,
                    WTSUserName,
                    &mut text,
                    &mut bytes,
                ) == 0
                {
                    return None;
                }
                let user = from_wide_ptr(text);
                WTSFreeMemory(text.cast());
                (!user.is_empty()).then_some(Session {
                    id: s.SessionId,
                    user,
                    connected: s.State == WTSActive,
                })
            })
            .collect();
        WTSFreeMemory(list.cast());
        out
    }
}

/// Disconnects a session and leaves its programs running, or signs its user off.
///
/// # Errors
/// Other users' sessions need administrator rights.
pub fn end_session(id: u32, sign_off: bool) -> io::Result<()> {
    // SAFETY: takes plain numbers; null means this PC.
    let ok = unsafe {
        if sign_off {
            WTSLogoffSession(ptr::null_mut(), id, 0)
        } else {
            WTSDisconnectSession(ptr::null_mut(), id, 0)
        }
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The Windows Explorer that draws the desktop and taskbar.
pub fn shell_pid() -> Option<u32> {
    let mut pid = 0;
    // SAFETY: valid out pointer; a missing window yields zero.
    unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
    (pid != 0).then_some(pid)
}
