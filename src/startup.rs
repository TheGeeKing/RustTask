//! Programs that start at sign-in, and the switch Windows keeps for each.
use crate::{autostart::read, sys::wide};
use std::{io, path::Path, ptr};
use windows_sys::Win32::{
    Foundation::*, System::Registry::*, System::SystemInformation::GetSystemTimeAsFileTime,
};

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN32: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved";
const FOLDER: &str = "Microsoft\\Windows\\Start Menu\\Programs\\Startup";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The name Windows files it under.
    pub value: String,
    pub command: String,
    pub enabled: bool,
    /// For everyone on this PC; changing it takes administrator rights.
    pub machine: bool,
    /// Subkey holding its switch: `Run`, `Run32` or `StartupFolder`.
    pub switch: &'static str,
}

impl Entry {
    /// Unique among all entries.
    pub fn id(&self) -> String {
        format!("{}|{}|{}", self.machine, self.switch, self.value)
    }

    pub fn name(&self) -> &str {
        self.value.strip_suffix(".lnk").unwrap_or(&self.value)
    }

    /// Turns it on or off the way Task Manager does, leaving the entry itself in place.
    ///
    /// # Errors
    /// Fails without administrator rights when the entry is for the whole PC.
    pub fn set_enabled(&self, on: bool) -> io::Result<()> {
        write_switch(
            hive(self.machine),
            &format!("{APPROVED}\\{}", self.switch),
            &self.value,
            on,
        )
    }
}

fn hive(machine: bool) -> HKEY {
    if machine {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    }
}

/// All entries from the Run keys and Startup folders. Store apps keep theirs elsewhere.
pub fn list() -> Vec<Entry> {
    let mut out = Vec::new();
    for (machine, key, switch) in [
        (false, RUN, "Run"),
        (true, RUN, "Run"),
        (true, RUN32, "Run32"),
    ] {
        // Uninstallers often leave empty entries, which start nothing.
        for (value, command) in strings(hive(machine), key)
            .into_iter()
            .filter(|(_, c)| !c.trim().is_empty())
        {
            out.push(entry(value, command, machine, switch));
        }
    }
    for (machine, variable) in [(false, "APPDATA"), (true, "ProgramData")] {
        let Some(base) = std::env::var_os(variable) else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(Path::new(&base).join(FOLDER)) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if !name.eq_ignore_ascii_case("desktop.ini") {
                out.push(entry(
                    name,
                    file.path().display().to_string(),
                    machine,
                    "StartupFolder",
                ));
            }
        }
    }
    out
}

fn entry(value: String, command: String, machine: bool, switch: &'static str) -> Entry {
    let enabled = is_enabled(hive(machine), &format!("{APPROVED}\\{switch}"), &value);
    Entry {
        value,
        command,
        enabled,
        machine,
        switch,
    }
}

/// No record means enabled; an odd first byte means disabled.
fn is_enabled(hive: HKEY, key: &str, value: &str) -> bool {
    !read(hive, key, value, RRF_RT_REG_BINARY)
        .is_some_and(|v| v.first().is_some_and(|b| b & 1 == 1))
}

fn write_switch(hive: HKEY, key: &str, value: &str, on: bool) -> io::Result<()> {
    let mut data = [0u8; 12];
    data[0] = if on { 2 } else { 3 };
    if !on {
        let mut now = FILETIME::default();
        // SAFETY: valid out pointer.
        unsafe { GetSystemTimeAsFileTime(&mut now) };
        data[4..8].copy_from_slice(&now.dwLowDateTime.to_le_bytes());
        data[8..].copy_from_slice(&now.dwHighDateTime.to_le_bytes());
    }
    // SAFETY: NUL-terminated names, and a buffer of the size given.
    let status = unsafe {
        RegSetKeyValueW(
            hive,
            wide(key).as_ptr(),
            wide(value).as_ptr(),
            REG_BINARY,
            data.as_ptr().cast(),
            12,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// The string values of a key, with environment variables filled in.
fn strings(hive: HKEY, key: &str) -> Vec<(String, String)> {
    let mut names = Vec::new();
    let mut handle = ptr::null_mut();
    // SAFETY: the buffer size is passed along and the key is closed once.
    unsafe {
        if RegOpenKeyExW(hive, wide(key).as_ptr(), 0, KEY_READ, &mut handle) != ERROR_SUCCESS {
            return Vec::new();
        }
        for i in 0.. {
            let mut name = vec![0u16; 16384];
            let mut n = name.len() as u32;
            let status = RegEnumValueW(
                handle,
                i,
                name.as_mut_ptr(),
                &mut n,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if status != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        RegCloseKey(handle);
    }
    names
        .into_iter()
        .filter(|n| !n.is_empty())
        .filter_map(|n| {
            // RRF_RT_REG_SZ also returns REG_EXPAND_SZ, already expanded.
            let bytes = read(hive, key, &n, RRF_RT_REG_SZ)?;
            let text: Vec<u16> = bytes
                .as_chunks()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect();
            Some((
                n,
                String::from_utf16_lossy(&text)
                    .trim_end_matches('\0')
                    .to_string(),
            ))
        })
        .collect()
}

/// The program in a command line, without its arguments.
pub fn program(command: &str) -> &str {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest);
    }
    // ASCII lowering keeps byte positions valid for the original.
    match command.to_ascii_lowercase().find(".exe") {
        Some(i) => &command[..i + 4],
        None => command,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_in_a_command() {
        assert_eq!(program(r#""C:\A b\c.exe" --x "y""#), r"C:\A b\c.exe");
        assert_eq!(program(r"C:\A b\c.EXE /min"), r"C:\A b\c.EXE");
        assert_eq!(program(r"C:\Startup\é.lnk"), r"C:\Startup\é.lnk");
    }

    #[test]
    fn switch_round_trips() {
        const KEY: &str = "Software\\RustTaskSwitchTest";
        assert!(is_enabled(HKEY_CURRENT_USER, KEY, "App"));
        write_switch(HKEY_CURRENT_USER, KEY, "App", false).expect("off");
        let off = is_enabled(HKEY_CURRENT_USER, KEY, "App");
        write_switch(HKEY_CURRENT_USER, KEY, "App", true).expect("on");
        let on = is_enabled(HKEY_CURRENT_USER, KEY, "App");
        // SAFETY: NUL-terminated name of a key only this test uses.
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(KEY).as_ptr()) };
        assert_eq!((off, on), (false, true));
    }
}
