//! What the Performance tab shows: one page for each part of the machine.
use crate::app::App;
use rusttask::{gpu::*, hardware::*, sys::Totals};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

/// A page of the Performance tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    Cpu,
    Memory,
    Disk(u32),
    Net(u64),
    /// By LUID.
    Gpu(String),
    Power,
}

/// One line on a graph.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Series {
    Cpu,
    Core(usize),
    Memory,
    DiskActive(u32),
    DiskRead(u32),
    DiskWrite(u32),
    Sent(u64),
    Received(u64),
    Gpu(String),
    Engine(String, String),
    Dedicated(String),
    Shared(String),
    Power,
}

/// The last minute of every series.
#[derive(Default)]
pub struct History(HashMap<Series, VecDeque<(Instant, f32)>>);

/// A little over a minute, so the line reaches the left edge.
const KEPT: Duration = Duration::from_secs(66);

impl History {
    pub fn push(&mut self, series: Series, at: Instant, value: f32) {
        let points = self.0.entry(series).or_default();
        points.push_back((at, value));
        while points.front().is_some_and(|p| at - p.0 > KEPT) {
            points.pop_front();
        }
    }

    pub fn push_reading(&mut self, r: &Reading) {
        let now = Instant::now();
        for (i, load) in r.cores.iter().enumerate() {
            self.push(Series::Core(i), now, *load);
        }
        for d in &r.disks {
            self.push(Series::DiskActive(d.number), now, d.active);
            self.push(Series::DiskRead(d.number), now, d.read as f32);
            self.push(Series::DiskWrite(d.number), now, d.written as f32);
        }
        for n in &r.nets {
            self.push(Series::Sent(n.luid), now, n.sent as f32);
            self.push(Series::Received(n.luid), now, n.received as f32);
        }
        // Unplugged devices leave their lines behind.
        self.0
            .retain(|_, points| points.back().is_some_and(|p| now - p.0 < KEPT));
    }

    pub fn push_gpu(&mut self, load: &GpuLoad) {
        let now = Instant::now();
        for (luid, a) in &load.adapters {
            self.push(Series::Gpu(luid.clone()), now, a.busiest());
            self.push(
                Series::Dedicated(luid.clone()),
                now,
                a.dedicated_used as f32,
            );
            self.push(Series::Shared(luid.clone()), now, a.shared_used as f32);
            for (engine, percent) in &a.engines {
                self.push(Series::Engine(luid.clone(), engine.clone()), now, *percent);
            }
        }
    }

    /// Seconds before the newest point, and value. The line only moves when there is news.
    pub fn points(&self, series: &Series) -> impl Iterator<Item = (f32, f32)> {
        let points = self.0.get(series);
        let newest = points.and_then(|p| p.back()).map(|p| p.0);
        points
            .into_iter()
            .flatten()
            .filter_map(move |(at, value)| Some(((newest? - *at).as_secs_f32(), *value)))
    }

