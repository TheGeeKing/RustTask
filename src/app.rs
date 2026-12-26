//! What the window shows, independent of how it is drawn.
use crate::workers::*;
use snaptask::{gpu::GpuLoad, model::*, sys::*};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Processes,
    Performance,
    Startup,
    Details,
    Services,
}

impl Tab {
    pub const ALL: [Self; 5] = [
        Self::Processes,
        Self::Performance,
        Self::Startup,
        Self::Details,
        Self::Services,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
            Self::Startup => "Startup",
            Self::Details => "Details",
            Self::Services => "Services",
        }
    }

    pub fn has_processes(self) -> bool {
        matches!(self, Self::Processes | Self::Details)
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
            ColumnSpec {
                title,
                width,
                right: false,
                metric: Column::Name,
            }
        }
        const PROCESSES: &[ColumnSpec] = &[
            text("Name", 0),
            figure("CPU", 84, Column::Cpu),
            figure("Memory", 92, Column::Memory),
            figure("I/O", 98, Column::Io),
            figure("GPU", 84, Column::Gpu),
        ];
        const DETAILS: &[ColumnSpec] = &[
            text("Name", 0),
            figure("PID", 68, Column::Pid),
            figure("CPU", 68, Column::Cpu),
            figure("Memory", 88, Column::Memory),
            figure("I/O", 92, Column::Io),
            figure("GPU", 68, Column::Gpu),
            figure("Threads", 72, Column::Threads),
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
            text("Status", 90),
        ];
        match self {
            Self::Processes => PROCESSES,
            Self::Performance => &[],
            Self::Startup => STARTUP,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Graph {
    Cpu,
    Memory,
    Gpu,
}

impl Graph {
    pub const ALL: [Self; 3] = [Self::Cpu, Self::Memory, Self::Gpu];
}

/// One moment of the last minute, in percent.
pub struct Moment {
    pub at: Instant,
    pub cpu: f32,
    pub memory: f32,
    /// Unknown while the window is hidden: GPU sampling rests then.
    pub gpu: Option<f32>,
}

/// A row of the Startup or Services list.
pub struct TableRow {
    pub id: String,
    pub cells: Vec<String>,
    pub icon: isize,
}

/// What the two buttons offer for the current selection; `None` hides the button.
pub struct Buttons {
    pub primary: Option<(&'static str, bool)>,
    pub secondary: Option<(&'static str, bool)>,
}

pub struct App {
    pub tab: Tab,
    pub graph: Graph,
    pub forest: Forest,
    pub lines: Vec<Line>,
    pub table: Vec<TableRow>,
    pub cpu: f32,
    pub cpu_name: String,
    pub memory: (u64, u64),
    pub totals: Totals,
    pub gpu: Option<GpuLoad>,
    pub history: VecDeque<Moment>,
    pub extra: Extra,
    pub files: HashMap<Key, FileInfo>,
    pub services: Vec<Service>,
    pub startup: Vec<StartupItem>,
    pub expanded: HashSet<Key>,
    pub selected: Option<Key>,
    pub selected_id: Option<String>,
    /// Where the selection was, to step over headings in the right direction.
    pub last_line: usize,
    pub search: String,
    /// Sorted column and direction of each tab.
    sorts: [(usize, bool); 5],
    pub notice: String,
    pub hotkey: &'static str,
    pub visible: bool,
    pub workers: Workers,
}

impl App {
    pub fn new(workers: Workers, hotkey: &'static str, visible: bool) -> Self {
        Self {
            tab: Tab::Processes,
            graph: Graph::Cpu,
            forest: Forest::default(),
            lines: Vec::new(),
            table: Vec::new(),
            cpu: 0.0,
            cpu_name: cpu_name(),
            memory: memory(),
            totals: totals(),
            gpu: None,
            history: VecDeque::new(),
            extra: Extra::default(),
            files: HashMap::new(),
            services: Vec::new(),
            startup: Vec::new(),
            expanded: HashSet::new(),
            selected: None,
            selected_id: None,
            last_line: 0,
            search: String::new(),
            // Processes and Details open on the busiest first, the tables by name.
            sorts: [(1, true), (0, false), (0, false), (2, true), (0, false)],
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
            (column, !matches!(spec.metric, Column::Name | Column::Pid))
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
                    ];
                    TableRow {
                        id: s.name.clone(),
                        cells,
                        icon: 0,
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
                    primary: Some(("End task", n > 0)),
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
        self.forest = Forest::new(procs, &self.extra);
        let forest = &self.forest;
        self.files.retain(|k, _| forest.find(*k).is_some());
        self.extra.titles.retain(|k, _| forest.find(*k).is_some());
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
        let now = Instant::now();
        let gpu = self.gpu.as_ref().filter(|_| self.visible).map(|g| g.total);
        self.history.push_back(Moment {
            at: now,
            cpu: self.cpu,
            memory: self.memory_percent(),
            gpu,
        });
        // A little over a minute, so the line reaches the left edge.
        while self
            .history
            .front()
            .is_some_and(|m| now - m.at > Duration::from_secs(66))
        {
            self.history.pop_front();
        }
        self.load(snapshot.procs);
        self.workers
            .request_details(self.forest.procs.iter().map(|p| p.key).collect());
    }

    pub fn take_gpu(&mut self) {
        let load = lock(&self.workers.shared.gpu).take();
        if let Some(load) = load {
            self.extra.gpu.clone_from(&load.by_pid);
            self.gpu = Some(load);
            self.reload();
        }
    }

    pub fn take_details(&mut self) {
        let details = mem::take(&mut *lock(&self.workers.shared.details));
        for (key, file) in details {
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
                    .push(s.name.clone());
            }
            self.services = s;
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
            Column::Name | Column::Pid | Column::Threads => String::new(),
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
            Line::Process(r) => Some(cell(
                self.tab.columns().get(column)?.metric,
                &r.usage,
                self.proc(r).key.pid,
            )),
        }
    }

    pub fn status(&self) -> String {
        if !self.notice.is_empty() {
            return self.notice.clone();
        }
        let mut s = match self.tab {
            Tab::Startup => format!("{} startup programs", self.startup.len()),
            Tab::Services => format!("{} services", self.services.len()),
            _ => format!("{} processes", self.forest.procs.len()),
        };
        s += &format!(
            "      CPU {:.0}%      Memory {:.0}%",
            self.cpu,
            self.memory_percent()
        );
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
        (
            c.parse::<u64>().unwrap_or(0),
            c.to_lowercase(),
            r.id.clone(),
        )
    });
    if descending {
        rows.reverse();
    }
    // Stable, so the order above survives within each half.
    rows.sort_by_key(|r| r.cells[column].is_empty());
    rows
}
