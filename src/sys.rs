//! Process snapshots, service names and process termination.
use std::{
    collections::{HashMap, HashSet},
    fmt, ptr,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Dwm::*,
    Storage::FileSystem::*,
    System::{ProcessStatus::*, Services::*, SystemInformation::*, Threading::*},
    UI::WindowsAndMessaging::*,
};

/// Identifies one process for good: Windows reuses PIDs, so the start time is part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    /// Start time, in 100 ns units.
    pub created: i64,
    pub pid: u32,
}

#[derive(Clone, Debug)]
pub struct Proc {
    pub key: Key,
    pub parent: u32,
    pub name: String,
    /// Percent of the whole machine.
    pub cpu: f32,
    /// Private working set in bytes, the figure Task Manager shows.
    pub memory: u64,
    /// Bytes per second read and written, all I/O included.
    pub io: f64,
    pub threads: u32,
    pub handles: u32,
    /// The sign-in session it belongs to; services run in session 0.
    pub session: u32,
    /// Every thread is suspended, as Windows does to Store apps out of view.
    pub suspended: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub procs: Vec<Proc>,
    pub cpu: f32,
    /// Processes with a window of their own: the "Apps" group.
    pub apps: HashSet<u32>,
    /// Processes whose window stopped answering.
    pub hung: HashSet<u32>,
}

#[repr(C)]
struct UnicodeString {
    len: u16,
    max: u16,
    buf: *const u16,
}

/// Head of SYSTEM_PROCESS_INFORMATION, up to the fields used here (x64).
#[repr(C)]
struct RawProc {
    next: u32,
    threads: u32,
    private_ws: i64,
    _faults: [u32; 2],
    _cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    name: UnicodeString,
    _priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    _to_io: [usize; 16],
    read: i64,
    written: i64,
    _other: i64,
}
const _: () = assert!(std::mem::offset_of!(RawProc, pid) == 80);
const _: () = assert!(std::mem::offset_of!(RawProc, read) == 232);
const _: () = assert!(size_of::<RawProc>() == 256);

/// SYSTEM_THREAD_INFORMATION; a process record is followed by one for each thread.
#[repr(C)]
struct RawThread {
    _before: [u32; 17],
    state: u32,
    wait_reason: u32,
    _pad: u32,
}
const _: () = assert!(size_of::<RawThread>() == 80);

#[link(name = "ntdll")]
unsafe extern "system" {
    pub(crate) fn NtQuerySystemInformation(
        class: i32,
        buf: *mut u8,
        len: u32,
        need: *mut u32,
    ) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn IsProcessCritical(process: HANDLE, critical: *mut i32) -> i32;
}

