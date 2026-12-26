//! Drawing of the tabs, the list and the Performance page.
use crate::{
    app::*,
    theme::{self, Theme},
};
use snaptask::{model::*, sys::Totals};
use std::ptr;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, WindowsAndMessaging::*},
};

pub const SIDEBAR: i32 = 210;
pub const SIDEBAR_ITEM: i32 = 66;

pub fn tab(t: &Theme, d: &DRAWITEMSTRUCT, tab: Tab, active: bool) {
    let r = d.rcItem;
    t.fill(d.hDC, &r, if active { t.background } else { t.header });
    let line = |r: RECT| t.fill(d.hDC, &r, t.line);
    line(RECT {
        bottom: r.top + 1,
        ..r
    });
    line(RECT {
        left: r.right - 1,
        ..r
    });
    if tab == Tab::Processes {
        line(RECT {
            right: r.left + 1,
            ..r
        });
    }
    if !active {
        line(RECT {
            top: r.bottom - 1,
            ..r
        });
    }
    t.write(
        d.hDC,
        tab.title(),
        r,
        if active { t.text } else { t.dim },
        DT_CENTER,
    );
    if d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0 {
        let inner = RECT {
            left: r.left + 3,
            top: r.top + 3,
            right: r.right - 4,
            bottom: r.bottom - 3,
        };
        // SAFETY: the DC is live during WM_DRAWITEM.
        unsafe {
            SetTextColor(d.hDC, t.text);
            DrawFocusRect(d.hDC, &inner);
        }
    }
}

/// `cells` are the bounds of each column in this row, `right` the edge of the list.
pub fn row(t: &Theme, a: &App, dc: HDC, line: usize, cells: &[RECT], right: i32) {
    let Some(&first) = cells.first() else { return };
    let selected = a.selected_line() == Some(line);
    let base = if selected { t.selection } else { t.background };
    t.fill(
        dc,
        &RECT {
            left: 0,
            right,
            ..first
        },
        base,
    );
    let columns = a.tab.columns();

    if !a.tab.has_processes() {
        let Some(row) = a.table.get(line) else { return };
        for (i, ((spec, mut rect), text)) in columns
            .iter()
            .zip(cells.iter().copied())
            .zip(&row.cells)
            .enumerate()
        {
            if i == 0 && a.tab == Tab::Startup {
                rect.left += t.px(6);
                icon(t, dc, &mut rect, row.icon);
            }
            let dim = matches!(text.as_str(), "Disabled" | "Stopped")
                || (i > 0 && spec.title != "Status");
            t.write(
                dc,
                text,
                rect,
                if dim { t.dim } else { t.text },
                align(spec),
            );
        }
        return;
    }
    let r = match a.lines.get(line) {
        Some(Line::Process(r)) => r,
        Some(Line::Heading { title, count }) => {
            let rect = RECT {
                left: first.left + t.px(4),
                ..first
            };
            t.write_in(
                t.medium,
                dc,
                &format!("{title} ({count})"),
                rect,
                t.accent,
                DT_LEFT,
            );
            for (spec, rect) in columns.iter().zip(cells).skip(1) {
                if spec.metric != Column::Pid {
                    t.fill(
                        dc,
                        &RECT {
                            right: rect.right - 1,
                            ..*rect
                        },
                        t.tint(0.0),
                    );
                }
            }
            return;
        }
        None => return,
    };
    let p = a.proc(r);
    for (spec, &rect) in columns.iter().zip(cells).skip(1) {
        let load = match spec.metric {
            Column::Cpu => Some(r.usage.cpu / 40.0),
            Column::Gpu => Some(r.usage.gpu / 40.0),
            Column::Memory => Some(r.usage.memory as f32 / a.memory.1.max(1) as f32 * 7.0),
            Column::Io => Some(r.usage.io as f32 / 100e6),
            Column::Name | Column::Pid | Column::Threads => None,
        };
        // Like Task Manager, every figure is tinted, and busy ones stand out.
        if let Some(load) = load.filter(|l| a.tab == Tab::Processes || *l > 0.02) {
            let tint = t.tint(load);
            let color = if selected {
                theme::mix(tint, base, 0.55)
            } else {
                tint
            };
            t.fill(
                dc,
                &RECT {
                    right: rect.right - 1,
                    ..rect
                },
                color,
            );
        }
        let text = cell(spec.metric, &r.usage, p.key.pid);
        let quiet = text.starts_with("0%") || text.starts_with("0 ") || load.is_none();
        t.write(
            dc,
            &text,
            rect,
            if quiet { t.dim } else { t.text },
            DT_RIGHT,
        );
    }
    let mut rect = first;
    if a.tab == Tab::Processes {
        rect.left += t.px(8) + r.depth as i32 * t.px(18);
        if r.below > 0 {
            t.arrow(
                dc,
                rect.left + t.px(5),
                (rect.top + rect.bottom) / 2,
                r.expanded,
            );
        }
        rect.left += t.px(16);
    } else {
        rect.left += t.px(6);
    }
    icon(t, dc, &mut rect, a.files.get(&p.key).map_or(0, |f| f.icon));
    t.write(dc, &a.label(r), rect, t.text, DT_LEFT);
}

