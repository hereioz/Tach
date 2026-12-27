//! Motherboard fan speeds from Nuvoton NCT67xx "Super I/O" chips, which most ASUS,
//! ASRock and some MSI boards use.
//!
//! The chip has thousands of registers behind two ports: write a register number to one,
//! read its value from the other. Writes here only select what to read, plus one bit that
//! unlocks reading. No fan-control register is ever written, so speeds can't change.
//!
//! Detection order and register addresses follow LibreHardwareMonitor's Nct677X.cs.

use crate::pawn::{Module, Turn};
use windows::core::{s, w};

static MODULE: &[u8] = include_bytes!("../assets/LpcIO.bin");

/// One 13-bit tachometer count per fan header.
const FAN_COUNT: [u16; 7] = [0x4B0, 0x4B2, 0x4B4, 0x4B6, 0x4B8, 0x4BA, 0x4CC];
/// How ASUS wires those inputs on its AM5 boards.
const ASUS: [&str; 7] = ["Chassis fan 1", "CPU fan", "Chassis fan 2", "Chassis fan 3", "CPU fan 2", "AIO pump", "Fan 7"];
const PLAIN: [&str; 7] = ["Fan 1", "Fan 2", "Fan 3", "Fan 4", "Fan 5", "Fan 6", "Fan 7"];

#[derive(Clone)]
pub struct Fan {
    pub name: &'static str,
    pub rpm: f32,
}

pub struct Fans {
    m: Module,
    isa: Turn,
    base: u16,
    names: [&'static str; 7],
    seen: [bool; 7],
    pub chip: String,
}

fn chip_name(id: u16) -> Option<&'static str> {
    Some(match id & 0xFFF8 {
        0xC560 => "NCT6779D",
        0xC800 => "NCT6791D",
        0xC910 => "NCT6792D",
        0xD120 => "NCT6793D",
        0xD420 => "NCT6796D",
        0xD428 => "NCT6798D",
        0xD450 => "NCT6797D",
        0xD800 => "NCT6799D",
        _ => return None,
    })
}

/// The chip counts clock ticks per turn, so a *higher* count is a *slower* fan. A full
/// counter means it never finished a turn; tiny counts are electrical noise.
fn rpm(high: u8, low: u8) -> Option<f32> {
    match (high as u32) << 5 | (low & 0x1F) as u32 {
        0..0x15 => None,
        0x1FFF.. => Some(0.0),
        n => Some(1.35e6 / n as f32),
    }
}

impl Fans {
    /// `Err` says in plain words why there are no fan readings, for the System page.
    pub fn open(elevated: bool, asus: bool) -> Result<Self, String> {
        if !elevated {
            return Err("Needs admin access".into());
        }
        let m = Module::load(MODULE).ok_or("Needs the PawnIO driver")?;
        let isa = Turn::new(w!("Global\\Access_ISABUS.HTP.Method"));
        let mut ids = vec![];
        for (slot, port) in [(0u64, 0x2Eu64), (1, 0x4E)] {
            let found = isa.take(500, || {
                m.run(s!("ioctl_select_slot"), &[slot])?;
                let r = Self::detect(&m, port);
                m.run(s!("ioctl_pio_outb"), &[port, 0xAA]); // always leave configuration mode
                r
            });
            match found {
                Some((id, Some(base))) => {
                    let chip = format!("{} (ID {id:04X})", chip_name(id).unwrap_or("Nuvoton"));
                    let f = Fans { m, isa, base, names: if asus { ASUS } else { PLAIN }, seen: [false; 7], chip };
                    let vendor = f.isa.take(100, || Some((f.reg(0x804F)?, f.reg(0x004F)?)));
                    return if vendor == Some((0x5C, 0xA3)) { Ok(f) } else { Err(format!("{} didn't answer", f.chip)) };
                }
                Some((id, None)) if id != 0xFFFF && id != 0 => ids.push(format!("{id:04X}")),
                _ => {}
            }
        }
        Err(if ids.is_empty() { "No fan chip found".into() } else { format!("Unsupported fan chip, ID {}", ids.join(", ")) })
    }

    /// Returns the chip ID, and the address of its monitoring ports if it's supported.
    fn detect(m: &Module, port: u64) -> Option<(u16, Option<u16>)> {
        let get = |r: u64| m.get(s!("ioctl_superio_inb"), &[r]);
        let set = |r: u64, v: u64| m.run(s!("ioctl_superio_outb"), &[r, v]);
        // Writing 0x87 twice is Nuvoton's documented knock to enter configuration mode.
        m.run(s!("ioctl_pio_outb"), &[port, 0x87])?;
        m.run(s!("ioctl_pio_outb"), &[port, 0x87])?;
        let id = (get(0x20)? as u16) << 8 | get(0x21)? as u16;
        if chip_name(id).is_none() {
            return Some((id, None));
        }
        m.run(s!("ioctl_find_bars"), &[])?; // lets the module reach the monitoring ports
        set(0x07, 0x0B)?; // device 0x0B = hardware monitor
        let base = m.get(s!("ioctl_superio_inw"), &[0x60])? as u16 & 0xFFF8;
        // Some firmware locks the monitoring ports; bit 4 of 0x28 is that lock.
        let lock = get(0x28)?;
        if lock & 0x10 != 0 {
            set(0x28, lock & !0x10)?;
        }
        Some((id, (base >= 0x100 && base != 0xFFF8).then_some(base)))
    }

    /// Registers are grouped in banks: pick the bank through register 0x4E, then read.
    fn reg(&self, addr: u16) -> Option<u8> {
        let (sel, data) = (self.base as u64 + 5, self.base as u64 + 6);
        let out = |p: u64, v: u64| self.m.run(s!("ioctl_pio_outb"), &[p, v]);
        out(sel, 0x4E)?;
        out(data, (addr >> 8) as u64)?;
        out(sel, (addr & 0xFF) as u64)?;
        self.m.get(s!("ioctl_pio_inb"), &[data]).map(|v| v as u8)
    }

    /// Fans that have turned at least once. An empty header also reads 0, so listing it
    /// from the start would look like a dead fan.
    pub fn read(&mut self) -> Vec<Fan> {
        let raw = self.isa.take(50, || {
            Some(FAN_COUNT.map(|a| Some((self.reg(a)?, self.reg(a + 1)?)).and_then(|(h, l)| rpm(h, l))))
        });
        let mut out = vec![];
        for (i, v) in raw.unwrap_or_default().into_iter().enumerate() {
            let Some(v) = v else { continue };
            self.seen[i] |= v > 0.0;
            if self.seen[i] {
                out.push(Fan { name: self.names[i], rpm: v });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_counts() {
        // 1,350,000 / 1350 = 1000 RPM; 1350 = 42 × 32 + 6
        assert_eq!(rpm(42, 6), Some(1000.0));
        assert_eq!(rpm(42, 6 | 0xE0), Some(1000.0)); // the top bits of the low byte aren't data
        assert_eq!(rpm(0xFF, 0x1F), Some(0.0)); // stopped
        assert_eq!(rpm(0, 3), None); // noise
    }

    #[test]
    fn knows_the_chip_family() {
        assert_eq!(chip_name(0xD802), Some("NCT6799D"));
        assert_eq!(chip_name(0xD42B), Some("NCT6798D"));
        assert_eq!(chip_name(0xFFFF), None);
        assert_eq!(chip_name(0x8689), None); // ITE chip on Gigabyte boards
    }
}
