//! Drawing of the tabs, the list and the Performance page.
use crate::{
    app::*,
    perf::{self, Chart, Mark, Page, Subject},
    theme::{self, Theme},
};
use snaptask::model::*;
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

/// A title of the menu bar.
pub fn menu_title(t: &Theme, d: &DRAWITEMSTRUCT, title: &str) {
    let lit = d.itemState & (ODS_SELECTED | ODS_HOTLIGHT) != 0
        || d.itemState & ODS_FOCUS != 0 && d.itemState & ODS_NOFOCUSRECT == 0;
    t.fill(d.hDC, &d.rcItem, if lit { t.selection } else { t.header });
    t.write(d.hDC, title, d.rcItem, t.text, DT_CENTER);
}

/// How busy a figure is, from 0 to 1. `None` for columns that are not tinted.
fn load(a: &App, metric: Column, usage: &Usage) -> Option<f32> {
    match metric {
        Column::Cpu => Some(usage.cpu / 40.0),
        Column::Gpu => Some(usage.gpu / 40.0),
        Column::Memory => Some(usage.memory as f32 / a.memory.1.max(1) as f32 * 7.0),
        Column::Io => Some(usage.io as f32 / 100e6),
        _ => None,
    }
}

/// A figure on its tinted background.
fn figure(
    t: &Theme,
    dc: HDC,
    text: &str,
    rect: RECT,
    load: Option<f32>,
    always: bool,
    selected: bool,
) {
    // Like Task Manager, every figure is tinted, and busy ones stand out.
    if let Some(load) = load.filter(|l| always || *l > 0.02) {
        let tint = t.tint(load);
        let color = if selected {
            theme::mix(tint, t.selection, 0.55)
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
    let quiet = text.starts_with("0%") || text.starts_with("0 ") || load.is_none();
    t.write(dc, text, rect, if quiet { t.dim } else { t.text }, DT_RIGHT);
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
            if spec.right
                && let Some(usage) = &row.usage
            {
                figure(
                    t,
                    dc,
                    text,
                    rect,
                    load(a, spec.metric, usage),
                    true,
                    selected,
                );
                continue;
            }
            let dim = matches!(text.as_str(), "Disabled" | "Stopped" | "Disconnected")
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
                if spec.right {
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
        let text = a.cell(r, spec.metric);
        if spec.right {
            let load = load(a, spec.metric, &r.usage);
            let always = a.tab == Tab::Processes;
            figure(t, dc, &text, rect, load, always, selected);
        } else {
            let color = if text == "Not responding" {
                t.alert
            } else {
                t.dim
            };
            t.write(dc, &text, rect, color, DT_LEFT);
        }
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
    if a.tab.has_totals() {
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

/// The tallest useful scroll position of the list of pages.
pub fn sidebar_overflow(t: &Theme, pages: usize, height: i32) -> i32 {
    (t.px(8) * 2 + pages as i32 * t.px(SIDEBAR_ITEM) - height).max(0)
}

/// The whole Performance page, onto an off-screen DC.
pub fn performance(t: &Theme, a: &App, dc: HDC, area: RECT) {
    t.fill(dc, &area, t.background);
    let px = |v| t.px(v);
    let pages = perf::pages(a);
    let scroll = a
        .page_scroll
        .clamp(0, sidebar_overflow(t, pages.len(), area.bottom));
    for (i, page) in pages.iter().enumerate() {
        let top = px(8) + i as i32 * px(SIDEBAR_ITEM) - scroll;
        let item = RECT {
            left: px(6),
            top,
            right: px(SIDEBAR) - px(6),
            bottom: top + px(SIDEBAR_ITEM) - px(4),
        };
        sidebar_item(t, a, dc, page, item);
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
    // An unplugged device takes its page along.
    let Some(page) = pages.iter().find(|p| p.subject == a.page).or(pages.first()) else {
        return;
    };
    let space = RECT {
        left: px(SIDEBAR) + px(14),
        top: px(10),
        right: area.right - px(16),
        bottom: area.bottom - px(6),
    };
    open_page(t, a, dc, page, space);
}

fn sidebar_item(t: &Theme, a: &App, dc: HDC, page: &Page, item: RECT) {
    let px = |v| t.px(v);
    if page.subject == a.page {
        t.fill(dc, &item, t.selection);
    }
    let small = RECT {
        left: item.left + px(8),
        top: item.top + px(9),
        right: item.left + px(72),
        bottom: item.bottom - px(9),
    };
    t.fill(dc, &small, t.background);
    graph(t, a, dc, &page.subject, &page.preview, small, false);
    let text = |top: i32, height: i32| RECT {
        left: small.right + px(4),
        right: item.right,
        top: item.top + px(top),
        bottom: item.top + px(top + height),
    };
    // Two or three lines, centered.
    let start = if page.brief.len() > 1 { 2 } else { 9 };
    t.write_in(t.medium, dc, &page.name, text(start, 23), t.text, DT_LEFT);
    for (i, line) in page.brief.iter().enumerate() {
        let rect = text(start + 22 + i as i32 * 17, 18);
        t.write(dc, line, rect, t.text, DT_LEFT);
    }
}

fn open_page(t: &Theme, a: &App, dc: HDC, page: &Page, space: RECT) {
    let px = |v| t.px(v);
    let width = space.right - space.left;
    let head = RECT {
        bottom: space.top + px(34),
        ..space
    };
    t.write_in(
        t.large,
        dc,
        &page.title,
        RECT {
            right: space.left + width / 2,
            ..head
        },
        t.text,
        DT_LEFT,
    );
    t.write(
        dc,
        &page.subtitle,
        RECT {
            left: space.left + width / 2,
            ..head
        },
        t.text,
        DT_RIGHT,
    );

    // Figures sit at the bottom and take what they need; the graphs get the rest.
    let facts_width = if page.facts.is_empty() {
        0
    } else {
        px(270).min(width * 9 / 20)
    };
    // Four figures look best as two pairs.
    let most = if page.stats.len() == 4 { 2 } else { 3 };
    let columns = ((width - facts_width) / px(138)).clamp(1, most);
    let stat_rows = (page.stats.len() as i32 + columns - 1) / columns;
    let below = (stat_rows * px(STAT)).max(page.facts.len() as i32 * px(FACT));
    let bar = if page.composition.is_empty() {
        0
    } else {
        px(62)
    };
    let charts = RECT {
        top: head.bottom,
        bottom: (space.bottom - below - px(28) - bar).max(head.bottom + px(60)),
        ..space
    };
    draw_charts(t, a, dc, page, charts);
    let axis = RECT {
        top: charts.bottom,
        bottom: charts.bottom + px(20),
        ..space
    };
    t.write(dc, "60 seconds", axis, t.dim, DT_LEFT);
    t.write(dc, "0", axis, t.dim, DT_RIGHT);
    if bar > 0 {
        let rect = RECT {
            top: axis.bottom,
            bottom: axis.bottom + bar,
            ..space
        };
        composition(t, dc, page, rect);
    }

    let top = axis.bottom + bar + px(6);
    let stat_width = (width - facts_width) / columns;
    for (i, s) in page.stats.iter().enumerate() {
        let (x, y) = (i as i32 % columns, i as i32 / columns);
        let cell = RECT {
            left: space.left + x * stat_width,
            right: space.left + (x + 1) * stat_width,
            top: top + y * px(STAT),
            bottom: top + y * px(STAT) + px(18),
        };
        if s.mark != Mark::None {
            let color = t.graph_color(&page.subject);
            let (from, to) = (cell.top + px(3), cell.bottom + px(20));
            let dash = if s.mark == Mark::Solid {
                to - from
            } else {
                px(4)
            };
            for y in (from..to).step_by(dash.max(1) as usize * 3 / 2) {
                let line = RECT {
                    left: cell.left + px(1),
                    right: cell.left + px(3),
                    top: y,
                    bottom: (y + dash).min(to),
                };
                t.fill(dc, &line, color);
            }
        }
        t.write(dc, s.name, cell, t.dim, DT_LEFT);
        t.write_in(
            t.medium,
            dc,
            &s.value,
            RECT {
                top: cell.bottom,
                bottom: cell.bottom + px(24),
                ..cell
            },
            t.text,
            DT_LEFT,
        );
    }
    for (i, (name, value)) in page.facts.iter().enumerate() {
        let row = RECT {
            left: space.right - facts_width,
            top: top + i as i32 * px(FACT),
            bottom: top + (i as i32 + 1) * px(FACT),
            ..space
        };
        let middle = row.left + px(122);
        t.write(
            dc,
            name,
            RECT {
                right: middle,
                ..row
            },
            t.dim,
            DT_LEFT,
        );
        t.write(
            dc,
            value,
            RECT {
                left: middle,
                ..row
            },
            t.text,
            DT_LEFT,
        );
    }
}

/// Heights of a large figure with its name, and of a line in the list of facts.
const STAT: i32 = 48;
const FACT: i32 = 19;

fn draw_charts(t: &Theme, a: &App, dc: HDC, page: &Page, space: RECT) {
    let px = |v| t.px(v);
    // Many small graphs would drown in grid lines.
    let grid = page.charts.iter().all(|row| row.1.len() <= 2);
    let whole: f32 = page.charts.iter().map(|row| row.0).sum();
    let height = (space.bottom - space.top) as f32;
    let mut top = space.top as f32;
    for (share, row) in &page.charts {
        let bottom = top + height * share / whole;
        let width = (space.right - space.left) / row.len().max(1) as i32;
        // The columns of a short last row stay in line with those above.
        let width = page.charts.first().map_or(width, |first| {
            if first.1.len() > row.len() && !grid {
                (space.right - space.left) / first.1.len() as i32
            } else {
                width
            }
        });
        for (i, chart) in row.iter().enumerate() {
            let caption = RECT {
                left: space.left + i as i32 * width,
                right: space.left + (i as i32 + 1) * width,
                top: top as i32,
                bottom: top as i32 + px(20),
            };
            t.write(dc, &chart.caption, caption, t.dim, DT_LEFT);
            if grid {
                t.write(dc, &chart.top, caption, t.dim, DT_RIGHT);
            }
            let frame = RECT {
                left: caption.left + px(6),
                right: caption.right - px(8),
                top: caption.bottom,
                bottom: (bottom as i32 - px(2)).max(caption.bottom + px(8)),
            };
            graph(t, a, dc, &page.subject, chart, frame, grid);
        }
        top = bottom;
    }
}

/// A bar split into the parts of a whole.
fn composition(t: &Theme, dc: HDC, page: &Page, space: RECT) {
    let px = |v| t.px(v);
    let color = t.graph_color(&page.subject);
    let caption = RECT {
        bottom: space.top + px(20),
        ..space
    };
    let legend: Vec<String> = page
        .composition
        .iter()
        .map(|(name, size, _)| format!("{name} {}", bytes(*size as f64)))
        .collect();
    let title = "Memory composition";
    t.write(dc, title, caption, t.dim, DT_LEFT);
    t.write(
        dc,
        &legend.join("   "),
        RECT {
            left: space.left + px(130),
            ..caption
        },
        t.dim,
        DT_RIGHT,
    );
    let bar = RECT {
        left: space.left + px(6),
        right: space.right - px(8),
        top: caption.bottom,
        bottom: space.bottom - px(8),
    };
    let whole: u64 = page.composition.iter().map(|p| p.1).sum();
    let width = f64::from(bar.right - bar.left);
    let mut done = 0;
    for (_, size, strength) in &page.composition {
        let at = |v: u64| bar.left + (v as f64 / whole.max(1) as f64 * width) as i32;
        let part = RECT {
            left: at(done),
            right: at(done + size),
            ..bar
        };
        t.fill(dc, &part, theme::mix(t.background, color, *strength));
        t.fill(
            dc,
            &RECT {
                left: part.right - 1,
                ..part
            },
            color,
        );
        done += size;
    }
    t.frame(dc, &bar, color);
}

/// The last minute as lines, the first one filled, newest at the right.
fn graph(t: &Theme, a: &App, dc: HDC, subject: &Subject, chart: &Chart, r: RECT, grid: bool) {
    let color = t.graph_color(subject);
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
    for (i, series) in chart.lines.iter().enumerate() {
        let points: Vec<POINT> = a
            .history
            .points(series)
            .map(|(age, value)| POINT {
                x: r.right - 1 - (age / 60.0 * w) as i32,
                y: r.bottom - 1 - ((value / chart.max.max(1.0)).clamp(0.0, 1.0) * (h - 2.0)) as i32,
            })
            .collect();
        line(t, dc, &points, r, color, i == 0);
    }
    t.frame(dc, &r, color);
}

fn line(t: &Theme, dc: HDC, points: &[POINT], r: RECT, color: COLORREF, filled: bool) {
    let (Some(first), Some(last), true) = (points.first(), points.last(), points.len() > 1) else {
        return;
    };
    // SAFETY: the DC is live; clipping and selected objects are restored, created ones freed.
    unsafe {
        let saved = SaveDC(dc);
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
        SetBkMode(dc, TRANSPARENT as i32);
        let brush = CreateSolidBrush(theme::mix(t.background, color, 0.2));
        let pen = CreatePen(if filled { PS_SOLID } else { PS_DOT }, 1, color);
        SelectObject(dc, brush);
        if filled {
            let mut area = points.to_vec();
            for x in [last.x, first.x] {
                area.push(POINT { x, y: r.bottom });
            }
            SelectObject(dc, GetStockObject(NULL_PEN));
            Polygon(dc, area.as_ptr(), area.len() as i32);
        }
        SelectObject(dc, pen);
        Polyline(dc, points.as_ptr(), points.len() as i32);
        RestoreDC(dc, saved);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}
