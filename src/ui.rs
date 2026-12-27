//! The pages. Immediate mode: every paint draws the whole page from current state and
//! records which rectangles are clickable. There is no widget tree to keep in sync.

use crate::energy::{self, Draw, Energy};
use crate::gfx::*;
use crate::palette::{keycap, Palette};
use crate::sensors::{CpuSensor, Snapshot};
use crate::settings::Settings;
use crate::specs::Specs;
use crate::util::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Dashboard,
    Sensors,
    Processes,
    Electricity,
    Calculator,
    System,
    Settings,
}

pub const PAGES: [(Page, &str, &str); 7] = [
    (Page::Dashboard, "Dashboard", "\u{E9D9}"),
    (Page::Sensors, "Sensors", "\u{E9CA}"),
    (Page::Processes, "Processes", "\u{E71D}"),
    (Page::Electricity, "Electricity", "\u{E945}"),
    (Page::Calculator, "Calculator", "\u{E8EF}"),
    (Page::System, "System", "\u{E977}"),
    (Page::Settings, "Settings", "\u{E713}"),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Go(Page),
    Range(u8),
    Graph(u8),
    Series(u8),
    ResetPeaks,
    ClearFilter,
    Search,
    Close,
    Cmd(u8),
    Nothing,
    SortMem(bool),
    Elevate,
    Overlay,
    Tray,
    Autostart,
    Fahrenheit(bool),
    Theme(u8),
    Interval(u8),
    Corner(u8),
    CopySpecs,
    CopyRow(u8),
    Rest(u8),
    Heavy(bool),
    Field(u8),
    Step(u8, bool),
    Slide(u8),
    Preset(u8),
    ThisPc,
}

/// Colours follow DESIGN.md: near-black surfaces told apart by thin borders, never shadows.
/// White (black in light mode) marks actions; hues are kept for data and warnings.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub panel: Color,
    pub hover: Color,
    pub line: Color,
    pub strong: Color, // borders of things you can type in or press
    pub track: Color,
    pub text: Color,
    pub dim: Color,
    pub primary: Color,
    pub on_primary: Color,
    pub cpu: Color,
    pub gpu: Color,
    pub rest: Color,
    pub hot: Color,
    pub good: Color,
}

pub const DARK: Theme = Theme {
    dark: true,
    bg: 0x07080A,
    panel: 0x0D0D0D,
    hover: 0x18191A,
    line: 0x242728,
    strong: 0x3A3C3E,
    track: 0x242728,
    text: 0xF4F4F6,
    dim: 0x9C9C9D,
    primary: 0xFFFFFF,
    on_primary: 0x000000,
    cpu: 0x2F95D8,
    gpu: 0xE0662F,
    rest: 0x1FA877,
    hot: 0xFF6161,
    good: 0x59D499,
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: 0xF5F5F6,
    panel: 0xFFFFFF,
    hover: 0xEEEEF0,
    line: 0xE2E3E5,
    strong: 0xC3C5C8,
    track: 0xE4E5E8,
    text: 0x101113,
    dim: 0x5B5D61,
    primary: 0x101113,
    on_primary: 0xFFFFFF,
    cpu: 0x257DE0,
    gpu: 0xE0601C,
    rest: 0x00A083,
    hot: 0xC92F30,
    good: 0x0B8457,
};

/// What the dashboard graph can show. Each is a pair of lines sharing one scale.
pub const GRAPHS: [(&str, [&str; 2], Unit); 7] = [
    ("Load", ["CPU", "GPU"], Unit::Percent),
    ("Temperature", ["CPU", "GPU"], Unit::Temp),
    ("Power", ["CPU", "GPU"], Unit::Watt),
    ("Clock", ["CPU", "GPU"], Unit::Mhz),
    ("Memory", ["RAM", "VRAM"], Unit::Percent),
    ("Network", ["Down", "Up"], Unit::Rate),
    ("Drives", ["Read", "Write"], Unit::Rate),
];

fn graph_values(s: &Snapshot) -> [[Option<f32>; 2]; GRAPHS.len()] {
    let g = s.gpu.as_ref();
    let pct = |used: f32, total: f32| (total > 0.0).then(|| used / total * 100.0);
    [
        [s.cpu_load, g.and_then(|g| g.load)],
        [s.cpu_temp, g.and_then(|g| g.temp)],
        [s.cpu_power, g.and_then(|g| g.power)],
        [s.cpu_clock, g.and_then(|g| g.clock)],
        [pct(s.ram_used, s.ram_total), g.and_then(|g| pct(g.mem_used, g.mem_total))],
        [s.net_down, s.net_up],
        [s.disk_read, s.disk_write],
    ]
}

/// Smallest tidy axis limit above `v`, so the four grid steps are readable numbers.
fn nice_top(v: f32) -> f32 {
    let base = 10f32.powf(v.max(1.0).log10().floor());
    [1.0, 2.0, 4.0, 6.0, 8.0, 10.0].into_iter().map(|m| m * base).find(|t| *t >= v).unwrap_or(base * 10.0)
}

/// Which graph shows each row of the Sensors page.
const ROW_GRAPH: [Option<u8>; METRICS.len()] =
    [Some(0), Some(1), Some(3), Some(2), Some(0), Some(1), Some(3), Some(2), None, Some(4), Some(4), Some(5), Some(5)];

/// Starting points for the calculator. Rough typical figures, and the page says so.
const PRESETS: [(&str, u32); 5] = [("Laptop", 60), ("TV", 100), ("Console", 200), ("AC", 1800), ("Heater", 2000)];

const SLIDER_WATTS: f32 = 3000.0;

fn card(p: &Pen, r: Rect, t: &Theme) {
    p.fill(r, 10.0, t.panel);
    p.outline(rect(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), 10.0, 1.0, t.line);
}

/// Order of the rows on the Sensors page.
#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Percent,
    Temp,
    Mhz,
    Watt,
    Bytes,
    Rate,
}

const METRICS: [(&str, &str, Unit); 13] = [
    ("Processor", "Load", Unit::Percent),
    ("", "Temperature", Unit::Temp),
    ("", "Clock", Unit::Mhz),
    ("", "Package power", Unit::Watt),
    ("Graphics", "Load", Unit::Percent),
    ("", "Temperature", Unit::Temp),
    ("", "Clock", Unit::Mhz),
    ("", "Board power", Unit::Watt),
    ("", "Fan", Unit::Percent),
    ("", "Video memory", Unit::Bytes),
    ("System", "Memory", Unit::Bytes),
    ("", "Download", Unit::Rate),
    ("", "Upload", Unit::Rate),
];

fn metrics(s: &Snapshot) -> [Option<f32>; METRICS.len()] {
    let g = s.gpu.as_ref();
    [
        s.cpu_load,
        s.cpu_temp,
        s.cpu_clock,
        s.cpu_power,
        g.and_then(|g| g.load),
        g.and_then(|g| g.temp),
        g.and_then(|g| g.clock),
        g.and_then(|g| g.power),
        g.and_then(|g| g.fan),
        g.map(|g| g.mem_used),
        (s.ram_total > 0.0).then_some(s.ram_used),
        s.net_down,
        s.net_up,
    ]
}

/// 1234567.891 → "1,234,567.89"
fn money(v: f64) -> String {
    let s = format!("{v:.2}");
    let (whole, cents) = s.split_once('.').unwrap_or((&s, "00"));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{out}.{cents}")
}

struct Point {
    tick: u64,
    v: [[Option<f32>; 2]; GRAPHS.len()],
}

pub struct Ui {
    pub page: Page,
    pub set: Settings,
    pub specs: Specs,
    pub autostart: bool,
    pub theme: Theme,
    pub snap: Snapshot,
    pub energy: Energy,
    draw_now: Draw,
    pub mouse: (f32, f32),
    pub focus: Option<usize>,
    /// Calculator field being typed in. `true` = its text is selected, so typing replaces it.
    pub edit: Option<(usize, bool)>,
    pub scroll: f32,
    pub note: Option<(&'static str, Instant)>, // result of the last action, e.g. "Copied"
    pub palette: Option<Palette>,
    pub animate: bool, // Windows' own "animation effects" setting
    pub pressed: bool,
    pub drag: Option<u8>, // calculator slider being dragged
    sliders: [Rect; 3],
    plot: Rect,
    filter: String, // Processes page search
    eased: RefCell<HashMap<u32, f32>>,
    last_draw: Cell<Instant>,
    step: Cell<f32>,
    pub moving: Cell<bool>, // something is mid-slide, so another frame is needed
    hits: Vec<(Rect, Act)>,
    /// Areas that react to the cursor without being clickable, and their cell size.
    live: Vec<(Rect, f32, f32)>,
    history: VecDeque<Point>,
    range: u8,
    graph: usize,
    hidden: [bool; 2],
    sort_mem: bool,
    lo: [Option<f32>; METRICS.len()],
    hi: [Option<f32>; METRICS.len()],
}

/// Calculator inputs: name, hint, unit, step for the − and + buttons, highest value.
const FIELDS: [(&str, &str, &str, f64, f64); 3] = [
    ("Power", "Watts while it is in use", "W", 10.0, 100_000.0),
    ("Hours a day", "On a normal day", "hours", 1.0, 24.0),
    ("Days a month", "How many days you use it", "days", 1.0, 31.0),
];

const SIDE: f32 = 184.0;
const PAD: f32 = 24.0;
const HOT: f32 = 85.0;
const FULL: f32 = 0.92; // memory or a drive this used is worth a warning

impl Ui {
    pub fn new(set: Settings, specs: Specs, autostart: bool) -> Self {
        Ui {
            page: Page::Dashboard,
            set,
            specs,
            autostart,
            theme: DARK,
            snap: Snapshot::default(),
            energy: Energy::load(),
            draw_now: Draw::default(),
            mouse: (-1.0, -1.0),
            focus: None,
            edit: None,
            scroll: 0.0,
            note: None,
            palette: None,
            animate: true,
            pressed: false,
            drag: None,
            sliders: Default::default(),
            plot: Rect::default(),
            filter: String::new(),
            eased: RefCell::default(),
            last_draw: Cell::new(Instant::now()),
            step: Cell::new(1.0),
            moving: Cell::new(false),
            hits: vec![],
            live: vec![],
            history: VecDeque::new(),
            range: 1,
            graph: 0,
            hidden: [false; 2],
            sort_mem: false,
            lo: Default::default(),
            hi: Default::default(),
        }
    }

