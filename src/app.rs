//! What the window shows, independent of how it is drawn.
use crate::{perf::*, workers::*};
use rusttask::{
    control::*,
    gpu::*,
    hardware::*,
    model::*,
    power::{Estimate, estimate},
    settings::Setting,
    sys::*,
};
use std::{
    collections::{HashMap, HashSet},
    mem,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Processes,
    Performance,
    Startup,
    Users,
    Details,
    Services,
}

impl Tab {
    pub const ALL: [Self; 6] = [
        Self::Processes,
        Self::Performance,
        Self::Startup,
        Self::Users,
        Self::Details,
        Self::Services,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
            Self::Startup => "Startup",
            Self::Users => "Users",
            Self::Details => "Details",
            Self::Services => "Services",
        }
    }

    pub fn has_processes(self) -> bool {
        matches!(self, Self::Processes | Self::Details)
    }

    /// Whether the header shows the whole machine's figures.
    pub fn has_totals(self) -> bool {
        matches!(self, Self::Processes | Self::Users)
    }

    pub fn columns(self) -> &'static [ColumnSpec] {
        const fn figure(title: &'static str, width: i32, metric: Column) -> ColumnSpec {
            ColumnSpec {
                title,
                width,
                right: true,
                metric,
            }
        }
        const fn text(title: &'static str, width: i32) -> ColumnSpec {
            about(title, width, Column::Name)
        }
        const fn about(title: &'static str, width: i32, metric: Column) -> ColumnSpec {
            ColumnSpec {
                title,
                width,
                right: false,
                metric,
            }
        }
        const PROCESSES: &[ColumnSpec] = &[
            text("Name", 0),
            about("Status", 104, Column::Status),
            figure("CPU", 72, Column::Cpu),
            figure("Memory", 88, Column::Memory),
            figure("I/O", 92, Column::Io),
            figure("GPU", 72, Column::Gpu),
            about("GPU engine", 118, Column::Engine),
        ];
        const USERS: &[ColumnSpec] = &[
            text("User", 0),
            text("Status", 110),
            figure("CPU", 84, Column::Cpu),
            figure("Memory", 92, Column::Memory),
            figure("I/O", 98, Column::Io),
            figure("GPU", 84, Column::Gpu),
        ];
        const DETAILS: &[ColumnSpec] = &[
            text("Name", 180),
            figure("PID", 60, Column::Pid),
            about("Status", 100, Column::Status),
            about("User name", 90, Column::User),
            figure("CPU", 58, Column::Cpu),
            figure("Memory", 78, Column::Memory),
            figure("I/O", 80, Column::Io),
            figure("GPU", 56, Column::Gpu),
            figure("Threads", 64, Column::Threads),
            about("Description", 0, Column::Description),
        ];
        const STARTUP: &[ColumnSpec] = &[
            text("Name", 220),
            text("Publisher", 190),
            text("Status", 80),
            text("Command", 0),
        ];
        const SERVICES: &[ColumnSpec] = &[
            text("Name", 220),
            figure("PID", 68, Column::Pid),
            text("Description", 0),
            text("Status", 80),
            text("Group", 190),
        ];
        match self {
            Self::Processes => PROCESSES,
            Self::Performance => &[],
            Self::Startup => STARTUP,
            Self::Users => USERS,
            Self::Details => DETAILS,
            Self::Services => SERVICES,
        }
    }
}

pub struct ColumnSpec {
    pub title: &'static str,
    /// At 96 DPI; the column with zero takes the space that is left.
    pub width: i32,
    pub right: bool,
    /// For process lists, what the column holds.
    pub metric: Column,
}

/// Update speeds, as Task Manager names them.
pub const SPEEDS: [(&str, Option<Duration>); 4] = [
    ("High", Some(Duration::from_millis(500))),
    ("Normal", Some(Duration::from_secs(1))),
    ("Low", Some(Duration::from_secs(4))),
    ("Paused", None),
];

/// A row of the Startup, Users or Services list.
pub struct TableRow {
    pub id: String,
    pub cells: Vec<String>,
    pub icon: isize,
    /// Drawn as tinted figures.
    pub usage: Option<Usage>,
}

