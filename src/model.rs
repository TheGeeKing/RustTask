//! Turns a flat process list into the rows on screen.
use crate::sys::{Key, Proc};
use std::collections::{HashMap, HashSet};

/// Programs that start others on the user's or the system's behalf. Nesting under them would put
/// nearly everything in one group, and "end tree" on them would take every open app along.
const LAUNCHERS: [&str; 10] = [
    "system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "explorer.exe",
    "userinit.exe",
    "microsoft.cmdpal.ui.exe",
    "powertoys.powerlauncher.exe",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Pid,
    Cpu,
    Memory,
    Io,
    Gpu,
    Threads,
}

impl Column {
    pub const ALL: [Self; 7] = [
        Self::Name,
        Self::Pid,
        Self::Cpu,
        Self::Memory,
        Self::Io,
        Self::Gpu,
        Self::Threads,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Pid => "PID",
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Io => "I/O",
            Self::Gpu => "GPU",
            Self::Threads => "Threads",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: f32,
    pub memory: u64,
    pub io: f64,
    pub gpu: f32,
    pub threads: u32,
}

impl Usage {
    fn add(&mut self, o: Self) {
        self.cpu = (self.cpu + o.cpu).min(100.0);
        self.memory += o.memory;
        self.io += o.io;
        self.gpu = (self.gpu + o.gpu).min(100.0);
        self.threads += o.threads;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    /// Position in the process list.
    pub index: usize,
    pub depth: usize,
    /// Processes below this one, at any depth; zero in the flat view.
    pub below: usize,
    pub expanded: bool,
    /// The whole group's usage while collapsed, the process's own otherwise.
    pub usage: Usage,
}

/// One line of the list.
#[derive(Clone, Copy, Debug)]
pub enum Line {
    Heading { title: &'static str, count: usize },
    Process(Row),
}

impl Line {
    pub fn row(&self) -> Option<&Row> {
        match self {
            Self::Heading { .. } => None,
            Self::Process(r) => Some(r),
        }
    }
}

/// What is known about processes beyond the snapshot; all of it may arrive later.
#[derive(Default)]
pub struct Extra {
    pub gpu: HashMap<u32, f32>,
    pub services: HashMap<u32, Vec<String>>,
    /// Descriptions from the program files, such as "Windows Explorer".
    pub titles: HashMap<Key, String>,
    /// PIDs with a window.
    pub apps: HashSet<u32>,
}

pub struct View<'a> {
    /// Trees under "Apps" and "Background processes", instead of one flat list.
    pub grouped: bool,
    pub expanded: &'a HashSet<Key>,
    pub search: &'a str,
    pub sort: Column,
    pub descending: bool,
}

/// Processes linked to the parent that started them.
#[derive(Default)]
pub struct Forest {
    pub procs: Vec<Proc>,
    /// The friendly name of each process.
    pub titles: Vec<String>,
    /// Lowercase title, name, PID and services: what the search looks through.
    haystacks: Vec<String>,
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
    own: Vec<Usage>,
    total: Vec<Usage>,
    below: Vec<usize>,
    /// The process or something below it has a window.
    app: Vec<bool>,
}

impl Forest {
    pub fn new(mut procs: Vec<Proc>, extra: &Extra) -> Self {
        // Parents are older than their children, so they come first and links cannot form a cycle.
        procs.sort_by_key(|p| p.key);
        let by_pid: HashMap<u32, usize> = procs
            .iter()
            .enumerate()
            .map(|(i, p)| (p.key.pid, i))
            .collect();
        let n = procs.len();
        let mut children = vec![Vec::new(); n];
        let mut roots = Vec::new();
        for (i, p) in procs.iter().enumerate() {
            // A "parent" younger than its child is a reused PID.
            match by_pid.get(&p.parent) {
                Some(&parent) if parent < i && !is_launcher(&procs[parent].name) => {
                    children[parent].push(i)
                }
                _ => roots.push(i),
            }
        }
        let own: Vec<Usage> = procs
            .iter()
            .map(|p| Usage {
                cpu: p.cpu,
                memory: p.memory,
                io: p.io,
                gpu: extra.gpu.get(&p.key.pid).copied().unwrap_or(0.0),
                threads: p.threads,
            })
            .collect();
        let mut total = own.clone();
        let mut below = vec![0; n];
        let mut app: Vec<bool> = procs
            .iter()
            .map(|p| extra.apps.contains(&p.key.pid))
            .collect();
        for i in (0..n).rev() {
            for &c in &children[i] {
                let t = total[c];
                total[i].add(t);
                below[i] += 1 + below[c];
                app[i] |= app[c];
            }
        }
        let services = |p: &Proc| extra.services.get(&p.key.pid).map(|s| s.join(", "));
        let titles: Vec<String> = procs
            .iter()
            .map(|p| match services(p) {
                Some(s) if p.name.eq_ignore_ascii_case("svchost.exe") => {
                    format!("Service Host: {s}")
                }
                _ => extra
                    .titles
                    .get(&p.key)
                    .filter(|t| !t.is_empty())
                    .unwrap_or(&p.name)
                    .clone(),
            })
            .collect();
        let haystacks = procs
            .iter()
            .zip(&titles)
            .map(|(p, t)| {
                format!(
                    "{t} {} {} {}",
                    p.name,
                    p.key.pid,
                    services(p).unwrap_or_default()
                )
                .to_lowercase()
            })
            .collect();
        Self {
            procs,
            titles,
            haystacks,
            children,
            roots,
            own,
            total,
            below,
            app,
        }
    }

