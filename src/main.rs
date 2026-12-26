#![windows_subsystem = "windows"]
//! The SnapTask window: a native list that shows processes first and fills in the rest later.
mod app;
mod paint;
mod theme;
mod workers;

use app::*;
use snaptask::{autostart::Autostart, sys::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr,
};
use theme::Theme;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{
        LibraryLoader::GetModuleHandleW, SystemInformation::GetSystemTimeAsFileTime, Threading::*,
    },
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
use workers::*;

// A debug build runs beside an installed copy instead of handing over to it.
const CLASS: &str = if cfg!(debug_assertions) {
    "SnapTaskWindowDev"
} else {
    "SnapTaskWindow"
};
const INSTANCE: &str = if cfg!(debug_assertions) {
    "SnapTaskSingleInstanceDev"
} else {
    "SnapTaskSingleInstance"
};
const PERFORMANCE_CLASS: &str = "SnapTaskPerformance";
const WM_TRAY: u32 = WM_APP + 10;
/// Sent by a second launch: show the window that already runs.
const WM_REVEAL: u32 = WM_APP + 11;
const WM_READY: u32 = WM_APP + 12;

const ID_SEARCH: usize = 1;
const ID_PRIMARY: usize = 2;
const ID_SECONDARY: usize = 3;
const ID_LIST: usize = 5;
const ID_LOCATE: usize = 6;
const ID_SHOW: usize = 7;
const ID_EXIT: usize = 8;
const ID_AUTOSTART: usize = 9;
const ID_GO_TO_DETAILS: usize = 10;
/// The first tab; the others follow.
const ID_TAB: usize = 20;

// Static control styles, which windows-sys keeps in a much larger module.
const SS_NOPREFIX: u32 = 0x80;
const SS_ENDELLIPSIS: u32 = 0x4000;

/// Tried in order; the first one no other app owns is used.
const HOTKEYS: [(u32, VIRTUAL_KEY, &str); 2] = [
    (MOD_WIN | MOD_SHIFT, VK_ESCAPE, "Win+Shift+Esc"),
    (MOD_CONTROL | MOD_SHIFT, VK_F12, "Ctrl+Shift+F12"),
];

#[derive(Clone, Copy)]
struct Controls {
    window: HWND,
    tabs: [HWND; 5],
    search: HWND,
    primary: HWND,
    secondary: HWND,
    list: HWND,
    performance: HWND,
    status: HWND,
}

