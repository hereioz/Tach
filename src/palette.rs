//! The search box (Ctrl+K): finds pages, live readings and settings by typing.

use crate::energy;
use crate::gfx::*;
use crate::sensors::CpuSensor;
use crate::ui::*;

#[derive(Default)]
pub struct Palette {
    pub query: String,
    pub sel: usize,
    top: usize, // first row on screen
}

pub struct Cmd {
    icon: &'static str,
    label: String,
    words: &'static str, // other things people might type for it
    detail: String,
    keys: &'static [&'static str],
    act: Act,
}

const ROWS: usize = 8;

/// Every typed word has to appear somewhere, in any order.
fn matches(hay: &str, query: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

impl Ui {
    fn commands(&self) -> Vec<Cmd> {
        const KEYS: [&[&str]; 7] = [&["Ctrl", "1"], &["Ctrl", "2"], &["Ctrl", "3"], &["Ctrl", "4"], &["Ctrl", "5"], &["Ctrl", "6"], &["Ctrl", "7"]];
        const WORDS: [&str; 7] = ["home graph chart", "threads fans lowest highest", "apps programs tasks", "bill cost sar kwh power", "cost bill sar month device kwh", "specs pc hardware about", "options preferences"];
        let s = &self.snap;
        let g = s.gpu.clone().unwrap_or_default();
        let mut v: Vec<Cmd> = vec![];
        for (i, (page, name, icon)) in PAGES.into_iter().enumerate() {
            v.push(Cmd { icon, label: name.into(), words: WORDS[i], detail: String::new(), keys: KEYS[i], act: Act::Go(page) });
        }
        let ram = (s.ram_total > 0.0).then_some(s.ram_used);
        for (label, words, val, unit, kind) in [
            ("CPU temperature", "processor heat hot", s.cpu_temp, Unit::Temp, 1),
            ("GPU temperature", "graphics heat hot", g.temp, Unit::Temp, 1),
            ("CPU load", "processor usage", s.cpu_load, Unit::Percent, 0),
            ("GPU load", "graphics usage", g.load, Unit::Percent, 0),
            ("CPU power", "processor watts", s.cpu_power, Unit::Watt, 2),
            ("GPU power", "graphics watts", g.power, Unit::Watt, 2),
            ("CPU clock", "processor speed ghz", s.cpu_clock, Unit::Mhz, 3),
            ("GPU clock", "graphics speed ghz", g.clock, Unit::Mhz, 3),
            ("Memory in use", "ram", ram, Unit::Bytes, 4),
            ("Download speed", "network internet", s.net_down, Unit::Rate, 5),
            ("Upload speed", "network internet", s.net_up, Unit::Rate, 5),
            ("Drive reading", "disk ssd", s.disk_read, Unit::Rate, 6),
            ("Drive writing", "disk ssd", s.disk_write, Unit::Rate, 6),
        ] {
            v.push(Cmd { icon: "\u{E9D2}", label: label.into(), words, detail: self.show(val, unit), keys: &[], act: Act::Graph(kind) });
        }
        for f in &s.fans {
            v.push(Cmd { icon: "\u{E9CA}", label: f.name.into(), words: "fan speed rpm", detail: format!("{:.0} RPM", f.rpm), keys: &[], act: Act::Go(Page::Sensors) });
        }
        let day = energy::today();
        let cost = energy::cost(day, self.energy.on(day), self.set.heavy);
        v.push(Cmd { icon: "\u{E945}", label: "Electricity cost today".into(), words: "bill sar money", detail: format!("SAR {cost:.2}"), keys: &[], act: Act::Go(Page::Electricity) });

        let on = |b: bool| if b { "On" } else { "Off" }.to_string();
        let now = |b: bool| if b { "Current" } else { "" }.to_string();
        let set = &self.set;
        let mut add = |icon, label: &str, words, detail, keys, act| v.push(Cmd { icon, label: label.into(), words, detail, keys, act });
        add("\u{E7FC}", "Game overlay", "osd hud game toggle", on(set.overlay), &["Ctrl", "Alt", "O"], Act::Overlay);
        add("\u{E708}", "Dark appearance", "theme mode black", now(set.theme == 1), &[], Act::Theme(1));
        add("\u{E706}", "Light appearance", "theme mode white", now(set.theme == 2), &[], Act::Theme(2));
        add("\u{E7F4}", "Match Windows appearance", "theme mode system", now(set.theme == 0), &[], Act::Theme(0));
        add("\u{E9CA}", "Show temperatures in °C", "celsius unit", now(!set.fahrenheit), &[], Act::Fahrenheit(false));
        add("\u{E9CA}", "Show temperatures in °F", "fahrenheit unit", now(set.fahrenheit), &[], Act::Fahrenheit(true));
        add("\u{E777}", "Reset lowest and highest", "clear min max sensors", String::new(), &[], Act::ResetPeaks);
        add("\u{E8C8}", "Copy PC specs", "clipboard hardware share", String::new(), &[], Act::CopySpecs);
        add("\u{E8BB}", "Keep running when closed", "tray background", on(set.tray), &[], Act::Tray);
        add("\u{E7E8}", "Start with Windows", "startup boot sign in", on(self.autostart), &[], Act::Autostart);
        if s.cpu_sensor == CpuSensor::NeedsAdmin {
            add("\u{E7EF}", "Restart as admin", "administrator elevate cpu temperature fans", String::new(), &[], Act::Elevate);
        }
        v
    }

    fn found(&self) -> Vec<Cmd> {
        let q = self.palette.as_ref().map_or("", |p| p.query.as_str());
        let mut v: Vec<Cmd> = self.commands().into_iter().filter(|c| matches(&format!("{} {}", c.label, c.words), q)).collect();
        // Things named what you typed come before things merely related to it.
        v.sort_by_key(|c| !matches(&c.label, q));
        v
    }

    /// Turns "row 3 of the search results" into what that row does, and closes the search.
    pub fn resolve(&mut self, a: Act) -> Option<Act> {
        let Act::Cmd(i) = a else { return Some(a) };
        let act = self.found().get(i as usize).map(|c| c.act);
        if act.is_some() {
            self.palette = None;
        }
        act
    }

    pub fn palette_move(&mut self, by: i32) {
        let n = self.found().len();
        if let Some(p) = self.palette.as_mut().filter(|_| n > 0) {
            p.sel = (p.sel as i32 + by).rem_euclid(n as i32) as usize;
        }
    }

    pub fn palette_type(&mut self, c: char) {
        if let Some(p) = &mut self.palette {
            match c {
                '\u{8}' => drop(p.query.pop()),
                c if c.is_control() || p.query.chars().count() >= 40 || (c == ' ' && p.query.is_empty()) => return,
                c => p.query.push(c),
            }
            (p.sel, p.top) = (0, 0);
        }
    }

    pub fn draw_palette(&mut self, p: &Pen, w: f32, h: f32) {
        let t = self.theme;
        let found = self.found();
        let Some(st) = &mut self.palette else { return };
        st.sel = st.sel.min(found.len().saturating_sub(1));
        st.top = st.top.clamp((st.sel + 1).saturating_sub(ROWS), st.sel);
        let (sel, top, query) = (st.sel, st.top, st.query.clone());

        self.hit_area(rect(0.0, 0.0, w, h), Act::Close);
        p.shade(rect(0.0, 0.0, w, h), 0x000000, if t.dark { 150 } else { 70 });
        let r = rect(((w - 580.0) / 2.0).round(), 72.0, 580.0, 56.0 + ROWS as f32 * 44.0 + 16.0 + 40.0);
        p.fill(r, 12.0, t.panel);
        p.outline(r, 12.0, 1.0, t.strong);
        self.hit_area(r, Act::Nothing);

        p.text("\u{E721}", rect(r.x + 18.0, r.y, 20.0, 56.0), Font::Icon, 16.0, Al::C, t.dim);
        let field = rect(r.x + 50.0, r.y, r.w - 120.0, 56.0);
        if query.is_empty() {
            p.text("Search pages, readings and settings", rect(field.x + 6.0, field.y, field.w, field.h), Font::Ui, 16.0, Al::L, t.dim);
        } else {
            p.text(&query, field, Font::Ui, 16.0, Al::L, t.text);
        }
        let cx = field.x + p.width(&query, Font::Ui, 16.0) + 1.0;
        p.fill(rect(cx, r.y + 18.0, 1.5, 20.0), 0.0, t.text);
        p.line((r.x, r.y + 56.0), (r.r(), r.y + 56.0), 1.0, t.line);

        if found.is_empty() {
            p.text("Nothing found. Try “temperature” or “cost”", rect(r.x, r.y + 90.0, r.w, 40.0), Font::Ui, 14.0, Al::C, t.dim);
        }
        for (n, c) in found.iter().enumerate().skip(top).take(ROWS) {
            let row = rect(r.x + 8.0, r.y + 64.0 + (n - top) as f32 * 44.0, r.w - 16.0, 44.0);
            if n == sel {
                p.fill(row, 8.0, t.hover);
            }
            let tile = rect(row.x + 8.0, row.y + 8.0, 28.0, 28.0);
            p.fill(tile, 6.0, t.track);
            p.text(c.icon, tile, Font::Icon, 14.0, Al::C, t.text);
            p.text(&c.label, rect(row.x + 48.0, row.y, 300.0, 44.0), Font::Ui, 14.0, Al::L, t.text);
            let mut right = row.r() - 12.0;
            for k in c.keys.iter().rev() {
                right = keycap(p, &t, right, row.y + 12.0, k) - 4.0;
            }
            p.text(&c.detail, rect(right - 130.0, row.y, 126.0, 44.0), Font::Digits, 13.0, Al::R, t.dim);
            self.hit_area(row, Act::Cmd(n as u8));
        }
        let y = r.b() - 40.0;
        p.line((r.x, y), (r.r(), y), 1.0, t.line);
        let count = match found.len() {
            1 => "1 result".into(),
            n => format!("{n} results"),
        };
        p.text(&count, rect(r.x + 18.0, y, 120.0, 40.0), Font::Ui, 12.0, Al::L, t.dim);
        let mut right = r.r() - 14.0;
        for (label, key) in [("Close", "Esc"), ("Open", "Enter"), ("Move", "↑ ↓")] {
            right = keycap(p, &t, right, y + 10.0, key) - 8.0;
            let w = p.width(label, Font::Ui, 12.0) + 2.0;
            p.text(label, rect(right - w, y, w, 40.0), Font::Ui, 12.0, Al::R, t.dim);
            right -= w + 16.0;
        }
    }
}

/// A small keyboard key. Returns its left edge.
pub fn keycap(p: &Pen, t: &Theme, right: f32, y: f32, s: &str) -> f32 {
    let w = (p.width(s, Font::Ui, 11.0) + 12.0).max(20.0);
    let r = rect(right - w, y, w, 20.0);
    p.fill(r, 4.0, t.hover);
    p.outline(r, 4.0, 1.0, t.strong);
    p.text(s, r, Font::Ui, 11.0, Al::C, t.dim);
    r.x
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_words_in_any_order() {
        assert!(super::matches("CPU temperature processor heat", "temp cpu"));
        assert!(super::matches("anything", ""));
        assert!(!super::matches("CPU load", "gpu"));
    }
}