    pub fn push(&mut self, mut s: Snapshot) {
        for (i, v) in metrics(&s).into_iter().enumerate() {
            if let Some(v) = v {
                self.lo[i] = Some(self.lo[i].map_or(v, |m| m.min(v)));
                self.hi[i] = Some(self.hi[i].map_or(v, |m| m.max(v)));
            }
        }
        let g = s.gpu.as_ref();
        self.draw_now = Draw::new(s.cpu_power, s.cpu_load, g.and_then(|g| g.power), self.set.rest_watts as f32);
        self.energy.add(energy::today(), s.tick, self.draw_now.wall());
        self.history.push_back(Point { tick: s.tick, v: graph_values(&s) });
        while self.history.front().is_some_and(|p| p.tick + 15 * 60_000 + 5_000 < s.tick) {
            self.history.pop_front();
        }
        if s.procs.is_empty() {
            s.procs = std::mem::take(&mut self.snap.procs);
        }
        self.snap = s;
        self.sort();
    }

    fn sort(&mut self) {
        let mem = self.sort_mem;
        let key = |p: &crate::sensors::Proc| if mem { (p.mem, p.cpu) } else { (p.cpu, p.mem) };
        self.snap.procs.sort_by(|a, b| key(b).partial_cmp(&key(a)).unwrap_or(std::cmp::Ordering::Equal));
    }

    pub fn hit(&self, p: (f32, f32)) -> Option<(usize, Act)> {
        self.hits.iter().enumerate().rev().find(|(_, h)| h.0.has(p)).map(|(i, h)| (i, h.1))
    }

    /// Identifies what the cursor is over. A gaming mouse sends up to 1000 moves a second;
    /// comparing this lets the window repaint only when the picture would change.
    pub fn hover_key(&self, p: (f32, f32)) -> (Option<usize>, Option<(usize, i32, i32)>) {
        let cell = self.live.iter().position(|l| l.0.has(p)).map(|i| {
            let (r, w, h) = self.live[i];
            (i, ((p.0 - r.x) / w) as i32, ((p.1 - r.y) / h) as i32)
        });
        (self.hit(p).map(|h| h.0), cell)
    }

    pub fn focused(&self) -> Option<Act> {
        self.hits.get(self.focus?).map(|h| h.1)
    }

    pub fn move_focus(&mut self, back: bool) {
        let n = self.hits.len().max(1);
        self.focus = Some(match self.focus {
            None => 0,
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        });
    }

    /// Actions that only change what's drawn. Returns false for ones the window handles.
    pub fn apply(&mut self, a: Act) -> bool {
        self.note = None;
        match a {
            Act::Go(p) => {
                if p != self.page {
                    self.filter.clear();
                }
                self.page = p;
                self.edit = None;
                self.scroll = 0.0;
            }
            Act::Range(r) => self.range = r,
            Act::Graph(g) => {
                (self.graph, self.hidden) = (g as usize, [false; 2]);
                (self.page, self.edit) = (Page::Dashboard, None);
            }
            Act::Series(i) => {
                self.hidden[i as usize] ^= true;
                if self.hidden == [true; 2] {
                    self.hidden = [false; 2]; // an empty graph helps nobody
                }
            }
            Act::ResetPeaks => {
                (self.lo, self.hi) = (metrics(&self.snap), metrics(&self.snap));
                self.note = Some(("Lowest and highest reset", Instant::now()));
            }
            Act::ClearFilter => self.filter.clear(),
            Act::Search => self.palette = Some(Palette::default()),
            Act::Close => self.palette = None,
            Act::Nothing | Act::Cmd(_) => {}
            Act::SortMem(m) => {
                self.sort_mem = m;
                self.scroll = 0.0;
                self.sort();
            }
            Act::Fahrenheit(f) => self.set.fahrenheit = f,
            Act::Rest(w) => {
                self.set.rest_watts = w;
                let d = self.draw_now;
                self.draw_now = Draw { cpu_guessed: d.cpu_guessed, ..Draw::new(Some(d.cpu), None, Some(d.gpu), w as f32) };
            }
            Act::Heavy(h) => self.set.heavy = h,
            Act::Field(i) => self.edit = Some((i as usize, true)),
            Act::Step(i, up) => {
                let (i, (_, _, _, step, max)) = (i as usize, FIELDS[i as usize]);
                let v = self.set.calc[i].parse::<f64>().unwrap_or(0.0) + if up { step } else { -step };
                self.set.calc[i] = format!("{}", v.clamp(0.0, max));
            }
            Act::Slide(_) => {} // follows the cursor, see `drag_to`
            Act::Preset(i) => self.set.calc[0] = PRESETS[i as usize].1.to_string(),
            Act::ThisPc => {
                self.set.calc[0] = format!("{:.0}", self.draw_now.wall());
                (self.page, self.edit) = (Page::Calculator, None);
            }
            _ => return false,
        }
        true
    }

    /// A typed character. Returns true if it changed anything.
    pub fn typed(&mut self, c: char) -> bool {
        let Some((i, selected)) = self.edit else {
            // On Processes there is nothing else to type into, so no click is needed first.
            if self.page != Page::Processes || (c == ' ' && self.focus.is_some()) {
                return false;
            }
            match c {
                '\u{8}' => drop(self.filter.pop()),
                c if c.is_control() || self.filter.chars().count() >= 30 => return false,
                c => self.filter.push(c),
            }
            self.scroll = 0.0;
            return true;
        };
        let c = match c {
            // Arabic keyboards can produce these digits and this decimal mark.
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            '٫' | ',' => '.',
            _ => c,
        };
        let s = &mut self.set.calc[i];
        match c {
            '\u{8}' if selected => s.clear(),
            '\u{8}' => drop(s.pop()),
            '0'..='9' | '.' => {
                if selected {
                    s.clear();
                }
                if s.len() >= 7 || (c == '.' && s.contains('.')) {
                    return false;
                }
                s.push(c);
            }
            _ => return false,
        }
        self.edit = Some((i, false));
        true
    }

    /// The field's number, or what's wrong with it.
    fn field(&self, i: usize) -> Result<f64, String> {
        let (name, _, unit, _, max) = FIELDS[i];
        match self.set.calc[i].parse::<f64>() {
            Err(_) => Err(format!("Enter {}", name.to_lowercase())),
            Ok(v) if v > max => Err(format!("Can't be more than {max:.0} {unit}")),
            Ok(v) => Ok(v),
        }
    }

    pub fn drag_to(&mut self, x: f32) {
        let Some(i) = self.drag.map(|i| i as usize) else { return };
        let r = self.sliders[i];
        let f = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
        self.set.calc[i] = match i {
            // Squared, so everyday devices under 300 W get a third of the track.
            0 => format!("{:.0}", (f * f * SLIDER_WATTS / 10.0).round() * 10.0),
            1 => format!("{}", (f * 48.0).round() / 2.0),
            _ => format!("{:.0}", 1.0 + f * 30.0),
        };
    }

    /// Over the graph the wheel zooms through time; elsewhere it scrolls.
    pub fn wheel(&mut self, notches: f32) {
        if self.palette.is_some() {
            return self.palette_move(-notches.signum() as i32);
        }
        if self.page == Page::Dashboard && self.plot.has(self.mouse) {
            self.range = match (self.range, notches > 0.0) {
                (15, true) => 5,
                (_, true) => 1,
                (1, false) => 5,
                _ => 15,
            };
            return;
        }
        self.scroll -= notches * 96.0;
    }

    /// Left/right arrows on a slider or number.
    pub fn nudge(&mut self, up: bool) -> bool {
        let i = match (self.edit, self.focused()) {
            (Some((i, _)), _) => i as u8,
            (_, Some(Act::Slide(i))) => i,
            _ => return false,
        };
        self.apply(Act::Step(i, up))
    }

    pub fn row_text(&self, i: usize) -> Option<String> {
        self.specs.rows.get(i).map(|(_, v)| v.to_string())
    }

    pub fn hit_area(&mut self, r: Rect, a: Act) {
        self.hits.push((r, a));
    }

    /// Slides a value towards `to` over a few frames. Only runs after a click, never for
    /// sensor updates, so an idle window costs nothing extra.
    fn ease(&self, key: u32, to: f32) -> f32 {
        let mut m = self.eased.borrow_mut();
        if m.len() > 200 {
            m.clear(); // resizing makes new keys
        }
        let v = m.entry(key).or_insert(to);
        *v += (to - *v) * self.step.get();
        if (to - *v).abs() < 0.4 {
            *v = to;
        } else {
            self.moving.set(true);
        }
        *v
    }

    fn deg(&self, c: f32) -> f32 {
        if self.set.fahrenheit { c * 1.8 + 32.0 } else { c }
    }

    pub fn temp(&self, c: Option<f32>) -> String {
        c.map_or("–".into(), |c| format!("{:.0}°", self.deg(c)))
    }

    pub fn show(&self, v: Option<f32>, u: Unit) -> String {
        let Some(x) = v else { return "–".into() };
        match u {
            Unit::Percent => format!("{x:.0}%"),
            Unit::Temp => format!("{:.0} °{}", self.deg(x), if self.set.fahrenheit { 'F' } else { 'C' }),
            Unit::Mhz => format!("{:.2} GHz", x / 1000.0),
            Unit::Watt => format!("{x:.0} W"),
            Unit::Bytes => bytes(x),
            Unit::Rate => rate(v),
        }
    }

    // ---- drawing -------------------------------------------------------------

