#![windows_subsystem = "windows"]
//! Tach: a lightweight PC monitor. This file is the Windows plumbing: window, tray
//! icon, hotkey, overlay window. Sensors are in `sensors.rs`, pages in `ui.rs`.

mod energy;
mod fans;
mod gfx;
mod gpu;
mod palette;
mod pawn;
mod ryzen;
mod sensors;
mod settings;
mod specs;
mod ui;
mod util;

use gfx::*;
use sensors::{Shared, WM_SNAPSHOT};
use std::cell::RefCell;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use ui::{Act, Page, Ui, PAGES};
use util::*;
use windows::core::{w, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = 0x8002;
const WM_SHOW_ME: u32 = 0x8003;
const WM_ACT: u32 = 0x8004; // run the queued action outside the App borrow
const WM_MOUSELEAVE: u32 = 0x02A3; // lives in the Controls bindings, not worth a feature flag
const HOTKEY: i32 = 1;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const CLASS: PCWSTR = w!("TachMain");

struct App {
    f: Factories,
    main: HWND,
    over: HWND,
    main_c: Option<Canvas>,
    over_c: Option<Canvas>,
    ui: Ui,
    shared: Arc<Shared>,
    queued: Option<Act>,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Windows can call our window procedure *again* from inside a call we make (showing a
/// window sends it messages, for example). `try_borrow_mut` turns that into a skipped
/// message instead of a panic.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn main() -> Result<()> {
    unsafe {
        // One copy at a time. After "Restart as admin" the old copy is still closing,
        // so the new one waits for it.
        let restarted = std::env::args().any(|a| a == "--restarted");
        let mutex = CreateMutexW(None, false, w!("Local\\TachSingleInstance"));
        let free = match &mutex {
            Ok(m) => WaitForSingleObject(*m, if restarted { 8000 } else { 0 }) != WAIT_TIMEOUT,
            Err(_) => false, // owned by an elevated copy
        };
        if !free {
            if let Ok(h) = FindWindowW(CLASS, None) {
                let _ = PostMessageW(Some(h), WM_SHOW_ME, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }

        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default();
        let class = |name, proc| WNDCLASSW {
            hInstance: inst,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: name,
            lpfnWndProc: proc,
            ..Default::default()
        };
        RegisterClassW(&class(CLASS, Some(main_proc)));
        RegisterClassW(&class(w!("TachOverlay"), Some(overlay_proc)));

        let k = GetDpiForSystem() as f32 / 96.0;
        let main = CreateWindowExW(
            Default::default(),
            CLASS,
            w!("Tach"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            (1140.0 * k) as i32,
            (760.0 * k) as i32,
            None,
            None,
            Some(inst),
            None,
        )?;
        let over = CreateWindowExW(
            // Click-through, never focused, not in Alt+Tab.
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("TachOverlay"),
            w!("Tach overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst),
            None,
        )?;
        SetLayeredWindowAttributes(over, COLORREF(0), 225, LWA_ALPHA)?;
        attr(over, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32);
        let _ = ChangeWindowMessageFilterEx(main, WM_SHOW_ME, MSGFLT_ALLOW, None);

        let set = settings::Settings::load();
        let elevated = IsUserAnAdmin().as_bool();
        let autostart = reg_str(HKEY_CURRENT_USER, RUN_KEY, w!("Tach")).is_some();
        let shared = sensors::start(main, elevated, set.interval as u32 * 1000);
        let app = App {
            f: Factories::new()?,
            main,
            over,
            main_c: None,
            over_c: None,
            ui: Ui::new(set, specs::Specs::read(), autostart),
            shared,
            queued: None,
        };
        APP.with(|a| *a.borrow_mut() = Some(app));
        with(|a| {
            a.retheme();
            a.tray_icon(a.ui.set.tray);
            a.place_overlay();
        });
        let _ = RegisterHotKey(Some(main), HOTKEY, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'O' as u32);
        // Started by Windows at sign-in: stay in the tray if that's how the user runs it.
        let quiet = std::env::args().any(|a| a == "--autostart") && with(|a| a.ui.set.tray) == Some(true);
        if !quiet {
            let _ = ShowWindow(main, SW_SHOWDEFAULT);
        }

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m); // turns key presses into typed characters
            DispatchMessageW(&m);
        }
        with(|a| {
            a.tray_icon(false);
            a.ui.energy.save();
        });
        Ok(())
    }
}

fn attr(h: HWND, a: DWMWINDOWATTRIBUTE, v: u32) {
    unsafe {
        let _ = DwmSetWindowAttribute(h, a, &v as *const _ as _, 4);
    }
}

impl App {
    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.main), None, false);
        }
    }

    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.main).as_bool() && !IsIconic(self.main).as_bool() }
    }

    fn paint(&mut self) {
        if self.main_c.is_none() {
            self.main_c = Canvas::new(&self.f, self.main).ok();
        }
        let Some(c) = &self.main_c else { return };
        let ui = &mut self.ui;
        if !c.frame(&self.f, ui.theme.bg, |p, w, h| ui.draw(p, w, h)) {
            self.main_c = None; // rebuilt on the next tick; retrying now could spin forever
        }
        // Frames are only produced while something is sliding.
        unsafe {
            if self.ui.moving.get() {
                SetTimer(Some(self.main), 1, 15, None);
            } else {
                let _ = KillTimer(Some(self.main), 1);
            }
        }
    }

    fn paint_overlay(&mut self) {
        if !self.ui.set.overlay {
            return;
        }
        if self.over_c.is_none() {
            self.over_c = Canvas::new(&self.f, self.over).ok();
        }
        let ok = self.over_c.as_ref().is_some_and(|c| c.frame(&self.f, ui::DARK.bg, |p, _, _| self.ui.draw_overlay(p)));
        if !ok {
            self.over_c = None;
        }
    }

    fn place_overlay(&mut self) {
        unsafe {
            if !self.ui.set.overlay {
                let _ = ShowWindow(self.over, SW_HIDE);
                self.over_c = None;
                return;
            }
            let mut r = RECT::default();
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut r as *mut _ as _), Default::default());
            let k = GetDpiForWindow(self.over) as f32 / 96.0;
            let (w, h, m) = ((168.0 * k) as i32, (88.0 * k) as i32, (12.0 * k) as i32);
            let c = self.ui.set.corner;
            let x = if c & 1 == 0 { r.left + m } else { r.right - w - m };
            let y = if c < 2 { r.top + m } else { r.bottom - h - m };
            let _ = SetWindowPos(self.over, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.paint_overlay();
    }

    fn retheme(&mut self) {
        let mut anim = BOOL(1);
        let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut anim as *mut _ as _), Default::default()) };
        self.ui.animate = anim.as_bool();
        let light = match self.ui.set.theme {
            0 => {
                let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
                reg_u32_in(HKEY_CURRENT_USER, key, w!("AppsUseLightTheme")) == Some(1)
            }
            t => t == 2,
        };
        self.ui.theme = if light { ui::LIGHT } else { ui::DARK };
        // The native title bar takes the app's colour, which keeps Windows' own snap
        // layouts and accessibility instead of re-implementing a caption.
        let c = self.ui.theme.bg;
        attr(self.main, DWMWA_USE_IMMERSIVE_DARK_MODE, self.ui.theme.dark as u32);
        attr(self.main, DWMWA_CAPTION_COLOR, (c & 0xFF) << 16 | c & 0xFF00 | c >> 16);
        self.redraw();
    }

    /// Nobody is looking at a hidden window, so sample less. The overlay needs full speed.
    fn repace(&self) {
        let full = self.ui.set.interval as u32 * 1000;
        let idle = !self.visible() && !self.ui.set.overlay;
        self.shared.interval_ms.store(if idle { full.max(5000) } else { full }, Relaxed);
        self.shared.want_procs.store(self.visible() && self.ui.page == Page::Processes, Relaxed);
    }

    fn tray_icon(&self, on: bool) {
        unsafe {
            let mut d = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.main,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: GetModuleHandleW(None).ok().and_then(|h| LoadIconW(Some(h.into()), PCWSTR(1 as _)).ok()).unwrap_or_default(),
                ..Default::default()
            };
            for (i, c) in "Tach".encode_utf16().enumerate() {
                d.szTip[i] = c;
            }
            let _ = Shell_NotifyIconW(if on { NIM_ADD } else { NIM_DELETE }, &d);
        }
    }

    fn act(&mut self, a: Act) {
        let Some(a) = self.ui.resolve(a) else { return };
        if !self.ui.apply(a) {
            self.queued = Some(a);
            unsafe {
                let _ = PostMessageW(Some(self.main), WM_ACT, WPARAM(0), LPARAM(0));
            }
        }
        self.ui.set.save();
        self.repace();
        self.redraw();
    }

    fn copied(&mut self, ok: bool) {
        self.ui.note = Some((if ok { "Copied" } else { "Couldn't copy, try again" }, std::time::Instant::now()));
    }

    fn act_window(&mut self, a: Act) {
        match a {
            Act::Overlay => {
                self.ui.set.overlay ^= true;
                self.place_overlay();
            }
            Act::Corner(c) => {
                self.ui.set.corner = c;
                self.place_overlay();
            }
            Act::Tray => {
                self.ui.set.tray ^= true;
                self.tray_icon(self.ui.set.tray);
            }
            Act::Theme(t) => {
                self.ui.set.theme = t;
                self.retheme();
            }
            Act::Interval(s) => self.ui.set.interval = s,
            Act::Autostart => {
                if set_autostart(!self.ui.autostart) {
                    self.ui.autostart ^= true;
                }
            }
            Act::CopySpecs => {
                let ok = copy(self.main, &self.ui.specs.as_text());
                self.copied(ok);
            }
            Act::CopyRow(i) => {
                let ok = self.ui.row_text(i as usize).is_some_and(|s| copy(self.main, &s));
                self.copied(ok);
            }
            _ => {}
        }
        self.ui.set.save();
        self.repace();
        self.redraw();
    }
}

