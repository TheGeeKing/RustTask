//! Processor, memory, disk and network figures for the Performance tab.
#![expect(
    non_upper_case_globals,
    reason = "Windows names its constants this way"
)]
use crate::{
    pdh::{Counter, Query},
    power::Battery,
    sys::{NtQuerySystemInformation, from_wide, from_wide_ptr, wide},
};
use std::{
    collections::HashMap,
    ffi::c_void,
    net::{Ipv4Addr, Ipv6Addr},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::{IpHelper::*, Ndis::*},
    Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC},
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*, SystemInformation::*, Threading::*},
};

/// What does not change while the PC runs.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    pub sockets: usize,
    pub cores: usize,
    pub logical: usize,
    /// Bytes of L1, L2 and L3 cache.
    pub caches: [u64; 3],
    pub base_mhz: u32,
    pub virtualization: bool,
    /// Memory on the board, including what the hardware keeps to itself.
    pub installed: u64,
    pub modules: Modules,
}

/// Memory slots, as the firmware describes them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Modules {
    pub slots: usize,
    pub used: usize,
    /// In MT/s; zero when unknown.
    pub speed: u32,
    pub form_factor: &'static str,
}

impl Machine {
    pub fn read() -> Self {
        let mut m = Self {
            base_mhz: base_mhz(),
            virtualization: virtualization(),
            modules: smbios(),
            ..Self::default()
        };
        let mut kilobytes = 0;
        // SAFETY: valid out pointer.
        if unsafe { GetPhysicallyInstalledSystemMemory(&mut kilobytes) } != 0 {
            m.installed = kilobytes * 1024;
        }
        m.read_topology();
        m
    }

    fn read_topology(&mut self) {
        let mut size = 0;
        // SAFETY: asks for the size only.
        unsafe { GetLogicalProcessorInformationEx(RelationAll, ptr::null_mut(), &mut size) };
        let mut buf = vec![0u64; size as usize / 8 + 1];
        // SAFETY: the buffer is as large as Windows asked.
        if unsafe {
            GetLogicalProcessorInformationEx(RelationAll, buf.as_mut_ptr().cast(), &mut size)
        } == 0
        {
            return;
        }
        let mut offset = 0;
        while offset < size as usize {
            // SAFETY: Windows filled the buffer with 8-aligned records, each `Size` bytes long,
            // and the union field read is the one its relationship names.
            unsafe {
                let r = &*buf
                    .as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
                match r.Relationship {
                    RelationProcessorPackage => self.sockets += 1,
                    RelationProcessorCore => {
                        self.cores += 1;
                        let p = &raw const r.Anonymous.Processor;
                        let masks = (&raw const (*p).GroupMask).cast::<GROUP_AFFINITY>();
                        for i in 0..usize::from((*p).GroupCount) {
                            self.logical += (*masks.add(i)).Mask.count_ones() as usize;
                        }
                    }
                    RelationCache => {
                        let c = &r.Anonymous.Cache;
                        if let Some(slot) =
                            self.caches.get_mut(usize::from(c.Level).saturating_sub(1))
                        {
                            *slot += u64::from(c.CacheSize);
                        }
                    }
                    _ => {}
                }
                offset += (r.Size as usize).max(8);
            }
        }
    }
}

fn base_mhz() -> u32 {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    crate::autostart::read(
        HKEY_LOCAL_MACHINE,
        "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
        "~MHz",
        RRF_RT_REG_DWORD,
    )
    .and_then(|b| Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?)))
    .unwrap_or(0)
}

fn virtualization() -> bool {
    // Once a hypervisor runs, the processor hides the feature; its presence proves it is on.
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: every 64-bit processor has CPUID. Newer Rust versions call it safe already.
        #[allow(unused_unsafe)]
        let features = unsafe { std::arch::x86_64::__cpuid(1) };
        if features.ecx >> 31 & 1 == 1 {
            return true;
        }
    }
    // SAFETY: takes a plain number.
    unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) != 0 }
}

