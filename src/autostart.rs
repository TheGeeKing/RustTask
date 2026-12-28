//! The per-user "Start with Windows" entry.
use crate::sys::wide;
use std::{io, path::Path, ptr};
use windows_sys::Win32::{Foundation::*, System::Registry::*};

const VALUE: &str = "RustTask";

/// Where Windows keeps startup programs, and where Task Manager notes the ones it disabled.
pub struct Autostart<'a> {
    pub run_key: &'a str,
    pub approved_key: &'a str,
}

/// What to do about the entry when the program starts.
#[derive(Debug, PartialEq, Eq)]
pub enum Upkeep {
    /// Nothing for now: this copy is a temporary one.
    Wait,
    Keep,
    /// Turn it on, as nobody has decided about it yet.
    Add,
    /// Point it at this copy: the program it starts was moved or deleted.
    Repair,
}

impl Default for Autostart<'_> {
    fn default() -> Self {
        Self {
            run_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            approved_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
        }
    }
}

impl Autostart<'_> {
    /// Whether this very program will start at sign-in.
    pub fn is_on(&self) -> bool {
        let Ok(command) = command() else { return false };
        let bytes: Vec<u8> = command.iter().flat_map(|c| c.to_le_bytes()).collect();
        read(HKEY_CURRENT_USER, self.run_key, VALUE, RRF_RT_REG_SZ).is_some_and(|v| v == bytes)
            && !self.is_disabled()
    }

    /// `decided` tells whether the entry has had its first value.
    pub fn upkeep(&self, exe: &Path, decided: bool) -> Upkeep {
        if is_temporary(exe) {
            Upkeep::Wait
        } else if self.starts_nothing() {
            Upkeep::Repair
        } else if decided || self.is_known() {
            Upkeep::Keep
        } else {
            Upkeep::Add
        }
    }

    /// Whether the entry is on, but the program it names is gone.
    fn starts_nothing(&self) -> bool {
        let Some(bytes) = read(HKEY_CURRENT_USER, self.run_key, VALUE, RRF_RT_REG_SZ) else {
            return false;
        };
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let command = String::from_utf16_lossy(&units);
        // Every entry of ours has the path in quotes.
        let program = command.split('"').nth(1).map(Path::new);
        program.is_some_and(|p| matches!(p.try_exists(), Ok(false))) && !self.is_disabled()
    }

    /// Whether it was switched off in Task Manager or Settings, which an odd first byte means.
    fn is_disabled(&self) -> bool {
        read(
            HKEY_CURRENT_USER,
            self.approved_key,
            VALUE,
            RRF_RT_REG_BINARY,
        )
        .is_some_and(|v| v.first().is_some_and(|b| b & 1 == 1))
    }

    /// Whether there is any trace of an entry: for another copy, or one switched off in Task Manager.
    pub fn is_known(&self) -> bool {
        let has = |key, kind| read(HKEY_CURRENT_USER, key, VALUE, kind).is_some();
        has(self.run_key, RRF_RT_REG_SZ) || has(self.approved_key, RRF_RT_REG_BINARY)
    }

    /// Adds or removes the entry.
    ///
    /// # Errors
    /// Returns the Windows error when the registry cannot be changed.
    pub fn set(&self, on: bool) -> io::Result<()> {
        if !on {
            return remove(self.run_key);
        }
        self.write(&command()?)?;
        // Clears an earlier "disabled" mark, which would otherwise win.
        remove(self.approved_key)
    }

    fn write(&self, command: &[u16]) -> io::Result<()> {
        // SAFETY: NUL-terminated names, and a buffer of the size given.
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(self.run_key).as_ptr(),
                wide(VALUE).as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        })
    }
}

/// Whether a program sits in the temporary folder, where browsers put what is opened without saving.
/// It won't last there, so it shouldn't start with Windows unasked.
fn is_temporary(exe: &Path) -> bool {
    // Resolves short names and casing, which differ between the two.
    let (Ok(exe), Ok(temp)) = (exe.canonicalize(), std::env::temp_dir().canonicalize()) else {
        return false;
    };
    exe.starts_with(temp)
}

