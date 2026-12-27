//! Plain `key=value` file in %APPDATA%\Tach. A handful of values doesn't justify a JSON library.

use std::path::PathBuf;

#[derive(Clone)]
pub struct Settings {
    pub theme: u8, // 0 follow Windows, 1 dark, 2 light
    pub fahrenheit: bool,
    pub interval: u8, // seconds
    pub overlay: bool,
    pub corner: u8, // 0 top left, 1 top right, 2 bottom left, 3 bottom right
    pub tray: bool,
    pub rest_watts: u8, // everything the sensors can't see
    pub calc: [String; 3], // calculator fields as typed: watts, hours a day, days a month
    pub heavy: bool,    // household past 6,000 kWh a month
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Tach").join("settings.ini"))
}

impl Settings {
    pub fn load() -> Self {
        let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let get = |k: &str, max: u8, default: u8| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(a, _)| a.trim() == k)
                .and_then(|(_, v)| v.trim().parse::<u8>().ok())
                .filter(|v| *v <= max)
                .unwrap_or(default)
        };
        let calc = |k: &str, default: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(a, _)| a.trim() == k)
                .map(|(_, v)| v.trim().to_string())
                .filter(|v| v.len() <= 8 && v.parse::<f64>().is_ok_and(f64::is_finite))
                .unwrap_or(default.into())
        };
        Settings {
            calc: [calc("calc_watts", "200"), calc("calc_hours", "8"), calc("calc_days", "30")],
            theme: get("theme", 2, 0),
            fahrenheit: get("fahrenheit", 1, 0) == 1,
            interval: get("interval", 5, 1).max(1),
            overlay: get("overlay", 1, 0) == 1,
            corner: get("corner", 3, 0),
            tray: get("tray", 1, 0) == 1,
            rest_watts: get("rest_watts", 255, 60),
            heavy: get("heavy", 1, 0) == 1,
        }
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(
            p,
            format!(
                "theme={}\nfahrenheit={}\ninterval={}\noverlay={}\ncorner={}\ntray={}\nrest_watts={}\nheavy={}\ncalc_watts={}\ncalc_hours={}\ncalc_days={}\n",
                self.theme, self.fahrenheit as u8, self.interval, self.overlay as u8, self.corner, self.tray as u8, self.rest_watts, self.heavy as u8,
                self.calc[0], self.calc[1], self.calc[2]
            ),
        );
    }
}