/// Takes snapshots and turns counters into rates between two of them.
pub struct Sampler {
    buf: Vec<u64>,
    previous: HashMap<Key, (i64, i64)>,
    idle: i64,
    at: Option<Instant>,
    cpus: f64,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        // SAFETY: takes no pointers.
        let cpus = unsafe { GetActiveProcessorCount(0xffff) }.max(1);
        Self {
            buf: vec![0; 256 * 1024],
            previous: HashMap::new(),
            idle: 0,
            at: None,
            cpus: f64::from(cpus),
        }
    }

    /// Lists every process. CPU and I/O are zero on the first call.
    ///
    /// # Errors
    /// Returns the NTSTATUS when Windows refuses the query.
    pub fn sample(&mut self) -> Result<Snapshot, i32> {
        loop {
            let mut need = 0;
            // SAFETY: the buffer is writable for the length given.
            let status = unsafe {
                NtQuerySystemInformation(
                    5,
                    self.buf.as_mut_ptr().cast(),
                    (self.buf.len() * 8) as u32,
                    &mut need,
                )
            };
            match status {
                STATUS_INFO_LENGTH_MISMATCH => self.buf.resize((need as usize + 128 * 1024) / 8, 0),
                s if s < 0 => return Err(s),
                _ => break,
            }
        }
        let now = Instant::now();
        let secs = self
            .at
            .map(|t| now.duration_since(t).as_secs_f64().max(0.001));
        let mut counters = HashMap::with_capacity(self.previous.len() + 32);
        let mut snap = Snapshot::default();
        let mut offset = 0;
        loop {
            // SAFETY: the kernel filled the buffer with a chain of 8-aligned records linked by `next`.
            let raw = unsafe { &*self.buf.as_ptr().cast::<u8>().add(offset).cast::<RawProc>() };
            let cpu_time = raw.user + raw.kernel;
            if raw.pid == 0 {
                if let Some(s) = secs {
                    let idle = (cpu_time - self.idle) as f64 / 1e7 / s / self.cpus;
                    snap.cpu = ((1.0 - idle) * 100.0).clamp(0.0, 100.0) as f32;
                }
                self.idle = cpu_time;
            } else {
                let key = Key {
                    created: raw.created,
                    pid: raw.pid as u32,
                };
                let io = raw.read.wrapping_add(raw.written);
                let (mut cpu, mut rate) = (0.0, 0.0);
                if let (Some(s), Some((old_cpu, old_io))) = (secs, self.previous.get(&key)) {
                    cpu = ((cpu_time - old_cpu) as f64 / 1e5 / s / self.cpus).clamp(0.0, 100.0)
                        as f32;
                    rate = (io.wrapping_sub(*old_io)).max(0) as f64 / s;
                }
                counters.insert(key, (cpu_time, io));
                let name = if raw.name.buf.is_null() {
                    "System".into()
                } else {
                    // SAFETY: the name points into the same buffer, `len` bytes long.
                    String::from_utf16_lossy(unsafe {
                        std::slice::from_raw_parts(raw.name.buf, usize::from(raw.name.len) / 2)
                    })
                };
                // SAFETY: the kernel puts `threads` records right behind the process record; both are
                // plain numbers and 8-aligned.
                let threads = unsafe {
                    std::slice::from_raw_parts(
                        ptr::from_ref(raw).add(1).cast::<RawThread>(),
                        raw.threads as usize,
                    )
                };
                const WAITING: u32 = 5;
                const SUSPENDED: u32 = 5;
                snap.procs.push(Proc {
                    key,
                    parent: raw.parent as u32,
                    name,
                    cpu,
                    memory: raw.private_ws.max(0) as u64,
                    io: rate,
                    threads: raw.threads,
                    handles: raw.handles,
                    session: raw.session,
                    suspended: !threads.is_empty()
                        && threads
                            .iter()
                            .all(|t| t.state == WAITING && t.wait_reason == SUSPENDED),
                });
            }
            if raw.next == 0 {
                break;
            }
            offset += raw.next as usize;
        }
        (snap.apps, snap.hung) = window_owners();
        self.previous = counters;
        self.at = Some(now);
        Ok(snap)
    }
}

/// Physical memory as (used, total) bytes.
pub fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `m` is a valid struct with its length set.
    unsafe { GlobalMemoryStatusEx(&mut m) };
    (
        m.ullTotalPhys.saturating_sub(m.ullAvailPhys),
        m.ullTotalPhys,
    )
}

/// The processor's marketing name.
pub fn cpu_name() -> String {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let key = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";
    let bytes = crate::autostart::read(
        HKEY_LOCAL_MACHINE,
        key,
        "ProcessorNameString",
        RRF_RT_REG_SZ,
    )
    .unwrap_or_default();
    let text: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    String::from_utf16_lossy(&text)
        .trim_end_matches('\0')
        .trim()
        .to_string()
}

/// Machine-wide figures for the Performance tab.
#[derive(Clone, Copy, Debug, Default)]
pub struct Totals {
    pub threads: u32,
    pub handles: u32,
    pub committed: u64,
    pub commit_limit: u64,
    pub cached: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    pub uptime_secs: u64,
}