fn command() -> io::Result<Vec<u16>> {
    let exe = std::env::current_exe()?;
    Ok(wide(&format!("\"{}\" --hidden", exe.display())))
}

pub(crate) fn read(hive: HKEY, key: &str, value: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 32768];
    let mut size = buf.len() as u32;
    // SAFETY: NUL-terminated names, and a buffer of the size given.
    let status = unsafe {
        RegGetValueW(
            hive,
            wide(key).as_ptr(),
            wide(value).as_ptr(),
            kind,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    buf.truncate(size as usize);
    (status == ERROR_SUCCESS).then_some(buf)
}

fn remove(key: &str) -> io::Result<()> {
    // SAFETY: NUL-terminated names.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(VALUE).as_ptr()) }
    {
        ERROR_FILE_NOT_FOUND => Ok(()),
        status => check(status),
    }
}

fn check(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cleanup(&'static str);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            // SAFETY: NUL-terminated name of a key only one test uses.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(self.0).as_ptr()) };
        }
    }

    /// Does what Task Manager does to switch an entry off.
    fn disable(a: &Autostart) {
        let mark = [3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        // SAFETY: NUL-terminated names and a buffer of the size given.
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(a.approved_key).as_ptr(),
                wide(VALUE).as_ptr(),
                REG_BINARY,
                mark.as_ptr().cast(),
                12,
            )
        };
        check(status).expect("mark disabled");
    }

    #[test]
    fn is_added_once_and_follows_a_program_that_moved() {
        let _cleanup = Cleanup("Software\\RustTaskTestUpkeep");
        let a = Autostart {
            run_key: "Software\\RustTaskTestUpkeep\\Run",
            approved_key: "Software\\RustTaskTestUpkeep\\Approved",
        };
        let exe = Path::new("C:\\Windows\\explorer.exe");
        assert_eq!(a.upkeep(exe, false), Upkeep::Add);
        assert_eq!(a.upkeep(exe, true), Upkeep::Keep, "turned off");
        assert_eq!(a.upkeep(&std::env::temp_dir(), false), Upkeep::Wait);

        let other = "\"C:\\Windows\\notepad.exe\" --hidden";
        a.write(&wide(other)).expect("another copy");
        assert_eq!(a.upkeep(exe, false), Upkeep::Keep);

        let gone = "\"C:\\Windows\\no such rusttask.exe\" --hidden";
        a.write(&wide(gone)).expect("a copy that moved");
        assert_eq!(a.upkeep(exe, true), Upkeep::Repair);
        assert_eq!(a.upkeep(&std::env::temp_dir(), true), Upkeep::Wait);
        disable(&a);
        assert_eq!(a.upkeep(exe, true), Upkeep::Keep, "switched off");
    }

    #[test]
    fn knows_a_program_that_will_not_last() {
        let folder =
            std::env::temp_dir().join(format!("rusttask-temporary-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let exe = folder.join("rusttask.exe");
        std::fs::write(&exe, "").expect("file");
        let found = is_temporary(&exe);
        std::fs::remove_dir_all(&folder).expect("clean up");
        assert!(found);
        assert!(!is_temporary(Path::new("C:\\Windows\\explorer.exe")));
    }

    #[test]
    fn toggles_and_respects_task_managers_switch() {
        let _cleanup = Cleanup("Software\\RustTaskTest");
        let a = Autostart {
            run_key: "Software\\RustTaskTest\\Run",
            approved_key: "Software\\RustTaskTest\\Approved",
        };
        assert!(!a.is_on() && !a.is_known());
        a.set(false).expect("turning off twice is fine");
        a.set(true).expect("on");
        assert!(a.is_on() && a.is_known());

        disable(&a);
        assert!(!a.is_on() && a.is_known());
        remove(a.run_key).expect("only the mark is left");
        assert!(a.is_known());
        a.set(true).expect("on again");
        assert!(a.is_on());
        a.set(false).expect("off");
        assert!(!a.is_on());
    }
}
