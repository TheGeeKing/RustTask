//! Drives the real program the way a user does: through its window.
//!
//! Every test runs its own copy on a desktop of its own that is never shown, with its own settings,
//! so nothing pops up and no other copy is touched. All of it ends with the test.
#![cfg(debug_assertions)] // Only debug builds can be set apart from an installed copy.

mod common;

use common::*;
use minisign::{KeyAlgorithm, KeyPair};
use rusttask::{control::priority, sys::*};
use std::{
    ffi::c_void,
    fs,
    io::Cursor,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    ptr,
    thread::sleep,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        Diagnostics::Debug::*, JobObjects::*, Memory::*, Registry::*, StationsAndDesktops::*,
        Threading::*,
    },
    UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const PATIENCE: Duration = Duration::from_secs(20);

// The numbers the program gives its controls and commands.
const SEARCH: i32 = 1;
const PRIMARY: i32 = 2;
const SECONDARY: i32 = 3;
const LIST: i32 = 5;
const EXIT: usize = 8;
const ON_TOP: usize = 13;
const BY_TYPE: usize = 16;
const TABS: i32 = 20;
const DUMP: usize = 40;
const UPDATE: usize = 56;
const RESTART: usize = 57;
const PRIORITY_BELOW_NORMAL: usize = 64;
const ROUTE: usize = 200;

const PROCESSES: i32 = 0;
const PERFORMANCE: i32 = 1;
const STARTUP: i32 = 2;
const USERS: i32 = 3;
const DETAILS: i32 = 4;
const SERVICES: i32 = 5;

/// Waits until `ready` has an answer.
fn wait<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    wait_for(PATIENCE, what, &mut ready)
}

fn wait_for<T>(patience: Duration, what: &str, ready: &mut dyn FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(answer) = ready() {
            return answer;
        }
        assert!(start.elapsed() < patience, "waited in vain: {what}");
        sleep(Duration::from_millis(50));
    }
}

struct Process {
    handle: HANDLE,
    pid: u32,
}

impl Process {
    /// The exit code, once it has ended.
    fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        // SAFETY: the handle is open as long as `self`.
        unsafe {
            (WaitForSingleObject(self.handle, 0) == WAIT_OBJECT_0
                && GetExitCodeProcess(self.handle, &mut code) != 0)
                .then_some(code)
        }
    }

    fn is_running(&self) -> bool {
        self.exit_code().is_none()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: our own handle, closed once.
        unsafe { CloseHandle(self.handle) };
    }
}

/// A place to run programs in, out of sight.
struct Stage {
    name: String,
    desktop: String,
    job: HANDLE,
    env: Vec<(&'static str, String)>,
    folder: Folder,
}

impl Stage {
    fn new(test: &str) -> Self {
        let name = format!("{test}{}", std::process::id());
        let desktop = format!("RustTaskTest-{name}");
        // SAFETY: NUL-terminated names and structs of the sizes given. The desktop stays open for
        // this thread, which has no windows, until the test program ends.
        let job = unsafe {
            let own = CreateDesktopW(
                wide(&desktop).as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                GENERIC_ALL,
                ptr::null(),
            );
            assert!(!own.is_null(), "no desktop");
            assert!(SetThreadDesktop(own) != 0, "desktop refused");
            // Ends everything inside when its handle closes, even if the test is cut short.
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            );
            assert!(set != 0, "job refused");
            job
        };
        let folder = Folder::new(test);
        let stage = Self {
            env: vec![("RUSTTASK_TEST", name.clone())],
            name,
            desktop,
            job,
            folder,
        };
        fs::copy(env!("CARGO_BIN_EXE_rusttask"), stage.exe()).expect("copy");
        stage
    }

    /// Named like no other, so that a test can't pick another copy from the list by mistake.
    fn exe(&self) -> PathBuf {
        self.folder.0.join(format!("rusttask-{}.exe", self.name))
    }

