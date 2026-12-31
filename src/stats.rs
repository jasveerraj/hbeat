use std::collections::VecDeque;
use sysinfo::{MemoryRefreshKind, ProcessRefreshKind, ProcessesToUpdate, System};

pub const HISTORY: usize = 60;

/// Memory breakdown in bytes, using Activity Monitor's categories.
#[derive(Default, Clone, Copy)]
pub struct VmMap {
    pub total: u64,
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
    pub cached: u64,
    pub free: u64,
}

#[repr(C)]
#[derive(Default)]
struct VmStat64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

extern "C" {
    fn mach_host_self() -> u32;
    fn host_statistics64(host: u32, flavor: i32, info: *mut VmStat64, count: *mut u32) -> i32;
    fn getpagesize() -> i32;
}

fn read_vm(total: u64) -> VmMap {
    let mut v = VmStat64::default();
    let mut count = (std::mem::size_of::<VmStat64>() / 4) as u32;
    // SAFETY: plain Mach call filling a repr(C) struct of the documented size.
    let rc = unsafe { host_statistics64(mach_host_self(), 4 /* HOST_VM_INFO64 */, &mut v, &mut count) };
    if rc != 0 {
        return VmMap { total, ..VmMap::default() };
    }
    let ps = unsafe { getpagesize() } as u64;
    let wired = v.wire_count as u64 * ps;
    let compressed = v.compressor_page_count as u64 * ps;
    let app = (v.internal_page_count as u64).saturating_sub(v.purgeable_count as u64) * ps;
    let cached = (v.external_page_count as u64 + v.purgeable_count as u64) * ps;
    let free = total.saturating_sub(app + wired + compressed + cached);
    VmMap { total, app, wired, compressed, cached, free }
}

/// Memory in use, as Activity Monitor counts it: app + wired + compressed.
/// Falls back to `fallback` if the breakdown could not be read.
fn used_bytes(vm: &VmMap, fallback: u64) -> u64 {
    match vm.app + vm.wired + vm.compressed {
        0 => fallback,
        used => used.min(vm.total),
    }
}

pub struct Sampler {
    sys: System,
    pub cpu: f32,
    pub mem_pct: f32,
    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub swap_used_gb: f32,
    pub top_name: String,
    pub top_cpu: f32,
    pub muted: bool,
    pub vm: VmMap,
    pub per_core: Vec<f32>,
    pub load: [f64; 3],
    pub uptime: u64,
    pub swap_total_gb: f32,
    pub top3: Vec<(String, f32)>,
    /// Top memory consumers, grouped by app name: (name, bytes, process count).
    pub top_mem: Vec<(String, u64, u32)>,
    pub cpu_hist: VecDeque<f32>,
    pub mem_hist: VecDeque<f32>,
    ticks: u32,
    cores: f32,
}

