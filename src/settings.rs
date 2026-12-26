//! Choices that outlive the window, kept in the user's registry.
use crate::{autostart::read, sys::wide};
use windows_sys::Win32::System::Registry::*;

// A debug build must not change the settings of an installed copy.
const KEY: &str = if cfg!(debug_assertions) {
    "Software\\SnapTaskDev"
} else {
    "Software\\SnapTask"
};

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
        }
    }

    pub fn load(self) -> Option<u32> {
        let bytes = read(HKEY_CURRENT_USER, KEY, self.name(), RRF_RT_REG_DWORD)?;
        Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
    }

    /// Remembers the choice. Failing only means it is forgotten at the next start.
    pub fn save(self, value: u32) {
        // SAFETY: NUL-terminated names, and a buffer of the size given.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(KEY).as_ptr(),
                wide(self.name()).as_ptr(),
                REG_DWORD,
                (&raw const value).cast(),
                4,
            )
        };
    }
}
