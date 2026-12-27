//! GPU load and memory, per process and per adapter.
use crate::{
    pdh::{Counter, Query},
    power::{Battery, GpuPower},
    sys::from_wide,
};
use std::{collections::HashMap, ffi::c_void, ptr};
use windows_sys::Wdk::Graphics::Direct3D::*;

/// What one process does on its busiest engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessLoad {
    pub percent: f32,
    /// The adapter's LUID, as counters spell it.
    pub adapter: String,
    /// The engine type, such as `3D`.
    pub engine: String,
}

#[derive(Clone, Debug, Default)]
pub struct AdapterLoad {
    /// Load of the busiest engine of each type, in percent.
    pub engines: HashMap<String, f32>,
    pub dedicated_used: u64,
    pub shared_used: u64,
    /// What the card draws, when its driver says.
    pub watts: Option<f32>,
    /// It is a part of the processor.
    pub built_in: bool,
}

impl AdapterLoad {
    pub fn busiest(&self) -> f32 {
        self.engines.values().fold(0.0, |a, b| a.max(*b))
    }
}

#[derive(Clone, Debug, Default)]
pub struct GpuLoad {
    /// Busiest engine across all adapters, in percent.
    pub total: f32,
    pub by_pid: HashMap<u32, ProcessLoad>,
    /// By LUID.
    pub adapters: HashMap<String, AdapterLoad>,
    /// The power of some card is not known yet, but will be.
    pub settling: bool,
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
            let percent = value.min(100.0) as f32;
            if percent > slot.percent {
                *slot = ProcessLoad {
                    percent,
                    adapter: luid(engine).to_string(),
                    engine: engine_type(engine).to_string(),
                };
            }
        }
    }
    for (engine, value) in engines {
        let value = value.min(100.0) as f32;
        load.total = load.total.max(value);
        let adapter = load.adapters.entry(luid(engine).to_string()).or_default();
        let slot = adapter
            .engines
            .entry(engine_type(engine).to_string())
            .or_default();
        *slot = slot.max(value);
    }
    load
}

/// `0x0_0x1` in `luid_0x0_0x1_phys_0_...`.
fn luid(instance: &str) -> &str {
    let rest = instance.strip_prefix("luid_").unwrap_or(instance);
    rest.split("_phys").next().unwrap_or(rest)
}

fn engine_type(instance: &str) -> &str {
    instance.split_once("engtype_").map_or("", |e| e.1)
}

pub struct GpuMonitor {
    query: Query,
    load: Counter,
    dedicated: Option<Counter>,
    shared: Option<Counter>,
    power: Option<GpuPower>,
    /// LUID and PCI bus of each card, and whether it is a part of the processor.
    buses: Vec<(String, u32, bool)>,
}

impl GpuMonitor {
    /// Takes a second or more. Returns `None` when this PC has no GPU counters.
    pub fn open() -> Option<Self> {
        let mut query = Query::open()?;
        let load = query.add("\\GPU Engine(*)\\Utilization Percentage")?;
        let dedicated = query.add("\\GPU Adapter Memory(*)\\Dedicated Usage");
        let shared = query.add("\\GPU Adapter Memory(*)\\Shared Usage");
        query.collect();
        Some(Self {
            query,
            load,
            dedicated,
            shared,
            power: None,
            buses: adapters()
                .into_iter()
                .filter_map(|a| {
                    let bus = a.bus?;
                    // Intel's always are on the first bus; AMD's library knows about others.
                    Some((a.luid, bus, bus == 0))
                })
                .collect(),
        })
    }