/// What the two buttons offer for the current selection; `None` hides the button.
pub struct Buttons {
    pub primary: Option<(&'static str, bool)>,
    pub secondary: Option<(&'static str, bool)>,
}

/// A program on the way from the first one to a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Starter {
    /// Nothing if it was gone before it could be seen.
    key: Option<Key>,
    name: String,
}

pub struct App {
    pub tab: Tab,
    /// The page open on the Performance tab.
    pub page: Subject,
    /// How far the list of pages is scrolled, in pixels.
    pub page_scroll: i32,
    /// The processor page has a graph for each logical processor.
    pub core_graphs: bool,
    pub forest: Forest,
    pub lines: Vec<Line>,
    pub table: Vec<TableRow>,
    pub cpu: f32,
    pub cpu_name: String,
    pub memory: (u64, u64),
    pub totals: Totals,
    pub gpu: Option<GpuLoad>,
    gpu_at: Option<Instant>,
    /// When the window last came up.
    pub shown_at: Instant,
    pub history: History,
    pub machine: Machine,
    pub reading: Reading,
    pub adapters: Vec<Adapter>,
    pub sessions: Vec<Session>,
    /// Position in [`SPEEDS`].
    pub speed: usize,
    pub by_type: bool,
    pub extra: Extra,
    pub files: HashMap<Key, FileInfo>,
    pub services: Vec<Service>,
    pub startup: Vec<StartupItem>,
    /// What led to each process, the oldest first; kept for when those programs exit.
    routes: HashMap<Key, Vec<Starter>>,
    pub expanded: HashSet<Key>,
    pub selected: Option<Key>,
    pub selected_id: Option<String>,
    /// Where the selection was, to step over headings in the right direction.
    pub last_line: usize,
    pub search: String,
    /// Sorted column and direction of each tab.
    sorts: [(usize, bool); 6],
    pub notice: String,
    pub hotkey: &'static str,
    pub visible: bool,
    pub workers: Workers,
}

impl App {
    pub fn new(workers: Workers, hotkey: &'static str, visible: bool, speed: usize) -> Self {
        Self {
            tab: Tab::Processes,
            page: Subject::Cpu,
            page_scroll: 0,
            core_graphs: Setting::CoreGraphs.load() == Some(1),
            forest: Forest::default(),
            lines: Vec::new(),
            table: Vec::new(),
            cpu: 0.0,
            cpu_name: cpu_name(),
            memory: memory(),
            totals: totals(),
            gpu: None,
            gpu_at: None,
            shown_at: Instant::now(),
            history: History::default(),
            machine: Machine::default(),
            reading: Reading::default(),
            adapters: Vec::new(),
            sessions: Vec::new(),
            speed,
            by_type: Setting::GroupByType.load() != Some(0),
            extra: Extra::default(),
            files: HashMap::new(),
            services: Vec::new(),
            startup: Vec::new(),
            routes: HashMap::new(),
            expanded: HashSet::new(),
            selected: None,
            selected_id: None,
            last_line: 0,
            search: String::new(),
            // Processes and Details open on the busiest first, the tables by name.
            sorts: [
                (2, true),
                (0, false),
                (0, false),
                (0, false),
                (4, true),
                (0, false),
            ],
            notice: String::new(),
            hotkey,
            visible,
            workers,
        }
    }

    pub fn sort(&self) -> (usize, bool) {
        self.sorts[self.tab as usize]
    }

    /// Sorts by a column, or reverses it if it already is the sorted one.
    pub fn sort_by(&mut self, column: usize) {
        let Some(spec) = self.tab.columns().get(column) else {
            return;
        };
        let sort = &mut self.sorts[self.tab as usize];
        // Figures are most useful biggest first, names and PIDs from the start.
        *sort = if sort.0 == column {
            (column, !sort.1)
        } else {
            (column, spec.right && spec.metric != Column::Pid)
        };
        self.rebuild();
    }