fn align(spec: &ColumnSpec) -> DRAW_TEXT_FORMAT {
    if spec.right { DT_RIGHT } else { DT_LEFT }
}

/// Draws the icon, if any, and moves the text start past it either way.
fn icon(t: &Theme, dc: HDC, rect: &mut RECT, icon: isize) {
    let size = t.px(16);
    if icon != 0 {
        let y = (rect.top + rect.bottom - size) / 2;
        // SAFETY: the icon is cached for the app's life and the DC is live.
        unsafe {
            DrawIconEx(
                dc,
                rect.left,
                y,
                icon as HICON,
                size,
                size,
                0,
                ptr::null_mut(),
                DI_NORMAL,
            )
        };
    }
    rect.left += size;
}

pub fn header(t: &Theme, a: &App, cd: &NMCUSTOMDRAW) {
    let (dc, r) = (cd.hdc, cd.rc);
    let Some(spec) = a.tab.columns().get(cd.dwItemSpec) else {
        return;
    };
    let (sorted, descending) = a.sort();
    let sorted = sorted == cd.dwItemSpec;
    t.fill(dc, &r, t.background);
    let mark = if !sorted {
        ""
    } else if descending {
        " ↓"
    } else {
        " ↑"
    };
    let title = format!("{}{mark}", spec.title);
    let color = if sorted { t.text } else { t.dim };
    if a.tab == Tab::Processes {
        let middle = r.bottom - t.px(20);
        t.write(dc, &title, RECT { top: middle, ..r }, color, align(spec));
        let summary = a.summary(spec.metric);
        // "0.4 MB/s" is too wide for the large font.
        let font = if spec.metric == Column::Io {
            t.medium
        } else {
            t.large
        };
        t.write_in(
            font,
            dc,
            &summary,
            RECT {
                top: r.top + t.px(3),
                bottom: middle,
                ..r
            },
            t.text,
            DT_RIGHT,
        );
    } else {
        t.write(dc, &title, r, color, align(spec));
    }
    t.fill(
        dc,
        &RECT {
            left: r.right - 1,
            ..r
        },
        t.line,
    );
    t.fill(
        dc,
        &RECT {
            top: r.bottom - 1,
            ..r
        },
        t.line,
    );
}

pub fn header_rest(t: &Theme, dc: HDC, r: &RECT) {
    t.fill(dc, r, t.background);
    t.fill(
        dc,
        &RECT {
            top: r.bottom - 1,
            ..*r
        },
        t.line,
    );
}

