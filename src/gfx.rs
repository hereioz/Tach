//! Thin drawing layer: GDI+ for antialiased shapes, GDI for text, both into an off-screen
//! bitmap that is copied to the window in one go (so nothing flickers).
//!
//! Direct2D was tried first. Even in software mode it loads WARP, Microsoft's software
//! GPU, which more than doubled the app's own memory. Arcs, lines and text don't need it.
//!
//! All coordinates are in DIPs (1/96 inch), so the pages never think about scaling.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::result::Result::Ok; // GDI+ exports a status constant with the same name
use windows::core::{w, Error, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

pub type Color = u32; // 0xRRGGBB

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn r(&self) -> f32 {
        self.x + self.w
    }
    pub fn b(&self) -> f32 {
        self.y + self.h
    }
    pub fn has(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.r() && p.1 >= self.y && p.1 < self.b()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Ui,
    Bold,
    Digits,
    Icon,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Al {
    L,
    C,
    R,
}

/// Fonts, shared by both windows. They live as long as the app does.
pub struct Factories {
    fonts: RefCell<HashMap<(Font, i32), HFONT>>,
}

impl Factories {
    pub fn new() -> Result<Self> {
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        let mut token = 0;
        let st = unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
        if st.0 != 0 {
            return Err(Error::from_thread());
        }
        Ok(Self { fonts: RefCell::default() })
    }

    fn font(&self, f: Font, px: i32) -> HFONT {
        *self.fonts.borrow_mut().entry((f, px)).or_insert_with(|| {
            let (family, weight) = match f {
                Font::Ui => (w!("Segoe UI"), 400),
                Font::Bold => (w!("Segoe UI Semibold"), 600),
                Font::Digits => (w!("Segoe UI Semibold"), 600),
                Font::Icon => (w!("Segoe Fluent Icons"), 400),
            };
            // Negative height means "em size"; CLEARTYPE_NATURAL (6) keeps true letter widths.
            unsafe { CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, Default::default(), Default::default(), FONT_QUALITY(6), 0, family) }
        })
    }
}

/// The off-screen bitmap behind one window. Dropping it frees the pixels.
struct Buffer {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Buffer {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // negative = top row first
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            SetBkMode(dc, TRANSPARENT);
            Some(Buffer { dc, bmp, old, w, h })
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            // A bitmap can't be deleted while it's still selected into a DC.
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A window's drawing surface.
pub struct Canvas {
    hwnd: HWND,
    buf: RefCell<Option<Buffer>>,
}

impl Canvas {
    pub fn new(_: &Factories, hwnd: HWND) -> Result<Self> {
        Ok(Self { hwnd, buf: RefCell::new(None) })
    }

    /// Draws one frame. Returns false if it could not.
    pub fn frame(&self, f: &Factories, bg: Color, draw: impl FnOnce(&Pen, f32, f32)) -> bool {
        unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut r);
            let (w, h) = (r.right.max(1), r.bottom.max(1));
            let mut slot = self.buf.borrow_mut();
            if slot.as_ref().is_none_or(|b| (b.w, b.h) != (w, h)) {
                *slot = None; // free the old size before allocating the new one
                *slot = Buffer::new(w, h);
            }
            let Some(b) = slot.as_ref() else { return false };
            let mut g = null_mut();
            if GdipCreateFromHDC(b.dc, &mut g).0 != 0 {
                return false;
            }
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHalf); // whole numbers land on pixel edges
            GdipGraphicsClear(g, 0xFF00_0000 | bg);
            let k = GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0;
            draw(&Pen { g, dc: b.dc, f, k }, w as f32 / k, h as f32 / k);
            GdipFlush(g, FlushIntentionSync);
            GdipDeleteGraphics(g);
            let dc = GetDC(Some(self.hwnd));
            let ok = BitBlt(dc, 0, 0, w, h, Some(b.dc), 0, 0, SRCCOPY).is_ok();
            ReleaseDC(Some(self.hwnd), dc);
            ok
        }
    }
}

pub struct Pen<'a> {
    g: *mut GpGraphics,
    dc: HDC,
    f: &'a Factories,
    k: f32, // DIP → pixel
}