fn set_autostart(on: bool) -> bool {
    unsafe {
        if !on {
            return RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Tach")).0 == 0;
        }
        let Ok(exe) = std::env::current_exe() else { return false };
        let v = wide(&format!("\"{}\" --autostart", exe.display()));
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Tach"), REG_SZ.0 as _, Some(v.as_ptr() as _), size_of_val(&v[..]) as u32).0 == 0
    }
}

fn copy(h: HWND, text: &str) -> bool {
    unsafe {
        if OpenClipboard(Some(h)).is_err() {
            return false;
        }
        let v = wide(text);
        let _ = EmptyClipboard();
        let ok = GlobalAlloc(GMEM_MOVEABLE, v.len() * 2).is_ok_and(|m| {
            let p = GlobalLock(m) as *mut u16;
            if p.is_null() {
                return false;
            }
            p.copy_from_nonoverlapping(v.as_ptr(), v.len());
            let _ = GlobalUnlock(m);
            SetClipboardData(13, Some(HANDLE(m.0))).is_ok() // 13 = CF_UNICODETEXT; Windows owns the memory now
        });
        let _ = CloseClipboard();
        ok
    }
}

fn restart_as_admin(h: HWND) {
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = wide(&exe.display().to_string());
    unsafe {
        // Returns ≤ 32 if the user declines the prompt; then this copy just carries on.
        let r = ShellExecuteW(Some(h), w!("runas"), pcw(&exe), w!("--restarted"), None, SW_SHOWNORMAL);
        if r.0 as isize > 32 {
            let _ = DestroyWindow(h);
        }
    }
}