/// The whole Performance page, onto an off-screen DC.
pub fn performance(t: &Theme, a: &App, dc: HDC, area: RECT) {
    t.fill(dc, &area, t.background);
    let px = |v| t.px(v);
    for (i, g) in Graph::ALL.into_iter().enumerate() {
        let top = px(8) + i as i32 * px(SIDEBAR_ITEM);
        let item = RECT {
            left: px(6),
            top,
            right: px(SIDEBAR) - px(6),
            bottom: top + px(SIDEBAR_ITEM) - px(4),
        };
        if g == a.graph {
            t.fill(dc, &item, t.selection);
        }
        let small = RECT {
            left: item.left + px(8),
            top: top + px(9),
            right: item.left + px(72),
            bottom: item.bottom - px(9),
        };
        t.fill(dc, &small, t.background);
        graph(t, a, dc, g, small, false);
        let text = RECT {
            left: small.right + px(4),
            right: item.right,
            ..item
        };
        let (name, value) = match g {
            Graph::Cpu => ("CPU", format!("{:.0}%", a.cpu)),
            Graph::Memory => (
                "Memory",
                format!(
                    "{}/{} ({:.0}%)",
                    gb(a.memory.0),
                    gb(a.memory.1),
                    a.memory_percent()
                ),
            ),
            Graph::Gpu => ("GPU", a.summary(Column::Gpu)),
        };
        t.write_in(
            t.medium,
            dc,
            name,
            RECT {
                top: top + px(8),
                bottom: top + px(32),
                ..text
            },
            t.text,
            DT_LEFT,
        );
        t.write(
            dc,
            &value,
            RECT {
                top: top + px(32),
                bottom: top + px(52),
                ..text
            },
            t.text,
            DT_LEFT,
        );
    }
    t.fill(
        dc,
        &RECT {
            left: px(SIDEBAR),
            right: px(SIDEBAR) + 1,
            ..area
        },
        t.line,
    );

    let page = RECT {
        left: px(SIDEBAR) + px(14),
        top: px(10),
        right: area.right - px(16),
        bottom: area.bottom,
    };
    let (title, right, caption) = match a.graph {
        Graph::Cpu => ("CPU", a.cpu_name.clone(), "% Utilization"),
        Graph::Memory => ("Memory", format!("{} GB", gb(a.memory.1)), "Memory in use"),
        Graph::Gpu => (
            "GPU",
            "Busiest engine on any adapter".into(),
            "% Utilization",
        ),
    };
    let head = RECT {
        bottom: page.top + px(34),
        ..page
    };
    t.write_in(t.large, dc, title, head, t.text, DT_LEFT);
    t.write(
        dc,
        &right,
        RECT {
            left: page.left + px(110),
            ..head
        },
        t.text,
        DT_RIGHT,
    );
    let above = RECT {
        top: head.bottom,
        bottom: head.bottom + px(20),
        ..page
    };
    t.write(dc, caption, above, t.dim, DT_LEFT);
    let top_label = if a.graph == Graph::Memory {
        format!("{} GB", gb(a.memory.1))
    } else {
        "100%".into()
    };
    t.write(dc, &top_label, above, t.dim, DT_RIGHT);
    let stats_height = px(112);
    let frame = RECT {
        left: page.left + px(6),
        right: page.right - px(8),
        top: above.bottom,
        bottom: (page.bottom - stats_height - px(20)).max(above.bottom + px(40)),
    };
    graph(t, a, dc, a.graph, frame, true);
    let below = RECT {
        top: frame.bottom,
        bottom: frame.bottom + px(20),
        ..page
    };
    t.write(dc, "60 seconds", below, t.dim, DT_LEFT);
    t.write(dc, "0", below, t.dim, DT_RIGHT);

    let width = px(150);
    let per_row = ((page.right - page.left) / width).max(1);
    for (i, (name, value)) in stats(a).into_iter().enumerate() {
        let (x, y) = (i as i32 % per_row, i as i32 / per_row);
        let top = below.bottom + px(4) + y * px(48);
        let cell = RECT {
            left: page.left + x * width,
            right: page.left + (x + 1) * width,
            top,
            bottom: top + px(18),
        };
        t.write(dc, name, cell, t.dim, DT_LEFT);
        t.write_in(
            t.medium,
            dc,
            &value,
            RECT {
                top: cell.bottom,
                bottom: cell.bottom + px(24),
                ..cell
            },
            t.text,
            DT_LEFT,
        );
    }
}

fn gb(v: u64) -> String {
    format!("{:.1}", v as f64 / 1_073_741_824.0)
}

