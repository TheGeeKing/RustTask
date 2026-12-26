//! What the PC says about the power it draws.
use crate::sys::wide;
use std::{
    ffi::{CStr, c_int, c_void},
    mem, ptr,
};
use windows_sys::Win32::System::{
    LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    Power::{
        CallNtPowerInformation, POWER_INFORMATION_LEVEL, SYSTEM_BATTERY_STATE,
        SYSTEM_POWER_CAPABILITIES, SystemBatteryState, SystemPowerCapabilities,
    },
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

/// What graphics cards draw, from the libraries that come with their drivers.
pub struct GpuPower {
    amd: Option<Amd>,
    nvidia: Option<Nvidia>,
    intel: Option<Intel>,
}

impl GpuPower {
    /// Only what is installed gets loaded.
    pub fn open() -> Self {
        Self {
            amd: Amd::open(),
            nvidia: Nvidia::open(),
            intel: Intel::open(),
        }
    }

    /// Whether the graphics on this PCI bus are inside the processor.
    pub fn built_in(&self, bus: u32) -> bool {
        // Intel always puts them on the first bus, AMD does not.
        bus == 0 || self.amd.as_ref().is_some_and(|a| a.built_in.contains(&bus))
    }

    /// PCI bus and watts of each card. Graphics inside a processor are left out, as they count
    /// towards it.
    pub fn sample(&mut self) -> Vec<(u32, f32)> {
        let mut out = Vec::new();
        out.extend(self.amd.iter().flat_map(Amd::sample));
        out.extend(self.nvidia.iter().flat_map(Nvidia::sample));
        out.extend(self.intel.iter_mut().flat_map(Intel::sample));
        out
    }
}

/// A library that stays loaded, as its functions are kept.
struct Library(*mut c_void);

impl Library {
    fn load(name: &str) -> Option<Self> {
        // SAFETY: NUL-terminated name; only the system folder is searched.
        let library = unsafe {
            LoadLibraryExW(
                wide(name).as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        (!library.is_null()).then_some(Self(library))
    }

    /// # Safety
    /// `F` must be a function pointer with the signature of `name`.
    unsafe fn function<F: Copy>(&self, name: &CStr) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        // SAFETY: the library is loaded; the caller vouches for the type.
        unsafe {
            let f = GetProcAddress(self.0, name.as_ptr().cast())?;
            Some(mem::transmute_copy(&f))
        }
    }
}

/// AMD Display Library, `adl_sdk.h`.
struct Amd {
    context: *mut c_void,
    /// Index and PCI bus of each card.
    cards: Vec<(c_int, u32)>,
    /// PCI buses of graphics inside a processor.
    built_in: Vec<u32>,
    query: AdlQuery,
    destroy: AdlDestroy,
}

impl Drop for Amd {
    fn drop(&mut self) {
        // SAFETY: the context is open, and not used again.
        unsafe { (self.destroy)(self.context) };
    }
}

type AdlDestroy = unsafe extern "C" fn(*mut c_void) -> c_int;

type AdlQuery = unsafe extern "C" fn(*mut c_void, c_int, *mut AdlSensors) -> c_int;

/// ADLPMLogDataOutput
#[repr(C)]
struct AdlSensors {
    size: c_int,
    /// Whether the card has it, and its value.
    sensors: [[c_int; 2]; 256],
}

/// AdapterInfo
#[repr(C)]
#[derive(Clone, Copy)]
struct AdlAdapter {
    size: c_int,
    index: c_int,
    udid: [u8; 256],
    bus: c_int,
    device: c_int,
    function: c_int,
    vendor: c_int,
    /// Names and paths.
    texts: [[u8; 256]; 2],
    present: c_int,
    exist: c_int,
    more_texts: [[u8; 256]; 3],
    display: c_int,
}

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

unsafe extern "system" fn adl_alloc(size: c_int) -> *mut c_void {
    // SAFETY: any size is allowed; the library handles a null result.
    unsafe { malloc(usize::try_from(size).unwrap_or(0)) }
}

impl Amd {
    fn open() -> Option<Self> {
        type Alloc = unsafe extern "system" fn(c_int) -> *mut c_void;
        type Create = unsafe extern "C" fn(Alloc, c_int, *mut *mut c_void) -> c_int;
        type Count = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
        type Info = unsafe extern "C" fn(*mut c_void, *mut AdlAdapter, c_int) -> c_int;
        type Family = unsafe extern "C" fn(*mut c_void, c_int, *mut c_int, *mut c_int) -> c_int;
        /// ADL_ASIC_INTEGRATED and ADL_ASIC_FUSION
        const INTEGRATED: c_int = 1 << 1 | 1 << 5;
        let library = Library::load("atiadlxx.dll")?;
        // SAFETY: signatures as in adl_sdk.h; every buffer has the size given.
        unsafe {
            let create: Create = library.function(c"ADL2_Main_Control_Create")?;
            let count: Count = library.function(c"ADL2_Adapter_NumberOfAdapters_Get")?;
            let info: Info = library.function(c"ADL2_Adapter_AdapterInfo_Get")?;
            let family: Family = library.function(c"ADL2_Adapter_ASICFamilyType_Get")?;
            let query = library.function(c"ADL2_New_QueryPMLogData_Get")?;
            let destroy = library.function(c"ADL2_Main_Control_Destroy")?;
            let (mut context, mut n) = (ptr::null_mut(), 0);
            if create(adl_alloc, 1, &mut context) != 0 || count(context, &mut n) != 0 {
                return None;
            }
            let mut found = vec![mem::zeroed::<AdlAdapter>(); usize::try_from(n).ok()?];
            if info(
                context,
                found.as_mut_ptr(),
                size_of_val(&found[..]) as c_int,
            ) != 0
            {
                return None;
            }
            let mut cards: Vec<(c_int, u32)> = Vec::new();
            let mut built_in = Vec::new();
            for a in found {
                // Each card is listed once for every screen it could drive.
                let Ok(bus) = u32::try_from(a.bus) else {
                    continue;
                };
                if cards.iter().any(|c| c.1 == bus) || built_in.contains(&bus) {
                    continue;
                }
                let (mut kind, mut valid) = (0, 0);
                if family(context, a.index, &mut kind, &mut valid) != 0 {
                    continue;
                }
                if kind & valid & INTEGRATED == 0 {
                    cards.push((a.index, bus));
                } else {
                    built_in.push(bus);
                }
            }
            Some(Self {
                context,
                cards,
                built_in,
                query,
                destroy,
            })
        }
    }

    fn sample(&self) -> Vec<(u32, f32)> {
        /// ADL_PMLOG_BOARD_POWER, which few cards have, and ADL_PMLOG_ASIC_POWER.
        const SENSORS: [usize; 2] = [73, 23];
        let read = |&(index, bus): &(c_int, u32)| {
            let mut out = AdlSensors {
                size: size_of::<AdlSensors>() as c_int,
                sensors: [[0; 2]; 256],
            };
            // SAFETY: open context and a buffer of the documented layout.
            if unsafe { (self.query)(self.context, index, &mut out) } != 0 {
                return None;
            }
            let [_, watts] = SENSORS
                .map(|s| out.sensors[s])
                .into_iter()
                .find(|[supported, watts]| *supported != 0 && *watts > 0)?;
            Some((bus, watts as f32))
        };
        self.cards.iter().filter_map(read).collect()
    }
}

/// NVIDIA Management Library, `nvml.h`.
struct Nvidia {
    /// Handle and PCI bus of each card.
    cards: Vec<(*mut c_void, u32)>,
    usage: unsafe extern "C" fn(*mut c_void, *mut u32) -> c_int,
    shutdown: unsafe extern "C" fn() -> c_int,
}

impl Drop for Nvidia {
    fn drop(&mut self) {
        // SAFETY: the library was started, and its handles are not used again.
        unsafe { (self.shutdown)() };
    }
}

impl Nvidia {
    fn open() -> Option<Self> {
        /// nvmlPciInfo_t
        #[repr(C)]
        #[derive(Default)]
        struct Pci {
            legacy_id: [u8; 16],
            domain: u32,
            bus: u32,
            device: u32,
            ids: [u32; 2],
            id: [u8; 32],
        }
        type Init = unsafe extern "C" fn() -> c_int;
        type Count = unsafe extern "C" fn(*mut u32) -> c_int;
        type Card = unsafe extern "C" fn(u32, *mut *mut c_void) -> c_int;
        type PciInfo = unsafe extern "C" fn(*mut c_void, *mut Pci) -> c_int;
        let library = Library::load("nvml.dll")?;
        // SAFETY: signatures as in nvml.h, with valid out pointers.
        unsafe {
            let init: Init = library.function(c"nvmlInit_v2")?;
            let count: Count = library.function(c"nvmlDeviceGetCount_v2")?;
            let card: Card = library.function(c"nvmlDeviceGetHandleByIndex_v2")?;
            let pci_info: PciInfo = library.function(c"nvmlDeviceGetPciInfo_v3")?;
            let usage = library.function(c"nvmlDeviceGetPowerUsage")?;
            let shutdown = library.function(c"nvmlShutdown")?;
            let mut n = 0;
            if init() != 0 {
                return None;
            }
            // From here on, dropping it shuts the library down.
            let mut out = Self {
                cards: Vec::new(),
                usage,
                shutdown,
            };
            if count(&mut n) != 0 {
                return None;
            }
            for i in 0..n {
                let (mut handle, mut pci) = (ptr::null_mut(), Pci::default());
                if card(i, &mut handle) == 0 && pci_info(handle, &mut pci) == 0 {
                    out.cards.push((handle, pci.bus));
                }
            }
            Some(out)
        }
    }

    fn sample(&self) -> Vec<(u32, f32)> {
        let read = |&(card, bus): &(*mut c_void, u32)| {
            let mut milliwatts = 0;
            // SAFETY: a handle the library gave, and a valid out pointer.
            let status = unsafe { (self.usage)(card, &mut milliwatts) };
            (status == 0).then_some((bus, milliwatts as f32 / 1000.0))
        };
        self.cards.iter().filter_map(read).collect()
    }
}

/// Intel's cards, through the system management part of Level Zero, `zes_api.h`.
struct Intel {
    cards: Vec<IntelCard>,
    read: unsafe extern "C" fn(*mut c_void, *mut Energy) -> c_int,
}

struct IntelCard {
    /// The whole card if it is measured, otherwise only its chip.
    domain: *mut c_void,
    bus: u32,
    last: Option<Energy>,
}

/// zes_power_energy_counter_t
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Energy {
    microjoules: u64,
    microseconds: u64,
}

impl Energy {
    fn watts_since(self, last: Self) -> Option<f32> {
        /// Longer ago than any pace, there was a pause, and the average would not be of now.
        const LONGEST: u64 = 10_000_000;
        let time = self.microseconds.checked_sub(last.microseconds)?;
        let energy = self.microjoules.checked_sub(last.microjoules)?;
        (1..=LONGEST)
            .contains(&time)
            .then(|| (energy as f64 / time as f64) as f32)
    }
}

impl Intel {
    fn open() -> Option<Self> {
        /// zes_pci_properties_t, with room to spare.
        #[repr(C)]
        struct Pci {
            kind: u32,
            next: *mut c_void,
            domain: u32,
            bus: u32,
            _rest: [u64; 16],
        }
        /// zes_power_properties_t, with room to spare.
        #[repr(C)]
        struct Properties {
            kind: u32,
            next: *mut Extended,
            _rest: [u64; 8],
        }
        /// zes_power_ext_properties_t
        #[repr(C)]
        struct Extended {
            kind: u32,
            next: *mut c_void,
            /// 1 is the card, 2 the chip on it.
            domain: u32,
            limit: *mut c_void,
        }
        type Init = unsafe extern "C" fn(u32) -> c_int;
        type Describe = unsafe extern "C" fn(*mut c_void, *mut Properties) -> c_int;
        type Drivers = unsafe extern "C" fn(*mut u32, *mut *mut c_void) -> c_int;
        type Children = unsafe extern "C" fn(*mut c_void, *mut u32, *mut *mut c_void) -> c_int;
        type PciInfo = unsafe extern "C" fn(*mut c_void, *mut Pci) -> c_int;
        let library = Library::load("ze_loader.dll")?;
        // SAFETY: signatures as in zes_api.h; arrays hold as many handles as `n` says.
        unsafe {
            let init: Init = library.function(c"zesInit")?;
            let drivers: Drivers = library.function(c"zesDriverGet")?;
            let devices: Children = library.function(c"zesDeviceGet")?;
            let domains: Children = library.function(c"zesDeviceEnumPowerDomains")?;
            let pci_info: PciInfo = library.function(c"zesDevicePciGetProperties")?;
            let describe: Describe = library.function(c"zesPowerGetProperties")?;
            let read = library.function(c"zesPowerGetEnergyCounter")?;
            if init(0) != 0 {
                return None;
            }
            let list = |get: &dyn Fn(*mut u32, *mut *mut c_void) -> c_int| {
                let mut n = 0;
                if get(&mut n, ptr::null_mut()) != 0 || n == 0 {
                    return Vec::new();
                }
                let mut out = vec![ptr::null_mut(); n as usize];
                if get(&mut n, out.as_mut_ptr()) != 0 {
                    return Vec::new();
                }
                out.truncate(n as usize);
                out
            };
            let rank = |domain: &*mut c_void| {
                let mut extended = Extended {
                    kind: 0x28,
                    next: ptr::null_mut(),
                    domain: 0,
                    limit: ptr::null_mut(),
                };
                let mut properties = Properties {
                    kind: 0xd,
                    next: &mut extended,
                    _rest: [0; 8],
                };
                match describe(*domain, &mut properties) {
                    0 if extended.domain != 0 => extended.domain,
                    _ => u32::MAX,
                }
            };
            let mut cards = Vec::new();
            for driver in list(&|n, out| drivers(n, out)) {
                for device in list(&|n, out| devices(driver, n, out)) {
                    let mut pci = Pci {
                        kind: 2,
                        next: ptr::null_mut(),
                        domain: 0,
                        bus: 0,
                        _rest: [0; 16],
                    };
                    // Bus 0 is the processor's own graphics.
                    if pci_info(device, &mut pci) != 0 || pci.bus == 0 {
                        continue;
                    }
                    let found = list(&|n, out| domains(device, n, out));
                    if let Some(domain) = found.into_iter().min_by_key(rank) {
                        cards.push(IntelCard {
                            domain,
                            bus: pci.bus,
                            last: None,
                        });
                    }
                }
            }
            (!cards.is_empty()).then_some(Self { cards, read })
        }
    }

    /// Averages since the previous call; the first one only starts the count.
    fn sample(&mut self) -> Vec<(u32, f32)> {
        let read = self.read;
        let watts = |card: &mut IntelCard| {
            let mut now = Energy::default();
            // SAFETY: a handle the library gave, and a valid out pointer.
            if unsafe { read(card.domain, &mut now) } != 0 {
                return None;
            }
            let last = card.last.replace(now)?;
            Some((card.bus, now.watts_since(last)?))
        };
        self.cards.iter_mut().filter_map(watts).collect()
    }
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

    #[test]
    fn energy_over_time_is_power() {
        let at = |microjoules, microseconds| Energy {
            microjoules,
            microseconds,
        };
        assert_eq!(
            at(5_000_000, 3_000_000).watts_since(at(0, 1_000_000)),
            Some(2.5)
        );
        assert_eq!(at(1, 1).watts_since(at(0, 1)), None);
        assert_eq!(
            at(0, 9).watts_since(at(5, 1)),
            None,
            "the counter restarted"
        );
        assert_eq!(
            at(9, 60_000_000).watts_since(at(0, 1)),
            None,
            "after a pause"
        );
    }
}
