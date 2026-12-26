//! About how much power the PC draws. Windows 10 has no meter for it, so what nothing measures is
//! estimated.
use crate::{
    hardware::{Disk, Machine, Reading},
    sys::wide,
};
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

/// Where the power goes, in watts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Estimate {
    pub total: f32,
    /// The battery measured the total.
    pub total_measured: bool,
    pub cpu: f32,
    pub cpu_measured: bool,
    /// Graphics cards that say what they draw.
    pub gpu: Option<f32>,
    /// Everything else, with the losses of the power supply. `None` when
    /// only the total is known.
    pub rest: Option<f32>,
}

/// `load` is in percent, `built_in` that of graphics inside the processor.
pub fn estimate(
    cpu_name: &str,
    load: f32,
    built_in: f32,
    reading: &Reading,
    machine: &Machine,
    gpu: Option<f32>,
) -> Estimate {
    /// What a typical power supply passes on.
    const EFFICIENCY: f32 = 0.87;
    let battery = reading.battery;
    let speed = reading
        .mhz
        .filter(|_| machine.base_mhz > 0)
        .map(|mhz| mhz / machine.base_mhz as f32);
    // Processor and built-in graphics share one budget, which either can use up.
    let load = load.max(built_in);
    let guess = cpu_watts(design_watts(cpu_name, battery.present), load, speed);
    let cpu = reading.cpu_watts.unwrap_or(guess);
    let mut out = Estimate {
        cpu,
        cpu_measured: reading.cpu_watts.is_some(),
        gpu,
        ..Estimate::default()
    };
    if let Some(watts) = battery.watts {
        out.total = watts;
        out.total_measured = true;
        if !out.cpu_measured {
            // A guess must not exceed what is known to go out.
            out.cpu = cpu.min(watts);
        }
        return out;
    }
    // Board and fans, or board and screen.
    let base = if battery.present { 8.0 } else { 20.0 };
    let disks: f32 = reading.disks.iter().map(disk_watts).sum();
    let parts = cpu + gpu.unwrap_or(0.0);
    let modules = &machine.modules;
    let memory = match modules.form_factor {
        "DIMM" => 3.0 * modules.used as f32,
        "SODIMM" => 2.0 * modules.used as f32,
        // Soldered chips are listed one by one, and take little together.
        _ => 2.0,
    };
    let losses = if battery.in_use { 1.0 } else { EFFICIENCY };
    out.total = (parts + base + disks + memory) / losses;
    out.rest = Some(out.total - parts);
    out
}

/// `speed` is relative to the base speed.
fn cpu_watts(design: f32, load: f32, speed: Option<f32>) -> f32 {
    /// How far processors commonly boost with all cores busy.
    const USUAL: f32 = 1.15;
    // A higher clock needs a higher voltage too. The limits are where the voltage stops falling and
    // where the board stops the boost.
    let clock = speed.map_or(1.0, |s| (s / USUAL).powi(2).clamp(0.2, 1.25));
    // The first few busy cores cost the most, as they boost highest.
    design * (0.15 + 1.1 * (load / 100.0).clamp(0.0, 1.0).sqrt() * clock)
}

/// Between what a disk draws at rest and at work, by the time it is busy.
fn disk_watts(d: &Disk) -> f32 {
    let [idle, busy] = d.watts.unwrap_or(match (d.bus, d.ssd) {
        ("Virtual", _) => [0.0, 0.0],
        // It keeps spinning at rest; moving the heads comes on top.
        (_, Some(false)) => [5.0, 8.0],
        ("NVMe", _) => [0.5, 6.0],
        _ => [0.5, 3.0],
    });
    idle + (busy - idle) * (d.active / 100.0).clamp(0.0, 1.0)
}