    pub fn draw(&mut self, p: &Pen, w: f32, h: f32) {
        let dt = self.last_draw.replace(Instant::now()).elapsed().as_secs_f32().min(0.016);
        self.step.set(if self.animate { 1.0 - (-dt / 0.045).exp() } else { 1.0 });
        self.moving.set(false);
        self.hits.clear();
        self.live.clear();
        // Nothing behind the search box should react to the cursor.
        let mouse = self.mouse;
        if self.palette.is_some() {
            self.mouse = (-1.0, -1.0);
        }
        self.sidebar(p, h);
        let area = rect(SIDE + PAD, 18.0, w - SIDE - PAD * 2.0, h - 18.0 - PAD);
        let title = PAGES.iter().find(|x| x.0 == self.page).unwrap().1;
        p.text(title, rect(area.x, area.y, 240.0, 32.0), Font::Bold, 20.0, Al::L, self.theme.text);
        let body = rect(area.x, area.y + 46.0, area.w, area.h - 46.0);
        match self.page {
            Page::Dashboard => {
                self.status(p, area);
                self.sensor_notice(p, area);
                self.dashboard(p, body)
            }
            Page::Sensors => {
                self.sensor_notice(p, area);
                self.sensors(p, body)
            }
            Page::Processes => self.processes(p, area, body),
            Page::Electricity => {
                self.button(p, rect(area.r() - 176.0, area.y, 176.0, 32.0), "Work out another device", Act::Go(Page::Calculator), false);
                self.electricity(p, body)
            }
            Page::Calculator => self.calculator(p, body),
            Page::System => self.system(p, area, body),
            Page::Settings => self.settings(p, body),
        }
        self.mouse = mouse;
        if self.palette.is_some() {
            self.hits.clear();
            self.live.clear();
            self.draw_palette(p, w, h);
        } else if let Some(r) = self.focus.and_then(|i| self.hits.get(i)).map(|h| h.0) {
            p.outline(rect(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0), 8.0, 2.0, self.theme.text);
        }
        if let Some((msg, _)) = self.note.filter(|n| n.1.elapsed().as_secs_f32() < 2.5) {
            let t = self.theme;
            let tw = p.width(msg, Font::Bold, 13.0) + 36.0;
            let r = rect(area.x + (area.w - tw) / 2.0, h - 64.0, tw, 36.0);
            p.fill(r, 8.0, t.primary);
            p.text(msg, r, Font::Bold, 13.0, Al::C, t.on_primary);
        }
    }

    /// One plain sentence about how the PC is doing. Clicking it graphs the cause.
    fn status(&mut self, p: &Pen, a: Rect) {
        let t = self.theme;
        let s = &self.snap;
        let gpu = s.gpu.as_ref().and_then(|g| g.temp);
        let hot = |v: Option<f32>| v.is_some_and(|v| v >= HOT);
        let (msg, bad, act) = if hot(s.cpu_temp) {
            (format!("CPU is hot, {}", self.temp(s.cpu_temp)), true, Act::Graph(1))
        } else if hot(gpu) {
            (format!("GPU is hot, {}", self.temp(gpu)), true, Act::Graph(1))
        } else if s.ram_total > 0.0 && s.ram_used / s.ram_total > FULL {
            ("Memory is almost full".into(), true, Act::Graph(4))
        } else if let Some(d) = s.drives.iter().find(|d| d.used / d.total.max(1.0) > FULL) {
            (format!("Drive {}: is almost full", d.letter), true, Act::Go(Page::System))
        } else if s.tick == 0 {
            ("Reading sensors…".into(), false, Act::Nothing)
        } else if s.cpu_temp.is_none() {
            ("No problems seen".into(), false, Act::Graph(0)) // can't vouch for a temperature we can't read
        } else {
            ("Everything looks normal".into(), false, Act::Graph(0))
        };
        let r = rect(a.x + 116.0, a.y + 2.0, p.width(&msg, Font::Ui, 13.0) + 36.0, 28.0);
        if self.hot(r) {
            p.fill(r, 14.0, t.hover);
        }
        p.outline(r, 14.0, 1.0, if bad { t.hot } else { t.line });
        if bad {
            p.text("\u{E7BA}", rect(r.x + 8.0, r.y, 16.0, r.h), Font::Icon, 12.0, Al::C, t.hot);
        } else {
            p.text("\u{E73E}", rect(r.x + 8.0, r.y, 16.0, r.h), Font::Icon, 11.0, Al::C, t.good);
        }
        p.text(&msg, rect(r.x + 28.0, r.y, r.w - 30.0, r.h), Font::Ui, 13.0, Al::L, t.text);
        self.hits.push((r, act));
    }

    fn hot(&self, r: Rect) -> bool {
        r.has(self.mouse)
    }

    fn sidebar(&mut self, p: &Pen, h: f32) {
        let t = self.theme;
        p.line((SIDE - 0.5, 0.0), (SIDE - 0.5, h), 1.0, t.line);
        let r = rect(10.0, 16.0, SIDE - 20.0, 36.0);
        p.fill(r, 8.0, if self.hot(r) { t.hover } else { t.panel });
        p.outline(r, 8.0, 1.0, if self.hot(r) { t.strong } else { t.line });
        p.text("\u{E721}", rect(r.x + 10.0, r.y, 20.0, r.h), Font::Icon, 13.0, Al::C, t.dim);
        p.text("Search", rect(r.x + 36.0, r.y, 60.0, r.h), Font::Ui, 13.0, Al::L, t.dim);
        let x = keycap(p, &t, r.r() - 8.0, r.y + 8.0, "K");
        keycap(p, &t, x - 3.0, r.y + 8.0, "Ctrl");
        self.hits.push((r, Act::Search));

        let slot = |i: usize| rect(10.0, 64.0 + i as f32 * 40.0, SIDE - 20.0, 38.0);
        let at = PAGES.iter().position(|x| x.0 == self.page).unwrap_or(0);
        let sel = slot(at);
        p.fill(rect(sel.x, self.ease(1, sel.y), sel.w, sel.h), 8.0, t.track);
        for (i, (page, name, icon)) in PAGES.into_iter().enumerate() {
            let r = slot(i);
            let on = i == at;
            if !on && self.hot(r) {
                p.fill(r, 8.0, t.hover);
            }
            let c = if on || self.hot(r) { t.text } else { t.dim };
            p.text(icon, rect(r.x + 10.0, r.y, 20.0, r.h), Font::Icon, 16.0, Al::C, c);
            p.text(name, rect(r.x + 42.0, r.y, r.w - 46.0, r.h), if on { Font::Bold } else { Font::Ui }, 14.0, Al::L, c);
            self.hits.push((r, Act::Go(page)));
        }
        let r = rect(10.0, h - 68.0, SIDE - 20.0, 54.0);
        if self.hot(r) {
            p.fill(r, 8.0, t.hover);
        }
        p.text("Game overlay", rect(r.x + 12.0, r.y + 7.0, 100.0, 20.0), Font::Ui, 13.0, Al::L, t.text);
        p.text("Ctrl+Alt+O", rect(r.x + 12.0, r.y + 27.0, 100.0, 18.0), Font::Ui, 12.0, Al::L, t.dim);
        self.pill(p, r.r() - 48.0, r.y + 17.0, self.set.overlay);
        self.hits.push((r, Act::Overlay));
    }

    fn key(&self, r: Rect) -> u32 {
        (self.page as u32) << 28 | (r.x as u32 & 0x3FFF) << 14 | (r.y as u32 & 0x3FFF)
    }

    fn pill(&self, p: &Pen, x: f32, y: f32, on: bool) {
        let t = self.theme;
        let r = rect(x, y, 38.0, 20.0);
        p.fill(r, 10.0, if on { t.primary } else { t.track });
        if !on {
            p.outline(r, 10.0, 1.0, t.strong);
        }
        let knob = self.ease(self.key(r), if on { 28.0 } else { 10.0 });
        p.dot(x + knob, y + 10.0, 6.5, if on { t.on_primary } else { t.dim });
    }

    /// `main` buttons are solid white; there is at most one on a page.
    fn button(&mut self, p: &Pen, r: Rect, label: &str, a: Act, main: bool) {
        let t = self.theme;
        let hot = self.hot(r);
        if main {
            p.fill(r, 8.0, if hot { t.dim } else { t.primary });
        } else {
            p.fill(r, 8.0, if hot && self.pressed { t.track } else if hot { t.hover } else { t.panel });
            p.outline(r, 8.0, 1.0, t.strong);
        }
        p.text(label, r, Font::Bold, 13.0, Al::C, if main { t.on_primary } else { t.text });
        self.hits.push((r, a));
    }

    /// A small rounded choice. Returns where the next one goes.
    fn chip(&mut self, p: &Pen, x: f32, y: f32, label: &str, a: Act, on: bool) -> f32 {
        let t = self.theme;
        let r = rect(x, y, p.width(label, Font::Bold, 12.0) + 20.0, 28.0);
        if on || self.hot(r) {
            p.fill(r, 14.0, if on { t.track } else { t.hover });
        }
        // Tabs read as tabs because they sit in a row with one lit; these stand alone.
        let alone = matches!(a, Act::Preset(_) | Act::ThisPc | Act::ResetPeaks);
        if alone {
            p.outline(r, 14.0, 1.0, t.strong);
        }
        p.text(label, r, if on { Font::Bold } else { Font::Ui }, 12.0, Al::C, if on || self.hot(r) { t.text } else { t.dim });
        self.hits.push((r, a));
        r.r() + if alone { 6.0 } else { 2.0 }
    }

    /// Lights up an area under the cursor and makes it clickable.
    fn tappable(&mut self, p: &Pen, r: Rect, a: Act) {
        if self.hot(r) {
            p.fill(r, 8.0, self.theme.hover);
        }
        self.hits.push((r, a));
    }