    fn run(&self, exe: &Path, args: &str) -> Process {
        let mut command = wide(&format!("\"{}\" {args}", exe.display()));
        let mut env: Vec<u16> = Vec::new();
        for (name, value) in std::env::vars() {
            env.extend(wide(&format!("{name}={value}")));
        }
        for (name, value) in &self.env {
            env.extend(wide(&format!("{name}={value}")));
        }
        env.push(0);
        let mut desktop = wide(&self.desktop);
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut made = PROCESS_INFORMATION::default();
        // SAFETY: NUL-terminated strings and valid structs that outlive the calls. It starts
        // suspended, so nothing it does can escape the job.
        unsafe {
            let ok = CreateProcessW(
                ptr::null(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_SUSPENDED
                    | CREATE_UNICODE_ENVIRONMENT
                    | DETACHED_PROCESS
                    | NORMAL_PRIORITY_CLASS,
                env.as_ptr().cast(),
                wide(&self.folder.0.display().to_string()).as_ptr(),
                &startup,
                &mut made,
            );
            assert!(ok != 0, "{}", std::io::Error::last_os_error());
            assert!(AssignProcessToJobObject(self.job, made.hProcess) != 0);
            ResumeThread(made.hThread);
            CloseHandle(made.hThread);
        }
        Process {
            handle: made.hProcess,
            pid: made.dwProcessId,
        }
    }

    /// Starts RustTask and waits for its window.
    fn open(&self, args: &str) -> App {
        let process = self.run(&self.exe(), args);
        self.attach(process, args.contains("--hidden"))
    }

    fn attach(&self, process: Process, hidden: bool) -> App {
        let pid = process.pid;
        let window = wait("a window", || {
            let window = self.window().filter(|w| owner(*w) == pid)?;
            // The controls follow a moment later, the list among the first.
            // SAFETY: looks up a child window.
            let list = unsafe { GetDlgItem(window, LIST) };
            (!list.is_null()).then_some(window)
        });
        let app = App { process, window };
        wait("a filled list", || (app.lines() > 0).then_some(()));
        if !hidden {
            // Taking the focus is the last step of a start.
            let search = app.control(SEARCH);
            wait("the focus", || (focus(app.window) == search).then_some(()));
        }
        app
    }

    fn window(&self) -> Option<HWND> {
        find_window(&format!("RustTaskWindowDev{}", self.name))
    }

    /// A harmless program with a name no other has. It starts a second one like itself.
    fn victim(&self) -> (String, Process) {
        let name = format!("victim-{}.exe", self.name);
        let exe = self.folder.0.join(&name);
        fs::copy(std::env::current_exe().expect("own path"), &exe).expect("copy");
        let process = self.run(&exe, "--ignored --exact stands_by");
        wait("both victims", || (count(&name) == 2).then_some(()));
        (name, process)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // SAFETY: our own handle and a NUL-terminated name.
        unsafe {
            TerminateJobObject(self.job, 1);
            CloseHandle(self.job);
            let key = format!("Software\\RustTaskDev{}", self.name);
            RegDeleteTreeW(HKEY_CURRENT_USER, wide(&key).as_ptr());
        }
        // Program files stay locked until their processes are gone.
        for _ in 0..100 {
            if fs::remove_dir_all(&self.folder.0).is_ok() || !self.folder.0.exists() {
                break;
            }
            sleep(Duration::from_millis(50));
        }
    }
}

fn find_window(class: &str) -> Option<HWND> {
    // SAFETY: NUL-terminated name; looks at this thread's desktop only.
    let w = unsafe { FindWindowW(wide(class).as_ptr(), ptr::null()) };
    (!w.is_null()).then_some(w)
}

/// The control of this window's program that gets the keys.
fn focus(window: HWND) -> HWND {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: valid pointers to a struct of the size it states.
    unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(window, ptr::null_mut()), &mut info) };
    info.hwndFocus
}

fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: valid out pointer.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

/// Sends a message, giving up on a program that hangs.
fn send(window: HWND, message: u32, w: usize, l: isize) -> usize {
    let mut answer = 0;
    // SAFETY: Windows carries text across processes; other pointers are the receiver's own.
    let ok = unsafe {
        SendMessageTimeoutW(window, message, w, l, SMTO_ABORTIFHUNG, 10_000, &mut answer)
    };
    assert!(ok != 0, "the window doesn't answer");
    answer
}

fn post(window: HWND, message: u32, w: usize) {
    // SAFETY: carries no pointers.
    assert!(unsafe { PostMessageW(window, message, w, 0) } != 0);
}

fn text(window: HWND) -> String {
    let mut buf = [0u16; 1024];
    let n = send(window, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize);
    String::from_utf16_lossy(&buf[..n])
}