    pub fn rebuild(&mut self) {
        let (column, descending) = self.sort();
        match self.tab {
            Tab::Performance => {}
            Tab::Processes | Tab::Details => {
                self.lines = self.forest.rows(&View {
                    grouped: self.tab == Tab::Processes,
                    by_type: self.by_type,
                    expanded: &self.expanded,
                    search: &self.search,
                    sort: self.tab.columns()[column].metric,
                    descending,
                });
            }
            Tab::Startup => {
                let rows = self.startup.iter().map(|i| {
                    let status = if i.entry.enabled {
                        "Enabled"
                    } else {
                        "Disabled"
                    };
                    let cells = vec![
                        i.entry.name().into(),
                        i.file.company.clone(),
                        status.into(),
                        i.entry.command.clone(),
                    ];
                    TableRow {
                        id: i.entry.id(),
                        cells,
                        icon: i.file.icon,
                        usage: None,
                    }
                });
                self.table = table(rows, &self.search, column, descending);
            }
            Tab::Users => {
                let rows = self.sessions.iter().map(|s| {
                    let (usage, n) = self.session_usage(s.id);
                    let status = if s.connected { "" } else { "Disconnected" };
                    let mut cells = vec![format!("{} ({n})", s.user), status.into()];
                    let figures = self.tab.columns().iter().skip(2);
                    cells.extend(figures.map(|c| cell(c.metric, &usage, 0)));
                    TableRow {
                        id: s.id.to_string(),
                        cells,
                        icon: 0,
                        usage: Some(usage),
                    }
                });
                self.table = table(rows, &self.search, column, descending);
            }
            Tab::Services => {
                let rows = self.services.iter().map(|s| {
                    let pid = if s.pid == 0 {
                        String::new()
                    } else {
                        s.pid.to_string()
                    };
                    let cells = vec![
                        s.name.clone(),
                        pid,
                        s.display.clone(),
                        s.state_name().into(),
                        s.group.clone(),
                    ];
                    TableRow {
                        id: s.name.clone(),
                        cells,
                        icon: 0,
                        usage: None,
                    }
                });
                self.table = table(rows, &self.search, column, descending);
            }
        }
        // Whatever is no longer on screen must not stay a target for the buttons.
        match self.selected_line() {
            Some(i) => self.last_line = i,
            None => (self.selected, self.selected_id) = (None, None),
        }
    }

    pub fn line_count(&self) -> usize {
        match self.tab {
            Tab::Performance => 0,
            t if t.has_processes() => self.lines.len(),
            _ => self.table.len(),
        }
    }

    pub fn row(&self, line: usize) -> Option<&Row> {
        if self.tab.has_processes() {
            self.lines.get(line)?.row()
        } else {
            None
        }
    }

    pub fn proc(&self, row: &Row) -> &Proc {
        &self.forest.procs[row.index]
    }

    pub fn selected_line(&self) -> Option<usize> {
        if self.tab.has_processes() {
            let key = self.selected?;
            self.lines
                .iter()
                .position(|l| l.row().is_some_and(|r| self.proc(r).key == key))
        } else {
            let id = self.selected_id.as_ref()?;
            self.table.iter().position(|r| r.id == *id)
        }
    }

    /// Selects a line; on a heading, the next line in the direction of travel.
    pub fn select(&mut self, line: Option<usize>) {
        (self.selected, self.selected_id) = (None, None);
        let Some(mut line) = line else { return };
        if self.tab.has_processes() {
            if matches!(self.lines.get(line), Some(Line::Heading { .. })) {
                line = if self.last_line <= line || line == 0 {
                    line + 1
                } else {
                    line - 1
                };
            }
            self.selected = self.row(line).map(|r| self.proc(r).key);
        } else {
            self.selected_id = self.table.get(line).map(|r| r.id.clone());
        }
        self.last_line = line;
    }

    pub fn selected_service(&self) -> Option<&Service> {
        let id = self
            .selected_id
            .as_ref()
            .filter(|_| self.tab == Tab::Services)?;
        self.services.iter().find(|s| s.name == *id)
    }

    pub fn selected_session(&self) -> Option<&Session> {
        let id = self
            .selected_id
            .as_ref()
            .filter(|_| self.tab == Tab::Users)?;
        self.sessions.iter().find(|s| s.id.to_string() == *id)
    }

    /// What all processes of a session use together, and how many they are.
    fn session_usage(&self, id: u32) -> (Usage, usize) {
        let mut all = Usage::default();
        let mut n = 0;
        for p in self
            .forest
            .procs
            .iter()
            .filter(|p| p.key.pid > 4 && p.session == id)
        {
            n += 1;
            let gpu = self.extra.gpu.get(&p.key.pid).map_or(0.0, |g| g.0);
            all.add(Usage {
                cpu: p.cpu,
                memory: p.memory,
                io: p.io,
                gpu,
                threads: p.threads,
            });
        }
        (all, n)
    }

    /// The selected process, on any tab that lists them.
    pub fn selected_proc(&self) -> Option<&Proc> {
        let key = self.selected.filter(|_| self.tab.has_processes())?;
        Some(&self.forest.procs[self.forest.find(key)?])
    }

    /// What led to the selected process, the oldest first: names, and keys of those still running.
    pub fn selected_route(&self) -> Vec<(String, Option<Key>)> {
        let route = self.selected_proc().and_then(|p| self.routes.get(&p.key));
        route
            .into_iter()
            .flatten()
            .map(|s| {
                let key = s.key.filter(|k| self.forest.find(*k).is_some());
                let name = match key {
                    Some(key) => format!("{} ({})", s.name, key.pid),
                    None => format!("{} (exited)", s.name),
                };
                (name, key)
            })
            .collect()
    }