    /// A row of mutually exclusive options. Returns its left edge.
    fn segments(&mut self, p: &Pen, right: f32, y: f32, each: f32, opts: &[(&str, Act, bool)]) -> f32 {
        let t = self.theme;
        let x = right - each * opts.len() as f32;
        let frame = rect(x - 3.0, y, right - x + 6.0, 30.0);
        p.fill(frame, 8.0, t.bg);
        p.outline(frame, 8.0, 1.0, t.line);
        if let Some(i) = opts.iter().position(|o| o.2) {
            let sx = self.ease(self.key(frame), x + i as f32 * each);
            p.fill(rect(sx, y + 3.0, each, 24.0), 6.0, t.track);
        }
        for (i, (label, act, on)) in opts.iter().enumerate() {
            let r = rect(x + i as f32 * each, y + 3.0, each, 24.0);
            if !*on && self.hot(r) {
                p.fill(r, 6.0, t.hover);
            }
            p.text(label, r, if *on { Font::Bold } else { Font::Ui }, 12.0, Al::C, if *on { t.text } else { t.dim });
            self.hits.push((r, *act));
        }
        x
    }

    /// Says why CPU temperature is blank, next to the control that fixes it.
    fn sensor_notice(&mut self, p: &Pen, a: Rect) {
        let msg = match self.snap.cpu_sensor {
            CpuSensor::Ok => return,
            CpuSensor::NeedsAdmin => "CPU temperature and fans need admin access",
            CpuSensor::NoDriver => "CPU temperature needs the PawnIO driver (pawnio.eu)",
            CpuSensor::Unsupported => "CPU temperature is only supported on AMD Ryzen",
        };
        let mut right = a.r();
        if self.snap.cpu_sensor == CpuSensor::NeedsAdmin {
            self.button(p, rect(right - 132.0, a.y, 132.0, 32.0), "Restart as admin", Act::Elevate, true);
            right -= 146.0;
        }
        p.text(msg, rect(right - 330.0, a.y, 330.0, 32.0), Font::Ui, 13.0, Al::R, self.theme.dim);
    }

    fn gauge(&self, p: &Pen, cx: f32, cy: f32, frac: Option<f32>, value: &str, caption: &str, c: Color) {
        let t = self.theme;
        p.arc(cx, cy, 58.0, 135.0, 270.0, 9.0, t.track);
        if let Some(f) = frac.map(|f| f.clamp(0.0, 1.0)).filter(|f| *f > 0.004) {
            p.arc(cx, cy, 58.0, 135.0, 270.0 * f, 9.0, c);
        }
        p.text(value, rect(cx - 50.0, cy - 24.0, 100.0, 44.0), Font::Digits, 32.0, Al::C, if frac.is_some() { t.text } else { t.dim });
        p.text(caption, rect(cx - 50.0, cy + 38.0, 100.0, 20.0), Font::Ui, 12.0, Al::C, t.dim);
    }

    fn device(&mut self, p: &Pen, r: Rect, name: &str, kind: &str, load: Option<f32>, temp: Option<f32>, c: Color, stats: &[(&str, String, Act)]) {
        let t = self.theme;
        card(p, r, &t);
        p.text(name, rect(r.x + 20.0, r.y + 14.0, r.w - 120.0, 22.0), Font::Bold, 14.0, Al::L, t.text);
        p.text(kind, rect(r.r() - 100.0, r.y + 14.0, 80.0, 22.0), Font::Ui, 13.0, Al::R, t.dim);
        let cy = r.y + 126.0;
        for (cx, g) in [(r.x + 84.0, 0), (r.x + 226.0, 1)] {
            self.tappable(p, rect(cx - 68.0, cy - 72.0, 136.0, 138.0), Act::Graph(g));
        }
        self.gauge(p, r.x + 84.0, cy, load.map(|l| l / 100.0), &load.map_or("–".into(), |l| format!("{l:.0}%")), "Load", c);
        let hot = temp.is_some_and(|v| v >= HOT);
        self.gauge(p, r.x + 226.0, cy, temp.map(|v| v / 100.0), &self.temp(temp), if hot { "Running hot" } else { "Temperature" }, if hot { t.hot } else { c });
        let x = r.x + 304.0;
        for (i, (k, v, act)) in stats.iter().enumerate() {
            let cell = rect(x, r.y + 48.0 + i as f32 * 39.0, r.r() - x - 6.0, 38.0);
            self.tappable(p, cell, *act);
            p.text(k, rect(x + 8.0, cell.y + 3.0, cell.w - 8.0, 16.0), Font::Ui, 12.0, Al::L, t.dim);
            p.text(v, rect(x + 8.0, cell.y + 17.0, cell.w - 8.0, 20.0), Font::Digits, 14.0, Al::L, t.text);
        }
    }

    fn dashboard(&mut self, p: &Pen, a: Rect) {
        let t = self.theme;
        let s = self.snap.clone();
        let g = s.gpu.clone().unwrap_or_default();
        let (gap, top) = (16.0, 216.0);
        let half = (a.w - gap) / 2.0;
        let busiest = s.cores.iter().copied().reduce(f32::max);
        self.device(p, rect(a.x, a.y, half, top), &self.specs.cpu_short.clone(), "CPU", s.cpu_load, s.cpu_temp, t.cpu, &[
            ("Clock", self.show(s.cpu_clock, Unit::Mhz), Act::Graph(3)),
            ("Power", self.show(s.cpu_power, Unit::Watt), Act::Graph(2)),
            ("Busiest thread", self.show(busiest, Unit::Percent), Act::Go(Page::Sensors)),
            match s.fans.iter().find(|f| f.name == "CPU fan") {
                Some(f) => ("Fan", format!("{:.0} RPM", f.rpm), Act::Go(Page::Sensors)),
                None => ("Processes", s.proc_count.to_string(), Act::Go(Page::Processes)),
            },
        ]);
        let vram = if g.mem_total > 0.0 { format!("{:.1} / {:.0} GB", g.mem_used / GB, g.mem_total / GB) } else { "–".into() };
        self.device(p, rect(a.x + half + gap, a.y, half, top), &self.specs.gpu_short.clone(), "GPU", g.load, g.temp, t.gpu, &[
            ("Clock", self.show(g.clock, Unit::Mhz), Act::Graph(3)),
            ("Power", self.show(g.power, Unit::Watt), Act::Graph(2)),
            ("VRAM", vram, Act::Graph(4)),
            ("Fan", if g.fan == Some(0.0) { "Off".into() } else { self.show(g.fan, Unit::Percent) }, Act::Go(Page::Sensors)),
        ]);
        let y = a.y + top + gap;
        let side = 292.0;
        self.chart(p, rect(a.x, y, a.w - side - gap, a.b() - y));
        self.system_panel(p, rect(a.r() - side, y, side, a.b() - y), &s);
    }

