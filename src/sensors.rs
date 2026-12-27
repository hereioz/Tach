//! Everything that reads hardware. One background thread owns all of it, builds a
//! `Snapshot` per tick, and posts a message to the window. The UI thread never
//! touches a driver, so a slow sensor can't make the window stutter.

use crate::{fans::{Fan, Fans}, gpu::Nvml, ryzen::Ryzen, util::*};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_SNAPSHOT: u32 = 0x8001;

/// Why CPU temperature is missing. The UI says this instead of showing a fake 0°.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum CpuSensor {
    #[default]
    Ok,
    NeedsAdmin,
    NoDriver,
    Unsupported,
}

#[derive(Clone, Default)]
pub struct Gpu {
    pub load: Option<f32>,
    pub temp: Option<f32>,
    pub power: Option<f32>,
    pub clock: Option<f32>,
    pub fan: Option<f32>,
    pub mem_used: f32,
    pub mem_total: f32,
}

#[derive(Clone)]
pub struct Drive {
    pub letter: char,
    pub used: f32,
    pub total: f32,
}

#[derive(Clone)]
pub struct Proc {
    pub name: String,
    pub count: u32,
    pub cpu: f32,
    pub mem: f32,
}

/// `None` always means "could not be read", never zero.
#[derive(Clone, Default)]
pub struct Snapshot {
    pub tick: u64,
    pub cpu_load: Option<f32>,
    pub cores: Vec<f32>,
    pub cpu_clock: Option<f32>,
    pub cpu_temp: Option<f32>,
    pub cpu_power: Option<f32>,
    pub cpu_sensor: CpuSensor,
    pub gpu: Option<Gpu>,
    pub fans: Vec<Fan>,
    /// The fan chip's name, or why there are no fan readings.
    pub fan_chip: String,
    pub ram_used: f32,
    pub ram_total: f32,
    pub net_down: Option<f32>,
    pub net_up: Option<f32>,
    pub disk_read: Option<f32>,
    pub disk_write: Option<f32>,
    pub drives: Vec<Drive>,
    pub procs: Vec<Proc>,
    pub proc_count: u32,
}

pub struct Shared {
    pub latest: Mutex<Snapshot>,
    pub interval_ms: AtomicU32,
    /// Walking the process list is the most expensive read, so it only happens
    /// while the Processes page is on screen.
    pub want_procs: AtomicBool,
}

pub fn start(hwnd: HWND, elevated: bool, interval_ms: u32) -> Arc<Shared> {
    let shared = Arc::new(Shared {
        latest: Mutex::default(),
        interval_ms: AtomicU32::new(interval_ms),
        want_procs: AtomicBool::new(false),
    });
    let out = shared.clone();
    let target = hwnd.0 as usize; // HWND isn't Send; the raw value is just a number
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut s = Sampler::new(elevated);
            std::thread::sleep(Duration::from_millis(250)); // rates need two points
            loop {
                let began = Instant::now();
                let snap = s.sample(out.want_procs.load(Relaxed));
                *out.latest.lock().unwrap() = snap;
                unsafe {
                    let _ = PostMessageW(Some(HWND(target as _)), WM_SNAPSHOT, WPARAM(0), LPARAM(0));
                }
                // Sleep in short slices so a new interval or page switch applies quickly.
                let had_procs = out.want_procs.load(Relaxed);
                loop {
                    let want = Duration::from_millis(out.interval_ms.load(Relaxed) as u64);
                    let gone = began.elapsed();
                    if gone >= want || (!had_procs && out.want_procs.load(Relaxed)) {
                        break;
                    }
                    std::thread::sleep((want - gone).min(Duration::from_millis(250)));
                }
            }
        })
        .expect("sampler thread");
    shared
}

struct Sampler {
    cpu_prev: Vec<(i64, i64)>, // (idle, total) per logical processor
    pdh: Option<(PDH_HQUERY, PDH_HCOUNTER)>,
    base_mhz: f32,
    nvml: Option<Nvml>,
    ryzen: Result<Ryzen, CpuSensor>,
    fans: Result<Fans, String>,
    net_prev: Option<(u32, u64, u64, Instant)>,
    disks: Vec<HANDLE>,
    disk_prev: Option<(i64, i64, Instant)>,
    drives: Vec<Drive>,
    proc_prev: HashMap<u32, i64>,
    proc_at: Option<Instant>,
    n: u32,
}