    /// The Explorer behind the taskbar is selected; ending it makes little sense, restarting does.
    pub fn is_shell_selected(&self) -> bool {
        self.tab == Tab::Processes
            && self
                .selected_proc()
                .is_some_and(|p| shell_pid() == Some(p.key.pid))
    }

    pub fn selected_startup(&self) -> Option<&StartupItem> {
        let id = self
            .selected_id
            .as_ref()
            .filter(|_| self.tab == Tab::Startup)?;
        self.startup.iter().find(|s| s.entry.id() == *id)
    }

    /// The selected process followed by everything below it.
    pub fn selected_tree(&self) -> Vec<&Proc> {
        let root = self
            .selected
            .filter(|_| self.tab.has_processes())
            .and_then(|k| self.forest.find(k));
        root.map(|r| {
            self.forest
                .subtree(r)
                .into_iter()
                .map(|i| &self.forest.procs[i])
                .collect()
        })
        .unwrap_or_default()
    }

    /// The file behind the selection, if Windows tells us.
    pub fn selected_path(&self) -> Option<String> {
        let file = match self.tab {
            Tab::Startup => Some(&self.selected_startup()?.file),
            _ => self.files.get(&self.selected?),
        };
        file.map(|f| f.path.clone()).filter(|p| !p.is_empty())
    }

    pub fn buttons(&self) -> Buttons {
        match self.tab {
            Tab::Performance => Buttons {
                primary: None,
                secondary: None,
            },
            Tab::Processes | Tab::Details => {
                let n = self.selected_tree().len();
                Buttons {
                    primary: Some((
                        if self.is_shell_selected() {
                            "Restart"
                        } else {
                            "End task"
                        },
                        n > 0,
                    )),
                    secondary: Some(("End tree", n > 1)),
                }
            }
            Tab::Startup => {
                let item = self.selected_startup();
                let enabled = item.is_none_or(|i| i.entry.enabled);
                let text = if enabled { "Disable" } else { "Enable" };
                Buttons {
                    primary: Some((text, item.is_some())),
                    secondary: None,
                }
            }
            Tab::Users => Buttons {
                primary: Some(("Disconnect", self.selected_session().is_some())),
                secondary: None,
            },
            Tab::Services => {
                let state = self.selected_service().map(|s| s.pid != 0);
                Buttons {
                    primary: Some(("Stop", state == Some(true))),
                    secondary: Some(("Start", state == Some(false))),
                }
            }
        }
    }

    fn load(&mut self, procs: Vec<Proc>) {
        let before = mem::replace(&mut self.forest, Forest::new(procs, &self.extra));
        let forest = &self.forest;
        self.files.retain(|k, _| forest.find(*k).is_some());
        self.extra.titles.retain(|k, _| forest.find(*k).is_some());
        self.extra.users.retain(|k, _| forest.find(*k).is_some());
        // Parents come first, so their own routes are there already.
        for (i, p) in forest.procs.iter().enumerate() {
            if self.routes.contains_key(&p.key) {
                continue;
            }
            // It may have exited since the last snapshot, right after starting this one.
            let parent = forest.parent(i).or_else(|| {
                let mut older = before.procs.iter().rev().filter(|o| o.key < p.key);
                older.find(|o| o.key.pid == p.parent)
            });
            let route = if let Some(parent) = parent {
                let mut route = self.routes.get(&parent.key).cloned().unwrap_or_default();
                route.push(Starter {
                    key: Some(parent.key),
                    name: parent.name.clone(),
                });
                route
            } else if p.parent == 0 {
                Vec::new()
            } else {
                vec![Starter {
                    key: None,
                    name: "Unknown program".into(),
                }]
            };
            self.routes.insert(p.key, route);
        }
        // Only now: the route of a program that just exited may have been needed above.
        self.routes.retain(|k, _| forest.find(*k).is_some());
        self.expanded.retain(|k| forest.find(*k).is_some());
        self.rebuild();
    }

    fn reload(&mut self) {
        let procs = mem::take(&mut self.forest.procs);
        self.load(procs);
    }

    pub fn take_snapshot(&mut self, snapshot: Snapshot) {
        self.cpu = snapshot.cpu;
        self.memory = memory();
        self.totals = totals();
        self.extra.apps = snapshot.apps;
        self.extra.hung = snapshot.hung;
        let now = Instant::now();
        self.history.push(Series::Cpu, now, self.cpu);
        self.history
            .push(Series::Memory, now, self.memory_percent());
        self.load(snapshot.procs);
        self.workers
            .request_details(self.forest.procs.iter().map(|p| p.key).collect());
    }

