//! Facts that don't change while the app runs. Read once at startup.

use crate::{gpu::Nvml, util::*};
use windows::core::w;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Specs {
    pub cpu_short: String,
    pub gpu_short: String,
    pub rows: Vec<(&'static str, String)>,
}

impl Specs {
    pub fn read() -> Self {
        let hklm = |k, n| reg_str(HKEY_LOCAL_MACHINE, k, n);
        let cpu = hklm(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"), w!("ProcessorNameString")).unwrap_or("Processor".into());
        let gpu = Nvml::open().map(|n| n.name()).filter(|n| !n.is_empty());
        let bios = w!("HARDWARE\\DESCRIPTION\\System\\BIOS");
        let nt = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        let build: u32 = hklm(nt, w!("CurrentBuildNumber")).and_then(|b| b.parse().ok()).unwrap_or(0);
        // ProductName still says "Windows 10" on Windows 11, so go by build number.
        let mut os = hklm(nt, w!("ProductName")).unwrap_or("Windows".into());
        if build >= 22000 {
            os = os.replace("Windows 10", "Windows 11");
        }
        let ver = hklm(nt, w!("DisplayVersion")).unwrap_or_default();
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
        let (sx, sy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let mut rows = vec![
            ("Processor", cpu.clone()),
            ("Threads", threads.to_string()),
            ("Graphics", gpu.clone().unwrap_or("No NVIDIA card found".into())),
            ("Memory", memory()),
            (
                "Motherboard",
                format!("{} {}", hklm(bios, w!("BaseBoardManufacturer")).unwrap_or_default(), hklm(bios, w!("BaseBoardProduct")).unwrap_or_default()),
            ),
            ("BIOS", format!("{}, {}", hklm(bios, w!("BIOSVersion")).unwrap_or_default(), hklm(bios, w!("BIOSReleaseDate")).unwrap_or_default())),
            ("Windows", format!("{os} {ver} (build {build})")),
            ("Main display", format!("{sx} × {sy}")),
        ];
        for d in crate::sensors::drives() {
            rows.push(("Drive", format!("{}:  {} total, {} free", d.letter, bytes(d.total), bytes(d.total - d.used))));
        }
        Specs {
            cpu_short: shorten(&cpu),
            gpu_short: gpu.map(|g| shorten(&g)).unwrap_or("No NVIDIA card found".into()),
            rows,
        }
    }

    pub fn as_text(&self) -> String {
        self.rows.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect()
    }
}

fn shorten(s: &str) -> String {
    let mut s = s.replace("(R)", "").replace("(TM)", "").replace("NVIDIA ", "").replace("AMD ", "").replace("Intel ", "");
    if let Some(i) = s.find("-Core Processor") {
        s.truncate(s[..i].rfind(' ').unwrap_or(i)); // "… 8-Core Processor"
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Sticks and speed from the firmware's SMBIOS table (type 17 = memory device).
fn memory() -> String {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut m);
    }
    let usable = bytes(m.ullTotalPhys as f32);
    let sticks = smbios_sticks();
    if sticks.is_empty() {
        return usable;
    }
    let total: u32 = sticks.iter().map(|s| s.0).sum();
    let speed = sticks[0].1;
    format!("{} GB ({} sticks) at {} MT/s", total / 1024, sticks.len(), speed)
}

fn smbios_sticks() -> Vec<(u32, u16)> {
    let sig = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    let n = unsafe { GetSystemFirmwareTable(sig, 0, None) } as usize;
    let mut b = vec![0u8; n];
    unsafe { GetSystemFirmwareTable(sig, 0, Some(&mut b)) };
    let u16_at = |i: usize| b.get(i..i + 2).map(|x| u16::from_le_bytes([x[0], x[1]])).unwrap_or(0);
    let mut out = vec![];
    let mut i = 8; // skip the RawSMBIOSData header
    while i + 4 <= b.len() {
        let (kind, len) = (b[i], b[i + 1] as usize);
        if kind == 127 || len < 4 {
            break;
        }
        if kind == 17 && len >= 0x22 {
            let mut mb = u16_at(i + 0x0C) as u32;
            if mb == 0x7FFF {
                mb = u16_at(i + 0x1C) as u32 | (u16_at(i + 0x1E) as u32) << 16;
            }
            if mb != 0 && mb != 0xFFFF {
                out.push((mb, u16_at(i + 0x20))); // 0x20 = configured speed
            }
        }
        // A structure ends with its strings, closed by a double zero.
        let mut j = i + len;
        while j + 1 < b.len() && (b[j] != 0 || b[j + 1] != 0) {
            j += 1;
        }
        i = j + 2;
    }
    out
}