impl Sampler {
    fn new(elevated: bool) -> Self {
        let bios = w!("HARDWARE\\DESCRIPTION\\System\\BIOS");
        let maker = reg_str(HKEY_LOCAL_MACHINE, bios, w!("BaseBoardManufacturer")).unwrap_or_default();
        let mut s = Sampler {
            cpu_prev: vec![],
            pdh: open_clock_counter(),
            base_mhz: reg_u32(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"), w!("~MHz")).unwrap_or(0) as f32,
            nvml: Nvml::open(),
            ryzen: Ryzen::open(elevated),
            fans: Fans::open(elevated, maker.to_uppercase().starts_with("ASUS")),
            net_prev: None,
            disks: open_disks(),
            disk_prev: None,
            drives: vec![],
            proc_prev: HashMap::new(),
            proc_at: None,
            n: 0,
        };
        s.cpu();
        s.net();
        s.disk();
        s
    }

    fn sample(&mut self, want_procs: bool) -> Snapshot {
        let mut o = Snapshot { tick: unsafe { GetTickCount64() }, ..Default::default() };
        o.cores = self.cpu();
        if !o.cores.is_empty() {
            o.cpu_load = Some(o.cores.iter().sum::<f32>() / o.cores.len() as f32);
        }
        o.cpu_clock = self.clock();
        match &mut self.ryzen {
            Ok(r) => {
                o.cpu_temp = r.temperature();
                o.cpu_power = r.power();
            }
            Err(e) => o.cpu_sensor = *e,
        }
        match &mut self.fans {
            Ok(f) => {
                o.fans = f.read();
                o.fan_chip = f.chip.clone();
            }
            Err(e) => o.fan_chip = e.clone(),
        }
        o.gpu = self.nvml.as_ref().map(|n| n.read());
        unsafe {
            let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                o.ram_total = m.ullTotalPhys as f32;
                o.ram_used = (m.ullTotalPhys - m.ullAvailPhys) as f32;
            }
            let mut p = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
            if GetPerformanceInfo(&mut p, p.cb).is_ok() {
                o.proc_count = p.ProcessCount;
            }
        }
        (o.net_down, o.net_up) = self.net().unzip();
        (o.disk_read, o.disk_write) = self.disk().unzip();
        if self.n % 10 == 0 {
            self.drives = drives(); // free space moves slowly
        }
        o.drives = self.drives.clone();
        if want_procs {
            o.procs = self.procs(o.cores.len().max(1));
        } else {
            self.proc_at = None;
            self.proc_prev = HashMap::new();
        }
        self.n = self.n.wrapping_add(1);
        o
    }