pub fn totals() -> Totals {
    let mut p = PERFORMANCE_INFORMATION::default();
    // SAFETY: a struct of the size given.
    let uptime_secs = unsafe {
        K32GetPerformanceInfo(&mut p, size_of::<PERFORMANCE_INFORMATION>() as u32);
        GetTickCount64() / 1000
    };
    let pages = |n: usize| (n * p.PageSize) as u64;
    Totals {
        threads: p.ThreadCount,
        handles: p.HandleCount,
        committed: pages(p.CommitTotal),
        commit_limit: pages(p.CommitLimit),
        cached: pages(p.SystemCache),
        paged_pool: pages(p.KernelPaged),
        nonpaged_pool: pages(p.KernelNonpaged),
        uptime_secs,
    }
}

/// PIDs that own a normal, visible, titled window, and those among them that stopped answering.
fn window_owners() -> (HashSet<u32>, HashSet<u32>) {
    type Found = (HashSet<u32>, HashSet<u32>);
    unsafe extern "system" fn visit(window: HWND, out: LPARAM) -> i32 {
        // SAFETY: `out` is the pair of sets passed below; the rest only reads window state.
        unsafe {
            let tool = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
            if IsWindowVisible(window) == 0
                || tool
                || !GetWindow(window, GW_OWNER).is_null()
                || GetWindowTextLengthW(window) == 0
            {
                return 1;
            }
            // Suspended Store apps keep "visible" windows that are not on any screen.
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
            if cloaked == 0 {
                let mut pid = 0;
                GetWindowThreadProcessId(window, &mut pid);
                let found = &mut *(out as *mut Found);
                found.0.insert(pid);
                if IsHungAppWindow(window) != 0 {
                    found.1.insert(pid);
                }
            }
        }
        1
    }
    let mut out = Found::default();
    // SAFETY: the callback runs only during this call, while `out` is alive.
    unsafe { EnumWindows(Some(visit), &raw mut out as LPARAM) };
    out
}

/// The description and company a program file carries.
pub fn version_info(path: &str) -> Option<(String, String)> {
    let path = wide(path);
    // SAFETY: the block is as large as Windows asked, and returned pointers stay inside it.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, block.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |name: &str| {
            let (mut data, mut len) = (ptr::null_mut(), 0u32);
            let ok = VerQueryValueW(
                block.as_ptr().cast(),
                wide(name).as_ptr(),
                &mut data,
                &mut len,
            );
            (ok != 0 && len > 0).then_some((data.cast::<u16>(), len as usize))
        };
        let (codes, _) = query("\\VarFileInfo\\Translation").filter(|(_, bytes)| *bytes >= 4)?;
        let language = format!(
            "{:04x}{:04x}",
            codes.read_unaligned(),
            codes.add(1).read_unaligned()
        );
        let text = |field: &str| {
            query(&format!("\\StringFileInfo\\{language}\\{field}"))
                .map(|(p, n)| String::from_utf16_lossy(std::slice::from_raw_parts(p, n)))
                .map(|s| s.split('\0').next().unwrap_or_default().trim().to_string())
                .unwrap_or_default()
        };
        Some((text("FileDescription"), text("CompanyName")))
    }
}

#[derive(Clone, Debug)]
pub struct Service {
    pub name: String,
    pub display: String,
    /// Zero when it is not running.
    pub pid: u32,
    pub state: u32,
    /// The shared host it runs in, such as `netsvcs`; empty when it has its own program.
    pub group: String,
}

impl Service {
    pub fn state_name(&self) -> &'static str {
        match self.state {
            SERVICE_RUNNING => "Running",
            SERVICE_STOPPED => "Stopped",
            SERVICE_START_PENDING | SERVICE_CONTINUE_PENDING => "Starting",
            SERVICE_STOP_PENDING => "Stopping",
            SERVICE_PAUSED | SERVICE_PAUSE_PENDING => "Paused",
            _ => "Unknown",
        }
    }
}