impl Pen<'_> {
    fn brush(&self, c: Color, draw: impl FnOnce(*mut GpBrush)) {
        unsafe {
            let mut b = null_mut();
            if GdipCreateSolidFill(0xFF00_0000 | c, &mut b).0 == 0 {
                draw(b as _);
                GdipDeleteBrush(b as _);
            }
        }
    }

    fn pen(&self, c: Color, width: f32, round: bool, draw: impl FnOnce(*mut GpPen)) {
        unsafe {
            let mut p = null_mut();
            if GdipCreatePen1(0xFF00_0000 | c, width * self.k, UnitPixel, &mut p).0 == 0 {
                if round {
                    GdipSetPenLineCap197819(p, LineCapRound, LineCapRound, DashCapRound);
                    GdipSetPenLineJoin(p, LineJoinRound);
                }
                draw(p);
                GdipDeletePen(p);
            }
        }
    }

    fn rounded(&self, r: Rect, radius: f32, draw: impl FnOnce(*mut GpPath)) {
        let k = self.k;
        let d = (radius * 2.0).min(r.w).min(r.h) * k;
        let (x, y, x2, y2) = (r.x * k, r.y * k, r.r() * k - d, r.b() * k - d);
        unsafe {
            let mut p = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p).0 == 0 {
                for (ax, ay, a) in [(x, y, 180.0), (x2, y, 270.0), (x2, y2, 0.0), (x, y2, 90.0)] {
                    GdipAddPathArc(p, ax, ay, d, d, a, 90.0);
                }
                GdipClosePathFigure(p);
                draw(p);
                GdipDeletePath(p);
            }
        }
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color) {
        let k = self.k;
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.brush(c, |b| unsafe {
            if radius < 0.5 {
                GdipFillRectangle(self.g, b, r.x * k, r.y * k, r.w * k, r.h * k);
            } else {
                self.rounded(r, radius, |p| {
                    GdipFillPath(self.g, b, p);
                });
            }
        });
    }

    /// See-through fill, `alpha` 0–255. Dims the page behind the search box.
    pub fn shade(&self, r: Rect, c: Color, alpha: u32) {
        let k = self.k;
        unsafe {
            let mut b = null_mut();
            if GdipCreateSolidFill(alpha << 24 | c, &mut b).0 == 0 {
                GdipFillRectangle(self.g, b as _, r.x * k, r.y * k, r.w * k, r.h * k);
                GdipDeleteBrush(b as _);
            }
        }
    }

    pub fn outline(&self, r: Rect, radius: f32, width: f32, c: Color) {
        self.pen(c, width, false, |p| {
            self.rounded(r, radius, |path| unsafe {
                GdipDrawPath(self.g, p, path);
            })
        });
    }

    pub fn dot(&self, x: f32, y: f32, r: f32, c: Color) {
        let k = self.k;
        self.brush(c, |b| unsafe {
            GdipFillEllipse(self.g, b, (x - r) * k, (y - r) * k, r * 2.0 * k, r * 2.0 * k);
        });
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        let k = self.k;
        self.pen(c, width, false, |p| unsafe {
            GdipDrawLine(self.g, p, a.0 * k, a.1 * k, b.0 * k, b.1 * k);
        });
    }

    pub fn text(&self, s: &str, r: Rect, font: Font, size: f32, al: Al, c: Color) {
        if s.is_empty() {
            return; // an empty Vec has no real address, and GDI crashes on it
        }
        let k = self.k;
        let mut u: Vec<u16> = s.encode_utf16().collect();
        let px = |v: f32| (v * k).round() as i32;
        let mut rc = RECT { left: px(r.x), top: px(r.y), right: px(r.r()), bottom: px(r.b()) };
        let align = match al {
            Al::L => DT_LEFT,
            Al::C => DT_CENTER,
            Al::R => DT_RIGHT,
        };
        unsafe {
            // GDI+ queues work; without this, text could end up underneath its own panel.
            GdipFlush(self.g, FlushIntentionSync);
            let old = SelectObject(self.dc, self.f.font(font, px(size)).into());
            SetTextColor(self.dc, COLORREF((c & 0xFF) << 16 | c & 0xFF00 | c >> 16));
            DrawTextW(self.dc, &mut u, &mut rc, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            SelectObject(self.dc, old);
        }
    }

    /// Width of `s` in DIPs, for placing a text cursor.
    pub fn width(&self, s: &str, font: Font, size: f32) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut z = SIZE::default();
        unsafe {
            let old = SelectObject(self.dc, self.f.font(font, (size * self.k).round() as i32).into());
            let _ = GetTextExtentPoint32W(self.dc, &u, &mut z);
            SelectObject(self.dc, old);
        }
        z.cx as f32 / self.k
    }

    pub fn clip(&self, r: Rect, draw: impl FnOnce()) {
        let k = self.k;
        unsafe {
            // GDI and GDI+ each keep their own clip.
            GdipSetClipRect(self.g, r.x * k, r.y * k, r.w * k, r.h * k, CombineModeReplace);
            let saved = SaveDC(self.dc);
            IntersectClipRect(self.dc, (r.x * k) as i32, (r.y * k) as i32, (r.r() * k) as i32, (r.b() * k) as i32);
            draw();
            let _ = RestoreDC(self.dc, saved);
            GdipResetClip(self.g);
        }
    }

    /// Angles in degrees, clockwise from three o'clock.
    pub fn arc(&self, cx: f32, cy: f32, radius: f32, start: f32, sweep: f32, width: f32, c: Color) {
        let (k, d) = (self.k, radius * 2.0);
        self.pen(c, width, true, |p| unsafe {
            GdipDrawArc(self.g, p, (cx - radius) * k, (cy - radius) * k, d * k, d * k, start, sweep);
        });
    }

    /// `None` breaks the line, so missing readings show as gaps, not drops to zero.
    pub fn polyline(&self, pts: impl Iterator<Item = Option<(f32, f32)>>, width: f32, c: Color) {
        let k = self.k;
        self.pen(c, width, true, |p| {
            let mut run: Vec<PointF> = vec![];
            for pt in pts.chain([None]) {
                match pt {
                    Some((x, y)) => run.push(PointF { X: x * k, Y: y * k }),
                    None => {
                        if run.len() > 1 {
                            unsafe { GdipDrawLines(self.g, p, run.as_ptr(), run.len() as i32) };
                        }
                        run.clear();
                    }
                }
            }
        });
    }
}