    fn cpu(&mut self) -> Vec<f32> {
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Times {
            idle: i64,
            kernel: i64, // includes idle
            user: i64,
            dpc: i64,
            interrupt: i64,
            count: u32,
        }
        let mut buf = [Times::default(); 256];
        let mut got = 0u32;
        let st = unsafe {
            NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS(8), buf.as_mut_ptr() as _, size_of_val(&buf) as u32, &mut got)
        };
        if st.0 < 0 {
            return vec![];
        }
        let now: Vec<_> = buf[..got as usize / size_of::<Times>()].iter().map(|t| (t.idle, t.kernel + t.user)).collect();
        let out = now
            .iter()
            .zip(&self.cpu_prev)
            .map(|(a, b)| {
                let total = (a.1 - b.1).max(1) as f32;
                (100.0 * (1.0 - (a.0 - b.0) as f32 / total)).clamp(0.0, 100.0)
            })
            .collect();
        self.cpu_prev = now;
        out
    }

    /// Real clock = base clock × "% Processor Performance", which is how Task Manager
    /// gets boost speeds without needing a driver.
    fn clock(&self) -> Option<f32> {
        let (q, c) = self.pdh?;
        unsafe {
            if PdhCollectQueryData(q) != 0 {
                return None;
            }
            let mut v = PDH_FMT_COUNTERVALUE::default();
            if PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut v) != 0 {
                return None;
            }
            let mhz = v.Anonymous.doubleValue as f32 / 100.0 * self.base_mhz;
            (mhz > 0.0).then_some(mhz)
        }
    }

    /// Only the interface that routes to the internet. Summing every adapter would
    /// count the same bytes twice on machines with VPN or Hyper-V adapters.
    fn net(&mut self) -> Option<(f32, f32)> {
        unsafe {
            let mut idx = 0;
            // A routing-table lookup only: nothing is sent to this address.
            if GetBestInterface(u32::from_ne_bytes([1, 1, 1, 1]), &mut idx) != 0 {
                self.net_prev = None;
                return None;
            }
            let mut row = MIB_IF_ROW2 { InterfaceIndex: idx, ..Default::default() };
            if GetIfEntry2(&mut row).0 != 0 {
                return None;
            }
            let now = (idx, row.InOctets, row.OutOctets, Instant::now());
            let prev = self.net_prev.replace(now)?;
            if prev.0 != idx {
                return None; // switched network, the counters aren't comparable
            }
            let dt = (now.3 - prev.3).as_secs_f32().max(0.001);
            Some((now.1.saturating_sub(prev.1) as f32 / dt, now.2.saturating_sub(prev.2) as f32 / dt))
        }
    }

    fn disk(&mut self) -> Option<(f32, f32)> {
        const IOCTL_DISK_PERFORMANCE: u32 = 0x70020;
        let (mut r, mut w, mut any) = (0i64, 0i64, false);
        for &h in &self.disks {
            let mut p = [0i64; 16]; // DISK_PERFORMANCE: BytesRead, BytesWritten, …
            let mut n = 0;
            let ok = unsafe {
                DeviceIoControl(h, IOCTL_DISK_PERFORMANCE, None, 0, Some(p.as_mut_ptr() as _), size_of_val(&p) as u32, Some(&mut n), None)
            };
            if ok.is_ok() {
                any = true;
                r += p[0];
                w += p[1];
            }
        }
        if !any {
            return None;
        }
        let now = (r, w, Instant::now());
        let prev = self.disk_prev.replace(now)?;
        let dt = (now.2 - prev.2).as_secs_f32().max(0.001);
        Some(((r - prev.0).max(0) as f32 / dt, (w - prev.1).max(0) as f32 / dt))
    }

    /// One syscall returns every process with its CPU time and private memory, so
    /// there's no need to open a handle to each (which fails for protected ones).
    fn procs(&mut self, cpus: usize) -> Vec<Proc> {
        let mut buf: Vec<u64> = vec![0; 128 * 1024];
        let mut got = 0u32;
        loop {
            let st = unsafe {
                NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS(5), buf.as_mut_ptr() as _, (buf.len() * 8) as u32, &mut got)
            };
            if st.0 as u32 == 0xC000_0004 && buf.len() < 8 << 20 {
                let bigger = (got as usize / 8 + 8192).max(buf.len() * 2);
                buf = vec![0; bigger]; // STATUS_INFO_LENGTH_MISMATCH
            } else if st.0 < 0 {
                return vec![];
            } else {
                break;
            }
        }
        let now = Instant::now();
        let dt = self.proc_at.replace(now).map(|t| (now - t).as_secs_f32());
        let mut times = HashMap::new();
        let mut groups: HashMap<String, Proc> = HashMap::new();
        let mut p = buf.as_ptr() as *const u8;
        // Offsets are SYSTEM_PROCESS_INFORMATION on 64-bit Windows.
        unsafe {
            loop {
                let next = *(p as *const u32);
                let private = *(p.add(8) as *const i64);
                let used = *(p.add(40) as *const i64) + *(p.add(48) as *const i64);
                let len = *(p.add(56) as *const u16) as usize / 2;
                let name = *(p.add(64) as *const *const u16);
                let pid = *(p.add(80) as *const usize) as u32;
                if pid != 0 {
                    let name = if name.is_null() || len == 0 {
                        "System".to_string()
                    } else {
                        let n = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
                        n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
                    };
                    let cpu = match (dt, self.proc_prev.get(&pid)) {
                        (Some(dt), Some(&old)) if dt > 0.05 => (used - old).max(0) as f32 / 1e7 / dt / cpus as f32 * 100.0,
                        _ => 0.0,
                    };
                    times.insert(pid, used);
                    let g = groups.entry(name.clone()).or_insert(Proc { name, count: 0, cpu: 0.0, mem: 0.0 });
                    g.count += 1;
                    g.cpu += cpu;
                    g.mem += private as f32;
                }
                if next == 0 {
                    break;
                }
                p = p.add(next as usize);
            }
        }
        self.proc_prev = times;
        groups.into_values().collect()
    }
}

fn open_clock_counter() -> Option<(PDH_HQUERY, PDH_HCOUNTER)> {
    unsafe {
        let mut q = PDH_HQUERY::default();
        let mut c = PDH_HCOUNTER::default();
        if PdhOpenQueryW(None, 0, &mut q) != 0 {
            return None;
        }
        if PdhAddEnglishCounterW(q, w!("\\Processor Information(_Total)\\% Processor Performance"), 0, &mut c) != 0 {
            return None;
        }
        PdhCollectQueryData(q);
        Some((q, c))
    }
}

fn open_disks() -> Vec<HANDLE> {
    // Access 0 = "query attributes only", which is why this works without admin.
    (0..16)
        .filter_map(|i| unsafe {
            let path = wide(&format!("\\\\.\\PhysicalDrive{i}"));
            CreateFileW(pcw(&path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()
        })
        .collect()
}

pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask >> i & 1 == 1)
        .filter_map(|i| unsafe {
            let letter = (b'A' + i) as char;
            let root = wide(&format!("{letter}:\\"));
            if GetDriveTypeW(pcw(&root)) != 3 {
                return None; // fixed drives only
            }
            let (mut total, mut free) = (0u64, 0u64);
            GetDiskFreeSpaceExW(pcw(&root), None, Some(&mut total), Some(&mut free)).ok()?;
            Some(Drive { letter, used: (total - free) as f32, total: total as f32 })
        })
        .collect()
}
