//! Mock data for the README screenshots, so they don't show anyone's real PC.
//!
//! `RUSTTASK_MOCK=light` or `dark` turns it on, in debug builds only. See `scripts/screenshots.ps1`.
use crate::{app::App, perf::Series, workers::*};
use rusttask::{control::Session, gpu::*, hardware::*, startup::Entry, sys::*};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// Whether to show the mock data in the dark theme; `None` when it is off.
pub fn dark() -> Option<bool> {
    if !cfg!(debug_assertions) {
        return None;
    }
    match std::env::var("RUSTTASK_MOCK").ok()?.to_lowercase().as_str() {
        "dark" => Some(true),
        "light" => Some(false),
        _ => None,
    }
}

pub fn is_on() -> bool {
    dark().is_some()
}

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;
const LUID: &str = "0x00000000_0x00000001";
const NET: u64 = 1;
const TOTAL_MEMORY: u64 = 31 * GB + 700 * MB;

const ME: (u32, &str) = (1, "alex");
const OTHER: (u32, &str) = (2, "sam");
const SYSTEM: (u32, &str) = (0, "SYSTEM");

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Has a window.
    App,
    Hung,
    Suspended,
    Background,
}
use State::*;

struct Program {
    pid: u32,
    parent: u32,
    name: &'static str,
    title: &'static str,
    /// A file every Windows has, or nothing for the general icon.
    icon: &'static str,
    owner: (u32, &'static str),
    state: State,
    cpu: f32,
    /// In MB.
    memory: u64,
    /// In KB/s.
    io: u32,
    gpu: f32,
    threads: u32,
}

const EDGE: &str = "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const EXPLORER: &str = "C:\\Windows\\explorer.exe";
const CONSOLE: &str = "C:\\Windows\\System32\\cmd.exe";
const SHELL: &str = "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
const NOTEPAD: &str = "C:\\Windows\\System32\\notepad.exe";
const PAINT: &str = "C:\\Windows\\System32\\mspaint.exe";
const DEFENDER: &str = "C:\\Windows\\System32\\SecurityHealthSystray.exe";
/// This program.
const SELF: &str = "self";

/// Parents come before what they started.
#[rustfmt::skip]
const PROGRAMS: &[Program] = &[
    p(4, 0, "System", "System", "", SYSTEM, Background, 0.6, 1, 310, 0.0, 214),
    p(140, 4, "Registry", "Registry", "", SYSTEM, Background, 0.0, 74, 0, 0.0, 4),
    p(612, 4, "smss.exe", "Windows Session Manager", "", SYSTEM, Background, 0.0, 1, 0, 0.0, 2),
    p(884, 612, "csrss.exe", "Client Server Runtime Process", "", SYSTEM, Background, 0.1, 2, 0, 0.0, 14),
    p(972, 612, "wininit.exe", "Windows Start-Up Application", "", SYSTEM, Background, 0.0, 1, 0, 0.0, 2),
    p(1044, 972, "services.exe", "Services and Controller app", "", SYSTEM, Background, 0.1, 6, 0, 0.0, 9),
    p(1068, 972, "lsass.exe", "Local Security Authority Process", "", SYSTEM, Background, 0.1, 9, 2, 0.0, 11),
    p(1236, 1044, "svchost.exe", "", "", SYSTEM, Background, 0.1, 14, 0, 0.0, 18),
    p(1512, 1044, "svchost.exe", "", "", SYSTEM, Background, 0.2, 18, 24, 0.0, 12),
    p(1780, 1044, "svchost.exe", "", "", SYSTEM, Background, 0.0, 9, 0, 0.0, 7),
    p(1904, 1044, "svchost.exe", "", "", SYSTEM, Background, 0.0, 12, 0, 0.0, 9),
    p(2210, 1044, "svchost.exe", "", "", SYSTEM, Background, 0.3, 46, 180, 0.0, 22),
    p(2388, 1044, "spoolsv.exe", "Spooler SubSystem App", "", SYSTEM, Background, 0.0, 6, 0, 0.0, 10),
    p(2604, 4, "Memory Compression", "Memory Compression", "", SYSTEM, Background, 0.0, 212, 0, 0.0, 42),
    p(2950, 1044, "MsMpEng.exe", "Antimalware Service Executable", DEFENDER, SYSTEM, Background, 2.4, 186, 2_900, 0.0, 38),
    p(3120, 1044, "SearchIndexer.exe", "Windows Search Indexer", "", SYSTEM, Background, 0.4, 38, 420, 0.0, 17),
    p(3344, 612, "dwm.exe", "Desktop Window Manager", "", SYSTEM, Background, 0.8, 92, 0, 3.1, 19),
    p(4100, 1236, "explorer.exe", "Windows Explorer", EXPLORER, ME, App, 0.5, 118, 36, 0.4, 74),
    p(4212, 1236, "sihost.exe", "Shell Infrastructure Host", "", ME, Background, 0.0, 7, 0, 0.0, 12),
    p(4340, 4100, "SecurityHealthSystray.exe", "Windows Security notification icon", DEFENDER, ME, Background, 0.0, 2, 0, 0.0, 3),
    p(5016, 4100, "WindowsTerminal.exe", "Windows Terminal", CONSOLE, ME, App, 0.7, 84, 12, 1.2, 28),
    p(5108, 5016, "powershell.exe", "Windows PowerShell", SHELL, ME, Background, 0.1, 62, 0, 0.0, 15),
    p(5240, 5108, "cargo.exe", "cargo", "", ME, Background, 0.9, 48, 1_600, 0.0, 9),
    p(5302, 5240, "rustc.exe", "rustc", "", ME, Background, 14.2, 684, 9_800, 0.0, 21),
    p(5318, 5240, "rustc.exe", "rustc", "", ME, Background, 11.6, 512, 6_100, 0.0, 19),
    p(5326, 5240, "rustc.exe", "rustc", "", ME, Background, 6.1, 298, 3_400, 0.0, 17),
    p(6020, 4100, "msedge.exe", "Microsoft Edge", EDGE, ME, App, 1.4, 214, 140, 0.3, 46),
    p(6052, 6020, "msedge.exe", "Microsoft Edge", EDGE, ME, Background, 1.1, 176, 0, 11.8, 24),
    p(6088, 6020, "msedge.exe", "Microsoft Edge", EDGE, ME, Background, 2.8, 342, 60, 0.0, 22),
    p(6114, 6020, "msedge.exe", "Microsoft Edge", EDGE, ME, Background, 0.3, 128, 0, 0.0, 18),
    p(6150, 6020, "msedge.exe", "Microsoft Edge", EDGE, ME, Background, 0.1, 96, 0, 0.0, 18),
    p(6400, 4100, "Code.exe", "Code editor", "", ME, App, 0.8, 188, 30, 0.6, 39),
    p(6436, 6400, "Code.exe", "Code editor", "", ME, Background, 1.2, 264, 0, 1.9, 20),
    p(6470, 6400, "rust-analyzer.exe", "rust-analyzer", "", ME, Background, 3.6, 1_240, 850, 0.0, 34),
    p(7004, 4100, "mspaint.exe", "Paint", PAINT, ME, Hung, 0.0, 71, 0, 0.0, 14),
    p(7112, 4100, "notepad.exe", "Notepad", NOTEPAD, ME, App, 0.0, 12, 0, 0.0, 6),
    p(7300, 4100, "rusttask.exe", "RustTask", SELF, ME, App, 0.1, 9, 0, 0.1, 8),
    p(7420, 1236, "SearchApp.exe", "Search", "", ME, Suspended, 0.0, 88, 0, 0.0, 26),
    p(7488, 1236, "RuntimeBroker.exe", "Runtime Broker", "", ME, Background, 0.0, 11, 0, 0.0, 4),
    p(7560, 4100, "OneDrive.exe", "Microsoft OneDrive", "", ME, Background, 0.2, 64, 48, 0.0, 27),
    p(8100, 1236, "explorer.exe", "Windows Explorer", EXPLORER, OTHER, Background, 0.0, 74, 0, 0.0, 52),
    p(8144, 8100, "notepad.exe", "Notepad", NOTEPAD, OTHER, Background, 0.0, 10, 0, 0.0, 5),
    p(8210, 8100, "msedge.exe", "Microsoft Edge", EDGE, OTHER, Background, 0.2, 246, 8, 0.0, 31),
];

#[expect(clippy::too_many_arguments, reason = "keeps each program on one line")]
const fn p(
    pid: u32,
    parent: u32,
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    owner: (u32, &'static str),
    state: State,
    cpu: f32,
    memory: u64,
    io: u32,
    gpu: f32,
    threads: u32,
) -> Program {
    Program {
        pid,
        parent,
        name,
        title,
        icon,
        owner,
        state,
        cpu,
        memory,
        io,
        gpu,
        threads,
    }
}

/// Name, description, PID and group.
const SERVICES: &[(&str, &str, u32, &str)] = &[
    ("Appinfo", "Application Information", 2210, "netsvcs"),
    ("AudioSrv", "Windows Audio", 1904, "LocalServiceNetwork"),
    (
        "BFE",
        "Base Filtering Engine",
        1780,
        "LocalServiceNoNetwork",
    ),
    ("BITS", "Background Intelligent Transfer", 0, "netsvcs"),
    ("CryptSvc", "Cryptographic Services", 1512, "NetworkService"),
    (
        "DcomLaunch",
        "DCOM Server Process Launcher",
        1236,
        "DcomLaunch",
    ),
    ("Dhcp", "DHCP Client", 1904, "LocalServiceNetwork"),
    ("Dnscache", "DNS Client", 1512, "NetworkService"),
    ("EventLog", "Windows Event Log", 1904, "LocalServiceNetwork"),
    ("Fax", "Fax", 0, ""),
    ("LanmanWorkstation", "Workstation", 1512, "NetworkService"),
    (
        "mpssvc",
        "Windows Defender Firewall",
        1780,
        "LocalServiceNoNetwork",
    ),
    ("PlugPlay", "Plug and Play", 1236, "DcomLaunch"),
    ("Power", "Power", 1236, "DcomLaunch"),
    ("RemoteRegistry", "Remote Registry", 0, "localService"),
    ("Schedule", "Task Scheduler", 2210, "netsvcs"),
    ("Spooler", "Print Spooler", 2388, ""),
    ("Themes", "Themes", 2210, "netsvcs"),
    (
        "TrkWks",
        "Distributed Link Tracking Client",
        0,
        "LocalSystemNetwork",
    ),
    ("UserManager", "User Manager", 2210, "netsvcs"),
    ("W32Time", "Windows Time", 0, "LocalService"),
    (
        "WinDefend",
        "Microsoft Defender Antivirus Service",
        2950,
        "",
    ),
    (
        "Winmgmt",
        "Windows Management Instrumentation",
        2210,
        "netsvcs",
    ),
    ("WSearch", "Windows Search", 3120, ""),
    ("wuauserv", "Windows Update", 0, "netsvcs"),
];

/// Name, publisher, command, icon and whether it is enabled.
const STARTUP: &[(&str, &str, &str, &str, bool)] = &[
    (
        "Backup",
        "Example Software",
        "\"C:\\Program Files\\Backup\\backup.exe\" --quiet",
        "",
        true,
    ),
    (
        "Chat",
        "Example Software",
        "\"C:\\Program Files\\Chat\\chat.exe\" --minimized",
        "",
        false,
    ),
    (
        "Microsoft Edge",
        "Microsoft Corporation",
        "\"C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe\" --no-startup-window",
        EDGE,
        false,
    ),
    (
        "Music",
        "Example Audio",
        "\"C:\\Program Files\\Music\\music.exe\" --autostart",
        "",
        false,
    ),
    (
        "OneDrive",
        "Microsoft Corporation",
        "\"C:\\Program Files\\Microsoft OneDrive\\OneDrive.exe\" /background",
        "",
        true,
    ),
    (
        "RustTask",
        "",
        "\"C:\\Tools\\rusttask.exe\" --hidden",
        SELF,
        true,
    ),
    (
        "SecurityHealth",
        "Microsoft Corporation",
        "C:\\Windows\\System32\\SecurityHealthSystray.exe",
        DEFENDER,
        true,
    ),
];

fn key(index: usize) -> Key {
    Key {
        // No real process is this old, so nothing done here can reach one that has the same PID.
        created: index as i64 + 1,
        pid: PROGRAMS[index].pid,
    }
}

fn file(path: &str, title: &str, company: &str) -> FileInfo {
    let own = std::env::current_exe().unwrap_or_default();
    FileInfo {
        path: String::new(),
        icon: icon(if path == SELF {
            own.to_str().unwrap_or_default()
        } else {
            path
        }),
        title: title.into(),
        company: company.into(),
    }
}

fn snapshot() -> Snapshot {
    let pids = |wanted: &[State]| {
        let found = PROGRAMS.iter().filter(|p| wanted.contains(&p.state));
        found.map(|p| p.pid).collect()
    };
    Snapshot {
        procs: PROGRAMS
            .iter()
            .enumerate()
            .map(|(i, p)| Proc {
                key: key(i),
                parent: p.parent,
                name: p.name.into(),
                cpu: p.cpu,
                memory: p.memory * MB,
                io: f64::from(p.io) * 1024.0,
                threads: p.threads,
                handles: p.threads * 21,
                session: p.owner.0,
                suspended: p.state == Suspended,
            })
            .collect(),
        cpu: PROGRAMS.iter().map(|p| p.cpu).sum(),
        apps: pids(&[App, Hung]),
        hung: pids(&[Hung]),
    }
}

fn gpu_load() -> GpuLoad {
    let busy = PROGRAMS.iter().filter(|p| p.gpu > 0.0);
    let total = busy.clone().map(|p| p.gpu).sum();
    let engines = [
        ("3D", total),
        ("Copy", 2.0),
        ("VideoEncode", 0.0),
        ("VideoDecode", 9.0),
    ];
    let adapter = AdapterLoad {
        engines: engines.map(|(name, v)| (name.into(), v)).into(),
        dedicated_used: 2 * GB + 300 * MB,
        shared_used: 210 * MB,
        watts: Some(64.0),
        built_in: false,
    };
    GpuLoad {
        total,
        by_pid: busy
            .map(|p| {
                let load = ProcessLoad {
                    percent: p.gpu,
                    adapter: LUID.into(),
                    engine: "3D".into(),
                };
                (p.pid, load)
            })
            .collect(),
        adapters: HashMap::from([(LUID.into(), adapter)]),
        settling: false,
    }
}

fn machine() -> Machine {
    Machine {
        sockets: 1,
        cores: 8,
        logical: 16,
        caches: [512 << 10, 8 * MB, 32 * MB],
        base_mhz: 4500,
        virtualization: true,
        installed: 32 * GB,
        modules: Modules {
            slots: 4,
            used: 2,
            speed: 6000,
            form_factor: "DIMM",
        },
    }
}

fn reading(cpu: f32) -> Reading {
    Reading {
        cores: (0..16)
            .map(|i| (cpu + 30.0 * (i as f32 * 1.7).sin()).clamp(2.0, 100.0))
            .collect(),
        mhz: Some(5120.0),
        disks: vec![
            Disk {
                number: 0,
                letters: "C:".into(),
                model: "Example NVMe SSD 1TB".into(),
                ssd: Some(true),
                bus: "NVMe",
                size: 931 * GB,
                system: true,
                watts: Some([0.5, 7.5]),
                active: 18.0,
                read: 9.4e6,
                written: 17.2e6,
                response_ms: 0.3,
            },
            Disk {
                number: 1,
                letters: "D:".into(),
                model: "Example HDD 4TB".into(),
                ssd: Some(false),
                bus: "SATA",
                size: 3726 * GB,
                active: 2.0,
                read: 0.3e6,
                written: 0.1e6,
                response_ms: 6.8,
                ..Disk::default()
            },
        ],
        nets: vec![Net {
            luid: NET,
            name: "Ethernet".into(),
            adapter: "Example 2.5 Gigabit Ethernet".into(),
            link: 2_500_000_000,
            sent: 1.8e6,
            received: 46.0e6,
            ipv4: "192.0.2.10".into(),
            ipv6: "2001:db8::10".into(),
            ..Net::default()
        }],
        lists: Some(MemoryLists {
            modified: 260 * MB,
            standby: 11 * GB,
            free: 6 * GB,
        }),
        ..Reading::default()
    }
}

/// One point on a graph that ends at `last`: its value `back` seconds ago. Until the build started,
/// it hovered around `last * before`.
fn curve(last: f32, before: f32, swing: f32, seed: f32, back: u32) -> f32 {
    let wave = |t: f32| (t * 0.9 + seed).sin() + 0.6 * (t * 2.3 + seed * 2.0).sin();
    let t = back as f32;
    let risen = ((38.0 - t) / 6.0).clamp(0.0, 1.0);
    let level = before + (1.0 - before) * risen;
    (last * level * (1.0 + swing * (wave(t) - wave(0.0)))).max(0.0)
}

fn fill_history(a: &mut App) {
    a.history.clear();
    let now = Instant::now();
    let r = a.reading.clone();
    // Each series with its value now, its share before the build and how much it swings.
    let mut all = vec![
        (Series::Cpu, a.cpu, 0.2, 0.08),
        (Series::Memory, a.memory_percent(), 0.88, 0.002),
        (Series::Power, a.power().total, 0.6, 0.05),
        (Series::Sent(NET), r.nets[0].sent as f32, 0.5, 0.2),
        (Series::Received(NET), r.nets[0].received as f32, 0.3, 0.15),
    ];
    for (i, load) in r.cores.iter().enumerate() {
        all.push((Series::Core(i), *load, 0.2, 0.12));
    }
    for d in &r.disks {
        all.push((Series::DiskActive(d.number), d.active, 0.3, 0.25));
        all.push((Series::DiskRead(d.number), d.read as f32, 0.3, 0.25));
        all.push((Series::DiskWrite(d.number), d.written as f32, 0.1, 0.25));
    }
    for (luid, load) in a.gpu.iter().flat_map(|g| &g.adapters) {
        all.push((Series::Gpu(luid.clone()), load.busiest(), 0.8, 0.15));
        let memory = [
            (Series::Dedicated(luid.clone()), load.dedicated_used),
            (Series::Shared(luid.clone()), load.shared_used),
        ];
        all.extend(memory.map(|(s, used)| (s, used as f32, 0.95, 0.002)));
        for (engine, percent) in &load.engines {
            let series = Series::Engine(luid.clone(), engine.clone());
            all.push((series, *percent, 0.8, 0.15));
        }
    }
    let limit = |s: &Series| match s {
        Series::Cpu | Series::Core(_) | Series::DiskActive(_) => 100.0,
        _ => f32::MAX,
    };
    for back in (0..=62).rev() {
        // Shortly after Windows started, there is no such time yet.
        let Some(at) = now.checked_sub(Duration::from_secs(u64::from(back))) else {
            continue;
        };
        for (series, last, before, swing) in &all {
            // By name rather than by position, as maps have no order.
            let seed = format!("{series:?}").bytes().map(f32::from).sum::<f32>();
            let value = curve(*last, *before, *swing, seed, back).min(limit(series));
            a.history.push(series.clone(), at, value);
        }
    }
}

/// The app with mock data in every tab. No worker threads run, so the figures never change.
pub fn app(hotkey: &'static str, visible: bool) -> App {
    let workers = Workers::idle();
    let shared = &workers.shared;
    let snapshot = snapshot();
    let cpu = snapshot.cpu;
    *lock(&shared.gpu) = Some(gpu_load());
    *lock(&shared.adapters) = Some(vec![Adapter {
        luid: LUID.into(),
        name: "Example Graphics 12GB".into(),
        dedicated: 12 * GB,
        shared: TOTAL_MEMORY / 2,
        bus: Some(1),
    }]);
    *lock(&shared.machine) = Some(machine());
    *lock(&shared.hardware) = Some(reading(cpu));
    *lock(&shared.sessions) = Some(
        [(ME, true), (OTHER, false)]
            .map(|((id, user), connected)| Session {
                id,
                user: user.into(),
                connected,
            })
            .into(),
    );
    *lock(&shared.services) = Some(
        SERVICES
            .iter()
            .map(|&(name, display, pid, group)| Service {
                name: name.into(),
                display: display.into(),
                pid,
                // SERVICE_STOPPED and SERVICE_RUNNING.
                state: if pid == 0 { 1 } else { 4 },
                group: group.into(),
            })
            .collect(),
    );
    *lock(&shared.startup) = Some(
        STARTUP
            .iter()
            .map(|&(name, company, command, icon, enabled)| StartupItem {
                entry: Entry {
                    value: name.into(),
                    command: command.into(),
                    enabled,
                    machine: false,
                    switch: "Run",
                },
                file: file(icon, name, company),
            })
            .collect(),
    );
    *lock(&shared.details) = PROGRAMS
        .iter()
        .enumerate()
        .map(|(i, p)| Details {
            key: key(i),
            file: file(p.icon, p.title, ""),
            user: p.owner.1.into(),
        })
        .collect();

    // Normal speed, and not what this PC has saved.
    let mut a = App::new(workers, hotkey, visible, 1);
    a.by_type = true;
    a.core_graphs = false;
    a.take_snapshot(snapshot);
    a.take_hardware();
    a.take_gpu();
    a.take_details();
    a.cpu_name = "Example 8-Core Processor".into();
    let lists = a.reading.lists.unwrap_or_default();
    a.memory = (TOTAL_MEMORY - lists.standby - lists.free, TOTAL_MEMORY);
    a.totals = Totals {
        threads: PROGRAMS.iter().map(|p| p.threads).sum(),
        handles: a.forest.procs.iter().map(|p| p.handles).sum(),
        committed: 19 * GB,
        commit_limit: 36 * GB,
        cached: lists.standby + lists.modified,
        paged_pool: 612 * MB,
        nonpaged_pool: 438 * MB,
        uptime_secs: 3 * 86400 + 4 * 3600 + 25 * 60 + 16,
    };
    // Opens the groups down to the running build.
    let open = ["WindowsTerminal.exe", "powershell.exe", "cargo.exe"];
    let procs = a.forest.procs.iter();
    a.expanded = procs
        .filter(|p| open.contains(&p.name.as_str()))
        .map(|p| p.key)
        .collect();
    fill_history(&mut a);
    a.rebuild();
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::Tab, perf::pages};

    #[test]
    fn the_invented_pc_fills_every_tab_and_adds_up() {
        let mut a = app("", true);
        for tab in Tab::ALL {
            a.tab = tab;
            a.rebuild();
            assert!(a.line_count() > 0 || tab == Tab::Performance, "{tab:?}");
        }
        let names: Vec<_> = pages(&a).into_iter().map(|p| p.name).collect();
        assert_eq!(
            names,
            [
                "CPU",
                "Memory",
                "Power",
                "Disk 0 (C:)",
                "Disk 1 (D:)",
                "Ethernet",
                "GPU 0"
            ]
        );
        assert!(a.cpu < 100.0);
        let private: u64 = a.forest.procs.iter().map(|p| p.memory).sum();
        assert!(private < a.memory.0, "programs use more than is in use");
        for (_, _, pid, _) in SERVICES.iter().filter(|s| s.2 != 0) {
            assert!(PROGRAMS.iter().any(|p| p.pid == *pid), "no process {pid}");
        }
    }

    #[test]
    fn parents_come_before_their_children() {
        for (i, p) in PROGRAMS.iter().enumerate().filter(|(_, p)| p.parent != 0) {
            let parent = PROGRAMS[..i].iter().any(|q| q.pid == p.parent);
            assert!(parent, "{} {}", p.name, p.pid);
        }
    }

    #[test]
    fn graphs_end_at_the_figure_beside_them() {
        let a = app("", true);
        let last = a.history.points(&Series::Cpu).last().expect("points");
        assert!((last.1 - a.cpu).abs() < 0.01);
    }
}