/// The class of power a processor is designed for, going by the letters in its name.
fn design_watts(name: &str, laptop: bool) -> f32 {
    let has = |word: &str| name.contains(word);
    if has("Threadripper") || has("EPYC") {
        return 280.0;
    }
    if has("Xeon") {
        return if laptop { 45.0 } else { 150.0 };
    }
    // "N100", "i3-N305", "J4125"
    let small = |w: &str| {
        let digits = w.strip_prefix(['N', 'J']).unwrap_or_default();
        digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit())
    };
    if has("Atom") || name.split([' ', '-']).any(small) {
        return 10.0;
    }
    // "i7-7Y75", "m3-6Y30"
    let tiny = |w: &str| matches!(w.as_bytes(), [b'0'..=b'9', b'Y', b'0'..=b'9', b'0'..=b'9']);
    if name.split([' ', '-']).any(tiny) {
        return 5.0;
    }
    if has("Snapdragon") || has("Ryzen AI") {
        return 28.0;
    }
    // "i7-12700K", "5800X" and "155H" start with a number once the family is gone.
    let model = name.split([' ', '-']).find(|w| {
        let digits = w.bytes().take_while(u8::is_ascii_digit).count();
        digits >= 3 && !w.contains("GHz")
    });
    let suffix = model.map_or("", |m| m.trim_start_matches(|c: char| c.is_ascii_digit()));
    match suffix {
        "Y" => 7.0,
        "U" | "V" | "G1" | "G4" | "G7" => 15.0,
        "P" => 28.0,
        "T" | "GE" => 35.0,
        "HX" | "HX3D" => 55.0,
        s if s.starts_with('H') => 45.0,
        "X" | "XT" | "X3D" => 105.0,
        s if s.starts_with('K') => 125.0,
        _ if laptop => 28.0,
        _ => 65.0,
    }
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

    /// PCI bus and watts of each card, `None` until there is a first figure. Graphics inside a processor are left out, as they count
    /// towards it.
    pub fn sample(&mut self) -> Vec<(u32, Option<f32>)> {
        let mut out = Vec::new();
        let known = |(bus, watts)| (bus, Some(watts));
        out.extend(self.amd.iter().flat_map(Amd::sample).map(known));
        out.extend(self.nvidia.iter().flat_map(Nvidia::sample).map(known));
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
            if create(adl_alloc, 1, &mut context) != 0 {
                return None;
            }
            // From here on, dropping it closes the context.
            let mut out = Self {
                context,
                cards: Vec::new(),
                built_in: Vec::new(),
                query,
                destroy,
            };
            if count(context, &mut n) != 0 {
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
            for a in found {
                // Each card is listed once for every screen it could drive.
                let Ok(bus) = u32::try_from(a.bus) else {
                    continue;
                };
                if out.cards.iter().any(|c| c.1 == bus) || out.built_in.contains(&bus) {
                    continue;
                }
                let (mut kind, mut valid) = (0, 0);
                if family(context, a.index, &mut kind, &mut valid) != 0 {
                    continue;
                }
                if kind & valid & INTEGRATED == 0 {
                    out.cards.push((a.index, bus));
                } else {
                    out.built_in.push(bus);
                }
            }
            Some(out)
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
    watts: Option<f32>,
}

impl IntelCard {
    /// The average since the previous count; the first one only starts it.
    fn update(&mut self, now: Energy) -> Option<f32> {
        /// The counter may stand still for a while between two updates, in microseconds.
        const STILL: u64 = 2_000_000;
        let waits = self.last.is_some_and(|last| {
            now.microjoules == last.microjoules
                && now.microseconds.saturating_sub(last.microseconds) < STILL
        });
        if !waits {
            let last = self.last.replace(now);
            self.watts = last.and_then(|last| now.watts_since(last));
        }
        self.watts
    }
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
            .then_some((energy as f64 / time as f64) as f32)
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
                            watts: None,
                        });
                    }
                }
            }
            (!cards.is_empty()).then_some(Self { cards, read })
        }
    }

    fn sample(&mut self) -> Vec<(u32, Option<f32>)> {
        let read = self.read;
        let watts = |card: &mut IntelCard| {
            let mut now = Energy::default();
            // SAFETY: a handle the library gave, and a valid out pointer.
            let status = unsafe { read(card.domain, &mut now) };
            (status == 0).then(|| (card.bus, card.update(now)))
        };
        self.cards.iter_mut().filter_map(watts).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Modules;

    #[test]
    fn processor_names_tell_their_class() {
        for (name, laptop, watts) in [
            ("AMD Ryzen 7 5800X 8-Core Processor", false, 105.0),
            ("AMD Ryzen 7 7800X3D 8-Core Processor", false, 105.0),
            ("AMD Ryzen 5 5600 6-Core Processor", false, 65.0),
            ("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", true, 45.0),
            ("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", true, 28.0),
            ("Intel(R) Core(TM) i7-12700KF", false, 125.0),
            ("Intel(R) Core(TM) i5-7200U CPU @ 2.50GHz", true, 15.0),
            ("11th Gen Intel(R) Core(TM) i7-1165G7 @ 2.80GHz", true, 15.0),
            ("Intel(R) Core(TM) i7-6700 CPU @ 3.40GHz", false, 65.0),
            ("Intel(R) Core(TM) Ultra 7 155H", true, 45.0),
            ("Intel(R) N100", false, 10.0),
            ("Intel(R) Core(TM) i3-N305", true, 10.0),
            ("Intel(R) Celeron(R) N4020 CPU @ 1.10GHz", true, 10.0),
            ("Intel(R) Core(TM) i7-7Y75 CPU @ 1.30GHz", true, 5.0),
            ("Intel(R) Xeon(R) W-11855M CPU @ 3.20GHz", true, 45.0),
            ("", false, 65.0),
            ("", true, 28.0),
        ] {
            assert_eq!(design_watts(name, laptop), watts, "{name}");
        }
    }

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
    fn parts_add_up_to_the_total() {
        let reading = Reading {
            cpu_watts: Some(60.0),
            disks: vec![Disk::default()],
            ..Reading::default()
        };
        let machine = Machine {
            modules: Modules {
                used: 2,
                form_factor: "DIMM",
                ..Modules::default()
            },
            ..Machine::default()
        };
        let e = estimate("", 50.0, 0.0, &reading, &machine, Some(100.0));
        assert!(e.cpu_measured && !e.total_measured);
        assert_eq!(e.cpu, 60.0);
        let sum = e.cpu + e.gpu.unwrap_or(0.0) + e.rest.unwrap_or(0.0);
        assert!((sum - e.total).abs() < 0.01);
        assert!((210.0..220.0).contains(&e.total), "{}", e.total);
    }

    #[test]
    fn the_battery_knows_better_than_the_estimate() {
        let reading = Reading {
            battery: Battery::new(false, true, 9000),
            ..Reading::default()
        };
        let e = estimate("i7-7700HQ", 100.0, 0.0, &reading, &Machine::default(), None);
        assert_eq!((e.total, e.total_measured, e.rest), (9.0, true, None));
        assert_eq!(e.cpu, 9.0);
        let metered = Reading {
            cpu_watts: Some(12.0),
            ..reading
        };
        let e = estimate("", 0.0, 0.0, &metered, &Machine::default(), None);
        assert_eq!((e.cpu, e.cpu_measured), (12.0, true), "shown as measured");
    }

    #[test]
    fn a_silent_battery_leaves_an_estimate_without_supply_losses() {
        let total = |plugged_in| {
            let reading = Reading {
                battery: Battery::new(plugged_in, !plugged_in, 0),
                ..Reading::default()
            };
            let e = estimate("i7-1165G7", 10.0, 0.0, &reading, &Machine::default(), None);
            assert!(!e.total_measured);
            e.total
        };
        assert!(total(false) < total(true));
    }

    #[test]
    fn soldered_memory_is_not_counted_by_the_chip() {
        let total = |used| {
            let machine = Machine {
                modules: Modules {
                    used,
                    form_factor: "Row of chips",
                    ..Modules::default()
                },
                ..Machine::default()
            };
            estimate("", 10.0, 0.0, &Reading::default(), &machine, None).total
        };
        assert_eq!(total(8), total(2));
    }

    #[test]
    fn busy_built_in_graphics_use_the_processors_budget() {
        let cpu = |built_in, cpu_watts| {
            let reading = Reading {
                cpu_watts,
                ..Reading::default()
            };
            estimate("", 10.0, built_in, &reading, &Machine::default(), None).cpu
        };
        assert!(cpu(100.0, None) > 2.0 * cpu(0.0, None));
        assert_eq!(cpu(100.0, Some(20.0)), 20.0, "a meter knows already");
    }

    #[test]
    fn a_faster_clock_costs_more_within_limits() {
        let at = |speed| cpu_watts(100.0, 50.0, speed);
        assert!(at(Some(0.6)) < at(Some(1.0)) && at(Some(1.0)) < at(Some(1.2)));
        assert_eq!(at(Some(1.15)), at(None));
        // Laptops boost to several times their base speed.
        assert_eq!(at(Some(2.0)), at(Some(4.0)));
    }

    #[test]
    fn busy_disks_draw_more() {
        let disk = |bus, ssd, active| Disk {
            bus,
            ssd: Some(ssd),
            active,
            ..Disk::default()
        };
        assert_eq!(disk_watts(&disk("SATA", false, 0.0)), 5.0);
        assert_eq!(disk_watts(&disk("SATA", false, 100.0)), 8.0);
        assert_eq!(disk_watts(&disk("SATA", true, 0.0)), 0.5);
        assert_eq!(disk_watts(&disk("Virtual", true, 100.0)), 0.0);
        let known = Disk {
            watts: Some([1.0, 9.0]),
            ..disk("NVMe", true, 50.0)
        };
        assert_eq!(disk_watts(&known), 5.0);
    }

    #[test]
    fn a_counter_that_stands_still_does_not_mean_no_power() {
        let mut card = IntelCard {
            domain: ptr::null_mut(),
            bus: 1,
            last: None,
            watts: None,
        };
        let mut at = |microjoules, microseconds| {
            card.update(Energy {
                microjoules,
                microseconds,
            })
        };
        assert_eq!(at(0, 0), None, "nothing to compare with");
        assert_eq!(at(0, 500_000), None);
        assert_eq!(at(3_000_000, 1_000_000), Some(3.0));
        assert_eq!(at(3_000_000, 1_500_000), Some(3.0), "no news yet");
        assert_eq!(at(9_000_000, 2_000_000), Some(6.0));
        assert_eq!(at(9_000_000, 5_000_000), Some(0.0), "it is off");
        assert_eq!(at(10_000_000, 90_000_000), None, "after a pause");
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