/// Every installed service.
pub fn services() -> Vec<Service> {
    let mut out = Vec::new();
    let mut buf = vec![0u64; 32 * 1024];
    // SAFETY: the buffer is aligned and sized as declared; returned strings point into it
    // and are copied before the next call. The handle is closed once.
    unsafe {
        let scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ENUMERATE_SERVICE);
        if scm.is_null() {
            return out;
        }
        let mut resume = 0;
        loop {
            let (mut need, mut n) = (0, 0);
            let ok = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut need,
                &mut n,
                &mut resume,
                ptr::null(),
            );
            let items = std::slice::from_raw_parts(
                buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                n as usize,
            );
            out.extend(items.iter().map(|s| Service {
                name: from_wide_ptr(s.lpServiceName),
                display: from_wide_ptr(s.lpDisplayName),
                pid: s.ServiceStatusProcess.dwProcessId,
                state: s.ServiceStatusProcess.dwCurrentState,
                group: String::new(),
            }));
            if ok != 0 || n == 0 {
                break;
            }
        }
        CloseServiceHandle(scm);
    }
    out
}

/// The group a service shares its host process with, or an empty string.
pub fn service_group(name: &str) -> String {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let key = format!("SYSTEM\\CurrentControlSet\\Services\\{name}");
    let bytes = crate::autostart::read(HKEY_LOCAL_MACHINE, &key, "ImagePath", RRF_RT_REG_SZ)
        .unwrap_or_default();
    let text: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    group_in(&from_wide(&text)).to_string()
}

/// `netsvcs` in `C:\Windows\system32\svchost.exe -k netsvcs -p`.
fn group_in(command: &str) -> &str {
    let mut words = command.split_whitespace().skip_while(|w| *w != "-k");
    words.nth(1).unwrap_or_default()
}

/// Stops a service, waits for it, and starts it again.
///
/// # Errors
/// Returns the Windows error of the step that failed, or a timeout after 30 seconds.
pub fn restart_service(name: &str) -> std::io::Result<()> {
    control_service(name, false)?;
    for _ in 0..120 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        match control_service(name, true) {
            Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_ALREADY_RUNNING as i32) => {}
            result => return result,
        }
    }
    Err(std::io::ErrorKind::TimedOut.into())
}

/// Asks a service to start or stop. Starting can take many seconds, so keep it off the UI thread.
///
/// # Errors
/// Returns the Windows error, most often "access denied" without administrator rights.
pub fn control_service(name: &str, start: bool) -> std::io::Result<()> {
    // SAFETY: NUL-terminated name; each handle is closed once.
    unsafe {
        let scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let access = if start { SERVICE_START } else { SERVICE_STOP };
        let service = OpenServiceW(scm, wide(name).as_ptr(), access);
        let mut ok = 0;
        if !service.is_null() {
            let mut status = SERVICE_STATUS::default();
            ok = if start {
                StartServiceW(service, 0, ptr::null())
            } else {
                ControlService(service, SERVICE_CONTROL_STOP, &mut status)
            };
        }
        // Read before closing the handles, which may reset it.
        let error = std::io::Error::last_os_error();
        if !service.is_null() {
            CloseServiceHandle(service);
        }
        CloseServiceHandle(scm);
        if ok != 0 { Ok(()) } else { Err(error) }
    }
}