fn stats(a: &App) -> Vec<(&'static str, String)> {
    let Totals {
        threads,
        handles,
        committed,
        commit_limit,
        cached,
        uptime_secs: s,
        ..
    } = a.totals;
    match a.graph {
        Graph::Cpu => vec![
            ("Utilization", format!("{:.0}%", a.cpu)),
            ("Processes", a.forest.procs.len().to_string()),
            ("Threads", threads.to_string()),
            ("Handles", handles.to_string()),
            (
                "Up time",
                format!(
                    "{}:{:02}:{:02}:{:02}",
                    s / 86400,
                    s / 3600 % 24,
                    s / 60 % 60,
                    s % 60
                ),
            ),
        ],
        Graph::Memory => vec![
            ("In use", format!("{} GB", gb(a.memory.0))),
            (
                "Available",
                format!("{} GB", gb(a.memory.1.saturating_sub(a.memory.0))),
            ),
            (
                "Committed",
                format!("{}/{} GB", gb(committed), gb(commit_limit)),
            ),
            ("Cached", format!("{} GB", gb(cached))),
        ],
        Graph::Gpu => {
            let users = a
                .gpu
                .as_ref()
                .map_or(0, |g| g.by_pid.values().filter(|v| **v >= 0.05).count());
            vec![
                ("Utilization", a.summary(Column::Gpu)),
                ("Processes using it", users.to_string()),
            ]
        }
    }
}

/// The last minute as a filled line, newest at the right.
fn graph(t: &Theme, a: &App, dc: HDC, which: Graph, r: RECT, grid: bool) {
    let color = t.graph_color(which);
    let (w, h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    if grid {
        let faint = theme::mix(t.background, color, 0.22);
        for i in 1..10 {
            let y = r.top + (h * i as f32 / 10.0) as i32;
            t.fill(
                dc,
                &RECT {
                    top: y,
                    bottom: y + 1,
                    ..r
                },
                faint,
            );
        }
        for i in 1..20 {
            let x = r.left + (w * i as f32 / 20.0) as i32;
            t.fill(
                dc,
                &RECT {
                    left: x,
                    right: x + 1,
                    ..r
                },
                faint,
            );
        }
    }
    // Measured from the newest sample, so the line only moves when there is news.
    let newest = a.history.back().map(|m| m.at);
    let points: Vec<POINT> = a
        .history
        .iter()
        .filter_map(|m| {
            let value = match which {
                Graph::Cpu => m.cpu,
                Graph::Memory => m.memory,
                Graph::Gpu => m.gpu?,
            };
            let age = newest?.duration_since(m.at).as_secs_f32();
            Some(POINT {
                x: r.right - 1 - (age / 60.0 * w) as i32,
                y: r.bottom - 1 - (value.clamp(0.0, 100.0) / 100.0 * (h - 2.0)) as i32,
            })
        })
        .collect();
    // SAFETY: the DC is live; clipping and selected objects are restored, created ones freed.
    unsafe {
        let saved = SaveDC(dc);
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
        if let (Some(first), Some(last), true) = (points.first(), points.last(), points.len() > 1) {
            let mut area = points.clone();
            area.push(POINT {
                x: last.x,
                y: r.bottom,
            });
            area.push(POINT {
                x: first.x,
                y: r.bottom,
            });
            let brush = CreateSolidBrush(theme::mix(t.background, color, 0.2));
            let old = (
                SelectObject(dc, brush),
                SelectObject(dc, GetStockObject(NULL_PEN)),
            );
            Polygon(dc, area.as_ptr(), area.len() as i32);
            let pen = CreatePen(PS_SOLID, if grid { t.px(1).max(1) } else { 1 }, color);
            SelectObject(dc, pen);
            Polyline(dc, points.as_ptr(), points.len() as i32);
            SelectObject(dc, old.0);
            SelectObject(dc, old.1);
            DeleteObject(brush);
            DeleteObject(pen);
        }
        RestoreDC(dc, saved);
        SetDCBrushColor(dc, color);
        FrameRect(dc, &r, GetStockObject(DC_BRUSH));
    }
}