thread_local! {
    // Rule: never send a window message while APP is borrowed; the reply may need it.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static CONTROLS: Cell<Option<Controls>> = const { Cell::new(None) };
    static THEME: RefCell<Option<Theme>> = const { RefCell::new(None) };
    static UPDATING: Cell<bool> = const { Cell::new(false) };
    static PLACED: Cell<bool> = const { Cell::new(false) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with_borrow_mut(|a| a.as_mut().map(f))
}

fn with_theme<R>(f: impl FnOnce(&Theme) -> R) -> Option<R> {
    THEME.with_borrow(|t| t.as_ref().map(f))
}

fn send(window: HWND, message: u32, w: usize, l: isize) -> isize {
    // SAFETY: callers pass live windows, and pointers that outlive this synchronous call.
    unsafe { SendMessageW(window, message, w, l) }
}

/// Copies the state to the controls.
fn refresh() {
    let Some(c) = CONTROLS.get() else { return };
    let Some((tab, count, selected, buttons, status)) = with_app(|a| {
        (
            a.tab,
            a.line_count(),
            a.selected_line(),
            a.buttons(),
            a.status(),
        )
    }) else {
        return;
    };
    UPDATING.set(true);
    if send(c.list, LVM_GETITEMCOUNT, 0, 0) != count as isize {
        send(
            c.list,
            LVM_SETITEMCOUNT,
            count,
            (LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize,
        );
    }
    let current = send(c.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
    if current != selected.map_or(-1, |s| s as isize) {
        let mask = LVIS_SELECTED | LVIS_FOCUSED;
        let mut item = LVITEMW {
            stateMask: mask,
            ..Default::default()
        };
        send(c.list, LVM_SETITEMSTATE, usize::MAX, &raw mut item as isize);
        if let Some(s) = selected {
            item.state = mask;
            send(c.list, LVM_SETITEMSTATE, s, &raw mut item as isize);
        }
    }
    UPDATING.set(false);
    for (window, button) in [
        (c.primary, buttons.primary),
        (c.secondary, buttons.secondary),
    ] {
        if let Some((text, on)) = button {
            set_text(window, text);
            // SAFETY: live window of this thread.
            unsafe {
                if IsWindowEnabled(window) != i32::from(on) {
                    EnableWindow(window, i32::from(on));
                }
            }
        }
        show(window, button.is_some());
    }
    set_text(c.status, &status);
    // SAFETY: live windows of this thread.
    unsafe {
        if tab == Tab::Performance {
            InvalidateRect(c.performance, ptr::null(), 0);
        } else {
            InvalidateRect(c.list, ptr::null(), 0);
            if tab == Tab::Processes {
                // Its header shows live totals.
                InvalidateRect(send(c.list, LVM_GETHEADER, 0, 0) as HWND, ptr::null(), 0);
            }
        }
    }
}

/// Changes a control's text only when it differs, which avoids flicker.
fn set_text(window: HWND, text: &str) {
    let mut old = [0u16; 512];
    // SAFETY: the buffer length is passed along; the new text is NUL-terminated.
    unsafe {
        let n = GetWindowTextW(window, old.as_mut_ptr(), old.len() as i32);
        if String::from_utf16_lossy(&old[..n as usize]) != text {
            SetWindowTextW(window, wide(text).as_ptr());
        }
    }
}

fn show(window: HWND, on: bool) {
    // SAFETY: live window of this thread.
    unsafe { ShowWindow(window, if on { SW_SHOWNA } else { SW_HIDE }) };
}

fn switch_tab(c: Controls, tab: Tab) {
    if with_app(|a| a.tab) != Some(tab) {
        with_app(|a| {
            // The selected process stays selected between Processes and Details.
            a.tab = tab;
            a.last_line = 0;
            a.rebuild();
            if matches!(tab, Tab::Startup | Tab::Services) {
                a.workers.request_tables();
            }
        });
    }
    fill_columns(c);
    show(c.list, tab != Tab::Performance);
    show(c.search, tab != Tab::Performance);
    show(c.performance, tab == Tab::Performance);
    layout(c);
    refresh();
    if let Some(line) = with_app(|a| a.selected_line()).flatten() {
        send(c.list, LVM_ENSUREVISIBLE, line, 0);
    }
    for t in c.tabs {
        // SAFETY: live window of this thread.
        unsafe { InvalidateRect(t, ptr::null(), 0) };
    }
}

/// Gives the list the columns of the current tab.
fn fill_columns(c: Controls) {
    let columns = with_app(|a| a.tab.columns()).unwrap_or_default();
    UPDATING.set(true);
    send(c.list, LVM_SETITEMCOUNT, 0, 0);
    while send(c.list, LVM_DELETECOLUMN, 0, 0) != 0 {}
    for (i, spec) in columns.iter().enumerate() {
        let mut title = wide(spec.title);
        let column = LVCOLUMNW {
            mask: LVCF_TEXT | LVCF_FMT | LVCF_WIDTH,
            fmt: if spec.right {
                LVCFMT_RIGHT
            } else {
                LVCFMT_LEFT
            },
            cx: 60,
            pszText: title.as_mut_ptr(),
            ..Default::default()
        };
        send(c.list, LVM_INSERTCOLUMNW, i, &raw const column as isize);
    }
    UPDATING.set(false);
}

fn is_visible(window: HWND) -> bool {
    // SAFETY: only reads window state.
    unsafe { IsWindowVisible(window) != 0 }
}

fn show_window(c: Controls) {
    with_app(|a| {
        a.notice.clear();
        a.visible = true;
        a.workers.set_visible(true);
    });
    // The hidden app kept sampling, so there is something recent to show right now.
    take_snapshot();
    refresh();
    place_near_cursor(c.window);
    // SAFETY: live window of this thread.
    unsafe {
        ShowWindow(
            c.window,
            if IsIconic(c.window) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(c.window);
        SetFocus(c.search);
    }
    send(c.search, EM_SETSEL, 0, -1);
}

fn hide_window(c: Controls) {
    with_app(|a| {
        a.visible = false;
        a.workers.set_visible(false);
    });
    // SAFETY: live window of this thread.
    unsafe { ShowWindow(c.window, SW_HIDE) };
}

fn take_snapshot() {
    with_app(|a| {
        let next = lock(&a.workers.shared.snapshot).take();
        if let Some(s) = next {
            a.take_snapshot(s);
        }
    });
}

fn toggle_row(line: usize, open: Option<bool>) {
    with_app(|a| {
        let Some(&r) = a.row(line).filter(|r| r.below > 0) else {
            return;
        };
        let key = a.proc(&r).key;
        if open.unwrap_or(!r.expanded) {
            a.expanded.insert(key);
        } else {
            a.expanded.remove(&key);
        }
        a.rebuild();
    });
    refresh();
}

/// Left arrow: close the group, or go to its parent.
fn collapse_or_go_up() {
    let up = with_app(|a| {
        let line = a.selected_line()?;
        let row = *a.row(line)?;
        if row.expanded {
            return Some(Err(line));
        }
        let parent = a.lines[..line]
            .iter()
            .rposition(|l| l.row().is_some_and(|r| r.depth < row.depth))?;
        (row.depth > 0).then(|| {
            a.select(Some(parent));
            Ok(parent)
        })
    });
    match up.flatten() {
        Some(Err(line)) => toggle_row(line, Some(false)),
        Some(Ok(parent)) => {
            refresh();
            if let Some(c) = CONTROLS.get() {
                send(c.list, LVM_ENSUREVISIBLE, parent, 0);
            }
        }
        None => {}
    }
}

/// The bottom right button, whose meaning depends on the tab.
fn primary_action(c: Controls) {
    match with_app(|a| a.tab) {
        Some(Tab::Processes | Tab::Details) => end_selected(false),
        Some(Tab::Startup) => toggle_startup(c),
        Some(Tab::Services) => control_selected_service(c, false),
        Some(Tab::Performance) | None => {}
    }
}

fn secondary_action(c: Controls) {
    match with_app(|a| a.tab) {
        Some(Tab::Processes | Tab::Details) => end_selected(true),
        Some(Tab::Services) => control_selected_service(c, true),
        Some(Tab::Performance | Tab::Startup) | None => {}
    }
}

fn toggle_startup(c: Controls) {
    let Some(entry) = with_app(|a| a.selected_startup().map(|i| i.entry.clone())).flatten() else {
        return;
    };
    let (on, name) = (!entry.enabled, entry.name());
    match entry.set_enabled(on) {
        Ok(()) => {
            with_app(|a| a.workers.request_tables());
            show_notice(format!(
                "{} {name} at startup.",
                if on { "Enabled" } else { "Disabled" }
            ));
        }
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            let text = format!(
                "{name} starts for everyone on this PC, so changing it takes administrator rights.\n\nRun SnapTask as administrator and try again."
            );
            message_box(c.window, &text, MB_ICONWARNING);
        }
        Err(e) => {
            message_box(
                c.window,
                &format!("Couldn't change {name}: {e}"),
                MB_ICONWARNING,
            );
        }
    }
}

fn control_selected_service(c: Controls, start: bool) {
    let Some(service) = with_app(|a| a.selected_service().cloned()).flatten() else {
        return;
    };
    if (service.pid == 0) != start {
        return;
    }
    if !start {
        let text = format!(
            "Stop {} ({})?\n\nPrograms that rely on it may stop working.",
            service.display, service.name
        );
        if message_box(c.window, &text, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES {
            return;
        }
    }
    with_app(|a| a.workers.control_service(service.name, start));
}

fn go_to_details(c: Controls) {
    let key = with_app(|a| {
        let pid = a.selected_service().map(|s| s.pid);
        let owner = pid
            .and_then(|pid| a.forest.procs.iter().find(|p| p.key.pid == pid))
            .map(|p| p.key);
        a.selected.or(owner)
    });
    let Some(key) = key.flatten() else { return };
    // A search could hide the row we are going to.
    set_text(c.search, "");
    with_app(|a| {
        a.tab = Tab::Details;
        a.selected = Some(key);
        a.rebuild();
    });
    switch_tab(c, Tab::Details);
    // SAFETY: live window.
    unsafe { SetFocus(c.list) };
}

/// Asks, then ends the selected process, with everything below it if `tree`.
fn end_selected(tree: bool) {
    let Some(c) = CONTROLS.get() else { return };
    // The list keeps refreshing behind the question, so the targets are fixed here.
    let targets: Vec<(Key, String)> = with_app(|a| {
        let all = a.selected_tree();
        let wanted = if tree { all.len() } else { 1 };
        // SAFETY: takes no arguments.
        let me = unsafe { GetCurrentProcessId() };
        all.iter()
            .take(wanted)
            .filter(|p| p.key.pid != me)
            .map(|p| (p.key, p.name.clone()))
            .collect()
    })
    .unwrap_or_default();
    if targets.is_empty() {
        return;
    }
    let (root, name) = &targets[0];

    if let Some((_, critical)) = targets.iter().find(|(k, _)| is_critical(*k) == Ok(true)) {
        let text = format!("{critical} can't be ended: Windows would crash without it.");
        message_box(c.window, &text, MB_ICONWARNING);
        return;
    }
    let (question, default) = if targets.len() == 1 {
        (
            format!(
                "End {name} (PID {})?\n\nUnsaved work in it will be lost.",
                root.pid
            ),
            MB_DEFBUTTON1,
        )
    } else {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (_, n) in &targets {
            *counts.entry(n).or_default() += 1;
        }
        let mut counts: Vec<_> = counts.into_iter().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mut list: Vec<String> = counts
            .iter()
            .take(8)
            .map(|(n, k)| format!("    {k} × {n}"))
            .collect();
        if counts.len() > 8 {
            list.push(format!("    and {} other programs", counts.len() - 8));
        }
        let q = format!(
            "End {name} (PID {}) and everything it started, {} processes in all?\n\n{}\n\nUnsaved work in them will be lost.",
            root.pid,
            targets.len(),
            list.join("\n"),
        );
        (q, MB_DEFBUTTON2)
    };
    if message_box(c.window, &question, MB_YESNO | MB_ICONQUESTION | default) != IDYES {
        return;
    }
    let mut failed: Vec<(&str, EndError)> = Vec::new();
    for (key, name) in &targets {
        match end_process(*key) {
            Ok(()) | Err(EndError::Gone) => {}
            Err(e) => failed.push((name, e)),
        }
    }
    let notice = match failed.first() {
        None if targets.len() == 1 => format!("Ended {name}."),
        None => format!("Ended {name} and {} more.", targets.len() - 1),
        Some((n, e)) if targets.len() == 1 => format!("Couldn't end {n}: {e}."),
        Some((n, e)) => format!(
            "Couldn't end {} of {} processes. {n}: {e}.",
            failed.len(),
            targets.len()
        ),
    };
    show_notice(notice);
    with_app(|a| a.workers.set_visible(is_visible(c.window)));
}

/// Shows a message in the status bar for a few seconds.
fn show_notice(text: String) {
    with_app(|a| a.notice = text);
    refresh();
    if let Some(c) = CONTROLS.get() {
        // SAFETY: live window; the timer is one-shot, see WM_TIMER.
        unsafe { SetTimer(c.window, 1, 6000, None) };
    }
}

fn message_box(owner: HWND, text: &str, style: u32) -> i32 {
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe { MessageBoxW(owner, wide(text).as_ptr(), wide("SnapTask").as_ptr(), style) }
}

fn open_location(window: HWND) {
    let path = with_app(|a| a.selected_path()).flatten();
    let Some(path) = path else {
        show_notice(
            "Windows doesn't share this program's location without administrator rights.".into(),
        );
        return;
    };
    let args = wide(&format!("/select,\"{path}\""));
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe {
        ShellExecuteW(
            window,
            ptr::null(),
            wide("explorer.exe").as_ptr(),
            args.as_ptr(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
}

fn popup(window: HWND, items: &[(usize, &str, MENU_ITEM_FLAGS)], at: POINT) {
    // SAFETY: the menu lives until DestroyMenu; the choice comes back as WM_COMMAND.
    unsafe {
        let menu = CreatePopupMenu();
        for (id, text, flags) in items {
            AppendMenuW(menu, MF_STRING | flags, *id, wide(text).as_ptr());
        }
        TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, 0, window, ptr::null());
        DestroyMenu(menu);
    }
}

fn context_menu(c: Controls, l: LPARAM) {
    let Some((tab, line, buttons, tree)) = with_app(|a| {
        a.selected_line()
            .map(|line| (a.tab, line, a.buttons(), a.selected_tree().len()))
    })
    .flatten() else {
        return;
    };
    let mut at = point(l);
    if l == -1 {
        // Opened from the keyboard: place it on the row.
        let mut r = RECT {
            left: LVIR_BOUNDS as i32,
            ..Default::default()
        };
        send(c.list, LVM_GETITEMRECT, line, &raw mut r as isize);
        at = POINT {
            x: r.left + 40,
            y: r.bottom,
        };
        // SAFETY: live window and valid point.
        unsafe { ClientToScreen(c.list, &mut at) };
    }
    let state = |b: &Option<(&str, bool)>| {
        if b.is_some_and(|b| b.1) {
            MF_ENABLED
        } else {
            MF_GRAYED
        }
    };
    let (first, second) = (state(&buttons.primary), state(&buttons.secondary));
    let end_tree = format!("End tree ({tree} processes)\tShift+Del");
    let locate = (ID_LOCATE, "Open file location", MF_ENABLED);
    match tab {
        Tab::Performance => {}
        Tab::Processes => popup(
            c.window,
            &[
                (ID_PRIMARY, "End task\tDel", first),
                (ID_SECONDARY, &end_tree, second),
                locate,
                (ID_GO_TO_DETAILS, "Go to details", MF_ENABLED),
            ],
            at,
        ),
        Tab::Details => popup(
            c.window,
            &[
                (ID_PRIMARY, "End task\tDel", first),
                (ID_SECONDARY, &end_tree, second),
                locate,
            ],
            at,
        ),
        Tab::Startup => {
            popup(
                c.window,
                &[
                    (ID_PRIMARY, buttons.primary.map_or("", |b| b.0), first),
                    locate,
                ],
                at,
            );
        }
        Tab::Services => popup(
            c.window,
            &[
                (ID_SECONDARY, "Start", second),
                (ID_PRIMARY, "Stop", first),
                (ID_GO_TO_DETAILS, "Go to details", first),
            ],
            at,
        ),
    }
}

fn point(l: LPARAM) -> POINT {
    POINT {
        x: i32::from(l as i16),
        y: i32::from((l >> 16) as i16),
    }
}

fn toggle_autostart(c: Controls) {
    let entry = Autostart::default();
    if let Err(e) = entry.set(!entry.is_on()) {
        let text = format!("Couldn't change the startup setting: {e}");
        message_box(c.window, &text, MB_ICONWARNING);
    }
}

/// Heights of the tab strip and the bottom bar, at 96 DPI.
const TOP: i32 = 36;
const BAR: i32 = 44;

fn tray(window: HWND, add: bool) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: theme::app_icon(),
        ..Default::default()
    };
    for (d, s) in data.szTip.iter_mut().zip(wide("SnapTask")) {
        *d = s;
    }
    // SAFETY: the struct is complete for the flags given.
    unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &data) };
}

fn layout(c: Controls) {
    let Some(tab) = with_app(|a| a.tab) else {
        return;
    };
    let mut r = RECT::default();
    // SAFETY: live windows of this thread.
    unsafe {
        GetClientRect(c.window, &mut r);
        let dpi = GetDpiForWindow(c.window) as i32;
        let px = |v: i32| v * dpi / 96;
        let (w, h) = (r.right, r.bottom);
        let place = |window, x, y, w: i32, h: i32| MoveWindow(window, x, y, w.max(0), h.max(0), 1);
        let (top, bar) = (px(TOP), px(BAR));

        let mut x = px(6);
        for (window, width) in c.tabs.into_iter().zip([82, 92, 68, 66, 72]) {
            place(window, x, px(7), px(width), top - px(7));
            x += px(width);
        }
        let search = px(260).min(w - x - px(20));
        place(c.search, w - search - px(10), px(7), search, px(22));

        // The list measures its header only when its own size changes.
        place(c.list, 0, top, w, h - top - bar - 1);
        place(c.list, 0, top, w, h - top - bar);
        place(c.performance, 0, top, w, h - top - bar);
        let (bw, by) = (px(92), h - bar + px(9));
        place(c.primary, w - px(10) - bw, by, bw, px(26));
        place(c.secondary, w - px(18) - bw * 2, by, bw, px(26));
        place(
            c.status,
            px(12),
            h - bar + px(13),
            w - px(40) - bw * 2,
            px(20),
        );

        let columns = tab.columns();
        let mut rest = w - GetSystemMetricsForDpi(SM_CXVSCROLL, dpi as u32);
        rest -= columns.iter().map(|s| px(s.width)).sum::<i32>();
        for (i, spec) in columns.iter().enumerate() {
            let width = if spec.width == 0 {
                rest.max(px(120))
            } else {
                px(spec.width)
            };
            send(c.list, LVM_SETCOLUMNWIDTH, i, width as isize);
        }
        InvalidateRect(c.window, ptr::null(), 1);
    }
}

fn apply_theme(c: Controls) {
    // SAFETY: live window.
    let dpi = unsafe { GetDpiForWindow(c.window) } as i32;
    let theme = Theme::load(dpi);
    theme.apply(c.window, &[c.search, c.primary, c.secondary, c.list]);
    for w in c
        .tabs
        .into_iter()
        .chain([c.search, c.primary, c.secondary, c.list, c.status])
    {
        send(w, WM_SETFONT, theme.font as usize, 1);
    }
    send(c.list, LVM_SETBKCOLOR, 0, theme.background as isize);
    // Row height follows the small image list.
    // SAFETY: the list frees the image list it is given, and we free the one it returns.
    unsafe {
        let images = ImageList_Create(1, 24 * dpi / 96, ILC_COLOR32, 1, 0);
        let old = send(c.list, LVM_SETIMAGELIST, LVSIL_SMALL as usize, images);
        if old != 0 {
            ImageList_Destroy(old);
        }
    }
    THEME.replace(Some(theme));
    // SAFETY: live window.
    unsafe { InvalidateRect(c.window, ptr::null(), 1) };
}

fn create_controls(window: HWND) -> Controls {
    let make = |class: &str, text: &str, style: u32, ex: u32, id: usize| {
        // SAFETY: standard control classes, NUL-terminated strings, parent is live.
        unsafe {
            CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                window,
                id as _,
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        }
    };
    let mut id = ID_TAB;
    let tabs = Tab::ALL.map(|t| {
        id += 1;
        make(
            "BUTTON",
            t.title(),
            WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            id - 1,
        )
    });
    let search = make(
        "EDIT",
        "",
        WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32,
        0,
        ID_SEARCH,
    );
    let list_style =
        LVS_REPORT | LVS_OWNERDATA | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS;
    let list = make(
        "SysListView32",
        "Processes",
        WS_TABSTOP | list_style,
        0,
        ID_LIST,
    );
    let performance = make(PERFORMANCE_CLASS, "Performance", WS_TABSTOP, 0, 0);
    let status = make("STATIC", "", SS_NOPREFIX | SS_ENDELLIPSIS, 0, 0);
    let secondary = make(
        "BUTTON",
        "End tree",
        WS_TABSTOP | WS_DISABLED,
        0,
        ID_SECONDARY,
    );
    let primary = make(
        "BUTTON",
        "End task",
        WS_TABSTOP | WS_DISABLED,
        0,
        ID_PRIMARY,
    );
    show(performance, false);
    send(
        search,
        EM_SETCUEBANNER,
        1,
        wide("Search name, PID or service").as_ptr() as isize,
    );
    let ex = LVS_EX_DOUBLEBUFFER | LVS_EX_FULLROWSELECT;
    send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
    // SAFETY: the callbacks match SUBCLASSPROC and live as long as the program.
    unsafe {
        SetWindowSubclass(list, Some(list_proc), 1, 0);
        SetWindowSubclass(
            send(list, LVM_GETHEADER, 0, 0) as HWND,
            Some(header_proc),
            1,
            0,
        );
    }
    Controls {
        window,
        tabs,
        search,
        primary,
        secondary,
        list,
        performance,
        status,
    }
}

fn draw_row(cd: &NMLVCUSTOMDRAW) {
    let (line, list) = (cd.nmcd.dwItemSpec, cd.nmcd.hdr.hwndFrom);
    let count = with_app(|a| a.tab.columns().len()).unwrap_or_default();
    let mut cells = Vec::with_capacity(count);
    for i in 0..count {
        // Column 0 needs LVIR_LABEL: LVIR_BOUNDS would return the whole row.
        let mut r = RECT {
            left: LVIR_LABEL as i32,
            top: i as i32,
            ..Default::default()
        };
        send(list, LVM_GETSUBITEMRECT, line, &raw mut r as isize);
        cells.push(r);
    }
    if count > 1 {
        cells[0].left = cells[1].left - send(list, LVM_GETCOLUMNWIDTH, 0, 0) as i32;
        cells[0].right = cells[1].left;
    }
    with_theme(|t| with_app(|a| paint::row(t, a, cd.nmcd.hdc, line, &cells, cd.nmcd.rc.right)));
}

/// Makes room for the machine's totals above the column names on the Processes tab.
unsafe extern "system" fn header_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: forwards the message unchanged.
    let result = unsafe { DefSubclassProc(window, message, w, l) };
    if message == HDM_LAYOUT && result != 0 {
        let tall = with_app(|a| a.tab == Tab::Processes) == Some(true);
        // SAFETY: HDM_LAYOUT carries an HDLAYOUT with valid pointers.
        unsafe {
            let h = (if tall { 48 } else { 26 }) * GetDpiForWindow(window) as i32 / 96;
            let layout = &*(l as *const HDLAYOUT);
            (*layout.pwpos).cy = h;
            (*layout.prc).top = (*layout.pwpos).y + h;
        }
    }
    result
}

unsafe extern "system" fn performance_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            // SAFETY: standard double-buffered painting; every object is released.
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let screen = BeginPaint(window, &mut ps);
                let mut r = RECT::default();
                GetClientRect(window, &mut r);
                let dc = CreateCompatibleDC(screen);
                let bitmap = CreateCompatibleBitmap(screen, r.right.max(1), r.bottom.max(1));
                let old = SelectObject(dc, bitmap);
                with_theme(|t| with_app(|a| paint::performance(t, a, dc, r)));
                BitBlt(screen, 0, 0, r.right, r.bottom, dc, 0, 0, SRCCOPY);
                SelectObject(dc, old);
                DeleteObject(bitmap);
                DeleteDC(dc);
                EndPaint(window, &ps);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_GETDLGCODE => DLGC_WANTARROWS as isize,
        WM_LBUTTONDOWN => {
            // SAFETY: live window.
            unsafe { SetFocus(window) };
            let at = point(l);
            let item = with_theme(|t| {
                (at.x < t.px(paint::SIDEBAR))
                    .then(|| (at.y - t.px(8)).max(0) / t.px(paint::SIDEBAR_ITEM))
            });
            choose_graph(item.flatten().map(|i| i as usize));
            0
        }
        WM_KEYDOWN if matches!(w as u16, VK_UP | VK_DOWN) => {
            let now = with_app(|a| a.graph as usize).unwrap_or_default();
            choose_graph(if w as u16 == VK_DOWN {
                Some(now + 1)
            } else {
                now.checked_sub(1)
            });
            0
        }
        // SAFETY: forwards the message unchanged.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

fn choose_graph(item: Option<usize>) {
    if let Some(&g) = item.and_then(|i| Graph::ALL.get(i)) {
        with_app(|a| a.graph = g);
        refresh();
    }
}

/// The list view gets its header's notifications, so header painting happens here.
unsafe extern "system" fn list_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == WM_NOTIFY {
        // SAFETY: WM_NOTIFY always carries an NMHDR.
        let header = unsafe { &*(l as *const NMHDR) };
        if header.code == NM_CUSTOMDRAW {
            // SAFETY: NM_CUSTOMDRAW from a header carries an NMCUSTOMDRAW.
            let cd = unsafe { &*(l as *const NMCUSTOMDRAW) };
            if cd.dwDrawStage == CDDS_PREPAINT {
                return (CDRF_NOTIFYITEMDRAW | CDRF_NOTIFYPOSTPAINT) as isize;
            }
            if cd.dwDrawStage == CDDS_POSTPAINT {
                // The strip past the last column, visible when there is no scrollbar.
                let (mut all, mut last) = (RECT::default(), RECT::default());
                // SAFETY: live window and valid out pointer.
                unsafe { GetClientRect(header.hwndFrom, &mut all) };
                let i = with_app(|a| a.tab.columns().len())
                    .unwrap_or_default()
                    .saturating_sub(1);
                send(header.hwndFrom, HDM_GETITEMRECT, i, &raw mut last as isize);
                all.left = last.right;
                with_theme(|t| paint::header_rest(t, cd.hdc, &all));
                return CDRF_DODEFAULT as isize;
            }
            if cd.dwDrawStage == CDDS_ITEMPREPAINT {
                with_theme(|t| with_app(|a| paint::header(t, a, cd)));
                return CDRF_SKIPDEFAULT as isize;
            }
        }
    }
    // SAFETY: forwards the message unchanged.
    unsafe { DefSubclassProc(window, message, w, l) }
}