    fn highest(&self, series: &[Series]) -> f32 {
        let values = series.iter().flat_map(|s| self.points(s));
        values.fold(0.0, |max, p| max.max(p.1))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

pub struct Chart {
    pub caption: String,
    /// What the top edge stands for, as text and as a value.
    pub top: String,
    pub max: f32,
    /// Lines after the first are dashed.
    pub lines: Vec<Series>,
}

impl Chart {
    fn percent(caption: &str, series: Series) -> Self {
        Self {
            caption: caption.into(),
            top: "100%".into(),
            max: 100.0,
            lines: vec![series],
        }
    }

    /// A graph whose scale follows what it shows.
    fn scaled(
        caption: &str,
        history: &History,
        lines: Vec<Series>,
        least: f32,
        unit: fn(f64) -> String,
    ) -> Self {
        let max = round_up(history.highest(&lines).max(least));
        Self {
            caption: caption.into(),
            top: unit(f64::from(max)),
            max,
            lines,
        }
    }
}

/// How a figure is drawn on the graph above it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    Solid,
    Dashed,
}

pub struct Stat {
    pub name: &'static str,
    pub value: String,
    pub mark: Mark,
}

pub struct Page {
    pub subject: Subject,
    /// Name, then one or two lines for the list on the left.
    pub name: String,
    pub brief: Vec<String>,
    pub title: String,
    pub subtitle: String,
    pub preview: Chart,
    /// Rows of graphs and the share of the height each row gets.
    pub charts: Vec<(f32, Vec<Chart>)>,
    /// Parts of a whole, drawn as a bar: name, bytes and strength of the color.
    pub composition: Vec<(&'static str, u64, f32)>,
    pub stats: Vec<Stat>,
    /// What does not change, as a list on the right.
    pub facts: Vec<(&'static str, String)>,
}

fn stat(name: &'static str, value: impl Into<String>) -> Stat {
    Stat {
        name,
        value: value.into(),
        mark: Mark::None,
    }
}

fn marked(name: &'static str, value: String, mark: Mark) -> Stat {
    Stat { name, value, mark }
}

pub fn pages(a: &App) -> Vec<Page> {
    let r = &a.reading;
    let mut out = vec![cpu(a), memory(a), power(a)];
    out.extend(r.disks.iter().map(|d| disk(a, d)));
    out.extend(r.nets.iter().map(|n| net(a, n)));
    out.extend(a.adapters.iter().enumerate().map(|(i, g)| gpu(a, i, g)));
    out
}

fn cpu(a: &App) -> Page {
    let (m, r) = (&a.machine, &a.reading);
    let Totals {
        threads,
        handles,
        uptime_secs: s,
        ..
    } = a.totals;
    let ghz = |mhz: f32| format!("{:.2} GHz", mhz / 1000.0);
    let speed = r.mhz.map(ghz);
    let mut brief = format!("{:.0}%", a.cpu);
    if let Some(speed) = &speed {
        brief += &format!("  {speed}");
    }
    let charts = if a.core_graphs && !r.cores.is_empty() {
        let n = r.cores.len();
        // Wide cells read best, so there are at least as many columns as rows.
        let columns = (1..=n).find(|c| c * c >= n).unwrap_or(n);
        let cores: Vec<usize> = (0..n).collect();
        cores
            .chunks(columns)
            .map(|row| {
                let row = row
                    .iter()
                    .map(|&i| Chart::percent(&format!("CPU {i}"), Series::Core(i)));
                (1.0, row.collect())
            })
            .collect()
    } else {
        vec![(1.0, vec![Chart::percent("% Utilization", Series::Cpu)])]
    };
    let mut stats = vec![stat("Utilization", format!("{:.0}%", a.cpu))];
    stats.extend(speed.map(|s| stat("Speed", s)));
    stats.extend([
        stat("Processes", a.forest.procs.len().to_string()),
        stat("Threads", threads.to_string()),
        stat("Handles", handles.to_string()),
        stat(
            "Up time",
            format!(
                "{}:{:02}:{:02}:{:02}",
                s / 86400,
                s / 3600 % 24,
                s / 60 % 60,
                s % 60
            ),
        ),
    ]);
    let power = a.power();
    stats.push(stat("Power", watts(power.cpu, power.cpu_measured)));
    let mut facts = Vec::new();
    if m.logical > 0 {
        let on = if m.virtualization {
            "Enabled"
        } else {
            "Disabled"
        };
        facts.extend([
            ("Base speed", ghz(m.base_mhz as f32)),
            ("Sockets", m.sockets.to_string()),
            ("Cores", m.cores.to_string()),
            ("Logical processors", m.logical.to_string()),
            ("Virtualization", on.into()),
        ]);
        let caches = ["L1 cache", "L2 cache", "L3 cache"].into_iter();
        facts.extend(
            caches
                .zip(m.caches)
                .filter(|(_, size)| *size > 0)
                .map(|(name, size)| (name, size_text(size))),
        );
    }
    Page {
        subject: Subject::Cpu,
        name: "CPU".into(),
        brief: vec![brief],
        title: "CPU".into(),
        subtitle: a.cpu_name.clone(),
        preview: Chart::percent("", Series::Cpu),
        charts,
        composition: Vec::new(),
        stats,
        facts,
    }
}

fn memory(a: &App) -> Page {
    let (used, total) = a.memory;
    let t = a.totals;
    let gb = |v: u64| format!("{:.1} GB", v as f64 / GB);
    let compressed = a
        .forest
        .procs
        .iter()
        .find(|p| p.name == "Memory Compression")
        .map(|p| p.memory);
    let lists = a.reading.lists;
    let composition = match lists {
        Some(l) => vec![
            ("In use", used.saturating_sub(l.modified), 0.45),
            ("Modified", l.modified, 0.7),
            ("Standby", l.standby, 0.18),
            ("Free", l.free, 0.0),
        ],
        None => vec![
            ("In use", used, 0.45),
            ("Available", total.saturating_sub(used), 0.0),
        ],
    };
    let m = &a.machine.modules;
    let mut facts = Vec::new();
    if m.speed > 0 {
        facts.push(("Speed", format!("{} MT/s", m.speed)));
    }
    if m.slots > 0 {
        facts.push(("Slots used", format!("{} of {}", m.used, m.slots)));
    }
    if !m.form_factor.is_empty() {
        facts.push(("Form factor", m.form_factor.into()));
    }
    let installed = a.machine.installed;
    if installed > total {
        facts.push(("Hardware reserved", size_text(installed - total)));
    }
    let size = if installed > 0 { installed } else { total };
    let in_use = match compressed {
        Some(c) => format!("{} ({})", gb(used), gb(c)),
        None => gb(used),
    };
    let cached = lists.map_or(t.cached, |l| l.modified + l.standby);
    let whole = Chart {
        caption: "Memory usage".into(),
        top: gb(total),
        max: 100.0,
        lines: vec![Series::Memory],
    };
    Page {
        subject: Subject::Memory,
        name: "Memory".into(),
        brief: vec![format!(
            "{:.1}/{:.1} GB ({:.0}%)",
            used as f64 / GB,
            total as f64 / GB,
            a.memory_percent()
        )],
        title: "Memory".into(),
        subtitle: gb(size),
        preview: Chart::percent("", Series::Memory),
        charts: vec![(1.0, vec![whole])],
        composition,
        stats: vec![
            stat(
                if compressed.is_some() {
                    "In use (Compressed)"
                } else {
                    "In use"
                },
                in_use,
            ),
            stat("Available", gb(total.saturating_sub(used))),
            stat(
                "Committed",
                format!(
                    "{:.1}/{:.1} GB",
                    t.committed as f64 / GB,
                    t.commit_limit as f64 / GB
                ),
            ),
            stat("Cached", gb(cached)),
            stat("Paged pool", size_text(t.paged_pool)),
            stat("Non-paged pool", size_text(t.nonpaged_pool)),
        ],
        facts,
    }
}

fn disk(a: &App, d: &Disk) -> Page {
    let n = d.number;
    let name = if d.letters.is_empty() {
        format!("Disk {n}")
    } else {
        format!("Disk {n} ({})", d.letters)
    };
    let kind = match (d.ssd, d.bus) {
        (_, "Virtual") => "Virtual".into(),
        (Some(true), "NVMe") => "SSD (NVMe)".into(),
        (Some(true), _) => "SSD".into(),
        (Some(false), _) => "HDD".into(),
        (None, "") => "Unknown".into(),
        (None, bus) => bus.to_string(),
    };
    let yes = if d.system { "Yes" } else { "No" };
    let rates = vec![Series::DiskRead(n), Series::DiskWrite(n)];
    Page {
        subject: Subject::Disk(n),
        name: name.clone(),
        brief: vec![kind.clone(), format!("{:.0}%", d.active)],
        title: name,
        subtitle: d.model.clone(),
        preview: Chart::percent("", Series::DiskActive(n)),
        charts: vec![
            (
                0.64,
                vec![Chart::percent("Active time", Series::DiskActive(n))],
            ),
            (
                0.36,
                vec![Chart::scaled(
                    "Disk transfer rate",
                    &a.history,
                    rates,
                    100_000.0,
                    byte_rate,
                )],
            ),
        ],
        composition: Vec::new(),
        stats: vec![
            stat("Active time", format!("{:.0}%", d.active)),
            stat("Average response time", format!("{:.1} ms", d.response_ms)),
            marked("Read speed", byte_rate(d.read), Mark::Solid),
            marked("Write speed", byte_rate(d.written), Mark::Dashed),
        ],
        facts: vec![
            ("Capacity", size_text(d.size)),
            ("System disk", yes.into()),
            ("Type", kind),
        ],
    }
}

fn net(a: &App, n: &Net) -> Page {
    let kind = if n.wifi { "Wi-Fi" } else { "Ethernet" };
    let lines = || vec![Series::Received(n.luid), Series::Sent(n.luid)];
    let chart = |caption| Chart::scaled(caption, &a.history, lines(), 100_000.0, bit_rate);
    let mut facts = vec![
        ("Adapter name", n.name.clone()),
        ("Connection type", kind.to_string()),
    ];
    if n.link > 0 {
        facts.push(("Link speed", bit_rate(n.link as f64)));
    }
    if !n.ipv4.is_empty() {
        facts.push(("IPv4 address", n.ipv4.clone()));
    }
    if !n.ipv6.is_empty() {
        facts.push(("IPv6 address", n.ipv6.clone()));
    }
    Page {
        subject: Subject::Net(n.luid),
        name: kind.into(),
        brief: vec![n.name.clone(), both_ways(n.sent, n.received)],
        title: kind.into(),
        subtitle: n.adapter.clone(),
        preview: chart(""),
        charts: vec![(1.0, vec![chart("Throughput")])],
        composition: Vec::new(),
        stats: vec![
            marked("Send", bit_rate(n.sent), Mark::Dashed),
            marked("Receive", bit_rate(n.received), Mark::Solid),
        ],
        facts,
    }
}

fn gpu(a: &App, i: usize, g: &Adapter) -> Page {
    let load = a.gpu.as_ref().and_then(|l| l.adapters.get(&g.luid));
    let busiest = load.map_or(0.0, AdapterLoad::busiest);
    let mut engines: Vec<(&String, f32)> = load
        .into_iter()
        .flat_map(|l| l.engines.iter().map(|(name, v)| (name, *v)))
        // Drivers leave some engines without a name.
        .filter(|(name, _)| !name.is_empty())
        .collect();
    // The engines people look for come first, whatever this card calls the others.
    const FIRST: [&str; 4] = ["3D", "Copy", "VideoEncode", "VideoDecode"];
    engines.sort_by_key(|(name, _)| {
        let rank = FIRST.iter().position(|f| f == name);
        (rank.unwrap_or(FIRST.len()), *name)
    });
    engines.truncate(4);
    let engine_charts: Vec<Vec<Chart>> = engines
        .chunks(2)
        .map(|row| {
            row.iter()
                .map(|(name, v)| {
                    let mut c = Chart::percent(
                        &engine_name(name),
                        Series::Engine(g.luid.clone(), (*name).clone()),
                    );
                    c.top = format!("{v:.0}%");
                    c
                })
                .collect()
        })
        .collect();
    let used = |f: fn(&AdapterLoad) -> u64| load.map_or(0, f);
    let of = |used: u64, all: u64| format!("{:.1}/{:.1} GB", used as f64 / GB, all as f64 / GB);
    let mut charts: Vec<(f32, Vec<Chart>)> =
        engine_charts.into_iter().map(|row| (0.32, row)).collect();
    if charts.is_empty() {
        let all = Chart::percent("% Utilization", Series::Gpu(g.luid.clone()));
        charts.push((0.64, vec![all]));
    }
    let mut stats = vec![stat("Utilization", format!("{busiest:.0}%"))];
    for (name, caption, series, now, all) in [
        (
            "Dedicated GPU memory",
            "Dedicated GPU memory usage",
            Series::Dedicated(g.luid.clone()),
            used(|l| l.dedicated_used),
            g.dedicated,
        ),
        (
            "Shared GPU memory",
            "Shared GPU memory usage",
            Series::Shared(g.luid.clone()),
            used(|l| l.shared_used),
            g.shared,
        ),
    ] {
        if all > 0 {
            stats.push(stat(name, of(now, all)));
            let chart = Chart {
                caption: caption.into(),
                top: format!("{:.1} GB", all as f64 / GB),
                max: all as f32,
                lines: vec![series],
            };
            charts.push((0.18, vec![chart]));
        }
    }
    let users = a.gpu.as_ref().map_or(0, |l| {
        let mine = l.by_pid.values().filter(|p| p.adapter == g.luid);
        mine.filter(|p| p.percent >= 0.05).count()
    });
    stats.push(stat("Processes using it", users.to_string()));
    let known = load.and_then(|l| l.watts);
    if let Some(w) = known.filter(|_| !a.reading.battery.in_use) {
        stats.push(stat("Power", watts(w, true)));
    }
    Page {
        subject: Subject::Gpu(g.luid.clone()),
        name: format!("GPU {i}"),
        brief: vec![g.name.clone(), format!("{busiest:.0}%")],
        title: format!("GPU {i}"),
        subtitle: g.name.clone(),
        preview: Chart::percent("", Series::Gpu(g.luid.clone())),
        charts,
        composition: Vec::new(),
        stats,
        facts: Vec::new(),
    }
}

fn power(a: &App) -> Page {
    let p = a.power();
    let total = watts(p.total, p.total_measured);
    let chart = |caption| {
        Chart::scaled(caption, &a.history, vec![Series::Power], 50.0, |w| {
            watts(w as f32, true)
        })
    };
    let mut stats = vec![
        stat("Whole PC", total.clone()),
        stat("CPU", watts(p.cpu, p.cpu_measured)),
    ];
    stats.extend(p.gpu.map(|w| stat("GPU", watts(w, true))));
    stats.extend(p.rest.map(|w| stat("Everything else", watts(w, false))));
    let source = |measured| if measured { "Measured" } else { "Estimated" };
    let mut facts = vec![
        ("Whole PC", source(p.total_measured).to_string()),
        ("CPU", source(p.cpu_measured).into()),
    ];
    facts.extend(gpu_source(a, p.total_measured).map(|s| ("GPU", s.into())));
    facts.push(("External screens", "Not included".into()));
    Page {
        subject: Subject::Power,
        name: "Power".into(),
        brief: vec![total],
        title: "Power".into(),
        subtitle: if p.total_measured {
            "Measured by the battery"
        } else {
            "Approximate"
        }
        .into(),
        preview: chart(""),
        charts: vec![(1.0, vec![chart("Power draw")])],
        composition: Vec::new(),
        stats,
        facts,
    }
}

/// How well the power of the graphics cards is known. `None` when there is nothing to say.
fn gpu_source(a: &App, total_measured: bool) -> Option<&'static str> {
    // Virtual adapters have no place on a bus.
    let real = || a.adapters.iter().filter(|g| g.bus.is_some());
    let load = |g: &Adapter| a.gpu.as_ref()?.adapters.get(&g.luid);
    let cards = || real().filter(|g| !load(g).is_some_and(|l| l.built_in));
    if total_measured || real().next().is_none() {
        return None;
    }
    if a.reading.battery.in_use {
        return Some("Not read on battery");
    }
    let known = cards().filter(|g| load(g).is_some_and(|l| l.watts.is_some()));
    Some(match (known.count(), cards().count()) {
        (_, 0) => "Part of the CPU",
        (0, _) => "Not reported",
        (known, all) if known < all => "Partly measured",
        _ => "Measured",
    })
}

/// `~` marks an estimate.
fn watts(v: f32, measured: bool) -> String {
    let about = if measured { "" } else { "~" };
    format!("{about}{v:.0} W")
}

/// `VideoDecode` as "Video Decode"; names that already have spaces stay.
fn engine_name(name: &str) -> String {
    let mut out = String::new();
    let mut before = ' ';
    for c in name.chars() {
        if c.is_uppercase() && before.is_lowercase() {
            out.push(' ');
        }
        out.push(c);
        before = c;
    }
    out
}

const GB: f64 = 1_073_741_824.0;

fn size_text(v: u64) -> String {
    let v = v as f64;
    match v {
        _ if v < 1_048_576.0 => format!("{:.0} KB", v / 1024.0),
        _ if v < GB => format!("{:.1} MB", v / 1_048_576.0),
        _ if v < 10.0 * GB => format!("{:.1} GB", v / GB),
        _ if v < 1024.0 * GB => format!("{:.0} GB", v / GB),
        _ => format!("{:.1} TB", v / GB / 1024.0),
    }
}

fn byte_rate(v: f64) -> String {
    match v {
        _ if v < 1e6 => format!("{:.0} KB/s", v / 1e3),
        _ if v < 1e9 => format!("{:.1} MB/s", v / 1e6),
        _ => format!("{:.1} GB/s", v / 1e9),
    }
}

fn bit_rate(v: f64) -> String {
    match v {
        _ if v < 1e6 => format!("{:.0} Kbps", v / 1e3),
        _ if v < 1e9 => format!("{:.1} Mbps", v / 1e6),
        _ => format!("{:.1} Gbps", v / 1e9),
    }
}

/// Both directions in one unit, as there is little room.
fn both_ways(sent: f64, received: f64) -> String {
    let (scale, unit) = match sent.max(received) {
        v if v < 1e6 => (1e3, "Kbps"),
        v if v < 1e9 => (1e6, "Mbps"),
        _ => (1e9, "Gbps"),
    };
    let short = |v: f64| {
        let v = v / scale;
        if scale > 1e3 && v < 100.0 {
            format!("{v:.1}")
        } else {
            format!("{v:.0}")
        }
    };
    format!("S: {} R: {} {unit}", short(sent), short(received))
}

/// The next 1, 2 or 5 followed by zeros.
fn round_up(v: f32) -> f32 {
    let base = 10f32.powf(v.max(1.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .map(|step| step * base)
        .into_iter()
        .find(|s| *s >= v)
        .unwrap_or(10.0 * base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_are_round() {
        assert_eq!(round_up(100_000.0), 100_000.0);
        assert_eq!(round_up(130_000.0), 200_000.0);
        assert_eq!(round_up(7.0e6), 10.0e6);
    }

    #[test]
    fn units_follow_the_size() {
        assert_eq!(size_text(32 << 10), "32 KB");
        assert_eq!(size_text(4 << 20), "4.0 MB");
        assert_eq!(size_text(16 << 30), "16 GB");
        assert_eq!(bit_rate(1e9), "1.0 Gbps");
        assert_eq!(byte_rate(250_000.0), "250 KB/s");
        assert_eq!(both_ways(3.7e6, 48.6e6), "S: 3.7 R: 48.6 Mbps");
        assert_eq!(both_ways(0.0, 8000.0), "S: 0 R: 8 Kbps");
        assert_eq!(engine_name("VideoDecode"), "Video Decode");
        assert_eq!(engine_name("3D"), "3D");
    }

    #[test]
    fn history_forgets_what_is_older_than_a_minute() {
        let mut h = History::default();
        let start = Instant::now();
        h.push(Series::Cpu, start, 1.0);
        h.push(Series::Cpu, start + Duration::from_secs(60), 2.0);
        h.push(Series::Cpu, start + Duration::from_secs(70), 3.0);
        let points: Vec<_> = h.points(&Series::Cpu).collect();
        assert_eq!(points, [(10.0, 2.0), (0.0, 3.0)]);
    }

    fn app() -> App {
        let mut a = App::new(crate::workers::Workers::idle(), "", true, 1);
        a.memory = (6 << 30, 15 << 30);
        a.machine.installed = 16 << 30;
        a
    }

    fn fact<'a>(p: &'a Page, name: &str) -> Option<&'a str> {
        p.facts.iter().find(|f| f.0 == name).map(|f| f.1.as_str())
    }

    fn figure<'a>(p: &'a Page, name: &str) -> &'a str {
        let found = p.stats.iter().find(|s| s.name == name);
        &found.unwrap_or_else(|| panic!("no {name}")).value
    }

