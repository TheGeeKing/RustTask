//! What the PC says about the power it draws.
use std::ptr;
use windows_sys::Win32::System::Power::{
    CallNtPowerInformation, POWER_INFORMATION_LEVEL, SYSTEM_BATTERY_STATE,
    SYSTEM_POWER_CAPABILITIES, SystemBatteryState, SystemPowerCapabilities,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Battery {
    /// Only one that is built in; a UPS does not make a laptop.
    pub present: bool,
    /// The PC runs on nothing else now.
    pub in_use: bool,
    /// What the whole PC takes from it, when it says.
    pub watts: Option<f32>,
}

impl Battery {
    pub fn read() -> Self {
        // SAFETY: each level goes with the struct it documents.
        let (state, short) = unsafe {
            let state = information::<SYSTEM_BATTERY_STATE>(SystemBatteryState);
            let Some(state) = state.filter(|s| s.BatteryPresent) else {
                return Self::default();
            };
            let power = information::<SYSTEM_POWER_CAPABILITIES>(SystemPowerCapabilities);
            (state, power.is_some_and(|p| p.BatteriesAreShortTerm))
        };
        if short {
            return Self::default();
        }
        Self::new(state.AcOnLine, state.Discharging, state.Rate)
    }

    /// A built-in battery.
    fn new(plugged_in: bool, discharging: bool, rate: u32) -> Self {
        /// BATTERY_UNKNOWN_RATE
        const UNKNOWN: u32 = 0x8000_0000;
        // It also helps out a weak charger, and then gives only a part of the power.
        let known = !plugged_in && discharging && rate != 0 && rate != UNKNOWN;
        Self {
            present: true,
            in_use: !plugged_in,
            // Milliwatts, negative while it empties.
            watts: known.then(|| rate.cast_signed().unsigned_abs() as f32 / 1000.0),
        }
    }
}

/// # Safety
/// `T` must be the struct that `level` documents.
unsafe fn information<T: Default>(level: POWER_INFORMATION_LEVEL) -> Option<T> {
    let mut out = T::default();
    // SAFETY: the buffer has the size given; the caller vouches for its type.
    let status = unsafe {
        CallNtPowerInformation(
            level,
            ptr::null(),
            0,
            (&raw mut out).cast(),
            size_of::<T>() as u32,
        )
    };
    (status >= 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_battery_only_says_what_leaves_it() {
        let minus = |milliwatts: i32| (-milliwatts).cast_unsigned();
        assert_eq!(Battery::new(false, true, minus(12_500)).watts, Some(12.5));
        assert_eq!(Battery::new(true, false, 30_000).watts, None, "charging");
        let unknown = Battery::new(false, true, 0x8000_0000);
        assert!(unknown.in_use && unknown.watts.is_none());
        let helping = Battery::new(true, true, minus(5000));
        assert!(!helping.in_use && helping.watts.is_none(), "a weak charger");
    }
}