fn smbios() -> Modules {
    const PROVIDER: u32 = u32::from_be_bytes(*b"RSMB");
    // SAFETY: first asks for the size, then passes a buffer of that size.
    let raw = unsafe {
        let size = GetSystemFirmwareTable(PROVIDER, 0, ptr::null_mut(), 0);
        let mut raw = vec![0u8; size as usize];
        let n = GetSystemFirmwareTable(PROVIDER, 0, raw.as_mut_ptr(), size);
        raw.truncate(n as usize);
        raw
    };
    // An 8-byte header comes before the tables.
    memory_modules(raw.get(8..).unwrap_or_default())
}

/// Reads the "Memory Device" records of an SMBIOS table.
fn memory_modules(mut table: &[u8]) -> Modules {
    let mut out = Modules::default();
    while let [kind, len, ..] = *table {
        let len = usize::from(len);
        if len < 4 || len > table.len() {
            break;
        }
        let word = |at: usize| {
            (at + 2 <= len).then(|| u32::from(u16::from_le_bytes([table[at], table[at + 1]])))
        };
        if kind == 17 {
            out.slots += 1;
            if word(0x0c).is_some_and(|size| size != 0) {
                out.used += 1;
                // The configured speed is newer; older firmware only has the rated one.
                let speed = word(0x20).filter(|s| *s != 0).or(word(0x15)).unwrap_or(0);
                out.speed = out.speed.max(speed);
                out.form_factor = match table.get(0x0e) {
                    Some(0x09) => "DIMM",
                    Some(0x0d) => "SODIMM",
                    Some(0x0b) => "Row of chips",
                    Some(0x05) => "Chip",
                    _ => "",
                };
            }
        }
        // The record's strings follow, ended by two zeros.
        let Some(end) = table[len..].windows(2).position(|w| w == [0, 0]) else {
            break;
        };
        table = &table[len + end + 2..];
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct Disk {
    pub number: u32,
    /// Drive letters, such as `C: D:`.
    pub letters: String,
    pub model: String,
    /// `None` when the disk does not say.
    pub ssd: Option<bool>,
    pub bus: &'static str,
    pub size: u64,
    pub system: bool,
    /// What it draws at rest and at most, when it says.
    pub watts: Option<[f32; 2]>,
    /// Percent of the time it was busy.
    pub active: f32,
    /// Bytes per second.
    pub read: f64,
    pub written: f64,
    pub response_ms: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Net {
    pub luid: u64,
    pub name: String,
    pub adapter: String,
    pub wifi: bool,
    /// Bits per second.
    pub link: u64,
    pub sent: f64,
    pub received: f64,
    pub ipv4: String,
    pub ipv6: String,
}

/// Where memory that is not in use sits, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryLists {
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
}

/// One reading of everything that changes.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// Percent for each logical processor.
    pub cores: Vec<f32>,
    pub mhz: Option<f32>,
    pub disks: Vec<Disk>,
    pub nets: Vec<Net>,
    pub lists: Option<MemoryLists>,
    /// What the processor draws, on PCs that have a meter for it.
    pub cpu_watts: Option<f32>,
    pub battery: Battery,
}

struct Counters {
    query: Query,
    /// Percent of the base speed; above 100 when the processor boosts.
    speed: Option<Counter>,
    modified: Option<Counter>,
    standby: [Option<Counter>; 3],
    free: Option<Counter>,
    /// Only Windows 11 has it, and only on some PCs.
    meters: Option<Counter>,
}

impl Counters {
    fn open() -> Option<Self> {
        let mut query = Query::open()?;
        let speed = query.add("\\Processor Information(_Total)\\% Processor Performance");
        let modified = query.add("\\Memory\\Modified Page List Bytes");
        let standby = ["Core", "Normal Priority", "Reserve"]
            .map(|kind| query.add(&format!("\\Memory\\Standby Cache {kind} Bytes")));
        let free = query.add("\\Memory\\Free & Zero Page List Bytes");
        let meters = query.add("\\Energy Meter(*)\\Power");
        query.collect();
        Some(Self {
            query,
            speed,
            modified,
            standby,
            free,
            meters,
        })
    }

    fn cpu_watts(&mut self) -> Option<f32> {
        package_watts(&self.query.instances(self.meters?)?)
    }

    fn lists(&self) -> Option<MemoryLists> {
        let read = |c: Option<Counter>| self.query.value(c?).map(|v| v as u64);
        Some(MemoryLists {
            modified: read(self.modified)?,
            standby: self.standby.iter().map(|c| read(*c)).sum::<Option<u64>>()?,
            free: read(self.free)?,
        })
    }
}

/// Adds up the processors among the meters, which count milliwatts and are named like
/// `RAPL_Package0_PKG`. The others measure parts of these.
fn package_watts(meters: &[(String, f64)]) -> Option<f32> {
    let packages = meters.iter().filter(|(name, _)| name.ends_with("_PKG"));
    let watts = packages.map(|m| m.1).sum::<f64>() / 1000.0;
    (watts > 0.0).then_some(watts as f32)
}

/// The part of a disk that stays the same, and its last counters.
struct KnownDisk {
    fixed: Disk,
    last: DISK_PERFORMANCE,
}

/// Turns the counters of the hardware into rates.
pub struct HardwareMonitor {
    counters: Option<Counters>,
    base_mhz: u32,
    /// Idle and total time of each logical processor.
    cores: Vec<(i64, i64)>,
    disks: HashMap<u32, KnownDisk>,
    letters: HashMap<u32, String>,
    nets: HashMap<u64, (u64, u64)>,
    addresses: HashMap<u64, (String, String)>,
    slow_at: Option<Instant>,
    at: Option<Instant>,
}

/// How often drive letters and addresses are looked up again.
const SLOW_EVERY: Duration = Duration::from_secs(10);

impl Default for HardwareMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareMonitor {
    pub fn new() -> Self {
        Self {
            counters: None,
            base_mhz: base_mhz(),
            cores: Vec::new(),
            disks: HashMap::new(),
            letters: HashMap::new(),
            nets: HashMap::new(),
            addresses: HashMap::new(),
            slow_at: None,
            at: None,
        }
    }

    /// Adds processor speed and memory lists. Takes a second or more.
    pub fn open_counters(&mut self) {
        self.counters = Counters::open();
    }

    /// Rates cover the time since the previous call and are zero on the first.
    pub fn sample(&mut self) -> Reading {
        let now = Instant::now();
        let secs = self
            .at
            .replace(now)
            .map(|t| now.duration_since(t).as_secs_f64().max(0.001));
        if self.slow_at.is_none_or(|t| t.elapsed() > SLOW_EVERY) {
            self.slow_at = Some(now);
            self.letters = drive_letters();
            self.addresses = addresses();
        }
        let mut reading = Reading {
            cores: self.sample_cores(),
            disks: self.sample_disks(),
            nets: self.sample_nets(secs),
            battery: Battery::read(),
            ..Reading::default()
        };
        if let Some(c) = &mut self.counters
            && c.query.collect()
        {
            let percent = c.speed.and_then(|s| c.query.value(s));
            reading.mhz = percent
                .filter(|p| *p > 0.0)
                .map(|p| (p / 100.0) as f32 * self.base_mhz as f32);
            reading.lists = c.lists();
            reading.cpu_watts = c.cpu_watts();
        }
        reading
    }

    fn sample_cores(&mut self) -> Vec<f32> {
        /// SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Core {
            idle: i64,
            /// Includes idle time.
            kernel: i64,
            user: i64,
            _rest: [i64; 3],
        }
        let mut raw = [Core::default(); 64];
        let mut size = 0;
        // SAFETY: the buffer is writable for the length given.
        let status = unsafe {
            NtQuerySystemInformation(
                8,
                raw.as_mut_ptr().cast(),
                size_of_val(&raw) as u32,
                &mut size,
            )
        };
        if status < 0 {
            return Vec::new();
        }
        let now: Vec<(i64, i64)> = raw
            .iter()
            .take(size as usize / size_of::<Core>())
            .map(|c| (c.idle, c.kernel + c.user))
            .collect();
        let load = now
            .iter()
            .enumerate()
            .map(|(i, (idle, all))| {
                let Some((old_idle, old_all)) = self.cores.get(i) else {
                    return 0.0;
                };
                let (idle, all) = (idle - old_idle, (all - old_all).max(1));
                ((1.0 - idle as f64 / all as f64) * 100.0).clamp(0.0, 100.0) as f32
            })
            .collect();
        self.cores = now;
        load
    }

    fn sample_disks(&mut self) -> Vec<Disk> {
        let mut out = Vec::new();
        for number in 0..32 {
            let Some((handle, now)) = open_device(&format!("\\\\.\\PhysicalDrive{number}"))
                .and_then(|h| {
                    let perf = control::<DISK_PERFORMANCE>(&h, IOCTL_DISK_PERFORMANCE, &[])?;
                    Some((h, perf))
                })
            else {
                self.disks.remove(&number);
                continue;
            };
            let known = self.disks.entry(number).or_insert_with(|| KnownDisk {
                fixed: describe_disk(&handle, number),
                last: now,
            });
            let last = std::mem::replace(&mut known.last, now);
            let mut disk = known.fixed.clone();
            disk.letters = self.letters.get(&number).cloned().unwrap_or_default();
            let windows = std::env::var("SystemDrive").unwrap_or_default();
            disk.system = !windows.is_empty() && disk.letters.contains(&windows);
            // Both clocks count 100 ns units.
            let elapsed = (now.QueryTime - last.QueryTime) as f64;
            if elapsed > 0.0 {
                let rate = |new: i64, old: i64| (new - old).max(0) as f64 / (elapsed / 1e7);
                disk.read = rate(now.BytesRead, last.BytesRead);
                disk.written = rate(now.BytesWritten, last.BytesWritten);
                let idle = (now.IdleTime - last.IdleTime) as f64 / elapsed;
                disk.active = ((1.0 - idle) * 100.0).clamp(0.0, 100.0) as f32;
                let count = now.ReadCount.wrapping_sub(last.ReadCount)
                    + now.WriteCount.wrapping_sub(last.WriteCount);
                let busy = (now.ReadTime - last.ReadTime) + (now.WriteTime - last.WriteTime);
                disk.response_ms = busy.max(0) as f64 / 1e4 / f64::from(count.max(1));
            }
            out.push(disk);
        }
        out
    }

    fn sample_nets(&mut self, secs: Option<f64>) -> Vec<Net> {
        let mut table = ptr::null_mut();
        // SAFETY: valid out pointer; the table is freed below.
        if unsafe { GetIfTable2(&mut table) } != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut counters = HashMap::new();
        // SAFETY: the table holds `NumEntries` rows and lives until FreeMibTable.
        unsafe {
            let rows = std::slice::from_raw_parts(
                (&raw const (*table).Table).cast::<MIB_IF_ROW2>(),
                (*table).NumEntries as usize,
            );
            for r in rows {
                const HARDWARE: u8 = 1;
                const FILTER: u8 = 2;
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                let wifi = r.Type == IF_TYPE_IEEE80211;
                // Each adapter also has rows for its filter drivers, with the same traffic.
                if !(wifi || r.Type == IF_TYPE_ETHERNET_CSMACD)
                    || r.OperStatus != IfOperStatusUp
                    || flags & FILTER != 0
                {
                    continue;
                }
                let luid = r.InterfaceLuid.Value;
                let (ipv4, ipv6) = self.addresses.get(&luid).cloned().unwrap_or_default();
                // Virtual switches and the like carry no connection of their own.
                if flags & HARDWARE == 0 && ipv4.is_empty() && ipv6.is_empty() {
                    continue;
                }
                let rate = |new: u64, old: u64| {
                    secs.map_or(0.0, |s| new.saturating_sub(old) as f64 * 8.0 / s)
                };
                let (received, sent) = self.nets.get(&luid).map_or((0.0, 0.0), |old| {
                    (rate(r.InOctets, old.0), rate(r.OutOctets, old.1))
                });
                counters.insert(luid, (r.InOctets, r.OutOctets));
                out.push(Net {
                    luid,
                    name: from_wide(&r.Alias),
                    adapter: from_wide(&r.Description),
                    wifi,
                    link: r.ReceiveLinkSpeed,
                    sent,
                    received,
                    ipv4,
                    ipv6,
                });
            }
            FreeMibTable(table.cast());
        }
        self.nets = counters;
        out
    }
}