    #[test]
    fn every_device_has_its_page() {
        let mut a = app();
        a.reading.disks = vec![
            Disk::default(),
            Disk {
                number: 1,
                ..Disk::default()
            },
        ];
        a.reading.nets = vec![Net {
            luid: 7,
            ..Net::default()
        }];
        a.adapters = vec![Adapter {
            luid: "0x0_0x1".into(),
            name: "Card".into(),
            dedicated: 0,
            shared: 0,
            bus: None,
        }];
        let subjects: Vec<_> = pages(&a).into_iter().map(|p| p.subject).collect();
        assert_eq!(
            subjects,
            [
                Subject::Cpu,
                Subject::Memory,
                Subject::Power,
                Subject::Disk(0),
                Subject::Disk(1),
                Subject::Net(7),
                Subject::Gpu("0x0_0x1".into()),
            ]
        );
    }

    #[test]
    fn only_estimates_are_marked_as_such() {
        let mut a = app();
        a.reading.cpu_watts = Some(41.6);
        let p = power(&a);
        assert_eq!(figure(&p, "CPU"), "42 W");
        assert!(figure(&p, "Whole PC").starts_with('~'));
        assert!(p.stats.iter().all(|s| s.name != "GPU"), "none says");
        assert_eq!(figure(&cpu(&a), "Power"), "42 W");
        a.reading.cpu_watts = None;
        assert!(figure(&cpu(&a), "Power").starts_with('~'));
    }