    fn chart(&mut self, p: &Pen, r: Rect) {
        let t = self.theme;
        card(p, r, &t);
        let (k, rg) = (self.graph, self.range);
        let (_, names, unit) = GRAPHS[k];
        let colors = [if k == 4 { t.rest } else { t.cpu }, t.gpu];
        let mut x = r.x + 12.0;
        for (i, g) in GRAPHS.iter().enumerate() {
            x = self.chip(p, x, r.y + 10.0, g.0, Act::Graph(i as u8), i == k);
        }
        self.segments(p, r.r() - 15.0, r.y + 46.0, 50.0, &[("1 min", Act::Range(1), rg == 1), ("5 min", Act::Range(5), rg == 5), ("15 min", Act::Range(15), rg == 15)]);

        let plot = rect(r.x + 66.0, r.y + 92.0, r.w - 86.0, r.h - 124.0);
        self.plot = plot;
        self.live.push((plot, 4.0, 24.0));
        // Plot against real time rather than sample number: sampling slows down in the
        // background, and equal spacing would silently distort the time axis.
        let span = rg as f32 * 60_000.0;
        let end = self.snap.tick;
        let first = self.history.partition_point(|h| ((end - h.tick) as f32) > span).saturating_sub(1);
        let shown = |i: usize| !self.hidden[i];
        let peak = self.history.range(first..).flat_map(|h| (0..2).filter(|i| shown(*i)).filter_map(|i| h.v[k][i])).reduce(f32::max);
        let top = match unit {
            Unit::Percent | Unit::Temp => 100.0,
            Unit::Watt => nice_top(peak.unwrap_or(0.0).max(80.0)),
            Unit::Mhz => nice_top(peak.unwrap_or(0.0).max(4000.0)),
            _ => nice_top(peak.unwrap_or(0.0).max(100_000.0)),
        };
        for i in 0..5 {
            let v = top * (1.0 - i as f32 / 4.0);
            let y = (plot.y + plot.h * i as f32 / 4.0).round() + 0.5;
            p.line((plot.x, y), (plot.r(), y), 1.0, t.line);
            let label = match unit {
                Unit::Temp => self.temp(Some(v)),
                Unit::Mhz => format!("{:.1} GHz", v / 1000.0),
                Unit::Rate if v >= 1e6 => format!("{} MB/s", v / 1e6),
                _ => self.show(Some(v), unit),
            };
            p.text(&label, rect(r.x + 4.0, y - 9.0, 54.0, 18.0), Font::Ui, 11.0, Al::R, t.dim);
        }
        p.text(&format!("{rg} min ago"), rect(plot.x, plot.b() + 6.0, 100.0, 18.0), Font::Ui, 11.0, Al::L, t.dim);
        p.text("Scroll to zoom", rect(plot.x + 100.0, plot.b() + 6.0, plot.w - 200.0, 18.0), Font::Ui, 11.0, Al::C, t.dim);
        p.text("Now", rect(plot.r() - 60.0, plot.b() + 6.0, 60.0, 18.0), Font::Ui, 11.0, Al::R, t.dim);

        let px = |pt: &Point| plot.r() - (end - pt.tick) as f32 / span * plot.w;
        let xy = |pt: &Point, i: usize| pt.v[k][i].map(|v| (px(pt), plot.b() - v.clamp(0.0, top) / top * plot.h));
        p.clip(rect(plot.x, plot.y - 2.0, plot.w + 2.0, plot.h + 4.0), || {
            for i in [1, 0] {
                if shown(i) {
                    p.polyline(self.history.range(first..).map(|h| xy(h, i)), 2.0, colors[i]);
                }
            }
        });
        if peak.is_none() {
            let why = if self.snap.cpu_sensor == CpuSensor::NeedsAdmin && matches!(k, 1 | 2) { "No readings. CPU temperature and power need admin access" } else { "No readings yet" };
            p.text(why, plot, Font::Ui, 13.0, Al::C, t.dim);
        }

        // The legend is also a pair of switches.
        let mut x = r.x + 16.0;
        for i in 0..2 {
            let v = self.history.back().and_then(|h| h.v[k][i]);
            let label = format!("{}  {}", names[i], self.show(v, unit));
            let b = rect(x, r.y + 48.0, p.width(&label, Font::Ui, 13.0) + 32.0, 26.0);
            self.tappable(p, b, Act::Series(i as u8));
            let on = !self.hidden[i];
            if on {
                p.dot(b.x + 13.0, b.y + 13.0, 4.5, colors[i]);
            } else {
                p.outline(rect(b.x + 9.0, b.y + 9.0, 8.0, 8.0), 4.0, 1.5, t.dim);
            }
            p.text(&label, rect(b.x + 24.0, b.y, b.w - 24.0, b.h), Font::Ui, 13.0, Al::L, if on { t.text } else { t.dim });
            x = b.r() + 4.0;
        }

        if !plot.has(self.mouse) {
            return;
        }
        let near = self.history.range(first..).min_by_key(|h| ((px(h) - self.mouse.0).abs() * 10.0) as u32);
        let Some(h) = near.filter(|h| px(h) >= plot.x - 1.0) else { return };
        let x = px(h);
        p.line((x, plot.y), (x, plot.b()), 1.0, t.strong);
        for i in 0..2 {
            if let Some((x, y)) = xy(h, i).filter(|_| !self.hidden[i]) {
                p.dot(x, y, 6.0, t.panel);
                p.dot(x, y, 4.0, colors[i]);
            }
        }
        let ago = (end - h.tick) / 1000;
        let when = match ago {
            0 => "Now".into(),
            1..60 => format!("{ago} s ago"),
            _ => format!("{} min {} s ago", ago / 60, ago % 60),
        };
        let lines: Vec<usize> = (0..2).filter(|i| !self.hidden[*i]).collect();
        let (bw, bh) = (150.0, 34.0 + lines.len() as f32 * 20.0);
        // Flip to the other side near the right edge so the box never leaves the graph.
        let bx = if x + 14.0 + bw > plot.r() { x - 14.0 - bw } else { x + 14.0 };
        let b = rect(bx, (self.mouse.1 - bh / 2.0).clamp(plot.y, (plot.b() - bh).max(plot.y)), bw, bh);
        p.fill(b, 8.0, t.hover);
        p.outline(b, 8.0, 1.0, t.strong);
        p.text(&when, rect(b.x + 12.0, b.y + 6.0, bw - 24.0, 18.0), Font::Ui, 12.0, Al::L, t.dim);
        for (n, i) in lines.into_iter().enumerate() {
            let y = b.y + 26.0 + n as f32 * 20.0;
            p.dot(b.x + 16.0, y + 10.0, 4.0, colors[i]);
            p.text(names[i], rect(b.x + 27.0, y, 50.0, 20.0), Font::Ui, 12.0, Al::L, t.text);
            p.text(&self.show(h.v[k][i], unit), rect(b.x + 60.0, y, bw - 72.0, 20.0), Font::Digits, 13.0, Al::R, t.text);
        }
    }

    fn meter(&self, p: &Pen, x: f32, y: f32, w: f32, frac: f32) {
        let t = self.theme;
        p.fill(rect(x, y, w, 6.0), 3.0, t.track);
        let f = frac.clamp(0.0, 1.0);
        if f > 0.0 {
            p.fill(rect(x, y, (w * f).max(6.0), 6.0), 3.0, if f > FULL { t.hot } else { t.dim });
        }
    }

    fn system_panel(&mut self, p: &Pen, r: Rect, s: &Snapshot) {
        let t = self.theme;
        card(p, r, &t);
        self.tappable(p, rect(r.x + 8.0, r.y + 8.0, r.w - 16.0, 48.0), Act::Graph(4));
        self.tappable(p, rect(r.x + 8.0, r.y + 66.0, r.w - 16.0, 66.0), Act::Graph(5));
        self.tappable(p, rect(r.x + 8.0, r.y + 134.0 + 6.0, r.w - 16.0, 66.0), Act::Graph(6));
        let (x, w) = (r.x + 20.0, r.w - 40.0);
        let mut y = r.y + 14.0;
        let pair = |y: f32, k: &str, v: &str| {
            p.text(k, rect(x, y, w * 0.45, 22.0), Font::Bold, 13.0, Al::L, t.text);
            p.text(v, rect(x + w * 0.3, y, w * 0.7, 22.0), Font::Digits, 13.0, Al::R, t.text);
        };
        pair(y, "Memory", &format!("{:.1} / {:.1} GB", s.ram_used / GB, s.ram_total / GB));
        self.meter(p, x, y + 28.0, w, if s.ram_total > 0.0 { s.ram_used / s.ram_total } else { 0.0 });
        y += 48.0;
        p.line((x, y), (x + w, y), 1.0, t.line);
        y += 10.0;
        let flow = |y: f32, k: &str, a: (&str, Option<f32>), b: (&str, Option<f32>)| {
            p.text(k, rect(x, y, w, 22.0), Font::Bold, 13.0, Al::L, t.text);
            for (i, (l, v)) in [a, b].into_iter().enumerate() {
                let cx = x + i as f32 * w / 2.0;
                p.text(l, rect(cx, y + 22.0, w / 2.0, 16.0), Font::Ui, 12.0, Al::L, t.dim);
                p.text(&rate(v), rect(cx, y + 38.0, w / 2.0, 20.0), Font::Digits, 14.0, Al::L, t.text);
            }
        };
        flow(y, "Network", ("Down", s.net_down), ("Up", s.net_up));
        y += 68.0;
        p.line((x, y), (x + w, y), 1.0, t.line);
        y += 10.0;
        flow(y, "Drives", ("Read", s.disk_read), ("Write", s.disk_write));
        y += 66.0;
        for d in &s.drives {
            if y + 34.0 > r.b() - 8.0 {
                break;
            }
            p.text(&format!("{}:", d.letter), rect(x, y, 40.0, 20.0), Font::Ui, 12.0, Al::L, t.dim);
            p.text(&format!("{} free", bytes(d.total - d.used)), rect(x + 40.0, y, w - 40.0, 20.0), Font::Ui, 12.0, Al::R, t.dim);
            self.meter(p, x, y + 22.0, w, d.used / d.total.max(1.0));
            y += 38.0;
        }
        y += 4.0;
        if y + 72.0 <= r.b() {
            let day = energy::today();
            p.line((x, y), (x + w, y), 1.0, t.line);
            self.tappable(p, rect(r.x + 8.0, y + 5.0, r.w - 16.0, 68.0), Act::Go(Page::Electricity));
            y += 10.0;
            p.text("Electricity (estimate)", rect(x, y, w, 22.0), Font::Bold, 13.0, Al::L, t.text);
            let cost = energy::cost(day, self.energy.on(day), self.set.heavy);
            for (i, (l, v)) in [("Now", format!("{:.0} W", self.draw_now.wall())), ("Today", format!("SAR {cost:.2}"))].iter().enumerate() {
                let cx = x + i as f32 * w / 2.0;
                p.text(l, rect(cx, y + 22.0, w / 2.0, 16.0), Font::Ui, 12.0, Al::L, t.dim);
                p.text(v, rect(cx, y + 38.0, w / 2.0, 20.0), Font::Digits, 14.0, Al::L, t.text);
            }
        }
    }

