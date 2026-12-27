//! NVIDIA readings through NVML, the library behind `nvidia-smi`. It ships with the
//! driver and works without admin. It's loaded at runtime so the app still starts
//! on machines without an NVIDIA card.

use crate::{sensors::Gpu, util::*};
use std::ffi::c_void;
use windows::core::{s, PCSTR};
use windows::Win32::System::LibraryLoader::*;

type Dev = *mut c_void;
type GetU32 = unsafe extern "C" fn(Dev, *mut u32) -> i32;
type GetU32By = unsafe extern "C" fn(Dev, u32, *mut u32) -> i32;

pub struct Nvml {
    dev: Dev,
    util: unsafe extern "C" fn(Dev, *mut [u32; 2]) -> i32,
    temp: GetU32By,
    power: GetU32,
    clock: GetU32By,
    fan: GetU32,
    mem: unsafe extern "C" fn(Dev, *mut [u64; 3]) -> i32,
    name: unsafe extern "C" fn(Dev, *mut u8, u32) -> i32,
}

impl Nvml {
    pub fn open() -> Option<Self> {
        unsafe {
            // System32 only, so a planted nvml.dll next to the exe is never picked up.
            let path = wide("nvml.dll");
            let lib = LoadLibraryExW(pcw(&path), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let sym = |n: PCSTR| GetProcAddress(lib, n);
            macro_rules! f {
                ($n:literal) => {
                    std::mem::transmute(sym(s!($n))?)
                };
            }
            let init: unsafe extern "C" fn() -> i32 = f!("nvmlInit_v2");
            let by_index: unsafe extern "C" fn(u32, *mut Dev) -> i32 = f!("nvmlDeviceGetHandleByIndex_v2");
            if init() != 0 {
                return None;
            }
            let mut dev = std::ptr::null_mut();
            if by_index(0, &mut dev) != 0 {
                return None;
            }
            Some(Nvml {
                dev,
                util: f!("nvmlDeviceGetUtilizationRates"),
                temp: f!("nvmlDeviceGetTemperature"),
                power: f!("nvmlDeviceGetPowerUsage"),
                clock: f!("nvmlDeviceGetClockInfo"),
                fan: f!("nvmlDeviceGetFanSpeed"),
                mem: f!("nvmlDeviceGetMemoryInfo"),
                name: f!("nvmlDeviceGetName"),
            })
        }
    }

    pub fn name(&self) -> String {
        let mut b = [0u8; 96];
        unsafe { (self.name)(self.dev, b.as_mut_ptr(), 96) };
        let n = b.iter().position(|c| *c == 0).unwrap_or(0);
        String::from_utf8_lossy(&b[..n]).into_owned()
    }

    pub fn read(&self) -> Gpu {
        let one = |f: GetU32| unsafe {
            let mut v = 0;
            (f(self.dev, &mut v) == 0).then_some(v as f32)
        };
        let by = |f: GetU32By| unsafe {
            let mut v = 0;
            (f(self.dev, 0, &mut v) == 0).then_some(v as f32) // 0 = core sensor / graphics clock
        };
        let mut u = [0u32; 2];
        let mut m = [0u64; 3]; // total, free, used
        let (load, _) = unsafe { ((self.util)(self.dev, &mut u) == 0, (self.mem)(self.dev, &mut m)) };
        Gpu {
            load: load.then_some(u[0] as f32),
            temp: by(self.temp),
            power: one(self.power).map(|mw| mw / 1000.0),
            clock: by(self.clock),
            fan: one(self.fan),
            mem_used: m[2] as f32,
            mem_total: m[0] as f32,
        }
    }
}