    #[test]
    fn says_which_cards_the_total_leaves_out() {
        let mut a = app();
        let card = |luid: &str, watts, built_in| {
            let adapter = Adapter {
                luid: luid.into(),
                name: String::new(),
                dedicated: 0,
                shared: 0,
                bus: Some(1),
            };
            let load = AdapterLoad {
                watts,
                built_in,
                ..AdapterLoad::default()
            };
            (adapter, load)
        };
        for (cards, source) in [
            (vec![], None),
            (vec![card("a", None, true)], Some("Part of the CPU")),
            (vec![card("a", None, false)], Some("Not reported")),
            (
                vec![card("a", Some(9.0), false), card("b", None, false)],
                Some("Partly measured"),
            ),
            (
                vec![card("a", Some(9.0), false), card("b", None, true)],
                Some("Measured"),
            ),
        ] {
            a.adapters = cards.iter().map(|c| c.0.clone()).collect();
            a.gpu = Some(GpuLoad {
                adapters: cards.into_iter().map(|c| (c.0.luid, c.1)).collect(),
                ..GpuLoad::default()
            });
            assert_eq!(fact(&power(&a), "GPU"), source);
        }
        assert_eq!(figure(&power(&a), "GPU"), "9 W");
        a.reading.battery.in_use = true;
        let p = power(&a);
        assert_eq!(fact(&p, "GPU"), Some("Not read on battery"));
        assert!(p.stats.iter().all(|s| s.name != "GPU"), "an old figure");
    }

