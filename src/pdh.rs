//! A thin wrapper over Windows performance counters.
use crate::sys::{from_wide_ptr, wide};
use std::ptr;
use windows_sys::Win32::System::Performance::*;

/// Lets percentages go past 100; windows-sys does not carry it.
const PDH_FMT_NOCAP100: PDH_FMT = 0x8000;

#[derive(Clone, Copy, Debug)]
pub struct Counter(PDH_HCOUNTER);

/// An open counter query. Opening takes a second or more, so do it off the UI thread.
pub struct Query {
    handle: PDH_HQUERY,
    buf: Vec<u64>,
}

impl Query {
    pub fn open() -> Option<Self> {
        let mut handle = ptr::null_mut();
        // SAFETY: valid out pointer; the query is closed in Drop.
        (unsafe { PdhOpenQueryW(ptr::null(), 0, &mut handle) } == 0).then_some(Self {
            handle,
            buf: Vec::new(),
        })
    }

    /// Adds a counter by its English path. `None` when this PC does not have it.
    pub fn add(&mut self, path: &str) -> Option<Counter> {
        let mut counter = ptr::null_mut();
        // SAFETY: open query, NUL-terminated path, valid out pointer.
        let status =
            unsafe { PdhAddEnglishCounterW(self.handle, wide(path).as_ptr(), 0, &mut counter) };
        (status == 0).then_some(Counter(counter))
    }

    /// Reads every counter; rates cover the time since the previous call.
    pub fn collect(&mut self) -> bool {
        // SAFETY: open query.
        unsafe { PdhCollectQueryData(self.handle) == 0 }
    }

    /// The value of a counter without wildcards.
    pub fn value(&self, counter: Counter) -> Option<f64> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: the counter belongs to an open query; doubles were asked for.
        unsafe {
            let status = PdhGetFormattedCounterValue(
                counter.0,
                PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                ptr::null_mut(),
                &mut value,
            );
            (status == 0 && value.CStatus <= PDH_CSTATUS_NEW_DATA)
                .then_some(value.Anonymous.doubleValue)
        }
    }

    /// Instance names and values of a wildcard counter.
    pub fn instances(&mut self, counter: Counter) -> Option<Vec<(String, f64)>> {
        // SAFETY: the buffer holds `size` bytes as PDH asked; item names point into it
        // and are copied before the buffer is reused.
        unsafe {
            let (mut size, mut n) = ((self.buf.len() * 8) as u32, 0);
            loop {
                let data = if size == 0 {
                    ptr::null_mut()
                } else {
                    self.buf.as_mut_ptr().cast()
                };
                match PdhGetFormattedCounterArrayW(
                    counter.0,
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
            let items = std::slice::from_raw_parts(
                self.buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                n as usize,
            );
            Some(
                items
                    .iter()
                    .filter(|i| i.FmtValue.CStatus <= PDH_CSTATUS_NEW_DATA)
                    .map(|i| (from_wide_ptr(i.szName), i.FmtValue.Anonymous.doubleValue))
                    .collect(),
            )
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: the query is open and owned.
        unsafe { PdhCloseQuery(self.handle) };
    }
}
