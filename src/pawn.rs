//! Minimal client for PawnIO, a signed driver that runs small signed modules in the
//! kernel. Each `Module` is one loaded module; it can only do what that module allows.

use crate::util::*;
use windows::core::{s, PCSTR, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::*;

type Open = unsafe extern "system" fn(*mut HANDLE) -> i32;
type Load = unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32;
type Execute = unsafe extern "system" fn(HANDLE, PCSTR, *const u64, usize, *mut u64, usize, *mut usize) -> i32;
type Close = unsafe extern "system" fn(HANDLE) -> i32;

pub struct Module {
    h: HANDLE,
    exec: Execute,
    close: Close,
}

fn library() -> Option<HMODULE> {
    let dir = std::env::var("ProgramFiles").unwrap_or("C:\\Program Files".into());
    let path = wide(&format!("{dir}\\PawnIO\\PawnIOLib.dll"));
    unsafe { LoadLibraryW(pcw(&path)).ok() }
}

pub fn installed() -> bool {
    library().is_some()
}

impl Module {
    /// Fails without admin rights: the driver only answers administrators.
    pub fn load(blob: &[u8]) -> Option<Self> {
        unsafe {
            let lib = library()?;
            let open: Open = std::mem::transmute(GetProcAddress(lib, s!("pawnio_open"))?);
            let load: Load = std::mem::transmute(GetProcAddress(lib, s!("pawnio_load"))?);
            let exec: Execute = std::mem::transmute(GetProcAddress(lib, s!("pawnio_execute"))?);
            let close: Close = std::mem::transmute(GetProcAddress(lib, s!("pawnio_close"))?);
            let mut h = HANDLE::default();
            if open(&mut h) < 0 {
                return None;
            }
            let m = Module { h, exec, close }; // from here on, Drop closes the handle
            (load(h, blob.as_ptr(), blob.len()) >= 0).then_some(m)
        }
    }

    /// Runs a function that returns one value.
    pub fn get(&self, f: PCSTR, args: &[u64]) -> Option<u64> {
        let (mut out, mut n) = (0u64, 0usize);
        let hr = unsafe { (self.exec)(self.h, f, args.as_ptr(), args.len(), &mut out, 1, &mut n) };
        (hr >= 0 && n == 1).then_some(out)
    }

    /// Runs a function that returns nothing.
    pub fn run(&self, f: PCSTR, args: &[u64]) -> Option<()> {
        let mut n = 0usize;
        let hr = unsafe { (self.exec)(self.h, f, args.as_ptr(), args.len(), std::ptr::null_mut(), 0, &mut n) };
        (hr >= 0).then_some(())
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        unsafe { (self.close)(self.h) };
    }
}

/// A named mutex that HWiNFO, LibreHardwareMonitor and others also use. Hardware
/// registers are shared by the whole PC, so programs must take turns.
pub struct Turn(Option<HANDLE>);

impl Turn {
    pub fn new(name: PCWSTR) -> Self {
        Turn(unsafe { CreateMutexW(None, false, name).ok() })
    }

    /// Runs `f` while holding the mutex, or gives up after `ms`.
    pub fn take<R>(&self, ms: u32, f: impl FnOnce() -> Option<R>) -> Option<R> {
        let m = self.0?;
        unsafe {
            let got = WaitForSingleObject(m, ms);
            if got != WAIT_OBJECT_0 && got != WAIT_ABANDONED {
                return None;
            }
            let r = f();
            let _ = ReleaseMutex(m);
            r
        }
    }
}
