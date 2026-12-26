//! Per-process GPU load from the Windows performance counters.
use crate::sys::from_wide_ptr;
use std::{collections::HashMap, ptr};
use windows_sys::Win32::System::Performance::*;

#[derive(Clone, Debug, Default)]
pub struct GpuLoad {
    /// Busiest engine across all adapters, in percent.
    pub total: f32,
    /// Busiest engine of each process, in percent.
    pub by_pid: HashMap<u32, f32>,
}

/// Folds (instance name, percent) pairs, named like `pid_12_luid_0x0_0x1_phys_0_eng_3_engtype_3D`.
pub fn summarize<'a>(items: impl Iterator<Item = (&'a str, f64)>) -> GpuLoad {
    let mut load = GpuLoad::default();
    let mut engines: HashMap<&str, f64> = HashMap::new();
    for (name, value) in items {
        let Some((pid, engine)) = name.strip_prefix("pid_").and_then(|r| r.split_once('_')) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        *engines.entry(engine).or_default() += value;
        if value > 0.0 {
            let slot = load.by_pid.entry(pid).or_default();
            *slot = slot.max(value.min(100.0) as f32);
        }
    }
    load.total = engines.values().fold(0.0, |a: f64, b| a.max(*b)).min(100.0) as f32;
    load
}

/// An open counter query. Opening takes a second or more, so do it off the UI thread.
pub struct GpuMonitor {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buf: Vec<u64>,
}

impl GpuMonitor {
    /// Returns `None` when this PC has no GPU counters.
    pub fn open() -> Option<Self> {
        let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage\0"
            .encode_utf16()
            .collect();
        let (mut query, mut counter) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: valid out pointers and a NUL-terminated path.
        unsafe {
            if PdhOpenQueryW(ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            // Built first so that an early return closes the query.
            let mut monitor = Self {
                query,
                counter,
                buf: Vec::new(),
            };
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                return None;
            }
            monitor.counter = counter;
            PdhCollectQueryData(query);
            Some(monitor)
        }
    }

    /// Load since the previous call.
    pub fn sample(&mut self) -> Option<GpuLoad> {
        // SAFETY: the buffer holds `size` bytes as PDH asked; item names point into it
        // and are copied before the buffer is reused.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut n) = ((self.buf.len() * 8) as u32, 0);
            loop {
                let data = if size == 0 {
                    ptr::null_mut()
                } else {
                    self.buf.as_mut_ptr().cast()
                };
                match PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut n,
                    data,
                ) {
                    0 => break,
                    PDH_MORE_DATA => {
                        size += 16 * 1024;
                        self.buf.resize(size as usize / 8 + 1, 0);
                    }
                    _ => return None,
                }
            }
            let items: Vec<(String, f64)> = std::slice::from_raw_parts(
                self.buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                n as usize,
            )
            .iter()
            .filter(|i| i.FmtValue.CStatus <= PDH_CSTATUS_NEW_DATA)
            .map(|i| (from_wide_ptr(i.szName), i.FmtValue.Anonymous.doubleValue))
            .collect();
            Some(summarize(items.iter().map(|(n, v)| (n.as_str(), *v))))
        }
    }
}

impl Drop for GpuMonitor {
    fn drop(&mut self) {
        // SAFETY: the query is open and owned.
        unsafe { PdhCloseQuery(self.query) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_load_is_its_busiest_engine_and_total_sums_processes() {
        let load = summarize(
            [
                ("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 30.0),
                ("pid_10_luid_0x0_0x1_phys_0_eng_1_engtype_Copy", 5.0),
                ("pid_20_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 25.0),
                ("garbage", 99.0),
            ]
            .into_iter(),
        );
        assert_eq!(load.by_pid[&10], 30.0);
        assert_eq!(load.by_pid[&20], 25.0);
        assert_eq!(load.total, 55.0);
    }
}