struct Device(HANDLE);

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and owned.
        unsafe { CloseHandle(self.0) };
    }
}

/// Opens a device to ask about it only, which needs no special rights.
fn open_device(path: &str) -> Option<Device> {
    // SAFETY: NUL-terminated path; the handle is owned by the returned value.
    let h = unsafe {
        CreateFileW(
            wide(path).as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    (h != INVALID_HANDLE_VALUE).then_some(Device(h))
}

/// Sends a control code whose answer is the plain-data struct `T`.
fn control<T: Default>(device: &Device, code: u32, input: &[u32]) -> Option<T> {
    let (mut out, mut n) = (T::default(), 0);
    // SAFETY: both buffers have the sizes given.
    let ok = unsafe {
        DeviceIoControl(
            device.0,
            code,
            input.as_ptr().cast::<c_void>(),
            size_of_val(input) as u32,
            (&raw mut out).cast(),
            size_of::<T>() as u32,
            &mut n,
            ptr::null_mut(),
        )
    };
    (ok != 0).then_some(out)
}

fn describe_disk(device: &Device, number: u32) -> Disk {
    /// The descriptor with room for the strings behind it.
    #[repr(C)]
    struct Description {
        head: STORAGE_DEVICE_DESCRIPTOR,
        _strings: [u8; 1024],
    }
    impl Default for Description {
        fn default() -> Self {
            Self {
                head: STORAGE_DEVICE_DESCRIPTOR::default(),
                _strings: [0; 1024],
            }
        }
    }
    let query = |property: STORAGE_PROPERTY_ID| [property as u32, PropertyStandardQuery as u32, 0];
    let mut disk = Disk {
        number,
        ..Disk::default()
    };
    if let Some(d) = control::<Description>(
        device,
        IOCTL_STORAGE_QUERY_PROPERTY,
        &query(StorageDeviceProperty),
    ) {
        // SAFETY: any byte of a fully initialized plain struct can be read.
        let bytes = unsafe {
            std::slice::from_raw_parts((&raw const d).cast::<u8>(), size_of::<Description>())
        };
        let text = |offset: u32| {
            let bytes = bytes.get(offset as usize..).filter(|_| offset != 0);
            let text = bytes.and_then(|b| b.split(|c| *c == 0).next());
            String::from_utf8_lossy(text.unwrap_or_default())
                .trim()
                .to_string()
        };
        disk.model = format!(
            "{} {}",
            text(d.head.VendorIdOffset),
            text(d.head.ProductIdOffset)
        )
        .trim()
        .to_string();
        disk.bus = match d.head.BusType {
            BusTypeNvme => "NVMe",
            BusTypeSata | BusTypeAta => "SATA",
            BusTypeUsb => "USB",
            BusTypeSd | BusTypeMmc => "SD",
            BusTypeFileBackedVirtual | BusTypeVirtual => "Virtual",
            _ => "",
        };
    }
    disk.ssd = control::<DEVICE_SEEK_PENALTY_DESCRIPTOR>(
        device,
        IOCTL_STORAGE_QUERY_PROPERTY,
        &query(StorageDeviceSeekPenaltyProperty),
    )
    .map(|p| !p.IncursSeekPenalty);
    disk.size = control::<DISK_GEOMETRY_EX>(device, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[])
        .map_or(0, |g| g.DiskSize as u64);
    if disk.bus == "NVMe" {
        disk.watts = identify_nvme(device).and_then(|data| nvme_watts(&data));
    }
    disk
}

/// What an NVMe disk says about itself: its "Identify Controller" data.
fn identify_nvme(device: &Device) -> Option<Vec<u8>> {
    const LENGTH: usize = 4096;
    /// STORAGE_PROTOCOL_DATA_DESCRIPTOR and the data behind it.
    #[repr(C, align(8))]
    struct Answer {
        head: [u8; 48],
        data: [u8; LENGTH],
    }
    impl Default for Answer {
        fn default() -> Self {
            Self {
                head: [0; 48],
                data: [0; LENGTH],
            }
        }
    }
    /// Asks for the controller rather than for one of its namespaces.
    const CONTROLLER: u32 = 1;
    /// STORAGE_PROTOCOL_SPECIFIC_DATA, which the offset counts from.
    const SPECIFIC: u32 = 40;
    let mut query = [0; 12];
    query[..8].copy_from_slice(&[
        StorageAdapterProtocolSpecificProperty as u32,
        PropertyStandardQuery as u32,
        ProtocolTypeNvme as u32,
        NVMeDataTypeIdentify as u32,
        CONTROLLER,
        0,
        SPECIFIC,
        LENGTH as u32,
    ]);
    control::<Answer>(device, IOCTL_STORAGE_QUERY_PROPERTY, &query).map(|a| a.data.to_vec())
}

/// Watts at rest and at most, from the power states a disk lists.
fn nvme_watts(identify: &[u8]) -> Option<[f32; 2]> {
    /// The deepest sleep is rare on a PC in use, and the parts around the controller stay on.
    const LEAST: f32 = 0.3;
    let count = usize::from(*identify.get(263)?) + 1;
    let states = identify
        .get(2048..)?
        .as_chunks::<32>()
        .0
        .iter()
        .take(count.min(32));
    let (mut idle, mut most) = (0f32, 0f32);
    for s in states {
        // Bit 0: the unit is 0.1 mW instead of 10 mW. Bit 1: it can't work in this state.
        let unit = if s[3] & 1 == 1 { 0.0001 } else { 0.01 };
        let watts = f32::from(u16::from_le_bytes([s[0], s[1]])) * unit;
        let slot = if s[3] & 2 == 2 { &mut idle } else { &mut most };
        *slot = slot.max(watts);
    }
    // Some firmware leaves this empty or makes it up.
    (0.5..=30.0)
        .contains(&most)
        .then(|| [idle.clamp(LEAST, most), most])
}

/// The drive letters on each physical disk.
fn drive_letters() -> HashMap<u32, String> {
    let mut out: HashMap<u32, String> = HashMap::new();
    // SAFETY: takes no arguments.
    let present = unsafe { GetLogicalDrives() };
    for i in (0..26u8).filter(|i| present >> i & 1 == 1) {
        let letter = char::from(b'A' + i);
        // SAFETY: NUL-terminated path.
        let kind = unsafe { GetDriveTypeW(wide(&format!("{letter}:\\")).as_ptr()) };
        const REMOVABLE: u32 = 2;
        const FIXED: u32 = 3;
        if !matches!(kind, REMOVABLE | FIXED) {
            continue;
        }
        let place = open_device(&format!("\\\\.\\{letter}:")).and_then(|d| {
            control::<STORAGE_DEVICE_NUMBER>(&d, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[])
        });
        if let Some(place) = place {
            let letters = out.entry(place.DeviceNumber).or_default();
            if !letters.is_empty() {
                letters.push(' ');
            }
            letters.push(letter);
            letters.push(':');
        }
    }
    out
}

/// The first IPv4 and IPv6 address of each adapter, by LUID.
fn addresses() -> HashMap<u64, (String, String)> {
    let mut size = 32 * 1024u32;
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0; size as usize / 8 + 1];
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        // SAFETY: the buffer holds at least `size` bytes.
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                ptr::null(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_BUFFER_OVERFLOW => {}
            ERROR_SUCCESS => break,
            _ => return HashMap::new(),
        }
    }
    let mut out = HashMap::new();
    // SAFETY: Windows filled the buffer with linked lists whose pointers stay inside it; an address
    // is as long as its family says.
    unsafe {
        let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while let Some(a) = adapter.as_ref() {
            let (mut v4, mut v6) = (String::new(), String::new());
            let mut unicast = a.FirstUnicastAddress.cast_const();
            while let Some(u) = unicast.as_ref() {
                let raw = u.Address.lpSockaddr.cast::<u8>();
                match (*u.Address.lpSockaddr).sa_family {
                    AF_INET if v4.is_empty() => {
                        v4 = Ipv4Addr::from(raw.add(4).cast::<[u8; 4]>().read_unaligned())
                            .to_string();
                    }
                    AF_INET6 if v6.is_empty() => {
                        v6 = Ipv6Addr::from(raw.add(8).cast::<[u8; 16]>().read_unaligned())
                            .to_string();
                    }
                    _ => {}
                }
                unicast = u.Next;
            }
            out.insert(a.Luid.Value, (v4, v6));
            adapter = a.Next;
        }
    }
    out
}