/// NUL-terminated UTF-16, as Windows wants its strings.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The text of a fixed-size buffer, up to its first NUL.
pub(crate) fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// # Safety
/// `p` must point to a NUL-terminated UTF-16 string.
pub(crate) unsafe fn from_wide_ptr(p: *const u16) -> String {
    let mut n = 0;
    // SAFETY: guaranteed by the caller.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

pub(crate) struct Process(pub(crate) HANDLE);

impl Process {
    /// Opens the process only if it is still the one `key` names.
    pub(crate) fn open(key: Key, access: u32) -> Result<Self, EndError> {
        // SAFETY: plain FFI calls; the handle is owned by the returned value.
        unsafe {
            let h = OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid);
            if h.is_null() {
                return Err(EndError::last());
            }
            let p = Self(h);
            let mut t = [FILETIME::default(); 4];
            let [c, e, k, u] = &mut t;
            if GetProcessTimes(h, c, e, k, u) == 0 {
                return Err(EndError::last());
            }
            let created = (i64::from(t[0].dwHighDateTime) << 32) | i64::from(t[0].dwLowDateTime);
            if created == key.created {
                Ok(p)
            } else {
                Err(EndError::Gone)
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and owned.
        unsafe { CloseHandle(self.0) };
    }
}

/// Full path of the program, when Windows lets us read it.
pub fn image_path(key: Key) -> Option<String> {
    let p = match Process::open(key, 0) {
        Ok(p) => p,
        // Protected and elevated processes can't be opened, but the kernel still names their file.
        Err(EndError::Denied) => return crate::hardware::image_path_by_pid(key.pid),
        Err(_) => return None,
    };
    let mut buf = vec![0u16; 32768];
    let mut n = buf.len() as u32;
    // SAFETY: the buffer is `n` characters long.
    let ok = unsafe { QueryFullProcessImageNameW(p.0, 0, buf.as_mut_ptr(), &mut n) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

/// The error of the Windows call that just failed.
pub(crate) fn last_error() -> EndError {
    EndError::last()
}

/// Why a process could not be ended or changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndError {
    /// It has already exited, or its PID now belongs to another process.
    Gone,
    Denied,
    /// Ending it would crash Windows.
    Critical,
    Os(u32),
}

impl EndError {
    fn last() -> Self {
        // SAFETY: reads thread-local state only.
        match unsafe { GetLastError() } {
            ERROR_INVALID_PARAMETER => Self::Gone,
            ERROR_ACCESS_DENIED => Self::Denied,
            e => Self::Os(e),
        }
    }
}

impl fmt::Display for EndError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("it has already exited"),
            Self::Denied => f.write_str("access denied (try running RustTask as administrator)"),
            Self::Critical => f.write_str("Windows needs it to keep running"),
            Self::Os(e) => write!(f, "Windows error {e}"),
        }
    }
}

impl std::error::Error for EndError {}

/// Whether ending this process would crash Windows.
///
/// # Errors
/// Fails when Windows will not say; callers must then leave the process alone.
pub fn is_critical(key: Key) -> Result<bool, EndError> {
    if key.pid <= 4 {
        return Ok(true);
    }
    let p = Process::open(key, 0)?;
    let mut critical = 0;
    // SAFETY: valid handle and out pointer.
    if unsafe { IsProcessCritical(p.0, &mut critical) } == 0 {
        return Err(EndError::last());
    }
    Ok(critical != 0)
}

/// Ends one process immediately.
///
/// # Errors
/// See [`EndError`]; critical processes are always refused.
pub fn end_process(key: Key) -> Result<(), EndError> {
    if is_critical(key)? {
        return Err(EndError::Critical);
    }
    let p = Process::open(key, PROCESS_TERMINATE)?;
    // SAFETY: the handle has terminate rights.
    if unsafe { TerminateProcess(p.0, 1) } == 0 {
        // A process that is already exiting refuses with "access denied".
        let err = EndError::last();
        let mut code = 0;
        // SAFETY: valid handle and out pointer.
        if unsafe { GetExitCodeProcess(p.0, &mut code) } != 0 && code != STILL_ACTIVE as u32 {
            return Err(EndError::Gone);
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_service_group() {
        let host = r"C:\Windows\system32\svchost.exe -k netsvcs -p";
        assert_eq!(group_in(host), "netsvcs");
        assert_eq!(group_in(r"C:\Windows\System32\spoolsv.exe"), "");
    }
}
