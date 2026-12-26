//! Background threads. Each leaves its latest result in [`Shared`] and pokes the window.
use snaptask::{gpu::*, startup, sys::*};
use std::{
    collections::{HashMap, HashSet},
    mem, ptr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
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

const VISIBLE_EVERY: Duration = Duration::from_secs(1);
const HIDDEN_EVERY: Duration = Duration::from_secs(5);
const SERVICES_EVERY: Duration = Duration::from_secs(5);

/// What a program file says about itself. `icon` is 0 when it has none.
#[derive(Clone, Default)]
pub struct FileInfo {
    pub path: String,
    pub icon: isize,
    pub title: String,
    pub company: String,
}

pub struct StartupItem {
    pub entry: startup::Entry,
    pub file: FileInfo,
}

enum Request {
    Details(Vec<Key>),
    /// Reload services and startup entries now.
    Tables,
}

#[derive(Default)]
pub struct Shared {
    pub snapshot: Mutex<Option<Snapshot>>,
    pub gpu: Mutex<Option<GpuLoad>>,
    pub details: Mutex<Vec<(Key, FileInfo)>>,
    pub services: Mutex<Option<Vec<Service>>>,
    pub startup: Mutex<Option<Vec<StartupItem>>>,
    /// Outcome of the last service command.
    pub answer: Mutex<Option<String>>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a single assignment, so a poisoned value is still whole.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Handles to the running threads.
pub struct Workers {
    pub shared: Arc<Shared>,
    window: isize,
    sampler: Sender<bool>,
    gpu: Sender<bool>,
    files: Sender<Request>,
}

// Sending to a worker fails only if its thread is gone; there is nothing left to ask then.
impl Workers {
    pub fn start(window: isize, sampler: Sampler) -> Self {
        let shared = Arc::new(Shared::default());
        let (sampler_tx, sampler_rx) = channel();
        let (gpu_tx, gpu_rx) = channel();
        let (files_tx, files_rx) = channel();
        let s = Arc::clone(&shared);
        thread::spawn(move || sample_loop(window, &s, &sampler_rx, sampler));
        let s = Arc::clone(&shared);
        thread::spawn(move || gpu_loop(window, &s, &gpu_rx));
        let s = Arc::clone(&shared);
        thread::spawn(move || file_loop(window, &s, &files_rx));
        Self {
            shared,
            window,
            sampler: sampler_tx,
            gpu: gpu_tx,
            files: files_tx,
        }
    }

    /// Refreshes at once, then at the pace that suits a visible or hidden window.
    pub fn set_visible(&self, visible: bool) {
        let _ = self.sampler.send(visible);
        let _ = self.gpu.send(visible);
    }

    pub fn request_details(&self, keys: Vec<Key>) {
        let _ = self.files.send(Request::Details(keys));
    }

    pub fn request_tables(&self) {
        let _ = self.files.send(Request::Tables);
    }

    /// Starts or stops a service on its own thread: Windows may take many seconds to answer.
    pub fn control_service(&self, name: String, start: bool) {
        let (shared, files, window) = (Arc::clone(&self.shared), self.files.clone(), self.window);
        thread::spawn(move || {
            let verb = if start { "start" } else { "stop" };
            let text = match control_service(&name, start) {
                Ok(()) => format!("Asked {name} to {verb}."),
                Err(e) if e.raw_os_error() == Some(5) => {
                    format!(
                        "Couldn't {verb} {name}: access denied (try running SnapTask as administrator)."
                    )
                }
                Err(e) => format!("Couldn't {verb} {name}: {e}"),
            };
            *lock(&shared.answer) = Some(text);
            notify(window, WM_ANSWER);
            // Most services settle within a second.
            thread::sleep(Duration::from_secs(1));
            let _ = files.send(Request::Tables);
        });
    }
}

fn notify(window: isize, message: u32) {
    // SAFETY: posting to a window that is gone fails harmlessly.
    unsafe { PostMessageW(window as _, message, 0, 0) };
}

fn sample_loop(window: isize, shared: &Shared, rx: &Receiver<bool>, mut sampler: Sampler) {
    // The first wait is short: rates need a second sample to exist at all.
    let (mut every, mut visible) = (Duration::from_millis(300), true);
    loop {
        match rx.recv_timeout(every) {
            Ok(v) => visible = v,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        every = if visible { VISIBLE_EVERY } else { HIDDEN_EVERY };
        if let Ok(snapshot) = sampler.sample() {
            *lock(&shared.snapshot) = Some(snapshot);
            notify(window, WM_SNAPSHOT);
        }
    }
}

fn gpu_loop(window: isize, shared: &Shared, rx: &Receiver<bool>) {
    let Some(mut monitor) = GpuMonitor::open() else {
        return;
    };
    let mut visible = true;
    loop {
        let message = if visible {
            rx.recv_timeout(VISIBLE_EVERY)
        } else {
            rx.recv().map_err(Into::into)
        };
        match message {
            Ok(v) => visible = v,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if visible && let Some(load) = monitor.sample() {
            *lock(&shared.gpu) = Some(load);
            notify(window, WM_GPU);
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
            *lock(&shared.services) = Some(services());
            services_at = Some(Instant::now());
            notify(window, WM_DETAILS);
        }
        if let Some(keys) = keys {
            let current: HashSet<Key> = keys.iter().copied().collect();
            done.retain(|k| current.contains(k));
            let mut batch = Vec::new();
            for key in keys {
                if done.insert(key)
                    && let Some(path) = image_path(key)
                {
                    batch.push((key, describe(&path, &mut files)));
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

fn describe(path: &str, known: &mut HashMap<String, FileInfo>) -> FileInfo {
    if let Some(f) = known.get(path) {
        return f.clone();
    }
    let (title, company) = version_info(path).unwrap_or_default();
    let info = FileInfo {
        path: path.to_string(),
        icon: file_icon(path),
        title,
        company,
    };
    known.insert(path.to_string(), info.clone());
    info
}

fn file_icon(path: &str) -> isize {
    let path = wide(path);
    let mut info = SHFILEINFOW::default();
    // SAFETY: NUL-terminated path and a struct of the size given. Icons are cached for the app's life.
    unsafe {
        SHGetFileInfoW(
            path.as_ptr(),
            0,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON,
        )
    };
    info.hIcon as isize
}