    pub fn take_gpu(&mut self) {
        let load = lock(&self.workers.shared.gpu).take();
        if let Some(load) = load {
            if let Some(adapters) = lock(&self.workers.shared.adapters).take() {
                self.adapters = adapters;
            }
            self.extra.gpu = load
                .by_pid
                .iter()
                .map(|(pid, p)| {
                    let n = self.adapters.iter().position(|a| a.luid == p.adapter);
                    let engine = n.map_or(p.engine.clone(), |n| format!("GPU {n} - {}", p.engine));
                    // Next to nothing would show as 0%, so it needs no engine either.
                    let engine = if p.percent < 0.05 {
                        String::new()
                    } else {
                        engine
                    };
                    (*pid, (p.percent, engine))
                })
                .collect();
            self.history.push_gpu(&load);
            self.gpu = Some(load);
            self.gpu_at = Some(Instant::now());
            self.reload();
        }
    }

    pub fn take_hardware(&mut self) {
        let shared = &self.workers.shared;
        if let Some(m) = lock(&shared.machine).take() {
            self.machine = m;
        }
        let reading = lock(&shared.hardware).take();
        if let Some(r) = reading {
            self.history.push_reading(&r);
            self.reading = r;
            // Graphics cards are not read while the window is hidden, so the sum would be off until
            // they are again. PCs without GPU counters never have them.
            let ready = match &self.gpu {
                Some(g) => !g.settling && self.gpu_at.is_some_and(|t| t >= self.shown_at),
                None => self.shown_at.elapsed() > Duration::from_secs(5),
            };
            if self.visible && ready {
                let watts = self.power().total;
                self.history.push(Series::Power, Instant::now(), watts);
            }
        }
    }

    /// About what the whole PC draws.
    pub fn power(&self) -> Estimate {
        let cards = || self.gpu.iter().flat_map(|g| g.adapters.values());
        // Figures from before it was unplugged may still be around.
        let plugged_in = !self.reading.battery.in_use;
        let gpu = cards()
            .filter_map(|a| a.watts.filter(|_| plugged_in))
            .reduce(|a, b| a + b);
        let built_in = cards().filter(|a| a.built_in).flat_map(|a| &a.engines);
        // Engines such as Copy or Video Decode are small.
        let built_in = built_in
            .filter(|(name, _)| *name == "3D" || name.starts_with("Compute"))
            .fold(0.0, |most: f32, e| most.max(*e.1));
        estimate(
            &self.cpu_name,
            self.cpu,
            built_in,
            &self.reading,
            &self.machine,
            gpu,
        )
    }

    pub fn take_details(&mut self) {
        let details = mem::take(&mut *lock(&self.workers.shared.details));
        for Details { key, file, user } in details {
            self.extra.users.insert(key, user);
            self.extra.titles.insert(key, file.title.clone());
            self.files.insert(key, file);
        }
        let services = lock(&self.workers.shared.services).take();
        if let Some(s) = services {
            self.extra.services.clear();
            for s in s.iter().filter(|s| s.pid != 0) {
                self.extra
                    .services
                    .entry(s.pid)
                    .or_default()
                    .push((s.name.clone(), s.display.clone()));
            }
            self.services = s;
        }
        let sessions = lock(&self.workers.shared.sessions).take();
        if let Some(s) = sessions {
            self.sessions = s;
        }
        let startup = lock(&self.workers.shared.startup).take();
        if let Some(s) = startup {
            self.startup = s;
        }
        self.reload();
    }

    pub fn memory_percent(&self) -> f32 {
        self.memory.0 as f32 / self.memory.1.max(1) as f32 * 100.0
    }

    /// The large figure above a column: the whole machine's.
    pub fn summary(&self, column: Column) -> String {
        match column {
            Column::Cpu => format!("{:.0}%", self.cpu),
            Column::Memory => format!("{:.0}%", self.memory_percent()),
            Column::Gpu => self
                .gpu
                .as_ref()
                .map_or("…".into(), |g| format!("{:.0}%", g.total)),
            Column::Io => rate(self.forest.procs.iter().map(|p| p.io).sum()),
            _ => String::new(),
        }
    }

    pub fn label(&self, row: &Row) -> String {
        let name = &self.proc(row).name;
        match self.tab {
            Tab::Processes if row.below > 0 => {
                format!("{} ({})", self.forest.titles[row.index], row.below + 1)
            }
            Tab::Processes => self.forest.titles[row.index].clone(),
            _ => name.clone(),
        }
    }

