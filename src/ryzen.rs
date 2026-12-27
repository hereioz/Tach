//! CPU temperature and package power for AMD Zen chips.
//!
//! These live in registers that only kernel code may read, so they go through PawnIO.
//! This file only ever reads.

use crate::pawn::{installed, Module, Turn};
use crate::sensors::CpuSensor;
use std::arch::x86_64::__cpuid;
use std::time::Instant;
use windows::core::{s, w};

static MODULE: &[u8] = include_bytes!("../assets/AMDFamily17.bin");

pub struct Ryzen {
    m: Module,
    pci: Turn,
    joules_per_unit: Option<f64>,
    prev: Option<(u32, Instant)>,
}

/// AMD family 17h, 19h or 1Ah: every Zen generation.
fn is_zen() -> bool {
    let (v, f) = (__cpuid(0), __cpuid(1));
    let family = (f.eax >> 8 & 0xF) + (f.eax >> 20 & 0xFF);
    v.ebx == u32::from_le_bytes(*b"Auth") && matches!(family, 0x17 | 0x19 | 0x1A)
}

impl Ryzen {
    pub fn open(elevated: bool) -> Result<Self, CpuSensor> {
        if !is_zen() {
            return Err(CpuSensor::Unsupported);
        }
        if !installed() {
            return Err(CpuSensor::NoDriver);
        }
        if !elevated {
            return Err(CpuSensor::NeedsAdmin);
        }
        let m = Module::load(MODULE).ok_or(CpuSensor::NoDriver)?;
        let joules_per_unit = m.get(s!("ioctl_read_msr"), &[0xC001_0299]).map(|v| 0.5f64.powi((v >> 8 & 0x1F) as i32));
        Ok(Ryzen { m, pci: Turn::new(w!("Global\\Access_PCI")), joules_per_unit, prev: None })
    }

    pub fn temperature(&self) -> Option<f32> {
        // SMN reads are two steps (write address, read data) through one shared pair of
        // PCI registers. Without taking turns, another monitor could change the address in
        // between, and we'd report some unrelated register as a temperature.
        let raw = self.pci.take(50, || self.m.get(s!("ioctl_read_smn"), &[0x0005_9800]))? as u32;
        let mut t = (raw >> 21) as f32 * 0.125;
        if raw & 0x80000 != 0 || raw & 0x30000 == 0x30000 {
            t -= 49.0; // these flags mean the range is −49..206 instead of 0..255
        }
        (t > 0.0 && t < 130.0).then_some(t)
    }

    /// The chip counts energy used, so power is the difference between two reads.
    pub fn power(&mut self) -> Option<f32> {
        let unit = self.joules_per_unit?;
        let e = self.m.get(s!("ioctl_read_msr"), &[0xC001_029B])? as u32;
        let now = Instant::now();
        let (e0, t0) = self.prev.replace((e, now))?;
        let dt = (now - t0).as_secs_f64();
        // wrapping_sub: the 32-bit counter rolls over every few hours
        let watts = (e.wrapping_sub(e0) as f64 * unit / dt) as f32;
        (dt > 0.05 && watts > 0.0 && watts < 1000.0).then_some(watts)
    }
}
