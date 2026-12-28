//! Takes Ctrl+Shift+Esc over from Task Manager.
//!
//! Windows keeps that combination to itself, so it can't be registered as a hotkey. A keyboard hook
//! sees it first, swallows Esc and presses a key no keyboard has instead. Ctrl and Shift are still
//! down, which makes that a hotkey we can register, and one that lets the window come to the front.
use std::{cell::Cell, ptr, sync::mpsc, thread};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Not assigned to anything.
const STAND_IN: VIRTUAL_KEY = 0xE8;
const HOTKEY_ID: i32 = 2;
/// Longer than any pause before a held key repeats, in milliseconds. Filter Keys allows 2 seconds.
const REPEAT_WITHIN: u32 = 2500;

thread_local! {
    /// The window that answers the keys, as the thread of the hook knows it.
    static WINDOW: Cell<HWND> = const { Cell::new(ptr::null_mut()) };
}

/// Holds the keys until dropped, which has to happen on the thread that started it.
pub struct Takeover {
    window: HWND,
    hook: Option<(u32, thread::JoinHandle<()>)>,
}

impl Takeover {
    /// The window gets `WM_HOTKEY` for the keys. `None` when another copy already has them or
    /// Windows refuses.
    pub fn start(window: HWND) -> Option<Self> {
        let mods = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
        // SAFETY: live window of this thread.
        if unsafe { RegisterHotKey(window, HOTKEY_ID, mods, u32::from(STAND_IN)) } == 0 {
            return None;
        }
        let mut this = Self { window, hook: None };
        let (tell, told) = mpsc::channel();
        let answers = window as isize;
        // A thread of its own: Windows skips hooks that are slow to answer.
        let thread = thread::Builder::new()
            .name("keys".into())
            .spawn(move || {
                WINDOW.set(answers as HWND);
                listen(&tell);
            })
            .ok()?;
        this.hook = Some((told.recv().ok()?, thread));
        Some(this)
    }
}

impl Drop for Takeover {
    fn drop(&mut self) {
        if let Some((id, thread)) = self.hook.take() {
            // SAFETY: the thread runs until it gets this message.
            unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
            let _ = thread.join();
        }
        // SAFETY: only takes a number and a handle, and fails if the window is gone.
        unsafe { UnregisterHotKey(self.window, HOTKEY_ID) };
    }
}

/// Runs the hook until told to quit. Sends the ID of this thread once the hook is in place.
fn listen(tell: &mpsc::Sender<u32>) {
    let mut msg = MSG::default();
    // SAFETY: the hook lives in this program and is removed by the thread that set it.
    unsafe {
        // Creates the message queue, so that no WM_QUIT can get lost.
        PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
        let hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(on_key),
            GetModuleHandleW(ptr::null()),
            0,
        );
        if hook.is_null() {
            return;
        }
        if tell.send(GetCurrentThreadId()).is_ok() {
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {}
        }
        UnhookWindowsHookEx(hook);
    }
}

unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    thread_local! {
        static HELD: Cell<Option<u32>> = const { Cell::new(None) };
    }
    if code == HC_ACTION as i32 {
        // SAFETY: the message carries a KBDLLHOOKSTRUCT.
        let key = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        if key.vkCode == u32::from(VK_ESCAPE) {
            let down = matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let (held, answer) = on_escape(HELD.get(), down, key.time, only_ctrl_and_shift());
            // Task Manager has to stay within reach when RustTask can't answer.
            let ours = match answer {
                Answer::Pass => false,
                Answer::Swallow => true,
                Answer::Open => is_answering() && press_stand_in(),
            };
            HELD.set(held.filter(|_| ours));
            if ours {
                return 1;
            }
        }
    }
    // SAFETY: forwards the call unchanged.
    unsafe { CallNextHookEx(ptr::null_mut(), code, w, l) }
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// Not ours: leave it to Windows and the other programs.
    Pass,
    /// Ours, but already answered.
    Swallow,
    Open,
}

/// What to do with Esc, and when it was last seen down, if it is held.
fn on_escape(held: Option<u32>, down: bool, time: u32, combination: bool) -> (Option<u32>, Answer) {
    // The release can go unseen, such as behind the lock screen, so an old press doesn't count.
    let repeats = held.is_some_and(|last| time.wrapping_sub(last) < REPEAT_WITHIN);
    match (down, held) {
        (true, _) if repeats => (Some(time), Answer::Swallow),
        (true, _) if combination => (Some(time), Answer::Open),
        (false, Some(_)) => (None, Answer::Swallow),
        _ => (None, Answer::Pass),
    }
}

/// Windows ignores the combination when Alt or a Windows key is down too.
fn only_ctrl_and_shift() -> bool {
    // SAFETY: reads keyboard state only.
    let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
    down(VK_CONTROL) && down(VK_SHIFT) && !down(VK_MENU) && !down(VK_LWIN) && !down(VK_RWIN)
}

/// Windows takes about 5 seconds to notice that a window is stuck.
fn is_answering() -> bool {
    // SAFETY: only takes a handle, and doesn't wait for the window.
    unsafe { IsHungAppWindow(WINDOW.get()) == 0 }
}

/// Has to run inside the hook, while Ctrl and Shift are sure to be down. Returns false if Windows
/// refuses.
fn press_stand_in() -> bool {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: STAND_IN,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let keys = [key(0), key(KEYEVENTF_KEYUP)];
    // SAFETY: complete structs of the count and size given.
    unsafe { SendInput(2, keys.as_ptr(), size_of::<INPUT>() as i32) > 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_once_however_long_the_keys_are_held() {
        assert_eq!(on_escape(None, true, 100, true), (Some(100), Answer::Open));
        // The first repeat takes longest. Letting go of Ctrl first changes nothing.
        let (held, answer) = on_escape(Some(100), true, 2100, true);
        assert_eq!((held, answer), (Some(2100), Answer::Swallow));
        let (held, answer) = on_escape(held, true, 2130, false);
        assert_eq!((held, answer), (Some(2130), Answer::Swallow));
        assert_eq!(on_escape(held, false, 5000, false), (None, Answer::Swallow));
    }

    #[test]
    fn leaves_a_plain_escape_alone() {
        assert_eq!(on_escape(None, true, 100, false), (None, Answer::Pass));
        assert_eq!(on_escape(None, false, 150, false), (None, Answer::Pass));
    }

    #[test]
    fn recovers_from_a_release_it_never_saw() {
        let (held, answer) = on_escape(Some(100), true, 9000, true);
        assert_eq!((held, answer), (Some(9000), Answer::Open));
        assert_eq!(
            on_escape(Some(100), true, 9000, false),
            (None, Answer::Pass)
        );
        // The clock starts over after 49 days.
        let (_, answer) = on_escape(Some(u32::MAX - 10), true, 20, true);
        assert_eq!(answer, Answer::Swallow);
    }
}