fn is_visible(window: HWND) -> bool {
    // SAFETY: reads window state only.
    unsafe { IsWindowVisible(window) != 0 }
}

/// How many processes have this name.
fn count(name: &str) -> usize {
    let snapshot = Sampler::new().sample().expect("sample");
    snapshot.procs.iter().filter(|p| p.name == name).count()
}

/// RustTask, seen from outside.
struct App {
    process: Process,
    window: HWND,
}

impl App {
    fn control(&self, id: i32) -> HWND {
        // SAFETY: looks up a child window.
        let c = unsafe { GetDlgItem(self.window, id) };
        assert!(!c.is_null(), "no control {id}");
        c
    }

    fn child(&self, class: &str) -> HWND {
        // SAFETY: NUL-terminated name.
        let c = unsafe {
            FindWindowExW(
                self.window,
                ptr::null_mut(),
                wide(class).as_ptr(),
                ptr::null(),
            )
        };
        assert!(!c.is_null(), "no {class}");
        c
    }

    fn command(&self, id: usize) {
        post(self.window, WM_COMMAND, id);
    }

    fn click(&self, button: i32) {
        post(self.control(button), BM_CLICK, 0);
    }

    fn status(&self) -> String {
        text(self.child("Static"))
    }

    fn wait_status(&self, part: &str) {
        wait(&format!("status with '{part}'"), || {
            self.status().contains(part).then_some(())
        });
    }

    fn open_tab(&self, tab: i32, status: &str) {
        self.click(TABS + tab);
        self.wait_status(status);
    }

    fn search(&self, what: &str) {
        send(
            self.control(SEARCH),
            WM_SETTEXT,
            0,
            wide(what).as_ptr() as isize,
        );
    }

    /// The label of a button and whether it can be pressed.
    fn button(&self, id: i32) -> (String, bool) {
        let b = self.control(id);
        // SAFETY: reads window state only.
        (text(b), unsafe { IsWindowEnabled(b) } != 0)
    }

    fn lines(&self) -> usize {
        send(self.control(LIST), LVM_GETITEMCOUNT, 0, 0)
    }

    /// Hands the list an item in its own memory. Returns the text it left there.
    fn item(&self, message: u32, line: usize, mut item: LVITEMW) -> String {
        const LETTERS: usize = 256;
        let head = size_of::<LVITEMW>();
        let size = head + LETTERS * 2;
        // SAFETY: the block is in our own child process, large enough for the item and its text,
        // and freed before the handle closes.
        unsafe {
            let process = OpenProcess(
                PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE,
                0,
                self.process.pid,
            );
            assert!(!process.is_null(), "no access");
            let there = VirtualAllocEx(process, ptr::null(), size, MEM_COMMIT, PAGE_READWRITE);
            assert!(!there.is_null(), "no memory");
            item.pszText = there.byte_add(head).cast();
            item.cchTextMax = LETTERS as i32;
            let from = (&raw const item).cast::<c_void>();
            assert!(WriteProcessMemory(process, there, from, head, ptr::null_mut()) != 0);
            send(self.control(LIST), message, line, there as isize);
            let mut letters = [0u16; LETTERS];
            let (from, to) = (item.pszText.cast(), letters.as_mut_ptr().cast());
            assert!(ReadProcessMemory(process, from, to, LETTERS * 2, ptr::null_mut()) != 0);
            VirtualFreeEx(process, there, 0, MEM_RELEASE);
            CloseHandle(process);
            let n = letters.iter().position(|c| *c == 0).unwrap_or(LETTERS);
            String::from_utf16_lossy(&letters[..n])
        }
    }

    fn cell(&self, line: usize, column: i32) -> String {
        let item = LVITEMW {
            iSubItem: column,
            ..Default::default()
        };
        self.item(LVM_GETITEMTEXTW, line, item)
    }

    fn column(&self, column: i32) -> Vec<String> {
        (0..self.lines()).map(|l| self.cell(l, column)).collect()
    }

    fn select(&self, line: usize) {
        let item = LVITEMW {
            state: LVIS_SELECTED | LVIS_FOCUSED,
            stateMask: LVIS_SELECTED | LVIS_FOCUSED,
            ..Default::default()
        };
        self.item(LVM_SETITEMSTATE, line, item);
    }