    fn sensors(&mut self, p: &Pen, a: Rect) {
        let t = self.theme;
        let cores = self.snap.cores.clone();
        let fans = &self.snap.fans;
        let fan_w = if fans.is_empty() { 0.0 } else { 260.0 };
        if !fans.is_empty() {
            let r = rect(a.r() - fan_w, a.y, fan_w, 148.0);
            card(p, r, &t);
            p.text("Fans", rect(r.x + 20.0, r.y + 12.0, 100.0, 22.0), Font::Bold, 13.0, Al::L, t.text);
            p.text("RPM", rect(r.r() - 100.0, r.y + 12.0, 80.0, 22.0), Font::Ui, 12.0, Al::R, t.dim);
            let row = (104.0 / fans.len() as f32).min(24.0);
            for (i, f) in fans.iter().enumerate() {
                let y = r.y + 38.0 + i as f32 * row;
                p.text(f.name, rect(r.x + 20.0, y, 140.0, row), Font::Ui, 13.0, Al::L, t.dim);
                let v = if f.rpm > 0.0 { format!("{:.0}", f.rpm) } else { "Stopped".into() };
                p.text(&v, rect(r.r() - 100.0, y, 80.0, row), Font::Digits, 13.0, Al::R, t.text);
            }
        }
        let r = rect(a.x, a.y, if fan_w > 0.0 { a.w - fan_w - 16.0 } else { a.w }, 148.0);
        card(p, r, &t);
        let n = cores.len().max(1);
        let mut head = "Load by thread".to_string();
        let slot = (r.w - 40.0) / n as f32;
        self.live.push((rect(r.x + 20.0, r.y + 42.0, r.w - 40.0, 92.0), slot, 93.0));
        for (i, v) in cores.iter().enumerate() {
            let col = rect(r.x + 20.0 + i as f32 * slot, r.y + 42.0, slot, 92.0);
            let over = self.hot(col);
            if over {
                head = format!("Thread {}: {v:.0}%", i + 1);
            }
            let bar = rect(col.x + 2.0, col.y, slot - 4.0, 72.0);
            p.fill(bar, 3.0, if over { t.track } else { t.hover });
            let h = bar.h * v / 100.0;
            if h >= 1.0 {
                p.fill(rect(bar.x, bar.b() - h, bar.w, h), 3f32.min(h / 2.0), t.cpu);
            }
            if n <= 32 {
                p.text(&(i + 1).to_string(), rect(col.x, bar.b() + 4.0, slot, 16.0), Font::Ui, 11.0, Al::C, t.dim);
            }
        }
        p.text(&head, rect(r.x + 20.0, r.y + 12.0, 300.0, 22.0), Font::Bold, 13.0, Al::L, t.text);

        let r = rect(a.x, r.b() + 16.0, a.w, a.b() - r.b() - 16.0);
        card(p, r, &t);
        self.chip(p, r.x + 200.0, r.y + 4.0, "Reset lowest and highest", Act::ResetPeaks, false);
        let cx = |i: f32| r.x + r.w * (0.46 + 0.18 * i) - 20.0;
        let cw = r.w * 0.18;
        for (i, h) in ["Now", "Lowest", "Highest"].iter().enumerate() {
            p.text(h, rect(cx(i as f32), r.y + 8.0, cw, 22.0), Font::Ui, 12.0, Al::R, t.dim);
        }
        p.text("Click a reading to graph it", rect(r.x + 20.0, r.y + 8.0, 200.0, 22.0), Font::Ui, 12.0, Al::L, t.dim);
        let now = metrics(&self.snap);
        let row = ((r.h - 42.0) / METRICS.len() as f32).clamp(20.0, 32.0);
        for (i, (group, name, unit)) in METRICS.into_iter().enumerate() {
            let y = r.y + 34.0 + i as f32 * row;
            if !group.is_empty() {
                p.line((r.x + 20.0, y), (r.r() - 20.0, y), 1.0, t.line);
                p.text(group, rect(r.x + 20.0, y, 110.0, row), Font::Bold, 13.0, Al::L, t.text);
            }
            if let Some(g) = ROW_GRAPH[i] {
                let line = rect(r.x + 126.0, y + 1.0, r.w - 138.0, row - 1.0);
                self.tappable(p, line, Act::Graph(g));
                if self.hot(line) {
                    p.text("\u{E9D2}", rect(r.x + 262.0, y, 20.0, row), Font::Icon, 13.0, Al::C, t.text);
                }
            }
            p.text(name, rect(r.x + 134.0, y, 120.0, row), Font::Ui, 13.0, Al::L, t.dim);
            for (c, v) in [now[i], self.lo[i], self.hi[i]].into_iter().enumerate() {
                p.text(&self.show(v, unit), rect(cx(c as f32), y, cw, row), Font::Digits, 13.0, Al::R, if c == 0 { t.text } else { t.dim });
            }
        }
    }

    fn processes(&mut self, p: &Pen, area: Rect, a: Rect) {
        let t = self.theme;
        let q = self.filter.to_lowercase();
        let box_ = rect(area.r() - 280.0, area.y - 2.0, 280.0, 36.0);
        p.fill(box_, 8.0, t.panel);
        p.outline(box_, 8.0, 1.0, if q.is_empty() { t.line } else { t.strong });
        p.text("\u{E721}", rect(box_.x + 10.0, box_.y, 20.0, box_.h), Font::Icon, 13.0, Al::C, t.dim);
        let tx = rect(box_.x + 38.0, box_.y, box_.w - 74.0, box_.h);
        let w = p.width(&self.filter, Font::Ui, 14.0);
        p.fill(rect(tx.x + w.min(tx.w) + 1.0, tx.y + 9.0, 1.5, 18.0), 0.0, t.text);
        if q.is_empty() {
            p.text("Type a name to filter", rect(tx.x + 6.0, tx.y, tx.w, tx.h), Font::Ui, 13.0, Al::L, t.dim);
        } else {
            p.text(&self.filter, tx, Font::Ui, 14.0, Al::L, t.text);
            let x = rect(box_.r() - 34.0, box_.y + 4.0, 28.0, 28.0);
            self.tappable(p, x, Act::ClearFilter);
            p.text("\u{E711}", x, Font::Icon, 11.0, Al::C, t.dim);
        }
        let list_of: Vec<_> = self.snap.procs.iter().filter(|x| x.name.to_lowercase().contains(&q)).cloned().collect();
        card(p, a, &t);
        let (c1, c2) = (a.r() - 250.0, a.r() - 130.0);
        let count = if list_of.len() == 1 { "1 app or service".into() } else { format!("{} apps and services", list_of.len()) };
        p.text(&count, rect(a.x + 20.0, a.y + 8.0, 200.0, 28.0), Font::Ui, 12.0, Al::L, t.dim);
        for (x, label, mem) in [(c1, "CPU", false), (c2, "Memory", true)] {
            let r = rect(x, a.y + 8.0, 110.0, 28.0);
            let on = self.sort_mem == mem;
            if self.hot(r) {
                p.fill(r, 5.0, t.hover);
            }
            p.text(label, rect(r.x, r.y, r.w - 24.0, r.h), if on { Font::Bold } else { Font::Ui }, 12.0, Al::R, if on { t.text } else { t.dim });
            if on {
                p.text("\u{E70D}", rect(r.r() - 20.0, r.y, 14.0, r.h), Font::Icon, 9.0, Al::C, t.text);
            }
            self.hits.push((r, Act::SortMem(mem)));
        }
        p.line((a.x + 20.0, a.y + 42.0), (a.r() - 20.0, a.y + 42.0), 1.0, t.line);
        let list = rect(a.x, a.y + 44.0, a.w, a.h - 52.0);
        if self.snap.procs.is_empty() {
            p.text("Reading processes…", rect(list.x, list.y + 20.0, list.w, 24.0), Font::Ui, 13.0, Al::C, t.dim);
            return;
        }
        if list_of.is_empty() {
            p.text(&format!("Nothing running matches “{}”", self.filter), rect(list.x, list.y + 20.0, list.w, 24.0), Font::Ui, 13.0, Al::C, t.dim);
            return;
        }
        let row = 32.0;
        let full = list_of.len() as f32 * row;
        self.scroll = self.scroll.clamp(0.0, (full - list.h).max(0.0));
        // Anchored to the scroll position so cells line up with the rows.
        let off = self.scroll % row;
        self.live.push((rect(list.x, list.y - off, list.w, list.h + off), list.w + 1.0, row));
        p.clip(list, || {
            let first = (self.scroll / row) as usize;
            for (i, pr) in list_of.iter().enumerate().skip(first).take((list.h / row) as usize + 2) {
                let r = rect(list.x + 10.0, list.y + i as f32 * row - self.scroll, list.w - 24.0, row);
                if self.hot(r) && self.hot(list) {
                    p.fill(r, 5.0, t.hover);
                }
                let name = if pr.count > 1 { format!("{} ({})", pr.name, pr.count) } else { pr.name.clone() };
                p.text(&name, rect(a.x + 20.0, r.y, c1 - a.x - 30.0, row), Font::Ui, 13.0, Al::L, t.text);
                p.text(&format!("{:.1}%", pr.cpu), rect(c1, r.y, 86.0, row), Font::Digits, 13.0, Al::R, if pr.cpu >= 0.05 { t.text } else { t.dim });
                p.text(&bytes(pr.mem), rect(c2, r.y, 86.0, row), Font::Digits, 13.0, Al::R, t.text);
            }
        });
        if full > list.h {
            let h = (list.h * list.h / full).max(32.0);
            let y = list.y + (list.h - h) * self.scroll / (full - list.h);
            p.fill(rect(a.r() - 9.0, y, 4.0, h), 2.0, t.dim);
        }
    }