    pub fn find(&self, key: Key) -> Option<usize> {
        self.procs.binary_search_by_key(&key, |p| p.key).ok()
    }

    /// The process and everything below it, parents before children.
    pub fn subtree(&self, root: usize) -> Vec<usize> {
        let mut out = vec![root];
        let mut i = 0;
        while let Some(&p) = out.get(i) {
            out.extend(&self.children[p]);
            i += 1;
        }
        out
    }

    /// Rows to show. A search keeps the parents of each match and opens them.
    pub fn rows(&self, view: &View) -> Vec<Line> {
        let needle = view.search.trim().to_lowercase();
        let searching = !needle.is_empty();
        let mut shown: Vec<bool> = self.haystacks.iter().map(|h| h.contains(&needle)).collect();
        let mut rows = Vec::with_capacity(self.procs.len());

        if !view.grouped {
            let mut all: Vec<usize> = (0..self.procs.len()).filter(|&i| shown[i]).collect();
            self.sort(&mut all, &self.own, view);
            rows.extend(all.into_iter().map(|index| {
                Line::Process(Row {
                    index,
                    depth: 0,
                    below: 0,
                    expanded: false,
                    usage: self.own[index],
                })
            }));
            return rows;
        }

        // Children come after parents, so one backward pass reaches every ancestor.
        let mut inner = vec![false; shown.len()];
        for i in (0..shown.len()).rev() {
            inner[i] = self.children[i].iter().any(|&c| shown[c]);
            shown[i] |= inner[i];
        }
        for (title, app) in [("Apps", true), ("Background processes", false)] {
            let roots: Vec<usize> = self
                .roots
                .iter()
                .copied()
                .filter(|&i| shown[i] && self.app[i] == app)
                .collect();
            if roots.is_empty() {
                continue;
            }
            rows.push(Line::Heading {
                title,
                count: roots.len(),
            });
            let mut stack = Vec::new();
            self.push_sorted(&mut stack, &roots, 0, &shown, view);
            while let Some((index, depth)) = stack.pop() {
                let below = self.below[index];
                let expanded = below > 0
                    && if searching {
                        inner[index]
                    } else {
                        view.expanded.contains(&self.procs[index].key)
                    };
                let usage = if expanded {
                    self.own[index]
                } else {
                    self.total[index]
                };
                rows.push(Line::Process(Row {
                    index,
                    depth,
                    below,
                    expanded,
                    usage,
                }));
                if expanded {
                    self.push_sorted(&mut stack, &self.children[index], depth + 1, &shown, view);
                }
            }
        }
        rows
    }