    /// Finds one process on the Details tab and selects it.
    fn select_process(&self, name: &str, pid: u32) {
        self.open_tab(DETAILS, "processes");
        self.search(name);
        let pid = pid.to_string();
        // The list may sort itself anew at any moment, so look at what got selected.
        wait("the process to be selected", || {
            let line = self.column(1).iter().position(|p| *p == pid)?;
            self.select(line);
            let is_right = || {
                let line = send(
                    self.control(LIST),
                    LVM_GETNEXTITEM,
                    usize::MAX,
                    LVNI_SELECTED as isize,
                );
                line < self.lines() && self.cell(line, 1) == pid
            };
            (is_right() && is_right()).then_some(())
        });
        wait("a selection", || self.button(PRIMARY).1.then_some(()));
    }

    /// Waits for a question and answers it. Returns what it said.
    fn answer(&self, button: i32) -> String {
        let (dialog, label) = wait("a question", || {
            let dialog = find_window("#32770")?;
            // SAFETY: looks up a child window; a message box numbers its text 0xffff.
            let label = unsafe { GetDlgItem(dialog, 0xffff) };
            // It comes into view last, once it is complete.
            (!label.is_null() && is_visible(dialog)).then_some((dialog, label))
        });
        assert_eq!(owner(dialog), self.process.pid);
        let question = text(label);
        post(dialog, WM_COMMAND, button as usize);
        wait("the question to go", || {
            find_window("#32770").is_none().then_some(())
        });
        question
    }

    fn exit(self) {
        self.command(EXIT);
        assert_eq!(wait("the exit", || self.process.exit_code()), 0);
    }
}

/// Not a test: what the victims run.
#[test]
#[ignore = "helper of the other tests"]
fn stands_by() {
    let exe = std::env::current_exe().expect("own path");
    let is_victim = exe
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("victim-"));
    if !is_victim {
        return;
    }
    if std::env::var_os("SECOND").is_none() {
        let second = std::process::Command::new(exe)
            .args(["--ignored", "--exact", "stands_by"])
            .env("SECOND", "1")
            // Else a console host would join them.
            .creation_flags(DETACHED_PROCESS)
            .spawn()
            .expect("second");
        // The job ends it; waiting would keep this one from being ended alone.
        std::mem::forget(second);
    }
    sleep(Duration::from_secs(120));
}

#[test]
fn mock_data_can_be_looked_at_but_not_ended() {
    let mut stage = Stage::new("mock");
    // In any casing: real data must not end up in a screenshot.
    stage.env.push(("RUSTTASK_MOCK", "Dark".into()));
    let app = stage.open("");
    app.select_process("rustc.exe", 5302);
    app.click(PRIMARY);
    app.wait_status("nothing was changed");
    app.exit();
}

#[test]
fn a_process_leads_to_what_started_it() {
    let mut stage = Stage::new("route");
    stage.env.push(("RUSTTASK_MOCK", "light".into()));
    let app = stage.open("");
    // explorer > terminal > powershell (5108) > cargo > rustc
    app.select_process("rustc.exe", 5302);
    app.command(ROUTE + 2);
    // The search is gone, or it would hide where we are going.
    wait("the whole list", || (app.lines() > 20).then_some(()));
    let selected = || {
        let from = usize::MAX;
        let what = LVNI_SELECTED as isize;
        let line = send(app.control(LIST), LVM_GETNEXTITEM, from, what);
        (line < app.lines()).then(|| app.cell(line, 1))
    };
    let pid = wait("a selection", selected);
    assert_eq!(pid, "5108");
    app.exit();
}

#[test]
fn every_tab_shows_its_content() {
    let stage = Stage::new("tabs");
    let app = stage.open("");
    let button = |id| app.button(id).0;

    assert!(app.lines() > 20);
    assert_eq!(button(PRIMARY), "End task");
    assert_eq!(button(SECONDARY), "End tree");
    assert!(!app.button(PRIMARY).1, "nothing is selected yet");

    app.click(TABS + PERFORMANCE);
    let page = app.child("RustTaskPerformance");
    wait("the graphs", || is_visible(page).then_some(()));
    assert!(!is_visible(app.control(LIST)));

    app.open_tab(SERVICES, "services");
    wait("services", || (app.lines() > 20).then_some(()));
    assert!(is_visible(app.control(LIST)) && !is_visible(page));
    assert_eq!(
        (button(PRIMARY), button(SECONDARY)),
        ("Stop".into(), "Start".into())
    );
    assert!(app.column(3).iter().any(|s| s == "Running"));

    app.open_tab(STARTUP, "startup programs");
    assert_eq!(button(PRIMARY), "Disable");
    app.open_tab(USERS, "user");
    assert_eq!(button(PRIMARY), "Disconnect");

    app.open_tab(DETAILS, "processes");
    let own = app.process.pid.to_string();
    // A line can slip past while the list sorts itself anew.
    wait("its own process", || {
        app.column(1).contains(&own).then_some(())
    });
    app.open_tab(PROCESSES, "processes");
    app.exit();
}