fn show(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(h);
    }
    with(|a| {
        a.repace();
        a.redraw();
    });
}

fn tray_menu(h: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let on = with(|a| a.ui.set.overlay).unwrap_or(false);
        let _ = AppendMenuW(m, MF_STRING, 1, w!("Open Tach"));
        let _ = AppendMenuW(m, if on { MF_STRING | MF_CHECKED } else { MF_STRING }, 2, w!("Game overlay"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, 3, w!("Quit"));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(h); // otherwise the menu won't close on an outside click
        let pick = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, h, None);
        let _ = DestroyMenu(m);
        match pick.0 {
            1 => show(h),
            2 => drop(with(|a| a.act_window(Act::Overlay))),
            3 => drop(DestroyWindow(h)),
            _ => {}
        }
    }
}

/// Must be Begin/EndPaint, not ValidateRect: Windows also has an "internal paint" flag that
/// only BeginPaint clears. With it stuck, a window gets WM_PAINT forever and eats a core.
fn mark_painted(h: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        BeginPaint(h, &mut ps);
        let _ = EndPaint(h, &ps);
    }
}

extern "system" fn overlay_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_PAINT {
            mark_painted(h);
            with(|a| a.paint_overlay());
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }
}

extern "system" fn main_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let dip = |v: i32| v as f32 * 96.0 / GetDpiForWindow(h).max(96) as f32;
        let pos = || (dip(l.0 as i16 as i32), dip((l.0 >> 16) as i16 as i32));
        match m {
            WM_PAINT => {
                mark_painted(h);
                with(|a| a.paint());
            }
            WM_ERASEBKGND => return LRESULT(1), // we cover every pixel; erasing first would flicker
            WM_SNAPSHOT => {
                with(|a| {
                    let s = a.shared.latest.lock().unwrap().clone();
                    a.ui.push(s);
                    if a.visible() {
                        a.redraw();
                    }
                    a.paint_overlay();
                });
            }
            WM_MOUSEMOVE => {
                with(|a| {
                    if a.ui.mouse.0 < 0.0 {
                        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut t);
                    }
                    let (old, new) = (a.ui.mouse, pos());
                    a.ui.mouse = new;
                    if a.ui.drag.is_some() {
                        a.ui.drag_to(new.0);
                        a.redraw();
                        return;
                    }
                    if let (Some((_, Act::Cmd(i))), Some(p)) = (a.ui.hit(new), a.ui.palette.as_mut()) {
                        p.sel = i as usize;
                    }
                    if a.ui.hover_key(old) != a.ui.hover_key(new) {
                        a.redraw();
                    }
                });
            }
            WM_MOUSELEAVE => {
                with(|a| {
                    a.ui.mouse = (-1.0, -1.0);
                    a.redraw();
                });
            }
            WM_LBUTTONDOWN => {
                with(|a| {
                    a.ui.focus = None;
                    a.ui.edit = None;
                    a.ui.pressed = true;
                    if let Some((_, act)) = a.ui.hit(pos()) {
                        if let Act::Slide(i) = act {
                            a.ui.drag = Some(i);
                            a.ui.drag_to(pos().0);
                            SetCapture(h); // keep following the cursor outside the window
                        }
                        a.act(act);
                    }
                    a.redraw();
                });
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                let dragged = with(|a| {
                    a.ui.pressed = false;
                    a.redraw();
                    let was = a.ui.drag.take().is_some();
                    if was {
                        a.ui.set.save();
                    }
                    was
                });
                if m == WM_LBUTTONUP && dragged == Some(true) {
                    let _ = ReleaseCapture();
                }
            }
            WM_TIMER => drop(with(|a| a.redraw())),
            WM_SETCURSOR if l.0 as u32 & 0xFFFF == HTCLIENT => {
                let over = with(|a| a.ui.hit(a.ui.mouse).map(|h| h.1)).flatten();
                let id = match over {
                    Some(Act::Field(_)) => IDC_IBEAM,
                    None | Some(Act::Nothing | Act::Close) => IDC_ARROW,
                    Some(_) => IDC_HAND,
                };
                SetCursor(LoadCursorW(None, id).ok());
                return LRESULT(1);
            }
            WM_MOUSEWHEEL => {
                with(|a| {
                    a.ui.wheel((w.0 >> 16) as i16 as f32 / 120.0);
                    a.redraw();
                });
            }
            WM_KEYDOWN => {
                let key = VIRTUAL_KEY(w.0 as u16);
                let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
                with(|a| {
                    if key == VIRTUAL_KEY(b'K' as u16) && down(VK_CONTROL) {
                        a.act(if a.ui.palette.is_some() { Act::Close } else { Act::Search });
                        return;
                    }
                    if let Some(sel) = a.ui.palette.as_ref().map(|p| p.sel) {
                        match key {
                            VK_ESCAPE => a.act(Act::Close),
                            VK_RETURN => a.act(Act::Cmd(sel as u8)),
                            VK_DOWN | VK_TAB => a.ui.palette_move(1),
                            VK_UP => a.ui.palette_move(-1),
                            _ => {}
                        }
                        a.redraw();
                        return;
                    }
                    match key {
                        VK_RIGHT | VK_LEFT => {
                            if a.ui.nudge(key == VK_RIGHT) {
                                a.ui.set.save();
                            }
                        }
                        VK_TAB => {
                            a.ui.move_focus(down(VK_SHIFT));
                            a.ui.edit = None;
                            if let Some(x @ Act::Field(_)) = a.ui.focused() {
                                a.ui.apply(x); // tabbing into a field starts typing in it
                            }
                        }
                        VK_RETURN if a.ui.edit.is_some() => a.ui.edit = None,
                        VK_RETURN | VK_SPACE => {
                            if let Some(x) = a.ui.focused() {
                                a.act(x);
                            }
                        }
                        VK_ESCAPE => {
                            a.ui.focus = None;
                            a.ui.edit = None;
                            a.ui.apply(Act::ClearFilter);
                        }
                        VK_DOWN => a.ui.scroll += 32.0,
                        VK_UP => a.ui.scroll -= 32.0,
                        VK_NEXT => a.ui.scroll += 320.0,
                        VK_PRIOR => a.ui.scroll -= 320.0,
                        VIRTUAL_KEY(n @ 0x31..=0x37) if down(VK_CONTROL) => a.act(Act::Go(PAGES[n as usize - 0x31].0)),
                        _ => {}
                    }
                    a.redraw();
                });
            }
            WM_CHAR => {
                with(|a| {
                    if let Some(c) = char::from_u32(w.0 as u32) {
                        if a.ui.palette.is_some() {
                            a.ui.palette_type(c);
                            a.redraw();
                        } else if a.ui.typed(c) {
                            a.ui.set.save();
                            a.redraw();
                        }
                    }
                });
            }
            WM_ACT => match with(|a| a.queued.take()).flatten() {
                Some(Act::Elevate) => restart_as_admin(h), // blocks on the UAC prompt, so no borrow is held
                Some(x) => drop(with(|a| a.act_window(x))),
                None => {}
            },
            WM_HOTKEY => drop(with(|a| a.act_window(Act::Overlay))),
            WM_TRAY => match l.0 as u32 {
                WM_LBUTTONUP => show(h),
                WM_RBUTTONUP => tray_menu(h),
                _ => {}
            },
            WM_SHOW_ME => show(h),
            WM_SIZE => {
                with(|a| {
                    if w.0 as u32 == SIZE_MINIMIZED {
                        a.main_c = None;
                    }
                    a.repace();
                    a.redraw();
                });
            }
            WM_GETMINMAXINFO => {
                let k = GetDpiForWindow(h).max(96) as f32 / 96.0;
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: (1060.0 * k) as i32, y: (680.0 * k) as i32 };
            }
            WM_DPICHANGED => {
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                with(|a| {
                    a.retheme();
                    a.place_overlay();
                });
                return DefWindowProcW(h, m, w, l);
            }
            WM_CLOSE => {
                if with(|a| a.ui.set.tray) == Some(true) {
                    let _ = ShowWindow(h, SW_HIDE);
                    with(|a| {
                        a.main_c = None; // free the window's pixels while hidden
                        a.repace();
                    });
                } else {
                    let _ = DestroyWindow(h);
                }
            }
            // Windows is shutting down and won't wait for the message loop to finish.
            WM_ENDSESSION => drop(with(|a| a.ui.energy.save())),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}
