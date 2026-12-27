//! Electricity use and its cost at Saudi residential rates.
//!
//! No sensor reports what the whole PC draws from the wall, so this adds what can be
//! measured (GPU, and CPU with admin access) to an allowance the user picks, then
//! accounts for power supply losses. The page calls the result an estimate.

use std::collections::BTreeMap;
use std::path::PathBuf;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub const VAT: f64 = 1.15;
/// A typical 80 Plus Gold supply at desktop loads: 12% is lost as heat.
const PSU_EFFICIENCY: f32 = 0.88;

/// Calendar day as yyyymmdd, which sorts and compares naturally.
pub type Day = u32;

/// Halalas per kWh before VAT. `heavy` = the household is past 6,000 kWh this month.
/// The day decides the rate, so days before a price change keep their old cost.
pub fn rate(day: Day, heavy: bool) -> f64 {
    match (day >= 2027_01_01, heavy) {
        (false, false) => 18.0,
        (false, true) => 30.0,
        (true, false) => 21.0,
        (true, true) => 33.0,
    }
}

pub fn cost(day: Day, kwh: f64, heavy: bool) -> f64 {
    kwh * rate(day, heavy) / 100.0 * VAT
}

/// Cost of a whole month's use. Unlike `cost`, this device alone may cross 6,000 kWh,
/// and then only the part above it is charged at the higher rate.
pub fn month_cost(day: Day, kwh: f64, heavy: bool) -> f64 {
    const TIER: f64 = 6000.0;
    if heavy {
        return cost(day, kwh, true);
    }
    cost(day, kwh.min(TIER), false) + cost(day, (kwh - TIER).max(0.0), true)
}

pub fn today() -> Day {
    let t = unsafe { GetLocalTime() };
    t.wYear as u32 * 10000 + t.wMonth as u32 * 100 + t.wDay as u32
}

pub fn day_before(d: Day) -> Day {
    let (y, m, day) = (d / 10000, d / 100 % 100, d % 100);
    if day > 1 {
        return d - 1;
    }
    let (y, m) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = match m {
        2 => 28 + leap as u32,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    y * 10000 + m * 100 + last
}

/// Watts by part. `loss` is what the power supply turns into heat.
#[derive(Clone, Copy, Default)]
pub struct Draw {
    pub cpu: f32,
    pub cpu_guessed: bool,
    pub gpu: f32,
    pub rest: f32,
    pub loss: f32,
}

impl Draw {
    pub fn new(cpu: Option<f32>, cpu_load: Option<f32>, gpu: Option<f32>, rest: f32) -> Self {
        // Without admin there's no CPU power reading, so guess from load:
        // roughly 25 W idle to 90 W flat out for a desktop chip.
        let c = cpu.unwrap_or(25.0 + cpu_load.unwrap_or(0.0) * 0.65);
        let g = gpu.unwrap_or(0.0);
        let dc = c + g + rest;
        Draw { cpu: c, cpu_guessed: cpu.is_none(), gpu: g, rest, loss: dc / PSU_EFFICIENCY - dc }
    }

    pub fn wall(&self) -> f32 {
        self.cpu + self.gpu + self.rest + self.loss
    }
}

#[derive(Default)]
pub struct Energy {
    pub days: BTreeMap<Day, f64>, // kWh
    last: Option<u64>,
    saved: u64,
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Tach").join("energy.csv"))
}

fn parse(text: &str) -> BTreeMap<Day, f64> {
    text.lines()
        .filter_map(|l| {
            let (d, k) = l.split_once(',')?;
            let k: f64 = k.trim().parse().ok()?;
            Some((d.trim().parse().ok()?, k)).filter(|_| k.is_finite() && k >= 0.0)
        })
        .collect()
}

impl Energy {
    pub fn load() -> Self {
        let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        Energy { days: parse(&text), ..Default::default() }
    }

    pub fn add(&mut self, day: Day, tick: u64, watts: f32) {
        if let Some(last) = self.last.replace(tick) {
            let ms = tick.saturating_sub(last);
            // The clock keeps counting through sleep. A long gap means the PC was
            // asleep, not that it drew this many watts for eight hours.
            if ms <= 30_000 {
                *self.days.entry(day).or_default() += watts as f64 * ms as f64 / 3.6e9;
            }
        }
        if tick.saturating_sub(self.saved) > 60_000 {
            self.saved = tick;
            self.save();
        }
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if self.days.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let text: String = self.days.iter().map(|(d, k)| format!("{d},{k:.6}\n")).collect();
        // Write beside, then swap in: a crash mid-write can't destroy the history.
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    pub fn on(&self, d: Day) -> f64 {
        self.days.get(&d).copied().unwrap_or(0.0)
    }

    /// (kWh, SAR) for the month containing `d`.
    pub fn month(&self, d: Day, heavy: bool) -> (f64, f64) {
        let m = d / 100 * 100;
        self.days.range(m..m + 100).fold((0.0, 0.0), |(k, c), (day, kwh)| (k + kwh, c + cost(*day, *kwh, heavy)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_changes_on_new_year() {
        assert!((cost(2026_12_31, 100.0, false) - 20.70).abs() < 1e-9); // 100 × 0.18 × 1.15
        assert!((cost(2027_01_01, 100.0, false) - 24.15).abs() < 1e-9); // 100 × 0.21 × 1.15
        assert!((cost(2026_12_31, 100.0, true) - 34.50).abs() < 1e-9);
        assert!((cost(2027_01_01, 100.0, true) - 37.95).abs() < 1e-9);
    }

    #[test]
    fn a_big_month_is_split_between_the_two_rates() {
        assert!((month_cost(2026_12_01, 50.54, false) - 10.46).abs() < 0.005);
        assert!((month_cost(2027_01_01, 50.54, false) - 12.21).abs() < 0.005);
        // 6000 × 0.18 + 1000 × 0.30 = 1380, plus VAT
        assert!((month_cost(2026_12_01, 7000.0, false) - 1380.0 * 1.15).abs() < 1e-6);
        assert!((month_cost(2026_12_01, 100.0, true) - 34.5).abs() < 1e-9);
    }

    #[test]
    fn counts_energy_but_not_sleep() {
        let mut e = Energy { saved: u64::MAX, ..Default::default() };
        for s in 0..=3600u64 {
            e.add(2026_12_27, s * 1000, 500.0);
        }
        assert!((e.on(2026_12_27) - 0.5).abs() < 1e-6); // 500 W for an hour
        e.add(2026_12_27, 3600_000 * 9, 500.0); // eight hours asleep
        assert!((e.on(2026_12_27) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn month_uses_each_days_rate_and_stops_at_its_edges() {
        let e = Energy { days: parse("20261130,5\n20261201,1\n20261231,1\n20270101,7\nbad\n20261205,NaN\n"), ..Default::default() };
        let (k, c) = e.month(2026_12_15, false);
        assert_eq!(k, 2.0);
        assert!((c - 0.414).abs() < 1e-9);
    }

    #[test]
    fn walks_back_over_month_ends() {
        assert_eq!(day_before(2027_01_01), 2026_12_31);
        assert_eq!(day_before(2028_03_01), 2028_02_29);
        assert_eq!(day_before(2027_03_01), 2027_02_28);
    }

    #[test]
    fn wall_draw_includes_supply_loss() {
        let d = Draw::new(Some(60.0), None, Some(200.0), 60.0);
        assert!((d.wall() - 320.0 / 0.88).abs() < 0.01);
        assert!(!d.cpu_guessed);
    }
}