#[test]
fn ends_a_task_only_after_a_yes() {
    let stage = Stage::new("end");
    let app = stage.open("");
    let (name, victim) = stage.victim();
    app.select_process(&name, victim.pid);
    wait("nothing but the victims", || {
        (app.lines() == 2).then_some(())
    });

    app.click(PRIMARY);
    let question = app.answer(IDNO);
    assert!(
        question.contains(&name) && question.contains(&victim.pid.to_string()),
        "{question}"
    );
    assert!(victim.is_running());

    app.click(PRIMARY);
    app.answer(IDYES);
    wait("the end of the victim", || victim.exit_code());
    assert_eq!(count(&name), 1, "End task leaves its child alone");
    wait("the list to follow", || (app.lines() == 1).then_some(()));
    app.exit();
}

#[test]
fn ends_a_whole_tree() {
    let stage = Stage::new("tree");
    let app = stage.open("");
    let (name, victim) = stage.victim();
    app.select_process(&name, victim.pid);
    wait("both victims in the list", || {
        (app.lines() == 2).then_some(())
    });
    app.click(SECONDARY);
    let question = app.answer(IDYES);
    assert!(question.contains("2 processes in all"), "{question}");
    wait("the end of both", || (count(&name) == 0).then_some(()));
    app.exit();
}

#[test]
fn changes_the_priority_of_a_process() {
    let stage = Stage::new("priority");
    let app = stage.open("");
    let (name, victim) = stage.victim();
    let snapshot = Sampler::new().sample().expect("sample");
    let key = snapshot
        .procs
        .iter()
        .find(|p| p.key.pid == victim.pid)
        .expect("listed")
        .key;
    assert_eq!(priority(key), Some(NORMAL_PRIORITY_CLASS));
    app.select_process(&name, victim.pid);
    app.command(PRIORITY_BELOW_NORMAL);
    app.answer(IDYES);
    app.wait_status("now has");
    assert_eq!(priority(key), Some(BELOW_NORMAL_PRIORITY_CLASS));
    app.exit();
}

#[test]
fn does_not_end_or_dump_itself() {
    let stage = Stage::new("itself");
    let app = stage.open("");
    app.select_process(&format!("rusttask-{}.exe", stage.name), app.process.pid);
    app.command(DUMP);
    app.wait_status("can't create a dump of itself");
    app.click(PRIMARY);
    // The click is handled before this answer.
    app.status();
    sleep(Duration::from_millis(300));
    assert!(find_window("#32770").is_none(), "there is nothing to ask");
    assert!(app.process.is_running());
    app.exit();
}

#[test]
fn works_from_the_keyboard() {
    let stage = Stage::new("keys");
    let app = stage.open("");
    let (name, _victim) = stage.victim();
    let search = app.control(SEARCH);
    for letter in name.encode_utf16() {
        post(search, WM_CHAR, letter.into());
    }
    wait("the typed text", || (text(search) == name).then_some(()));
    wait("a match", || (app.lines() > 0).then_some(()));
    post(search, WM_KEYDOWN, VK_RETURN.into());
    wait("a selection", || app.button(PRIMARY).1.then_some(()));
    // Typing in the list starts a new search.
    post(app.control(LIST), WM_CHAR, 'z' as usize);
    wait("a new search", || (text(search) == "z").then_some(()));
    // Escape first clears the search, then hides the window.
    post(search, WM_KEYDOWN, VK_ESCAPE.into());
    wait("an empty search", || text(search).is_empty().then_some(()));
    assert!(is_visible(app.window));
    post(search, WM_KEYDOWN, VK_ESCAPE.into());
    wait("the window to hide", || {
        (!is_visible(app.window)).then_some(())
    });
    app.exit();
}