    fn electricity(&mut self, p: &Pen, a: Rect) {
        let t = self.theme;
        let d = self.draw_now;
        let (day, heavy) = (energy::today(), self.set.heavy);
        let gap = 16.0;
        let half = (a.w - gap) / 2.0;

        // What the PC draws now, split by part.
        let r = rect(a.x, a.y, half, 200.0);
        card(p, r, &t);
        p.text("Drawing from the wall now", rect(r.x + 20.0, r.y + 12.0, 240.0, 22.0), Font::Bold, 13.0, Al::L, t.text);
        p.text("Estimate", rect(r.r() - 100.0, r.y + 12.0, 80.0, 22.0), Font::Ui, 12.0, Al::R, t.dim);
        p.text(&format!("{:.0} W", d.wall()), rect(r.x + 20.0, r.y + 34.0, 200.0, 40.0), Font::Digits, 30.0, Al::L, t.text);
        let parts = [
            (if d.cpu_guessed { "Processor, guessed from load" } else { "Processor, measured" }, d.cpu, t.cpu),
            ("Graphics, measured", d.gpu, t.gpu),
            ("Other parts, your guess below", d.rest, t.rest),
            ("Lost in the power supply, assumed 12%", d.loss, t.dim),
        ];
        let (bx, bw) = (r.x + 20.0, r.w - 40.0 - 6.0);
        let mut x = bx;
        for (i, (name, w, c)) in parts.into_iter().enumerate() {
            let len = bw * w / d.wall().max(1.0);
            p.fill(rect(x, r.y + 82.0, len, 10.0), 2.0, c);
            x += len + 2.0;
            let y = r.y + 102.0 + i as f32 * 22.0;
            p.dot(bx + 4.0, y + 11.0, 4.0, c);
            p.text(name, rect(bx + 16.0, y, r.w - 130.0, 22.0), Font::Ui, 12.0, Al::L, t.dim);
            p.text(&format!("{w:.0} W"), rect(r.r() - 90.0, y, 70.0, 22.0), Font::Digits, 13.0, Al::R, t.text);
        }

        // Totals and projections.
        let r = rect(a.x + half + gap, a.y, half, 200.0);
        card(p, r, &t);
        let kw = d.wall() as f64 / 1000.0;
        let now = self.energy.on(day);
        let (mk, mc) = self.energy.month(day, heavy);
        let at = |k: f64| energy::cost(day, k, heavy);
        let rows = [
            ("Today", now, at(now)),
            ("This month", mk, mc),
            ("Per hour, as now", kw, at(kw)),
            ("Per month at 8 h a day  ›", kw * 240.0, at(kw * 240.0)),
        ];
        let (c1, c2) = (r.r() - 190.0, r.r() - 110.0);
        p.text("kWh", rect(c1, r.y + 12.0, 70.0, 22.0), Font::Ui, 12.0, Al::R, t.dim);
        p.text("SAR with VAT", rect(c2, r.y + 12.0, 90.0, 22.0), Font::Ui, 12.0, Al::R, t.dim);
        for (i, (name, k, c)) in rows.into_iter().enumerate() {
            let y = r.y + 38.0 + i as f32 * 38.0;
            p.line((r.x + 20.0, y), (r.r() - 20.0, y), 1.0, t.line);
            if i == 3 {
                self.tappable(p, rect(r.x + 10.0, y + 2.0, r.w - 20.0, 35.0), Act::ThisPc);
            }
            p.text(name, rect(r.x + 20.0, y, c1 - r.x - 20.0, 38.0), if i < 2 { Font::Bold } else { Font::Ui }, 13.0, Al::L, if i < 2 { t.text } else { t.dim });
            p.text(&format!("{k:.2}"), rect(c1, y, 70.0, 38.0), Font::Digits, 13.0, Al::R, t.dim);
            p.text(&format!("{c:.2}"), rect(c2, y, 90.0, 38.0), Font::Digits, 15.0, Al::R, t.text);
        }

        // Assumptions, pinned to the bottom; the chart takes whatever height is left.
        let foot = rect(a.x, a.b() - 150.0, a.w, 150.0);
        self.daily_cost(p, rect(a.x, a.y + 216.0, a.w, foot.y - a.y - 232.0), day);

        card(p, foot, &t);
        let right = foot.r() - 23.0;
        let w = self.set.rest_watts;
        self.segments(p, right, foot.y + 12.0, 62.0, &[("40 W", Act::Rest(40), w == 40), ("60 W", Act::Rest(60), w == 60), ("100 W", Act::Rest(100), w == 100), ("150 W", Act::Rest(150), w == 150)]);
        self.segments(p, right, foot.y + 62.0, 112.0, &[("Up to 6,000 kWh", Act::Heavy(false), !heavy), ("Above 6,000", Act::Heavy(true), heavy)]);
        for (i, (k, v)) in [
            ("Power used by other parts", "Your guess for parts Tach can't measure. About 40 W, or 100 W with a monitor"),
            ("Whole home's monthly use", "Decides your rate. Tach can't see your meter"),
        ].into_iter().enumerate() {
            let y = foot.y + 7.0 + i as f32 * 50.0;
            p.text(k, rect(foot.x + 20.0, y, 300.0, 20.0), Font::Bold, 13.0, Al::L, t.text);
            p.text(v, rect(foot.x + 20.0, y + 20.0, foot.w - 330.0, 18.0), Font::Ui, 12.0, Al::L, t.dim);
        }
        let y = foot.y + 106.0;
        p.line((foot.x + 20.0, y), (foot.r() - 20.0, y), 1.0, t.line);
        let change = if day < 2027_01_01 { format!(", rising to {:.0} on 1 January 2027", energy::rate(2027_01_01, heavy)) } else { String::new() };
        let note = format!("Saudi home rate: {:.0} halalas per kWh + 15% VAT{change}. Excludes the fixed monthly fee. Counts only while Tach runs.", energy::rate(day, heavy));
        p.text(&note, rect(foot.x + 20.0, y + 4.0, foot.w - 40.0, 36.0), Font::Ui, 12.0, Al::L, t.dim);
    }

    fn calculator(&mut self, p: &Pen, a: Rect) {
        let t = self.theme;
        let gap = 16.0;
        let left = rect(a.x, a.y, (a.w - gap) * 0.56, 432.0);
        card(p, left, &t);
        let (lx, lr) = (left.x + 20.0, left.r() - 20.0);
        let mut x = self.chip(p, left.x + 14.0, left.y + 12.0, &format!("This PC, {:.0} W", self.draw_now.wall()), Act::ThisPc, false);
        for (i, (name, w)) in PRESETS.into_iter().enumerate() {
            x = self.chip(p, x, left.y + 12.0, name, Act::Preset(i as u8), self.set.calc[0] == w.to_string());
        }
        for (i, (name, hint, unit, _, _)) in FIELDS.into_iter().enumerate() {
            let y = left.y + 50.0 + i as f32 * 92.0;
            p.line((lx, y), (lr, y), 1.0, t.line);
            let val = self.field(i);
            let bad = val.as_ref().err();
            p.text(name, rect(lx, y + 12.0, 180.0, 20.0), Font::Bold, 14.0, Al::L, t.text);
            p.text(bad.map_or(hint, |b| b.as_str()), rect(lx, y + 32.0, left.w - 180.0, 18.0), Font::Ui, 12.0, Al::L, if bad.is_some() { t.hot } else { t.dim });

            let r = rect(lr - 126.0, y + 12.0, 126.0, 36.0);
            let editing = self.edit.filter(|e| e.0 == i);
            p.fill(r, 8.0, if self.hot(r) { t.hover } else { t.bg });
            let edge = if bad.is_some() { t.hot } else if editing.is_some() { t.text } else { t.strong };
            p.outline(r, 8.0, if editing.is_some() { 1.5 } else { 1.0 }, edge);
            let s = self.set.calc[i].clone();
            let w = p.width(&s, Font::Digits, 17.0);
            if editing.is_some_and(|e| e.1) && !s.is_empty() {
                p.fill(rect(r.x + 10.0, r.y + 6.0, w + 4.0, 24.0), 3.0, t.strong);
            } else if editing.is_some() {
                p.fill(rect(r.x + 13.0 + w, r.y + 8.0, 1.5, 20.0), 0.0, t.text);
            }
            p.text(&s, rect(r.x + 12.0, r.y, 76.0, r.h), Font::Digits, 17.0, Al::L, t.text);
            p.text(unit, rect(r.r() - 50.0, r.y, 40.0, r.h), Font::Ui, 12.0, Al::R, t.dim);
            self.hits.push((r, Act::Field(i as u8)));

            let bar = rect(lx + 8.0, y + 57.0, lr - lx - 16.0, 26.0); // taller than it looks, easier to grab
            self.sliders[i] = bar;
            let v = val.unwrap_or(0.0) as f32;
            let f = match i {
                0 => (v / SLIDER_WATTS).sqrt(),
                1 => v / 24.0,
                _ => (v - 1.0) / 30.0,
            }
            .clamp(0.0, 1.0);
            let (cy, kx) = (bar.y + 13.0, bar.x + bar.w * f);
            p.fill(rect(bar.x, cy - 2.0, bar.w, 4.0), 2.0, t.track);
            p.fill(rect(bar.x, cy - 2.0, bar.w * f, 4.0), 2.0, t.primary);
            let held = self.drag == Some(i as u8);
            p.dot(kx, cy, if held || self.hot(bar) { 9.0 } else { 7.0 }, t.primary);
            self.hits.push((rect(bar.x - 8.0, bar.y, bar.w + 16.0, bar.h), Act::Slide(i as u8)));
        }
        let y = left.y + 326.0;
        let heavy = self.set.heavy;
        p.line((lx, y), (lr, y), 1.0, t.line);
        p.text("Whole home's monthly use", rect(lx, y + 12.0, 240.0, 20.0), Font::Bold, 14.0, Al::L, t.text);
        p.text("Check your electricity bill. It decides your rate", rect(lx, y + 32.0, left.w - 40.0, 18.0), Font::Ui, 12.0, Al::L, t.dim);
        self.segments(p, left.x + 23.0 + 224.0, y + 60.0, 112.0, &[("Up to 6,000 kWh", Act::Heavy(false), !heavy), ("Above 6,000", Act::Heavy(true), heavy)]);

        let r = rect(left.r() + gap, a.y, a.r() - left.r() - gap, left.h);
        card(p, r, &t);
        let (x, w) = (r.x + 20.0, r.w - 40.0);
        p.text("Cost per month", rect(x, r.y + 12.0, w, 22.0), Font::Bold, 14.0, Al::L, t.text);
        let (Ok(watts), Ok(hours), Ok(days)) = (self.field(0), self.field(1), self.field(2)) else {
            p.text("Fix the field marked in red", rect(x, r.y + 40.0, w, 24.0), Font::Ui, 13.0, Al::L, t.dim);
            return;
        };
        let day = energy::today();
        let kwh = watts / 1000.0 * hours * days;
        let now = energy::month_cost(day, kwh, heavy);
        p.text(&format!("SAR {}", money(now)), rect(x, r.y + 38.0, w, 48.0), Font::Digits, 36.0, Al::L, t.text);
        p.text("Including 15% VAT, without the fixed monthly fee", rect(x, r.y + 86.0, w, 20.0), Font::Ui, 12.0, Al::L, t.dim);
        let mut rows = vec![("Electricity per month", format!("{} kWh", money(kwh)))];
        if days > 0.0 {
            rows.push(("Cost per day of use", format!("SAR {}", money(now / days))));
        }
        if hours > 1.0 && now > 0.0 {
            let less = now - energy::month_cost(day, watts / 1000.0 * (hours - 1.0) * days, heavy);
            rows.push(("One hour less a day saves", format!("SAR {}", money(less))));
        }
        const NEW: energy::Day = 2027_01_01;
        if day < NEW {
            let then = energy::month_cost(NEW, kwh, heavy);
            rows.push(("Per month from 1 January", format!("SAR {}", money(then))));
            rows.push(("Per year at 2027 rates", format!("SAR {}", money(then * 12.0))));
        } else {
            rows.push(("Cost per year", format!("SAR {}", money(now * 12.0))));
        }
        for (i, (k, v)) in rows.iter().enumerate() {
            let y = r.y + 122.0 + i as f32 * 44.0;
            p.line((x, y), (x + w, y), 1.0, t.line);
            p.text(k, rect(x, y, w * 0.6, 44.0), Font::Ui, 13.0, Al::L, t.dim);
            p.text(v, rect(x + w * 0.5, y, w * 0.5, 44.0), Font::Digits, 15.0, Al::R, t.text);
        }
        let halalas = energy::rate(day, heavy);
        p.text(&format!("Saudi home rate now: {halalas:.0} halalas per kWh"), rect(x, r.b() - 54.0, w, 20.0), Font::Ui, 12.0, Al::L, t.dim);
        p.text("Device buttons use typical watts. Check your label", rect(x, r.b() - 34.0, w, 20.0), Font::Ui, 12.0, Al::L, t.dim);
    }

