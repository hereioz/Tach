# Tach

A lightweight PC monitor for Windows, written in Rust. One small `.exe`, no installer, no browser engine.

![The Tach dashboard](docs/screenshot.png)

- **Dashboard:** CPU and GPU load, temperature, clock and power, with 1, 5 and 15 minute charts
- **Sensors:** load per thread, motherboard fan speeds, plus lowest and highest readings since start
- **Processes:** grouped by app, sorted by CPU or memory
- **Electricity:** estimated watts, kWh and cost at Saudi residential rates
- **Search (Ctrl+K):** type to find any page, live reading or setting
- **Graphs:** click any reading to graph it, hover for exact values, scroll to zoom from 1 to 15 minutes
- **Calculator:** type watts, hours and days to get the monthly cost of any device
- **Game overlay:** Ctrl+Alt+O, for windowed and borderless games

## Build

```powershell
cargo build --release
```

The program is `target\release\tach.exe`. If linking fails with error 1104, the folder path is too long; move the project somewhere shorter.

## What needs admin

CPU temperature, package power and motherboard fan speeds sit in registers only a kernel driver can read. They need the [PawnIO](https://pawnio.eu) driver and Tach running as admin. CPU readings need an AMD Ryzen chip, and fans need a Nuvoton NCT67xx chip (common on ASUS and ASRock boards). Fan speeds are only read, never changed. Everything else works without it. GPU readings need an NVIDIA card.

## Electricity estimate

Wall power = (CPU + GPU + an allowance you choose for the rest) ÷ 0.88, which assumes 12% lost in the power supply. Without admin, CPU power is guessed from load. Time asleep and time when Tach is closed are not counted.

| Per kWh, before 15% VAT | Up to 6,000 kWh a month | Above |
|---|---|---|
| Until 31 December 2026 | 18 halalas | 30 halalas |
| From 1 January 2027 | 21 halalas | 33 halalas |

The rates are in `rate()` in `src/energy.rs`. The fixed monthly fee is left out, because it doesn't depend on the PC.

## Code map

| File | Job |
|---|---|
| `main.rs` | Window, tray icon, hotkey, overlay window |
| `ui.rs` | Every page |
| `gfx.rs` | Shapes and text (GDI+ and GDI) |
| `sensors.rs` | Background thread that reads the system |
| `gpu.rs`, `ryzen.rs`, `fans.rs` | NVIDIA, AMD and fan readings |
| `palette.rs` | Search box. `DESIGN.md` has the design rules |
| `pawn.rs` | Client for the PawnIO driver |
| `energy.rs` | Power estimate, rates, history |

Settings and electricity history are in `%APPDATA%\Tach`.

The `.bin` files in `assets` are signed modules from the PawnIO.Modules project (LGPL 2.1 or later), taken from LibreHardwareMonitorLib 0.9.6.

Their source is at [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules). `DESIGN.md` is adapted from [VoltAgent/awesome-design-md](https://github.com/VoltAgent/awesome-design-md) (MIT). Both licences are in `licenses`.

## License

Tach's own code is under the [MIT License](LICENSE). The PawnIO modules in `assets` stay under LGPL 2.1.