#[test]
fn a_second_start_shows_the_running_copy() {
    let stage = Stage::new("second");
    let app = stage.open("--hidden");
    // It answers commands, so by now it would have shown itself.
    app.open_tab(SERVICES, "services");
    assert!(!is_visible(app.window));

    let start = |args| {
        let second = stage.run(&stage.exe(), args);
        assert_eq!(wait("the second copy to leave", || second.exit_code()), 0);
    };
    start("--hidden");
    assert!(!is_visible(app.window), "a hidden start leaves it hidden");
    start("");
    wait("the window", || is_visible(app.window).then_some(()));

    post(app.window, WM_CLOSE, 0);
    wait("the window to hide", || {
        (!is_visible(app.window)).then_some(())
    });
    assert!(app.process.is_running(), "closing keeps it at hand");
    start("");
    wait("the window", || is_visible(app.window).then_some(()));
    app.exit();
}

#[test]
fn remembers_choices() {
    let on_top = |app: &App| {
        // SAFETY: reads window state only.
        unsafe { GetWindowLongPtrW(app.window, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
    };
    let headings = |app: &App| {
        app.column(0)
            .iter()
            .any(|n| n.starts_with("Windows processes ("))
    };
    let stage = Stage::new("choices");
    let app = stage.open("");
    assert!(!on_top(&app));
    wait("headings", || headings(&app).then_some(()));
    app.command(ON_TOP);
    app.command(BY_TYPE);
    wait("the choices to apply", || {
        (on_top(&app) && !headings(&app)).then_some(())
    });
    app.exit();

    let app = stage.open("");
    assert!(on_top(&app));
    assert!(!headings(&app));
    app.exit();
}

/// A release made of `program`, signed for real, and the key to check it with.
fn signed_release(program: &[u8]) -> (String, String) {
    let KeyPair { pk, sk } =
        KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).expect("key");
    let comment = Some("rusttask 9.9.9");
    let signature = minisign::sign(Some(&pk), &sk, Cursor::new(program), comment, None);
    let signature = signature.expect("signature").into_string();
    (signature, pk.to_box().expect("key file").into_string())
}

#[test]
fn updates_itself_and_restarts_into_the_new_version() {
    let mut stage = Stage::new("update");
    let old = fs::read(stage.exe()).expect("program");
    // Windows ignores what follows a program, so this one runs, yet is a different file.
    let new = [&old[..], b"the new version"].concat();
    let (signature, key) = signed_release(&new);
    let (base, _) = serve(vec![
        (SIGNATURE_PATH, signature.into_bytes()),
        (PROGRAM_PATH, new.clone()),
    ]);
    stage
        .env
        .extend([("RUSTTASK_TEST_RELEASES", base), ("RUSTTASK_TEST_KEY", key)]);

    let app = stage.open("");
    app.command(UPDATE);
    app.wait_status("RustTask 9.9.9 is installed");
    assert!(app.process.is_running());
    assert!(
        fs::read(stage.exe()).expect("program") == new,
        "the new program is in place"
    );

    app.command(RESTART);
    assert_eq!(wait("the old copy to leave", || app.process.exit_code()), 0);
    let window = wait("the new copy", || stage.window().filter(|w| is_visible(*w)));
    assert_ne!(owner(window), app.process.pid);
    // If the old copy was slow to leave, the first check after 30 s cleans up.
    let left = stage.exe().with_extension("exe.old");
    wait_for(Duration::from_secs(45), "a clean folder", &mut || {
        (!left.exists()).then_some(())
    });
}

#[test]
fn refuses_a_forged_update() {
    let mut stage = Stage::new("forged");
    let old = fs::read(stage.exe()).expect("program");
    let (signature, key) = signed_release(b"what was signed");
    let (base, _) = serve(vec![
        (SIGNATURE_PATH, signature.into_bytes()),
        (PROGRAM_PATH, b"something else!".to_vec()),
    ]);
    stage
        .env
        .extend([("RUSTTASK_TEST_RELEASES", base), ("RUSTTASK_TEST_KEY", key)]);
    let app = stage.open("");
    app.command(UPDATE);
    app.wait_status("the signature doesn't match");
    assert!(fs::read(stage.exe()).expect("program") == old);
    let files = fs::read_dir(&stage.folder.0).expect("folder").count();
    assert_eq!(files, 1, "nothing is left behind");
    app.exit();
}