    /// Plain text of a cell, for screen readers.
    pub fn text(&self, line: usize, column: usize) -> Option<String> {
        if !self.tab.has_processes() {
            return self.table.get(line)?.cells.get(column).cloned();
        }
        match self.lines.get(line)? {
            Line::Heading { title, count } => Some(if column == 0 {
                format!("{title} ({count})")
            } else {
                String::new()
            }),
            Line::Process(r) if column == 0 => Some(self.label(r)),
            Line::Process(r) => Some(self.cell(r, self.tab.columns().get(column)?.metric)),
        }
    }

    /// The text of any column but the name.
    pub fn cell(&self, row: &Row, metric: Column) -> String {
        match metric {
            Column::Status => match self.forest.status(row.index) {
                // Details names the normal state, the Processes tab leaves it blank.
                "" if self.tab == Tab::Details => "Running".into(),
                status => status.into(),
            },
            Column::User => self.forest.user(row.index).into(),
            Column::Engine => self.forest.engine(row).into(),
            Column::Description => {
                let title = &self.forest.titles[row.index];
                title.clone()
            }
            _ => cell(metric, &row.usage, self.proc(row).key.pid),
        }
    }

    pub fn pace(&self) -> Option<Duration> {
        SPEEDS[self.speed].1
    }

    /// Opens or closes every group.
    pub fn expand_all(&mut self, open: bool) {
        self.expanded = if open {
            self.forest.procs.iter().map(|p| p.key).collect()
        } else {
            HashSet::new()
        };
        self.rebuild();
    }