    /// Load since the previous call.
    pub fn sample(&mut self) -> Option<GpuLoad> {
        if !self.query.collect() {
            return None;
        }
        let items = self.query.instances(self.load)?;
        let mut load = summarize(items.iter().map(|(n, v)| (n.as_str(), *v)));
        for (counter, dedicated) in [(self.dedicated, true), (self.shared, false)] {
            let items = counter.and_then(|c| self.query.instances(c));
            for (name, value) in items.unwrap_or_default() {
                let adapter = load.adapters.entry(luid(&name).to_string()).or_default();
                if dedicated {
                    adapter.dedicated_used += value as u64;
                } else {
                    adapter.shared_used += value as u64;
                }
            }
        }
        // Asking would wake a sleeping card, which costs a laptop battery time. The battery itself
        // measures the whole PC then.
        if Battery::read().in_use {
            self.power = None;
        } else {
            let power = self.power.get_or_insert_with(GpuPower::open);
            for (_, bus, built_in) in &mut self.buses {
                *built_in |= power.built_in(*bus);
            }
            for (bus, watts) in power.sample() {
                load.settling |= watts.is_none();
                if let Some((luid, ..)) = self.buses.iter().find(|b| b.1 == bus) {
                    load.adapters.entry(luid.clone()).or_default().watts = watts;
                }
            }
        }
        for (luid, _, built_in) in &self.buses {
            let adapter = load.adapters.entry(luid.clone()).or_default();
            adapter.built_in = *built_in;
        }
        Some(load)
    }

    /// Closes the drivers' libraries, which might keep a card awake, until the next sample.
    pub fn rest(&mut self) {
        self.power = None;
    }
}

/// A graphics card, leaving out software renderers.
#[derive(Clone, Debug)]
pub struct Adapter {
    /// Spelled as in the counters, to match [`GpuLoad::adapters`].
    pub luid: String,
    pub name: String,
    pub dedicated: u64,
    pub shared: u64,
    /// Its PCI bus; `None` when it is virtual.
    pub bus: Option<u32>,
}

/// The graphics cards of this PC, in the order Windows numbers them.
pub fn adapters() -> Vec<Adapter> {
    let mut found = [D3DKMT_ADAPTERINFO::default(); 32];
    let mut list = D3DKMT_ENUMADAPTERS2 {
        NumAdapters: found.len() as u32,
        pAdapters: found.as_mut_ptr(),
    };
    // SAFETY: the array holds as many entries as declared.
    if unsafe { D3DKMTEnumAdapters2(&mut list) } < 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for a in found.iter().take(list.NumAdapters as usize) {
        let mut kind = 0u32;
        let mut names = D3DKMT_ADAPTERREGISTRYINFO::default();
        let mut size = D3DKMT_SEGMENTSIZEINFO::default();
        let mut address = D3DKMT_ADAPTERADDRESS::default();
        let placed;
        // SAFETY: each buffer is the struct its query type documents; the handle is closed once.
        unsafe {
            let known = query_adapter(a.hAdapter, KMTQAITYPE_ADAPTERTYPE, &mut kind);
            query_adapter(a.hAdapter, KMTQAITYPE_ADAPTERREGISTRYINFO, &mut names);
            query_adapter(a.hAdapter, KMTQAITYPE_GETSEGMENTSIZE, &mut size);
            placed = query_adapter(a.hAdapter, KMTQAITYPE_ADAPTERADDRESS, &mut address);
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: a.hAdapter,
            });
            // Bit 0: it can render. Bit 2: it is software.
            if !known || kind & 1 == 0 || kind & 4 != 0 {
                continue;
            }
        }
        out.push(Adapter {
            luid: format!(
                "0x{:08X}_0x{:08X}",
                a.AdapterLuid.HighPart, a.AdapterLuid.LowPart
            ),
            name: from_wide(&names.AdapterString),
            dedicated: size.DedicatedVideoMemorySize,
            shared: size.SharedSystemMemorySize,
            bus: (placed && address.BusNumber != u32::MAX).then_some(address.BusNumber),
        });
    }
    out
}

/// # Safety
/// `T` must be the struct that `kind` documents.
unsafe fn query_adapter<T>(adapter: u32, kind: KMTQUERYADAPTERINFOTYPE, out: &mut T) -> bool {
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: kind,
        pPrivateDriverData: ptr::from_mut(out).cast::<c_void>(),
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    // SAFETY: the size matches the buffer; the caller vouches for its type.
    unsafe { D3DKMTQueryAdapterInfo(&mut q) >= 0 }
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
        assert_eq!(load.by_pid[&10].percent, 30.0);
        assert_eq!(load.by_pid[&10].engine, "3D");
        assert_eq!(load.by_pid[&20].percent, 25.0);
        assert_eq!(load.total, 55.0);
        let adapter = &load.adapters["0x0_0x1"];
        assert_eq!(
            (adapter.engines["3D"], adapter.engines["Copy"]),
            (55.0, 5.0)
        );
        assert_eq!(adapter.busiest(), 55.0);
    }
}