    fn daily_cost(&mut self, p: &Pen, r: Rect, today: energy::Day) {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let t = self.theme;
        card(p, r, &t);
        let mut days: Vec<_> = std::iter::successors(Some(today), |d| Some(energy::day_before(*d))).take(14).collect();
        days.reverse();
        let costs: Vec<f64> = days.iter().map(|d| energy::cost(*d, self.energy.on(*d), self.set.heavy)).collect();
        let max = costs.iter().copied().fold(0.0, f64::max).max(0.01);
        let plot = rect(r.x + 20.0, r.y + 44.0, r.w - 40.0, r.h - 72.0);
        let slot = plot.w / 14.0;
        self.live.push((plot, slot, plot.h + 1.0));
        p.line((plot.x, plot.b() + 0.5), (plot.r(), plot.b() + 0.5), 1.0, t.line);
        let name = |d: u32| format!("{} {}", d % 100, MONTHS[(d / 100 % 100) as usize - 1]);
        let mut head = "Cost per day, last 14 days".to_string();
        for (i, (&d, &c)) in days.iter().zip(&costs).enumerate() {
            let cell = rect(plot.x + i as f32 * slot, plot.y, slot, plot.h);
            if self.hot(cell) {
                p.fill(cell, 3.0, t.hover);
                head = format!("{}: SAR {c:.2}, {:.2} kWh", name(d), self.energy.on(d));
            }
            let h = plot.h * (c / max) as f32;
            if c > 0.0 {
                p.fill(rect(cell.x + slot / 2.0 - 12.0, plot.b() - h.max(2.0), 24.0, h.max(2.0)), 3.0, t.cpu);
            }
            p.text(&name(d), rect(cell.x - 4.0, plot.b() + 5.0, slot + 8.0, 16.0), Font::Ui, 11.0, Al::C, t.dim);
        }
        p.text(&head, rect(r.x + 20.0, r.y + 10.0, 400.0, 22.0), Font::Bold, 13.0, Al::L, t.text);
        p.text(&format!("Highest: SAR {max:.2}"), rect(r.r() - 220.0, r.y + 10.0, 200.0, 22.0), Font::Ui, 12.0, Al::R, t.dim);
    }

    fn system(&mut self, p: &Pen, area: Rect, a: Rect) {
        let t = self.theme;
        self.button(p, rect(area.r() - 110.0, area.y, 110.0, 32.0), "Copy all", Act::CopySpecs, false);
        p.text("Click a line to copy it", rect(area.r() - 330.0, area.y, 206.0, 32.0), Font::Ui, 13.0, Al::R, t.dim);
        let row = 38.0;
        let up = self.snap.tick / 60_000;
        let up = match up {
            0..60 => format!("{up} min"),
            60..1440 => format!("{} h {} min", up / 60, up % 60),
            _ => format!("{} d {} h", up / 1440, up / 60 % 24),
        };
        let mut rows: Vec<(&str, String)> = self.specs.rows.iter().map(|(k, v)| (*k, v.to_string())).collect();
        rows.extend([("Fan sensor", self.snap.fan_chip.clone()), ("Up since restart", up)]);
        let n = self.specs.rows.len() + 2;
        card(p, rect(a.x, a.y, a.w, (n as f32 * row + 16.0).min(a.h)), &t);
        for (i, (k, v)) in rows.into_iter().enumerate() {
            let y = a.y + 8.0 + i as f32 * row;
            if i > 0 {
                p.line((a.x + 20.0, y), (a.r() - 20.0, y), 1.0, t.line);
            }
            if i < n - 2 {
                let line = rect(a.x + 8.0, y + 2.0, a.w - 16.0, row - 3.0);
                self.tappable(p, line, Act::CopyRow(i as u8));
                if self.hot(line) {
                    p.text("\u{E8C8}", rect(line.r() - 32.0, y, 20.0, row), Font::Icon, 13.0, Al::C, t.dim);
                }
            }
            p.text(k, rect(a.x + 20.0, y, 150.0, row), Font::Ui, 13.0, Al::L, t.dim);
            p.text(&v, rect(a.x + 180.0, y, a.w - 230.0, row), Font::Ui, 14.0, Al::L, t.text);
        }
    }

    fn settings(&mut self, p: &Pen, a: Rect) {
        let t = self.theme;
        let s = self.set.clone();
        let row = 58.0;
        let rows: [(&str, &str); 7] = [
            ("Appearance", "Follow Windows, or always dark or light"),
            ("Temperature unit", "Used everywhere, including the overlay"),
            ("Update every", "Slower updates use less CPU"),
            ("Game overlay", "Shows over windowed and borderless games. Toggle with Ctrl+Alt+O"),
            ("Overlay position", "Corner of the main display"),
            ("Keep running when closed", "The close button hides Tach in the system tray"),
            ("Start with Windows", "Starts without admin access, so CPU temperature stays blank"),
        ];
        card(p, rect(a.x, a.y, a.w, rows.len() as f32 * row + 12.0), &t);
        let right = a.r() - 23.0;
        for (i, (k, d)) in rows.into_iter().enumerate() {
            let y = a.y + 6.0 + i as f32 * row;
            if i > 0 {
                p.line((a.x + 20.0, y), (a.r() - 20.0, y), 1.0, t.line);
            }
            let flip = match i {
                3 => Some(Act::Overlay),
                5 => Some(Act::Tray),
                6 => Some(Act::Autostart),
                _ => None,
            };
            if let Some(act) = flip {
                self.tappable(p, rect(a.x + 8.0, y + 3.0, a.w - 16.0, row - 5.0), act);
            }
            p.text(k, rect(a.x + 20.0, y + 9.0, 300.0, 20.0), Font::Bold, 14.0, Al::L, t.text);
            p.text(d, rect(a.x + 20.0, y + 30.0, a.w - 380.0, 18.0), Font::Ui, 12.0, Al::L, t.dim);
            let cy = y + 14.0;
            let toggle = |ui: &mut Self, on: bool| ui.pill(p, right - 35.0, cy + 5.0, on);
            match i {
                0 => {
                    self.segments(p, right, cy, 72.0, &[("Windows", Act::Theme(0), s.theme == 0), ("Dark", Act::Theme(1), s.theme == 1), ("Light", Act::Theme(2), s.theme == 2)]);
                }
                1 => {
                    self.segments(p, right, cy, 54.0, &[("°C", Act::Fahrenheit(false), !s.fahrenheit), ("°F", Act::Fahrenheit(true), s.fahrenheit)]);
                }
                2 => {
                    self.segments(p, right, cy, 54.0, &[("1 s", Act::Interval(1), s.interval == 1), ("2 s", Act::Interval(2), s.interval == 2), ("5 s", Act::Interval(5), s.interval == 5)]);
                }
                3 => toggle(self, s.overlay),
                4 => {
                    let o = ["Top left", "Top right", "Bottom left", "Bottom right"];
                    let o: Vec<_> = (0..4).map(|c| (o[c as usize], Act::Corner(c), s.corner == c)).collect();
                    self.segments(p, right, cy, 82.0, &o);
                }
                5 => toggle(self, s.tray),
                _ => toggle(self, self.autostart),
            }
        }
    }

    /// The in-game overlay. Always dark, because it sits on top of games.
    pub fn draw_overlay(&self, p: &Pen) {
        let t = DARK;
        let g = self.snap.gpu.clone().unwrap_or_default();
        let ram = (self.snap.ram_total > 0.0).then(|| self.snap.ram_used / self.snap.ram_total * 100.0);
        for (i, (k, c, load, temp)) in [("CPU", t.cpu, self.snap.cpu_load, self.snap.cpu_temp), ("GPU", t.gpu, g.load, g.temp), ("RAM", t.dim, ram, None)].into_iter().enumerate() {
            let y = 8.0 + i as f32 * 24.0;
            p.fill(rect(12.0, y + 5.0, 3.0, 14.0), 1.5, c);
            p.text(k, rect(22.0, y, 40.0, 24.0), Font::Bold, 13.0, Al::L, t.text);
            p.text(&self.show(load, Unit::Percent), rect(58.0, y, 50.0, 24.0), Font::Digits, 15.0, Al::R, t.text);
            if temp.is_some() {
                p.text(&self.temp(temp), rect(108.0, y, 46.0, 24.0), Font::Digits, 15.0, Al::R, if temp >= Some(HOT) { t.hot } else { t.text });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn axis_limits_are_tidy() {
        assert_eq!(super::nice_top(100.0), 100.0);
        assert_eq!(super::nice_top(130.0), 200.0);
        assert_eq!(super::nice_top(4600.0), 6000.0);
        assert_eq!(super::nice_top(9_500_000.0), 10_000_000.0);
    }

    #[test]
    fn groups_thousands() {
        assert_eq!(super::money(10.457), "10.46");
        assert_eq!(super::money(999.999), "1,000.00");
        assert_eq!(super::money(1234567.891), "1,234,567.89");
    }
}