    pub fn status(&self) -> String {
        if !self.notice.is_empty() {
            return self.notice.clone();
        }
        let mut s = match self.tab {
            Tab::Startup => format!("{} startup programs", self.startup.len()),
            Tab::Users if self.sessions.len() == 1 => "1 user".into(),
            Tab::Users => format!("{} users", self.sessions.len()),
            Tab::Services => format!("{} services", self.services.len()),
            _ => format!("{} processes", self.forest.procs.len()),
        };
        s += &format!(
            "      CPU {:.0}%      Memory {:.0}%",
            self.cpu,
            self.memory_percent()
        );
        if self.pace().is_none() {
            s += "      Updates paused";
        }
        if !self.hotkey.is_empty() {
            s += &format!("      {} to show or hide", self.hotkey);
        }
        s
    }
}

/// Filters and sorts; numbers sort as numbers and empty cells go last.
fn table(
    rows: impl Iterator<Item = TableRow>,
    search: &str,
    column: usize,
    descending: bool,
) -> Vec<TableRow> {
    let needle = search.trim().to_lowercase();
    let mut rows: Vec<TableRow> = rows
        .filter(|r| r.cells.iter().any(|c| c.to_lowercase().contains(&needle)))
        .collect();
    rows.sort_by_cached_key(|r| {
        let c = &r.cells[column];
        (magnitude(c), c.to_lowercase(), r.id.clone())
    });
    if descending {
        rows.reverse();
    }
    // Stable, so the order above survives within each half.
    rows.sort_by_key(|r| r.cells[column].is_empty());
    rows
}

/// The size of a figure such as "12", "3.4%" or "1.5 GB", in thousandths; zero for other text.
fn magnitude(cell: &str) -> u64 {
    let digits = cell
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(cell.len());
    let (number, unit) = cell.split_at(digits);
    let scale = match unit.trim().trim_end_matches("/s") {
        "" | "%" | "MB" => 1.0,
        "GB" => 1024.0,
        _ => return 0,
    };
    number
        .parse::<f64>()
        .map_or(0, |n| (n * scale * 1000.0) as u64)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn figures_sort_by_size_and_names_do_not_count() {
        assert!(magnitude("1.5 GB") > magnitude("900.0 MB"));
        assert!(magnitude("1234") > magnitude("99"));
        assert!(magnitude("10.0%") > magnitude("9.9%"));
        assert_eq!(magnitude("7-Zip"), 0);
    }

    pub fn proc(pid: u32, parent: u32, name: &str, cpu: f32, session: u32) -> Proc {
        Proc {
            key: Key {
                created: i64::from(pid),
                pid,
            },
            parent,
            name: name.into(),
            cpu,
            memory: u64::from(pid) << 20,
            io: 0.0,
            threads: 1,
            handles: 1,
            session,
            suspended: false,
        }
    }

    /// The names of the processes, or "-" for a heading.
    fn names(a: &App) -> Vec<String> {
        a.lines
            .iter()
            .map(|l| l.row().map_or("-".into(), |r| a.proc(r).name.clone()))
            .collect()
    }

    pub fn snapshot() -> Snapshot {
        Snapshot {
            procs: vec![
                proc(10, 0, "editor.exe", 1.0, 1),
                proc(20, 10, "helper.exe", 30.0, 1),
                proc(30, 0, "Backup.exe", 5.0, 2),
            ],
            cpu: 36.0,
            apps: HashSet::from([10]),
            hung: HashSet::new(),
        }
    }

    pub fn app(tab: Tab) -> App {
        let mut a = App::new(Workers::idle(), "", true, 1);
        // Not whatever this PC has saved.
        a.by_type = true;
        a.tab = tab;
        a.take_snapshot(snapshot());
        a
    }

    fn service(name: &str, pid: u32) -> Service {
        Service {
            name: name.into(),
            display: format!("The {name} service"),
            pid,
            state: if pid == 0 { 1 } else { 4 },
            group: String::new(),
        }
    }

    #[test]
    fn a_column_sorts_figures_down_and_names_up_first() {
        let mut a = app(Tab::Details);
        assert_eq!(names(&a), ["helper.exe", "Backup.exe", "editor.exe"]);
        a.sort_by(4);
        assert_eq!(names(&a), ["editor.exe", "Backup.exe", "helper.exe"]);
        a.sort_by(0);
        assert_eq!(names(&a), ["Backup.exe", "editor.exe", "helper.exe"]);
        a.sort_by(5);
        assert_eq!(names(&a), ["Backup.exe", "helper.exe", "editor.exe"]);
        a.sort_by(1);
        assert_eq!(names(&a), ["editor.exe", "helper.exe", "Backup.exe"]);
        a.sort_by(99);
        assert_eq!(a.sort(), (1, false), "there is no such column");
        a.tab = Tab::Processes;
        assert_eq!(a.sort(), (2, true), "each tab keeps its own order");
    }

    #[test]
    fn the_selection_steps_over_headings_both_ways() {
        let mut a = app(Tab::Processes);
        assert_eq!(names(&a), ["-", "editor.exe", "-", "Backup.exe"]);
        a.select(Some(0));
        assert_eq!(a.selected_line(), Some(1));
        a.select(Some(2));
        assert_eq!(a.selected_line(), Some(3));
        a.select(Some(2));
        assert_eq!(a.selected_line(), Some(1));
        a.select(None);
        assert!(a.selected_proc().is_none());
    }

    #[test]
    fn the_selection_follows_a_process_until_it_ends() {
        let mut a = app(Tab::Details);
        a.select(Some(0));
        let mut next = snapshot();
        next.procs[1].cpu = 0.0;
        a.take_snapshot(next.clone());
        assert_eq!(a.selected_line(), Some(2), "it moved down the list");
        assert_eq!(a.selected_proc().expect("selected").name, "helper.exe");

        // Another program that got the same PID is not the one that was selected.
        next.procs[1].key.created += 1;
        a.take_snapshot(next);
        assert!(a.selected_proc().is_none());
        assert!(a.selected_tree().is_empty());
        assert_eq!(a.buttons().primary, Some(("End task", false)));
    }

    #[test]
    fn the_route_to_a_process_outlives_the_programs_on_it() {
        let mut a = app(Tab::Details);
        let mut next = snapshot();
        // editor > helper > java, and a program whose starter was never seen.
        next.procs.push(proc(40, 20, "java.exe", 90.0, 1));
        next.procs.push(proc(50, 7, "orphan.exe", 80.0, 1));
        a.take_snapshot(next.clone());
        let names = |a: &App| -> Vec<_> { a.selected_route().into_iter().map(|r| r.0).collect() };
        a.select(Some(0));
        assert_eq!(names(&a), ["editor.exe (10)", "helper.exe (20)"]);
        a.select(Some(1));
        assert_eq!(names(&a), ["Unknown program (exited)"]);
        a.select(Some(4));
        assert!(names(&a).is_empty(), "nothing started the first one");

        a.select(Some(0));
        next.procs.remove(1);
        // Twice, as every snapshot replaces the one before.
        a.take_snapshot(next.clone());
        // Its PID may go to another program.
        next.procs.push(proc(20, 0, "other.exe", 0.0, 1));
        next.procs.last_mut().expect("pushed").key.created = 60;
        a.take_snapshot(next);
        assert_eq!(names(&a), ["editor.exe (10)", "helper.exe (exited)"]);
        assert_eq!(a.selected_route()[1].1, None);
    }

    #[test]
    fn a_program_that_exits_right_after_starting_another_is_on_the_route() {
        let mut a = app(Tab::Details);
        let mut next = snapshot();
        next.procs.remove(1);
        next.procs.push(proc(40, 20, "java.exe", 90.0, 1));
        // Its PID already belongs to a program younger than the one it started.
        next.procs.push(proc(20, 0, "other.exe", 0.0, 1));
        next.procs.last_mut().expect("pushed").key.created = 60;
        a.take_snapshot(next.clone());
        a.select(Some(0));
        let route = [
            (
                "editor.exe (10)".to_string(),
                Some(proc(10, 0, "", 0.0, 1).key),
            ),
            ("helper.exe (exited)".to_string(), None),
        ];
        assert_eq!(a.selected_route(), route);
        a.take_snapshot(next.clone());
        assert_eq!(a.selected_route(), route, "remembered");

        // The PID of a program seen before, but younger than what it would have started.
        next.procs.retain(|p| p.key.pid != 20);
        next.procs.push(proc(50, 20, "orphan.exe", 95.0, 1));
        a.take_snapshot(next);
        a.select(Some(0));
        assert_eq!(
            a.selected_route(),
            [("Unknown program (exited)".into(), None)]
        );
    }

    #[test]
    fn end_tree_needs_more_than_one_process() {
        let mut a = app(Tab::Processes);
        a.select(Some(1));
        assert_eq!(a.selected_tree().len(), 2);
        assert_eq!(a.buttons().secondary, Some(("End tree", true)));
        a.select(Some(3));
        assert_eq!(a.buttons().primary, Some(("End task", true)));
        assert_eq!(a.buttons().secondary, Some(("End tree", false)));
    }

    #[test]
    fn services_offer_what_their_state_allows() {
        let mut a = app(Tab::Services);
        a.services = vec![service("Spooler", 0), service("Audio", 900)];
        a.rebuild();
        assert_eq!(a.buttons().primary, Some(("Stop", false)));
        a.select(Some(0));
        assert_eq!(a.selected_service().expect("selected").name, "Audio");
        assert_eq!(a.buttons().primary, Some(("Stop", true)));
        assert_eq!(a.buttons().secondary, Some(("Start", false)));
        a.select(Some(1));
        assert_eq!(a.buttons().primary, Some(("Stop", false)));
        assert_eq!(a.buttons().secondary, Some(("Start", true)));
        // The selection belongs to its tab.
        a.tab = Tab::Users;
        assert!(a.selected_service().is_none() && a.selected_session().is_none());
    }

    #[test]
    fn tables_search_every_cell_and_keep_empty_ones_last() {
        let mut a = app(Tab::Services);
        a.services = vec![
            service("Stopped", 0),
            service("Big", 1000),
            service("Small", 99),
        ];
        let ids = |a: &App| a.table.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        a.rebuild();
        a.sort_by(1);
        assert_eq!(ids(&a), ["Small", "Big", "Stopped"]);
        a.sort_by(1);
        assert_eq!(ids(&a), ["Big", "Small", "Stopped"]);
        a.search = " THE SMALL ".into();
        a.rebuild();
        assert_eq!(ids(&a), ["Small"]);
        a.search = "no such thing".into();
        a.rebuild();
        assert_eq!((a.line_count(), a.selected_line()), (0, None));
    }

    #[test]
    fn users_show_what_their_programs_use_together() {
        let mut a = app(Tab::Users);
        let session = |id, user: &str, connected| Session {
            id,
            user: user.into(),
            connected,
        };
        a.sessions = vec![session(1, "Ann", true), session(2, "Bob", false)];
        a.rebuild();
        let cells = &a.table[0].cells;
        assert_eq!(cells[..3], ["Ann (2)", "", "31.0%"]);
        assert_eq!(cells[3], "30.0 MB");
        assert_eq!(a.table[1].cells[..2], ["Bob (1)", "Disconnected"]);
        assert!(a.status().starts_with("2 users"));
        a.sessions.pop();
        assert!(a.status().starts_with("1 user "));
    }

    #[test]
    fn the_status_line_puts_a_notice_first() {
        let mut a = app(Tab::Processes);
        a.hotkey = "Ctrl+Shift+X";
        let status = a.status();
        assert!(status.starts_with("3 processes      CPU 36%"), "{status}");
        assert!(status.ends_with("Ctrl+Shift+X to show or hide"), "{status}");
        a.notice = "Done.".into();
        assert_eq!(a.status(), "Done.");
    }
}