    fn push_sorted(
        &self,
        stack: &mut Vec<(usize, usize)>,
        items: &[usize],
        depth: usize,
        shown: &[bool],
        view: &View,
    ) {
        let mut items: Vec<usize> = items.iter().copied().filter(|&i| shown[i]).collect();
        self.sort(&mut items, &self.total, view);
        stack.extend(items.into_iter().rev().map(|i| (i, depth)));
    }

    fn sort(&self, items: &mut [usize], usage: &[Usage], view: &View) {
        items.sort_by(|&a, &b| {
            let (x, y) = (&usage[a], &usage[b]);
            let order = match view.sort {
                // The search text starts with the title; the flat view shows file names instead.
                Column::Name if view.grouped => self.haystacks[a].cmp(&self.haystacks[b]),
                Column::Name => self.procs[a]
                    .name
                    .to_lowercase()
                    .cmp(&self.procs[b].name.to_lowercase()),
                Column::Pid => self.procs[a].key.pid.cmp(&self.procs[b].key.pid),
                Column::Cpu => x.cpu.total_cmp(&y.cpu),
                Column::Memory => x.memory.cmp(&y.memory),
                Column::Io => x.io.total_cmp(&y.io),
                Column::Gpu => x.gpu.total_cmp(&y.gpu),
                Column::Threads => x.threads.cmp(&y.threads),
            };
            let order = if view.descending {
                order.reverse()
            } else {
                order
            };
            // Idle processes tie on most columns; memory keeps them in a useful, steady order.
            order.then_with(|| y.memory.cmp(&x.memory)).then(a.cmp(&b))
        });
    }
}

fn is_launcher(name: &str) -> bool {
    LAUNCHERS.iter().any(|l| name.eq_ignore_ascii_case(l))
}

/// The text of a numeric cell.
pub fn cell(column: Column, usage: &Usage, pid: u32) -> String {
    let percent = |v: f32| {
        if v < 0.05 {
            "0%".into()
        } else {
            format!("{v:.1}%")
        }
    };
    match column {
        Column::Name => String::new(),
        Column::Pid => pid.to_string(),
        Column::Cpu => percent(usage.cpu),
        Column::Gpu => percent(usage.gpu),
        Column::Memory => bytes(usage.memory as f64),
        Column::Io => rate(usage.io),
        Column::Threads => usage.threads.to_string(),
    }
}

pub fn rate(v: f64) -> String {
    if v < 52_428.8 {
        "0 MB/s".into()
    } else {
        format!("{}/s", bytes(v))
    }
}

pub fn bytes(v: f64) -> String {
    if v < 1_073_741_824.0 {
        format!("{:.1} MB", v / 1_048_576.0)
    } else {
        format!("{:.1} GB", v / 1_073_741_824.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, created: i64, name: &str, cpu: f32, memory: u64) -> Proc {
        Proc {
            key: Key { created, pid },
            parent,
            name: name.into(),
            cpu,
            memory,
            io: 0.0,
            threads: 1,
            handles: 1,
            session: 1,
            suspended: false,
        }
    }

    /// explorer(1) > termix(2) > node(3) > conhost(4); explorer > opera(5)
    fn sample() -> Forest {
        let procs = vec![
            proc(4, 3, 40, "conhost.exe", 0.0, 10),
            proc(5, 1, 50, "opera.exe", 5.0, 500),
            proc(1, 99, 10, "explorer.exe", 1.0, 50),
            proc(2, 1, 20, "Termix.exe", 1.0, 100),
            proc(3, 2, 30, "node.exe", 7.0, 200),
        ];
        let extra = Extra {
            gpu: HashMap::from([(3, 12.0)]),
            services: HashMap::from([(5, vec!["FakeSvc".to_string()])]),
            titles: HashMap::from([(
                Key {
                    created: 20,
                    pid: 2,
                },
                "Termix Terminal".to_string(),
            )]),
            // Only the child has a window; that makes its whole group an app.
            apps: HashSet::from([3]),
        };
        Forest::new(procs, &extra)
    }

    /// Zero stands for a heading.
    fn pids(f: &Forest, rows: &[Line]) -> Vec<u32> {
        rows.iter()
            .map(|l| l.row().map_or(0, |r| f.procs[r.index].key.pid))
            .collect()
    }

    fn view<'a>(expanded: &'a HashSet<Key>, search: &'a str) -> View<'a> {
        View {
            grouped: true,
            expanded,
            search,
            sort: Column::Cpu,
            descending: true,
        }
    }

    #[test]
    fn collapsed_groups_show_totals_and_explorer_does_not_swallow_apps() {
        let f = sample();
        let rows = f.rows(&view(&HashSet::new(), ""));
        assert_eq!(pids(&f, &rows), [0, 2, 0, 5, 1]);
        let rows: Vec<Row> = rows.iter().filter_map(|l| l.row().copied()).collect();
        assert_eq!(
            rows[0].usage,
            Usage {
                cpu: 8.0,
                memory: 310,
                io: 0.0,
                gpu: 12.0,
                threads: 3
            }
        );
        assert_eq!(rows[0].below, 2);
    }

    #[test]
    fn expanded_group_shows_its_own_usage_and_children() {
        let f = sample();
        let open = HashSet::from([Key {
            created: 20,
            pid: 2,
        }]);
        let rows = f.rows(&view(&open, ""));
        assert_eq!(pids(&f, &rows), [0, 2, 3, 0, 5, 1]);
        let rows: Vec<Row> = rows.iter().filter_map(|l| l.row().copied()).collect();
        assert_eq!(rows[0].usage.memory, 100);
        assert_eq!((rows[1].depth, rows[1].usage.memory), (1, 210));
    }

    #[test]
    fn search_opens_the_path_to_a_match() {
        let f = sample();
        assert_eq!(
            pids(&f, &f.rows(&view(&HashSet::new(), "CONHOST"))),
            [0, 2, 3, 4]
        );
        assert_eq!(pids(&f, &f.rows(&view(&HashSet::new(), "fakesvc"))), [0, 5]);
        assert_eq!(
            pids(&f, &f.rows(&view(&HashSet::new(), "terminal"))),
            [0, 2]
        );
        assert!(f.rows(&view(&HashSet::new(), "nothing")).is_empty());
    }

    #[test]
    fn flat_view_sorts_every_process() {
        let f = sample();
        let none = HashSet::new();
        let v = View {
            grouped: false,
            sort: Column::Memory,
            ..view(&none, "")
        };
        assert_eq!(pids(&f, &f.rows(&v)), [5, 3, 2, 1, 4]);
        let v = View {
            descending: false,
            ..v
        };
        assert_eq!(pids(&f, &f.rows(&v)), [4, 1, 2, 3, 5]);
    }

    #[test]
    fn subtree_has_only_descendants() {
        let f = sample();
        let of = |pid| {
            let i = f
                .procs
                .iter()
                .position(|p| p.key.pid == pid)
                .expect("in sample");
            f.subtree(i)
                .iter()
                .map(|&i| f.procs[i].key.pid)
                .collect::<Vec<_>>()
        };
        assert_eq!(of(2), [2, 3, 4]);
        assert_eq!(of(1), [1]);
    }

    #[test]
    fn reused_parent_pid_does_not_adopt_older_processes() {
        let f = Forest::new(
            vec![
                proc(7, 8, 10, "old.exe", 0.0, 1),
                proc(8, 7, 20, "new.exe", 0.0, 1),
            ],
            &Extra::default(),
        );
        assert_eq!(
            f.subtree(
                f.find(Key {
                    created: 20,
                    pid: 8
                })
                .expect("present")
            )
            .len(),
            1
        );
    }

    #[test]
    fn formats_cells() {
        let u = Usage {
            cpu: 0.01,
            memory: 1_610_612_736,
            io: 2_097_152.0,
            gpu: 33.33,
            threads: 4,
        };
        assert_eq!(cell(Column::Cpu, &u, 1), "0%");
        assert_eq!(cell(Column::Memory, &u, 1), "1.5 GB");
        assert_eq!(cell(Column::Io, &u, 1), "2.0 MB/s");
        assert_eq!(cell(Column::Gpu, &u, 1), "33.3%");
    }
}
