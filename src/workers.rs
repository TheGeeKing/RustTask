//! Background threads. Each leaves its latest result in [`Shared`] and pokes the window.
use rusttask::{
    control::*,
    gpu::*,
    hardware::*,
    settings::Setting,
    startup,
    sys::*,
    update::{self, Source, Version},
};
use std::{
    collections::{HashMap, HashSet},
    mem, ptr,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{System::Com::*, UI::Shell::*, UI::WindowsAndMessaging::*};

pub const WM_SNAPSHOT: u32 = WM_APP + 1;
pub const WM_GPU: u32 = WM_APP + 2;
pub const WM_DETAILS: u32 = WM_APP + 3;
pub const WM_ANSWER: u32 = WM_APP + 4;
pub const WM_HARDWARE: u32 = WM_APP + 5;

const HIDDEN_EVERY: Duration = Duration::from_secs(5);
const SERVICES_EVERY: Duration = Duration::from_secs(5);
/// Late enough to stay out of the way of the start.
const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(30);
const UPDATE_CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// What a program file says about itself. `icon` is 0 when it has none.
#[derive(Clone, Default)]
pub struct FileInfo {
    pub path: String,
    pub icon: isize,
    pub title: String,
    pub company: String,
}

/// What was found out about one process.
pub struct Details {
    pub key: Key,
    pub file: FileInfo,
    pub user: String,
}

/// How often to take samples; `None` rests until the next message.
#[derive(Clone, Copy, Default)]
struct Pace {
    every: Option<Duration>,
    /// Take one right away.
    now: bool,
}

pub struct StartupItem {
    pub entry: startup::Entry,
    pub file: FileInfo,
}

enum Request {
    Details(Vec<Key>),
    /// Reload services, sessions and startup entries now.
    Tables,
}

#[derive(Default)]
pub struct Shared {
    pub snapshot: Mutex<Option<Snapshot>>,
    pub gpu: Mutex<Option<GpuLoad>>,
    pub machine: Mutex<Option<Machine>>,
    pub adapters: Mutex<Option<Vec<Adapter>>>,
    pub hardware: Mutex<Option<Reading>>,
    pub sessions: Mutex<Option<Vec<Session>>>,
    pub details: Mutex<Vec<Details>>,
    pub services: Mutex<Option<Vec<Service>>>,
    pub startup: Mutex<Option<Vec<StartupItem>>>,
    /// Outcome of the last command that ran in the background.
    pub answer: Mutex<Option<String>>,
    /// The version that takes over at the next start.
    pub update: Mutex<Option<Version>>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a single assignment, so a poisoned value is still whole.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

/// Handles to the running threads.
pub struct Workers {
    pub shared: Arc<Shared>,
    window: isize,
    sampler: Sender<Pace>,
    gpu: Sender<Pace>,
    hardware: Sender<Pace>,
    files: Sender<Request>,
    updates: Sender<()>,
}

// Sending to a worker fails only if its thread is gone; there is nothing left to ask then.
impl Workers {
    /// `every` is the pace of a visible window.
    pub fn start(window: isize, sampler: Sampler, every: Option<Duration>) -> Self {
        let shared = Arc::new(Shared::default());
        let (sampler_tx, sampler_rx) = channel();
        let (gpu_tx, gpu_rx) = channel();
        let (hardware_tx, hardware_rx) = channel();
        let (files_tx, files_rx) = channel();
        let (updates_tx, updates_rx) = channel();
        let pace = Pace { every, now: false };
        let s = Arc::clone(&shared);
        thread::spawn(move || sample_loop(window, &s, &sampler_rx, sampler, pace));
        let s = Arc::clone(&shared);
        thread::spawn(move || gpu_loop(window, &s, &gpu_rx, pace));
        let s = Arc::clone(&shared);
        thread::spawn(move || hardware_loop(window, &s, &hardware_rx, pace));
        let s = Arc::clone(&shared);
        thread::spawn(move || file_loop(window, &s, &files_rx));
        let s = Arc::clone(&shared);
        thread::spawn(move || update_loop(window, &s, &updates_rx));
        Self {
            shared,
            window,
            sampler: sampler_tx,
            gpu: gpu_tx,
            hardware: hardware_tx,
            files: files_tx,
            updates: updates_tx,
        }
    }

    /// Workers that never do anything.
    pub fn idle() -> Self {
        Self {
            shared: Arc::default(),
            window: 0,
            sampler: channel().0,
            gpu: channel().0,
            hardware: channel().0,
            files: channel().0,
            updates: channel().0,
        }
    }

    /// Refreshes at once, then at the given pace; a hidden window needs little.
    pub fn set_pace(&self, visible: bool, every: Option<Duration>) {
        let hidden = every.map(|_| HIDDEN_EVERY);
        let pace = Pace {
            every: if visible { every } else { hidden },
            now: true,
        };
        let _ = self.sampler.send(pace);
        let _ = self.hardware.send(pace);
        // GPU counters are the costly ones, so they rest while nobody looks.
        let _ = self.gpu.send(if visible { pace } else { Pace::default() });
    }

    pub fn request_details(&self, keys: Vec<Key>) {
        let _ = self.files.send(Request::Details(keys));
    }

    pub fn request_tables(&self) {
        let _ = self.files.send(Request::Tables);
    }

    /// Looks for a newer release now and says how it went.
    pub fn check_for_updates(&self) {
        let _ = self.updates.send(());
    }

    /// Starts or stops a service on its own thread: Windows may take many seconds to answer.
    pub fn control_service(&self, name: String, action: ServiceAction) {
        let files = self.files.clone();
        self.run(move || {
            let (verb, result) = match action {
                ServiceAction::Start => ("start", control_service(&name, true)),
                ServiceAction::Stop => ("stop", control_service(&name, false)),
                ServiceAction::Restart => ("restart", restart_service(&name)),
            };
            // Most services settle within a second.
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(1));
                let _ = files.send(Request::Tables);
            });
            match result {
                Ok(()) => format!("Asked {name} to {verb}."),
                Err(e) if e.raw_os_error() == Some(5) => {
                    format!(
                        "Couldn't {verb} {name}: access denied (try running RustTask as administrator)."
                    )
                }
                Err(e) => format!("Couldn't {verb} {name}: {e}"),
            }
        });
    }

    /// Runs something slow on its own thread and shows the text it returns.
    pub fn run(&self, job: impl FnOnce() -> String + Send + 'static) {
        let (shared, window) = (Arc::clone(&self.shared), self.window);
        thread::spawn(move || {
            *lock(&shared.answer) = Some(job());
            notify(window, WM_ANSWER);
        });
    }
}