fn on_list_notify(l: LPARAM) -> LRESULT {
    // SAFETY: WM_NOTIFY always carries an NMHDR; each arm casts to the struct its code documents.
    let code = unsafe { (*(l as *const NMHDR)).code };
    match code {
        NM_CUSTOMDRAW => {
            // SAFETY: see above.
            let cd = unsafe { &*(l as *const NMLVCUSTOMDRAW) };
            return match cd.nmcd.dwDrawStage {
                CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as isize,
                CDDS_ITEMPREPAINT => {
                    draw_row(cd);
                    CDRF_SKIPDEFAULT as isize
                }
                _ => CDRF_DODEFAULT as isize,
            };
        }
        // Rows are painted above; this text is what screen readers get.
        LVN_GETDISPINFOW => {
            // SAFETY: see above.
            let item = unsafe { &mut (*(l as *mut NMLVDISPINFOW)).item };
            if item.mask & LVIF_TEXT != 0 && item.cchTextMax > 0 {
                let text = with_app(|a| a.text(item.iItem as usize, item.iSubItem as usize));
                let mut text: Vec<u16> =
                    text.flatten().unwrap_or_default().encode_utf16().collect();
                text.truncate(item.cchTextMax as usize - 1);
                text.push(0);
                // SAFETY: the list provides a buffer of cchTextMax characters.
                unsafe { ptr::copy_nonoverlapping(text.as_ptr(), item.pszText, text.len()) };
            }
        }
        LVN_ITEMCHANGED if !UPDATING.get() => {
            // SAFETY: see above.
            let n = unsafe { &*(l as *const NMLISTVIEW) };
            let (now, before) = (
                n.uNewState & LVIS_SELECTED != 0,
                n.uOldState & LVIS_SELECTED != 0,
            );
            if now != before {
                let line = usize::try_from(n.iItem).ok().filter(|_| now);
                with_app(|a| a.select(line));
                refresh();
                // The selection steps over headings, which may leave it off screen.
                if let Some(at) = with_app(|a| a.selected_line())
                    .flatten()
                    .filter(|at| Some(*at) != line)
                {
                    send(n.hdr.hwndFrom, LVM_ENSUREVISIBLE, at, 0);
                }
            }
        }
        LVN_COLUMNCLICK => {
            // SAFETY: see above.
            let n = unsafe { &*(l as *const NMLISTVIEW) };
            with_app(|a| a.sort_by(n.iSubItem as usize));
            refresh();
            if let Some(c) = CONTROLS.get() {
                send(c.list, LVM_ENSUREVISIBLE, 0, 0);
                let header = send(c.list, LVM_GETHEADER, 0, 0) as HWND;
                // SAFETY: live window.
                unsafe { InvalidateRect(header, ptr::null(), 0) };
            }
        }
        NM_CLICK | NM_DBLCLK => {
            // SAFETY: see above.
            let n = unsafe { &*(l as *const NMITEMACTIVATE) };
            let Ok(row) = usize::try_from(n.iItem) else {
                return 0;
            };
            let scrolled = CONTROLS.get().map_or(0, |c| {
                // SAFETY: live window.
                unsafe { GetScrollPos(c.list, SB_HORZ) }
            });
            let hit = with_app(|a| {
                // The list may have moved between press and release; only act on what was pressed.
                a.row(row)
                    .filter(|r| a.selected == Some(a.proc(r).key))
                    .map(|r| r.depth as i32)
            });
            if let Some(depth) = hit.flatten() {
                let arrow =
                    with_theme(|t| (t.px(4) + depth * t.px(18), t.px(20))).unwrap_or_default();
                let x = n.ptAction.x + scrolled - arrow.0;
                if code == NM_DBLCLK || (0..arrow.1).contains(&x) {
                    toggle_row(row, None);
                }
            }
        }
        LVN_KEYDOWN => {
            // SAFETY: see above.
            let key = unsafe { (*(l as *const NMLVKEYDOWN)).wVKey };
            match key {
                VK_DELETE if with_app(|a| a.tab.has_processes()) == Some(true) => {
                    // SAFETY: reads keyboard state only.
                    let shift = unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0;
                    end_selected(shift);
                }
                VK_LEFT => collapse_or_go_up(),
                VK_RIGHT => {
                    if let Some(row) = with_app(|a| a.selected_line()).flatten() {
                        toggle_row(row, Some(true));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    0
}

fn on_command(c: Controls, w: WPARAM) {
    match (w & 0xffff, (w >> 16) as u32) {
        (ID_SEARCH, EN_CHANGE) => {
            let mut buf = [0u16; 256];
            // SAFETY: the buffer length is passed along.
            let n = unsafe { GetWindowTextW(c.search, buf.as_mut_ptr(), buf.len() as i32) };
            with_app(|a| {
                a.search = String::from_utf16_lossy(&buf[..n as usize]);
                a.rebuild();
            });
            refresh();
        }
        (ID_PRIMARY, _) => primary_action(c),
        (ID_SECONDARY, _) => secondary_action(c),
        (ID_GO_TO_DETAILS, _) => go_to_details(c),
        (id, BN_CLICKED) if (ID_TAB..ID_TAB + 5).contains(&id) => {
            switch_tab(c, Tab::ALL[id - ID_TAB])
        }
        (ID_LOCATE, _) => open_location(c.window),
        (ID_SHOW, _) => show_window(c),
        (ID_AUTOSTART, _) => toggle_autostart(c),
        // SAFETY: live window of this thread.
        (ID_EXIT, _) => unsafe {
            DestroyWindow(c.window);
        },
        _ => {}
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwards the message unchanged.
    let default = || unsafe { DefWindowProcW(window, message, w, l) };
    let Some(c) = CONTROLS.get() else {
        return default();
    };
    match message {
        WM_SNAPSHOT => {
            take_snapshot();
            if is_visible(window) {
                refresh();
            }
        }
        WM_GPU => {
            with_app(App::take_gpu);
            refresh();
        }
        WM_DETAILS => {
            with_app(App::take_details);
            refresh();
        }
        WM_ANSWER => {
            if let Some(text) = with_app(|a| lock(&a.workers.shared.answer).take()).flatten() {
                show_notice(text);
            }
        }
        WM_DRAWITEM => {
            // SAFETY: the message carries a DRAWITEMSTRUCT.
            let d = unsafe { &*(l as *const DRAWITEMSTRUCT) };
            if let Some(&tab) = (d.CtlID as usize)
                .checked_sub(ID_TAB)
                .and_then(|i| Tab::ALL.get(i))
            {
                let active = with_app(|a| a.tab) == Some(tab);
                with_theme(|t| paint::tab(t, d, tab, active));
            }
            return 1;
        }
        WM_READY => tray(window, true),
        WM_REVEAL => show_window(c),
        WM_HOTKEY => {
            // SAFETY: reads window state only.
            if is_visible(window) && unsafe { GetForegroundWindow() } == window {
                hide_window(c);
            } else {
                show_window(c);
            }
        }
        WM_TRAY => match l as u32 {
            WM_LBUTTONUP => show_window(c),
            WM_RBUTTONUP => {
                let startup = if Autostart::default().is_on() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
                let mut at = POINT::default();
                // SAFETY: valid out pointer; the menu only closes properly for a foreground window.
                unsafe {
                    GetCursorPos(&mut at);
                    SetForegroundWindow(window);
                }
                popup(
                    window,
                    &[
                        (ID_SHOW, "Show SnapTask", MF_ENABLED),
                        (ID_AUTOSTART, "Start with Windows", startup),
                        (ID_EXIT, "Exit", MF_ENABLED),
                    ],
                    at,
                );
            }
            _ => {}
        },
        WM_COMMAND => on_command(c, w),
        WM_NOTIFY => {
            // SAFETY: WM_NOTIFY always carries an NMHDR.
            if unsafe { (*(l as *const NMHDR)).hwndFrom } == c.list {
                return on_list_notify(l);
            }
        }
        WM_CONTEXTMENU if w as HWND == c.list => context_menu(c, l),
        WM_TIMER => {
            // SAFETY: live window of this thread.
            unsafe { KillTimer(window, 1) };
            with_app(|a| a.notice.clear());
            refresh();
        }
        WM_SIZE => layout(c),
        WM_GETMINMAXINFO => {
            // SAFETY: the message carries a MINMAXINFO.
            unsafe {
                let dpi = GetDpiForWindow(window) as i32;
                (*(l as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: 700 * dpi / 96,
                    y: 300 * dpi / 96,
                };
            }
        }
        WM_DPICHANGED => {
            apply_theme(c);
            // SAFETY: the message carries the suggested window rectangle.
            unsafe {
                let r = &*(l as *const RECT);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                SetWindowPos(
                    window,
                    ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    flags,
                );
            }
            layout(c);
        }
        WM_SETTINGCHANGE => apply_theme(c),
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
            let brush = with_theme(|t| t.control_colors(w as HDC, message == WM_CTLCOLOREDIT));
            return brush.map_or_else(default, |b| b as isize);
        }
        WM_ERASEBKGND => {
            let mut r = RECT::default();
            // SAFETY: valid out pointer.
            unsafe { GetClientRect(window, &mut r) };
            with_theme(|t| {
                t.fill(w as HDC, &r, t.header);
                let line = |y| {
                    t.fill(
                        w as HDC,
                        &RECT {
                            top: y,
                            bottom: y + 1,
                            ..r
                        },
                        t.line,
                    )
                };
                line(t.px(TOP) - 1);
                line(r.bottom - t.px(BAR));
            });
            return 1;
        }
        WM_CLOSE => hide_window(c),
        WM_DESTROY => {
            tray(window, false);
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
        }
        m if m != 0 && m == TASKBAR_CREATED.get() => tray(window, true),
        _ => return default(),
    }
    0
}

/// Keys that work wherever the focus is. Returns true when the key was used.
fn shortcut(c: Controls, msg: &MSG) -> bool {
    // SAFETY: reads keyboard and focus state only.
    let (ctrl, focus) = unsafe { (GetKeyState(i32::from(VK_CONTROL)) < 0, GetFocus()) };
    match (msg.message, msg.wParam as u16) {
        (WM_KEYDOWN, VK_ESCAPE) => {
            if with_app(|a| a.search.is_empty()) == Some(true) {
                hide_window(c);
            } else {
                // SAFETY: live window, NUL-terminated string.
                unsafe { SetWindowTextW(c.search, wide("").as_ptr()) };
            }
            true
        }
        (WM_KEYDOWN, VK_TAB) if ctrl => {
            // SAFETY: reads keyboard state only.
            let step = if unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0 {
                4
            } else {
                1
            };
            let now = with_app(|a| a.tab as usize).unwrap_or_default();
            switch_tab(c, Tab::ALL[(now + step) % 5]);
            // SAFETY: live window.
            unsafe { SetFocus(c.tabs[(now + step) % 5]) };
            true
        }
        (WM_KEYDOWN, VK_F) if ctrl && with_app(|a| a.tab) != Some(Tab::Performance) => {
            // SAFETY: live window.
            unsafe { SetFocus(c.search) };
            send(c.search, EM_SETSEL, 0, -1);
            true
        }
        (WM_KEYDOWN, VK_DOWN | VK_RETURN) if focus == c.search => {
            with_app(|a| {
                if a.selected_line().is_none() {
                    a.last_line = 0;
                    a.select(Some(0));
                }
            });
            refresh();
            // SAFETY: live window.
            unsafe { SetFocus(c.list) };
            true
        }
        // Typing in the list starts a search.
        (WM_CHAR, ch) if focus == c.list && ch > 32 && !ctrl => {
            // SAFETY: live window.
            unsafe { SetFocus(c.search) };
            send(c.search, EM_SETSEL, 0, -1);
            send(c.search, WM_CHAR, msg.wParam, msg.lParam);
            true
        }
        _ => false,
    }
}

/// Centers the window on the monitor in use the first time it shows; later it stays where it was put.
fn place_near_cursor(window: HWND) {
    if PLACED.replace(true) {
        return;
    }
    let mut at = POINT::default();
    let mut m = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: live window and valid out pointers.
    unsafe {
        GetCursorPos(&mut at);
        if GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTOPRIMARY), &mut m) == 0 {
            return;
        }
        let r = m.rcWork;
        // Moving there first lets WM_DPICHANGED settle the size for that monitor.
        SetWindowPos(
            window,
            ptr::null_mut(),
            r.left,
            r.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER,
        );
        let dpi = GetDpiForWindow(window) as i32;
        let w = (940 * dpi / 96).min(r.right - r.left);
        let h = (720 * dpi / 96).min(r.bottom - r.top);
        let (x, y) = ((r.left + r.right - w) / 2, (r.top + r.bottom - h) / 2);
        SetWindowPos(window, ptr::null_mut(), x, y, w, h, SWP_NOZORDER);
    }
}

/// Milliseconds since Windows created this process.
fn age_ms() -> f64 {
    let mut t = [FILETIME::default(); 5];
    let [created, exit, kernel, user, now] = &mut t;
    // SAFETY: valid out pointers; the pseudo-handle needs no closing.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), created, exit, kernel, user);
        GetSystemTimeAsFileTime(now);
    }
    let ticks = |f: FILETIME| (i64::from(f.dwHighDateTime) << 32) | i64::from(f.dwLowDateTime);
    (ticks(t[4]) - ticks(t[0])) as f64 / 1e4
}

/// Hands over to a running copy, if there is one. A hidden start leaves its window alone.
fn reveal_running_copy(hidden: bool) -> bool {
    // SAFETY: NUL-terminated names; the mutex is meant to live until the process ends.
    unsafe {
        CreateMutexW(ptr::null(), 0, wide(INSTANCE).as_ptr());
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        if hidden {
            return true;
        }
        for _ in 0..20 {
            let other = FindWindowW(wide(CLASS).as_ptr(), ptr::null());
            if !other.is_null() {
                AllowSetForegroundWindow(ASFW_ANY);
                return PostMessageW(other, WM_REVEAL, 0, 0) != 0;
            }
            Sleep(50);
        }
    }
    false
}

fn main() {
    let hidden = std::env::args().any(|a| a == "--hidden");
    if reveal_running_copy(hidden) {
        return;
    }
    // SAFETY: plain setup calls with valid arguments, all on this thread.
    unsafe {
        // Stay usable while a build takes every core; this app needs very little CPU itself.
        SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        theme::allow_dark_mode();
        let controls = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&controls);
        TASKBAR_CREATED.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));

        let class_name = wide(CLASS);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(ptr::null()),
            hIcon: theme::app_icon(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let performance_class = wide(PERFORMANCE_CLASS);
        let page = WNDCLASSW {
            lpfnWndProc: Some(performance_proc),
            hInstance: class.hInstance,
            hCursor: class.hCursor,
            lpszClassName: performance_class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&page);
        let dpi = GetDpiForSystem() as i32;
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            wide("SnapTask").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            940 * dpi / 96,
            720 * dpi / 96,
            ptr::null_mut(),
            ptr::null_mut(),
            class.hInstance,
            ptr::null(),
        );
        if window.is_null() {
            message_box(
                ptr::null_mut(),
                "SnapTask couldn't create its window.",
                MB_ICONERROR,
            );
            return;
        }
        let c = create_controls(window);
        let hotkey = HOTKEYS
            .iter()
            .find(|(mods, key, _)| {
                RegisterHotKey(window, 1, mods | MOD_NOREPEAT, u32::from(*key)) != 0
            })
            .map_or("", |h| h.2);

        let mut sampler = Sampler::new();
        let first = sampler.sample().unwrap_or_default();
        let mut app = App::new(Workers::start(window as isize, sampler), hotkey, !hidden);
        app.take_snapshot(first);
        // Rates are unknown yet, so this moment would draw as a false zero.
        app.history.clear();
        APP.replace(Some(app));
        CONTROLS.set(Some(c));
        apply_theme(c);
        switch_tab(c, Tab::Processes);
        if hidden {
            with_app(|a| a.workers.set_visible(false));
        } else {
            place_near_cursor(window);
            ShowWindow(window, SW_SHOWNORMAL);
            UpdateWindow(window);
            UpdateWindow(c.list);
            GdiFlush();
            if std::env::args().any(|a| a == "--timing") {
                eprintln!("list painted {:.0} ms after process start", age_ms());
            }
            SetForegroundWindow(window);
            SetFocus(c.search);
        }
        PostMessageW(window, WM_READY, 0, 0);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            let ours = msg.hwnd == window || IsChild(window, msg.hwnd) != 0;
            if (ours && shortcut(c, &msg)) || IsDialogMessageW(window, &msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