/// The program behind any PID, even one Windows won't let us open.
pub(crate) fn image_path_by_pid(pid: u32) -> Option<String> {
    /// SYSTEM_PROCESS_ID_INFORMATION
    #[repr(C)]
    struct Request {
        pid: usize,
        len: u16,
        max: u16,
        buf: *mut u16,
    }
    let mut name = vec![0u16; 32767];
    let mut request = Request {
        pid: pid as usize,
        len: 0,
        max: 65534,
        buf: name.as_mut_ptr(),
    };
    let mut n = 0;
    // SAFETY: the request points at a buffer of `max` bytes that outlives the call.
    let status = unsafe {
        NtQuerySystemInformation(
            88,
            (&raw mut request).cast(),
            size_of::<Request>() as u32,
            &mut n,
        )
    };
    let native = String::from_utf16_lossy(&name[..usize::from(request.len) / 2]);
    if status < 0 || native.is_empty() {
        return None;
    }
    // "\Device\HarddiskVolume3\Windows\..." names the volume the way the kernel does.
    // SAFETY: takes no arguments.
    let present = unsafe { GetLogicalDrives() };
    (0..26u8).filter(|i| present >> i & 1 == 1).find_map(|i| {
        let letter = format!("{}:", char::from(b'A' + i));
        let mut target = [0u16; 512];
        // SAFETY: NUL-terminated name and a buffer of the length given; the result is terminated.
        let device = unsafe {
            if QueryDosDeviceW(wide(&letter).as_ptr(), target.as_mut_ptr(), 512) == 0 {
                return None;
            }
            from_wide_ptr(target.as_ptr())
        };
        let rest = native.strip_prefix(&device)?;
        rest.starts_with('\\').then(|| format!("{letter}{rest}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(size: u16, form: u8, rated: u16, configured: u16) -> Vec<u8> {
        let mut r = vec![0u8; 0x22];
        (r[0], r[1]) = (17, 0x22);
        r[0x0c..0x0e].copy_from_slice(&size.to_le_bytes());
        r[0x0e] = form;
        r[0x15..0x17].copy_from_slice(&rated.to_le_bytes());
        r[0x20..0x22].copy_from_slice(&configured.to_le_bytes());
        r.extend(b"DIMM 1\0\0");
        r
    }

    #[test]
    fn counts_memory_slots() {
        let mut table = vec![1, 4, 0, 0, 0, 0];
        table.extend(slot(16384, 9, 3200, 3600));
        table.extend(slot(0, 2, 0, 0));
        assert_eq!(
            memory_modules(&table),
            Modules {
                slots: 2,
                used: 1,
                speed: 3600,
                form_factor: "DIMM"
            }
        );
    }

    #[test]
    fn nvme_disks_list_their_power() {
        let mut data = vec![0u8; 4096];
        assert_eq!(nvme_watts(&data), None, "nothing filled in");
        assert_eq!(nvme_watts(&[]), None);
        data[263] = 2;
        // 6.50 W, then 746.0 mW and 1.8 mW asleep.
        for (i, (value, flags)) in [(650u16, 0), (7460, 3), (18, 3)].into_iter().enumerate() {
            let at = 2048 + 32 * i;
            data[at..at + 2].copy_from_slice(&value.to_le_bytes());
            data[at + 3] = flags;
        }
        let [idle, most] = nvme_watts(&data).expect("listed");
        assert!((idle - 0.746).abs() < 0.001 && (most - 6.5).abs() < 0.001);
    }

    #[test]
    fn processor_meters_add_up() {
        let meter = |name: &str, milliwatts| (name.to_string(), milliwatts);
        let meters = [
            meter("RAPL_Package0_PKG", 30_000.0),
            meter("RAPL_Package0_PP0", 20_000.0),
            meter("RAPL_Package1_PKG", 12_500.0),
        ];
        assert_eq!(package_watts(&meters), Some(42.5));
        assert_eq!(package_watts(&meters[1..2]), None);
    }

    #[test]
    fn survives_a_broken_table() {
        assert_eq!(memory_modules(&[17, 200, 0]), Modules::default());
        assert_eq!(memory_modules(&[17, 0, 0, 0]), Modules::default());
    }
}
