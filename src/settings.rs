//! Choices that outlive the window, kept in the user's registry.
use crate::{autostart::read, sys::wide};
use windows_sys::Win32::System::Registry::*;

const KEY: &str = "Software\\RustTask";

/// A name of this copy's own. A debug build shares none with an installed copy, and
/// `RUSTTASK_TEST` sets a copy under test apart from both.
pub fn own_name(name: &str) -> String {
    if cfg!(debug_assertions) {
        let test = std::env::var("RUSTTASK_TEST").unwrap_or_default();
        format!("{name}Dev{test}")
    } else {
        name.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    AlwaysOnTop,
    HideWhenMinimized,
    /// Position in the list of update speeds.
    UpdateSpeed,
    GroupByType,
    /// One graph for each logical processor.
    CoreGraphs,
    /// On unless the user turned it off.
    AutoUpdate,
    /// Open with Ctrl+Shift+Esc in place of Task Manager. On unless the user turned it off.
    TaskManagerKeys,
    /// Whether "Start with Windows" has had its first value, so that turning it off lasts.
    AutostartDecided,
}

impl Setting {
    fn name(self) -> &'static str {
        match self {
            Self::AlwaysOnTop => "AlwaysOnTop",
            Self::HideWhenMinimized => "HideWhenMinimized",
            Self::UpdateSpeed => "UpdateSpeed",
            Self::GroupByType => "GroupByType",
            Self::CoreGraphs => "CoreGraphs",
            Self::AutoUpdate => "AutoUpdate",
            Self::TaskManagerKeys => "TaskManagerKeys",
            Self::AutostartDecided => "AutostartDecided",
        }
    }

    pub fn load(self) -> Option<u32> {
        let bytes = read(
            HKEY_CURRENT_USER,
            &own_name(KEY),
            self.name(),
            RRF_RT_REG_DWORD,
        )?;
        Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
    }

    /// Remembers the choice. Failing only means it is forgotten at the next start.
    pub fn save(self, value: u32) {
        // SAFETY: NUL-terminated names, and a buffer of the size given.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(&own_name(KEY)).as_ptr(),
                wide(self.name()).as_ptr(),
                REG_DWORD,
                (&raw const value).cast(),
                4,
            )
        };
    }
}