fn notify(window: isize, message: u32) {
    // SAFETY: posting to a window that is gone fails harmlessly.
    unsafe { PostMessageW(window as _, message, 0, 0) };
}

/// Waits for the next sample. Returns whether to take one, or `None` when the app is closing.
fn wait(rx: &Receiver<Pace>, pace: &mut Pace) -> Option<bool> {
    let message = match pace.every {
        Some(every) => rx.recv_timeout(every),
        None => rx.recv().map_err(Into::into),
    };
    match message {
        Ok(next) => {
            *pace = next;
            Some(next.now)
        }
        Err(RecvTimeoutError::Timeout) => Some(true),
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

fn sample_loop(
    window: isize,
    shared: &Shared,
    rx: &Receiver<Pace>,
    mut sampler: Sampler,
    pace: Pace,
) {
    // The first wait is short: rates need a second sample to exist at all.
    let mut current = Pace {
        every: Some(Duration::from_millis(300)),
        now: false,
    };
    let mut first = true;
    while let Some(due) = wait(rx, &mut current) {
        if mem::take(&mut first) && !current.now {
            current = pace;
        }
        if due && let Ok(snapshot) = sampler.sample() {
            *lock(&shared.snapshot) = Some(snapshot);
            notify(window, WM_SNAPSHOT);
        }
    }
}

fn gpu_loop(window: isize, shared: &Shared, rx: &Receiver<Pace>, mut pace: Pace) {
    *lock(&shared.adapters) = Some(adapters());
    let Some(mut monitor) = GpuMonitor::open() else {
        return;
    };
    while let Some(due) = wait(rx, &mut pace) {
        if !due {
            monitor.rest();
        } else if let Some(load) = monitor.sample() {
            *lock(&shared.gpu) = Some(load);
            notify(window, WM_GPU);
        }
    }
}

fn hardware_loop(window: isize, shared: &Shared, rx: &Receiver<Pace>, mut pace: Pace) {
    let mut monitor = HardwareMonitor::new();
    // Disks and networks show up now; processor speed joins once the slow counters are open.
    let first = monitor.sample();
    *lock(&shared.machine) = Some(Machine::read());
    *lock(&shared.hardware) = Some(first);
    notify(window, WM_HARDWARE);
    monitor.open_counters();
    while let Some(due) = wait(rx, &mut pace) {
        if due {
            *lock(&shared.hardware) = Some(monitor.sample());
            notify(window, WM_HARDWARE);
        }
    }
}

fn file_loop(window: isize, shared: &Shared, rx: &Receiver<Request>) {
    // SAFETY: shell icon lookups need COM on their thread; it stays up for the thread's life.
    unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let mut files: HashMap<String, FileInfo> = HashMap::new();
    let mut done: HashSet<Key> = HashSet::new();
    let mut services_at: Option<Instant> = None;
    let mut startup_loaded = false;
    let mut groups: HashMap<String, String> = HashMap::new();
    while let Ok(first) = rx.recv() {
        let (mut keys, mut tables) = (None, false);
        // Only the newest process list matters.
        for request in std::iter::once(first).chain(rx.try_iter()) {
            match request {
                Request::Details(k) => keys = Some(k),
                Request::Tables => tables = true,
            }
        }
        if tables || services_at.is_none_or(|t| t.elapsed() > SERVICES_EVERY) {
            let mut list = services();
            for s in &mut list {
                let group = groups
                    .entry(s.name.clone())
                    .or_insert_with(|| service_group(&s.name));
                s.group.clone_from(group);
            }
            *lock(&shared.services) = Some(list);
            *lock(&shared.sessions) = Some(sessions());
            services_at = Some(Instant::now());
            notify(window, WM_DETAILS);
        }
        if let Some(keys) = keys {
            let current: HashSet<Key> = keys.iter().copied().collect();
            done.retain(|k| current.contains(k));
            let mut batch = Vec::new();
            for key in keys {
                if done.insert(key) {
                    let path = image_path(key).unwrap_or_default();
                    batch.push(Details {
                        key,
                        file: describe(&path, &mut files),
                        user: user_of(key).unwrap_or_default(),
                    });
                }
                // Icons come from disk one by one; show them as they arrive.
                if batch.len() >= 40 {
                    lock(&shared.details).extend(mem::take(&mut batch));
                    notify(window, WM_DETAILS);
                }
            }
            if !batch.is_empty() {
                lock(&shared.details).extend(batch);
                notify(window, WM_DETAILS);
            }
        }
        if tables || !startup_loaded {
            startup_loaded = true;
            let items = startup::list()
                .into_iter()
                .map(|entry| {
                    let file = describe(startup::program(&entry.command), &mut files);
                    StartupItem { entry, file }
                })
                .collect();
            *lock(&shared.startup) = Some(items);
            notify(window, WM_DETAILS);
        }
    }
}

/// Whether the user lets RustTask update itself.
pub fn updates_itself() -> bool {
    Setting::AutoUpdate.load() != Some(0)
}

/// Checks on its own once a day, and whenever asked. Ends once an update is in place: the next
/// one can only follow after a restart.
fn update_loop(window: isize, shared: &Shared, rx: &Receiver<()>) {
    let (Some(source), Ok(exe)) = (Source::official(), std::env::current_exe()) else {
        return;
    };
    let say = |text: String| {
        *lock(&shared.answer) = Some(text);
        notify(window, WM_ANSWER);
    };
    if update::clean_up(&exe) {
        say(format!("RustTask was updated to {}.", Version::current()));
    }
    let mut pause = FIRST_UPDATE_CHECK;
    loop {
        let asked = match rx.recv_timeout(pause) {
            Ok(()) => true,
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        pause = UPDATE_CHECK_EVERY;
        // The process that was replaced may have needed a moment to end.
        update::clean_up(&exe);
        if !asked && !updates_itself() {
            continue;
        }
        if update::is_unfinished(&exe) {
            // Another user's copy, for example, which shares the program file.
            if asked {
                say("RustTask was updated while another copy ran. Exit every copy, then start it again.".into());
            }
            continue;
        }
        let result = source.newer_than(Version::current()).and_then(|update| {
            let Some(update) = update else {
                return Ok(None);
            };
            update.install(&exe)?;
            Ok(Some(update.version()))
        });
        match result {
            Ok(Some(version)) => {
                *lock(&shared.update) = Some(version);
                say(format!(
                    "RustTask {version} is installed. Restart it from the Options menu to switch."
                ));
                return;
            }
            Ok(None) if asked => say(format!(
                "RustTask {} is the latest version.",
                Version::current()
            )),
            Err(e) if asked => say(format!("Couldn't update RustTask: {e}.")),
            // Without a program file, the next start would fail.
            Err(e @ update::Error::Stranded(_)) => say(format!("Couldn't update RustTask: {e}.")),
            // Nobody asked, so a failure is not worth a message; the next check is a day away.
            Ok(None) | Err(_) => {}
        }
    }
}

fn describe(path: &str, known: &mut HashMap<String, FileInfo>) -> FileInfo {
    if let Some(f) = known.get(path) {
        return f.clone();
    }
    let (title, company) = version_info(path).unwrap_or_default();
    let info = FileInfo {
        path: path.to_string(),
        icon: icon(path),
        title,
        company,
    };
    known.insert(path.to_string(), info.clone());
    info
}

/// The icon of a program file, or the general one.
pub fn icon(path: &str) -> isize {
    match file_icon(path) {
        0 => generic_icon(),
        icon => icon,
    }
}

/// The icon Windows gives programs that bring none.
fn generic_icon() -> isize {
    static ICON: OnceLock<isize> = OnceLock::new();
    *ICON.get_or_init(|| shell_icon(".exe", SHGFI_USEFILEATTRIBUTES))
}

fn file_icon(path: &str) -> isize {
    if path.is_empty() {
        0
    } else {
        shell_icon(path, 0)
    }
}

fn shell_icon(path: &str, how: SHGFI_FLAGS) -> isize {
    let path = wide(path);
    let mut info = SHFILEINFOW::default();
    // SAFETY: NUL-terminated path and a struct of the size given. Icons are cached for the app's life.
    unsafe {
        SHGetFileInfoW(
            path.as_ptr(),
            0,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON | how,
        )
    };
    info.hIcon as isize
}