impl Sampler {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        let cores = sys.cpus().len().max(1) as f32;
        Self {
            sys,
            cpu: 0.0,
            mem_pct: 0.0,
            mem_used_gb: 0.0,
            mem_total_gb: 0.0,
            swap_used_gb: 0.0,
            top_name: String::new(),
            top_cpu: 0.0,
            muted: false,
            vm: VmMap::default(),
            per_core: Vec::new(),
            load: [0.0; 3],
            uptime: 0,
            swap_total_gb: 0.0,
            top3: Vec::new(),
            top_mem: Vec::new(),
            cpu_hist: VecDeque::with_capacity(HISTORY + 1),
            mem_hist: VecDeque::with_capacity(HISTORY + 1),
            ticks: 0,
            cores,
        }
    }

    pub fn sample(&mut self) {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram().with_swap());

        self.cpu = self.sys.global_cpu_usage().clamp(0.0, 100.0);
        let total = self.sys.total_memory() as f64;
        self.vm = read_vm(self.sys.total_memory());
        let used = used_bytes(&self.vm, self.sys.used_memory()) as f64;
        const GB: f64 = 1024.0 * 1024.0 * 1024.0;
        self.mem_total_gb = (total / GB) as f32;
        self.mem_used_gb = (used / GB) as f32;
        self.mem_pct = if total > 0.0 { (used / total * 100.0) as f32 } else { 0.0 };
        self.swap_used_gb = (self.sys.used_swap() as f64 / GB) as f32;

        self.per_core.clear();
        self.per_core.extend(self.sys.cpus().iter().map(|c| c.cpu_usage().clamp(0.0, 100.0)));
        let l = System::load_average();
        self.load = [l.one, l.five, l.fifteen];
        self.uptime = System::uptime();
        self.swap_total_gb = (self.sys.total_swap() as f64 / GB) as f32;

        // Process scan is the priciest call; do it every 3rd tick only.
        if self.ticks % 3 == 0 {
            self.sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_cpu().with_memory(),
            );
            let mut by_name: std::collections::HashMap<std::borrow::Cow<'_, str>, (u64, u32)> = std::collections::HashMap::new();
            let mut top: Vec<(&sysinfo::Process, f32)> = Vec::with_capacity(4);
            for p in self.sys.processes().values() {
                let e = by_name.entry(p.name().to_string_lossy()).or_insert((0, 0));
                e.0 += p.memory();
                e.1 += 1;
                let c = p.cpu_usage();
                if top.len() < 3 || c > top[top.len() - 1].1 {
                    let at = top.iter().position(|(_, b)| c > *b).unwrap_or(top.len());
                    top.insert(at, (p, c));
                    top.truncate(3);
                }
            }
            let mut mem: Vec<_> = by_name.into_iter().map(|(n, (b, c))| (n.into_owned(), b, c)).collect();
            mem.sort_unstable_by_key(|m| std::cmp::Reverse(m.1));
            mem.truncate(4);
            self.top_mem = mem;
            self.top3 = top
                .iter()
                .map(|(p, c)| (p.name().to_string_lossy().into_owned(), (c / self.cores).min(100.0)))
                .collect();
            if let Some((n, c)) = self.top3.first() {
                self.top_name = n.clone();
                self.top_cpu = *c;
            }
        }
        self.ticks = self.ticks.wrapping_add(1);

        push(&mut self.cpu_hist, self.cpu);
        push(&mut self.mem_hist, self.mem_pct);
    }
}

fn push(q: &mut VecDeque<f32>, v: f32) {
    if q.len() >= HISTORY {
        q.pop_front();
    }
    q.push_back(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(app: u64, wired: u64, compressed: u64, cached: u64) -> VmMap {
        VmMap { total: 100, app, wired, compressed, cached, free: 0 }
    }

    #[test]
    fn used_memory_is_app_plus_wired_plus_compressed() {
        assert_eq!(used_bytes(&map(30, 20, 10, 35), 99), 60); // cached files are not "used"
    }

    #[test]
    fn used_memory_never_exceeds_total() {
        assert_eq!(used_bytes(&map(70, 40, 20, 0), 0), 100);
    }

    #[test]
    fn used_memory_falls_back_when_the_breakdown_is_missing() {
        assert_eq!(used_bytes(&map(0, 0, 0, 0), 42), 42);
    }

    /// Reads this Mac's real memory statistics, and checks the headline number matches the RAM map.
    #[test]
    fn live_reading_agrees_with_the_ram_map() {
        let mut s = Sampler::new();
        s.sample();
        let vm = s.vm;
        assert!(vm.app > 0 && vm.wired > 0 && vm.total > 0);
        let parts = (vm.app + vm.wired + vm.compressed).min(vm.total);
        let expected = parts as f64 / vm.total as f64 * 100.0;
        assert!((s.mem_pct as f64 - expected).abs() < 0.01, "{} vs {expected}", s.mem_pct);
        println!("pct={:.1} app={} wired={} compressed={}", s.mem_pct, vm.app >> 20, vm.wired >> 20, vm.compressed >> 20);
    }

    #[test]
    fn history_keeps_only_the_newest_samples() {
        let mut q = VecDeque::new();
        for i in 0..(HISTORY as u32 + 25) {
            push(&mut q, i as f32);
        }
        assert_eq!(q.len(), HISTORY);
        assert_eq!(q.front().copied(), Some(25.0));
        assert_eq!(q.back().copied(), Some(HISTORY as f32 + 24.0));
    }
}