    #[test]
    fn up_time_counts_days() {
        let mut a = app();
        a.totals.uptime_secs = 2 * 86400 + 3 * 3600 + 4 * 60 + 5;
        assert_eq!(figure(&cpu(&a), "Up time"), "2:03:04:05");
    }

    #[test]
    fn processors_share_a_grid_no_taller_than_wide() {
        let mut a = app();
        a.core_graphs = true;
        for (n, rows) in [
            (1, vec![1]),
            (6, vec![3, 3]),
            (12, vec![4, 4, 4]),
            (5, vec![3, 2]),
        ] {
            a.reading.cores = vec![0.0; n];
            let grid: Vec<_> = cpu(&a).charts.iter().map(|r| r.1.len()).collect();
            assert_eq!(grid, rows, "{n} processors");
        }
        a.core_graphs = false;
        assert_eq!(cpu(&a).charts.len(), 1);
    }

    #[test]
    fn memory_adds_up_to_what_windows_can_use() {
        let mut a = app();
        a.reading.lists = Some(MemoryLists {
            modified: 1 << 30,
            standby: 4 << 30,
            free: 5 << 30,
        });
        let p = memory(&a);
        assert_eq!(p.composition.iter().map(|c| c.1).sum::<u64>(), 15 << 30);
        assert_eq!(p.subtitle, "16.0 GB");
        assert_eq!(p.brief, ["6.0/15.0 GB (40%)"]);
        assert_eq!(fact(&p, "Hardware reserved"), Some("1.0 GB"));
        assert_eq!(figure(&p, "Available"), "9.0 GB");
        assert_eq!(figure(&p, "Cached"), "5.0 GB");
        assert_eq!(fact(&p, "Speed"), None, "unknown facts are left out");
    }
}
