//! Styled Win32 menu: the OS retains navigation, dismissal, placement and accessible labels.
//! This module only returns an existing command; it does not capture, install, update or exit.
use super::commands::{find, MENU, MODES};
use super::TrayCmd;
use std::cell::{Cell, RefCell};
use windows::{core::{PWSTR, w}, Win32::{Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{Gdi::*, Dwm::*}, UI::{WindowsAndMessaging::*, Controls::*, HiDpi::GetDpiForWindow, Accessibility::{HIGHCONTRASTW, HCF_HIGHCONTRASTON}}}};
#[path = "tray_icons.rs"] mod icons;
const HEADER: u32 = 10; const FOOTER: u32 = 11; const WIDTH: i32 = 320;
/// Ширина зоны стрелки у «Сделать скриншот»: клик по ней открывает режимы.
const CHEVRON: i32 = 34;
#[derive(Clone, Copy)] pub struct State { pub dark: bool, pub silent: bool, pub recording: bool, pub can_install: bool }
fn rgb(n: u32) -> COLORREF { COLORREF(((n & 255u32) << 16) | (n & 0xff00) | ((n >> 16) & 255u32)) }
fn mix(a: u32, b: u32, n: u32) -> u32 { let channel = |shift: u32| -> u32 { (((a >> shift) & 255u32) * (255 - n) + ((b >> shift) & 255u32) * n) / 255 }; channel(16) << 16 | channel(8) << 8 | channel(0) }
struct Paint { dpi: i32, state: State, version: String, update: Option<String>, fonts: [HFONT; 4], icons: [HICON; icons::COUNT], brush: HBRUSH, rounded: Cell<bool>, chevron: Cell<RECT> }
impl Paint {
    fn px(&self, n: i32) -> i32 { (n * self.dpi + 48) / 96 }
    unsafe fn new(owner: HWND, state: State, version: &str, update: Option<String>) -> Option<Self> { unsafe {
        let dpi = GetDpiForWindow(owner).max(96) as i32;
        let mut metrics = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let system_font = SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, metrics.cbSize, Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok();
        let font = |size: i32, weight: i32| { if system_font { let mut f = metrics.lfMenuFont; f.lfHeight = -(size * dpi + 48) / 96; f.lfWidth = 0; f.lfWeight = weight; CreateFontIndirectW(&f) } else { CreateFontW(-(size * dpi + 48) / 96, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI")) } };
        let glyphs = CreateFontW(-(10 * dpi + 48) / 96, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe MDL2 Assets"));
        let t = crate::design_tokens::tokens(state.dark);
        let mut p = Self { dpi, state, version: version.into(), update, fonts: [font(14, 400), font(12, 400), font(17, 600), glyphs], icons: [HICON::default(); icons::COUNT], brush: CreateSolidBrush(rgb(t.bg)), rounded: Cell::new(false), chevron: Cell::new(RECT::default()) };
        for (i, data) in icons::images(state.dark).into_iter().enumerate() {
            let size = p.px(if i == 0 { 36 } else { 20 });
            // Windows' resource loader uses a rough downscale. Resample RGBA at the
            // exact physical pixel size first, preserving antialiased edge alpha.
            let decoded = image::load_from_memory(data).ok()?;
            let raster = decoded.resize_exact(size as u32, size as u32, image::imageops::FilterType::Lanczos3);
            let mut png = std::io::Cursor::new(Vec::new());
            raster.write_to(&mut png, image::ImageFormat::Png).ok()?;
            p.icons[i] = CreateIconFromResourceEx(png.get_ref(), true, 0x30000, size, size, LR_DEFAULTCOLOR).ok()?;
        }
        if p.brush.is_invalid() || p.fonts.iter().any(|f| f.is_invalid()) { return None } Some(p)
    } }
    /// Отступы со всех сторон, низ — от низа строки.
    fn inset(&self, r: RECT, l: i32, t: i32, right: i32, b: i32) -> RECT { RECT { left: r.left + self.px(l), top: r.top + self.px(t), right: r.right - self.px(right), bottom: r.bottom - self.px(b) } }
    fn rect(&self, r: RECT, l: i32, t: i32, right: i32, b: i32) -> RECT { RECT { left: r.left + self.px(l), top: r.top + self.px(t), right: r.right - self.px(right), bottom: r.top + self.px(b) } }
    unsafe fn text(&self, dc: HDC, s: &str, mut r: RECT, font: usize, color: u32, flags: DRAW_TEXT_FORMAT) { unsafe { SelectObject(dc, self.fonts[font].into()); SetTextColor(dc, rgb(color)); DrawTextW(dc, &mut s.encode_utf16().collect::<Vec<_>>(), &mut r, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | flags); } }
    unsafe fn round(&self, dc: HDC, r: RECT, color: u32, radius: i32) { unsafe { let brush = CreateSolidBrush(rgb(color)); let old = SelectObject(dc, brush.into()); let pen = SelectObject(dc, GetStockObject(NULL_PEN)); let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, self.px(radius), self.px(radius)); SelectObject(dc, pen); SelectObject(dc, old); let _ = DeleteObject(brush.into()); } }
    fn status(&self) -> &'static str { if self.state.recording { "Идёт запись" } else if self.state.silent { "Тихий режим" } else { "Готов к захвату" } }
    unsafe fn draw(&self, d: &DRAWITEMSTRUCT) { unsafe {
        let dc = d.hDC; let r = d.rcItem; let s = self.state; let t = crate::design_tokens::tokens(s.dark);
        let danger = if s.dark { 0xff9b9b } else { 0xb92d43 }; let line = mix(t.bg, t.text, 30);
        let saved = SaveDC(dc); SetBkMode(dc, TRANSPARENT); FillRect(dc, &r, self.brush);
        let hwnd = WindowFromDC(dc);
        if !self.rounded.replace(true) && !hwnd.is_invalid() { let dark = s.dark as i32; let corner = 2i32; let border = rgb(line).0; let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const i32).cast(), 4); let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&corner as *const i32).cast(), 4); let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const u32).cast(), 4); }
        match d.itemID {
            HEADER => {
                let _ = DrawIconEx(dc, r.left + self.px(18), r.top + self.px(16), self.icons[0], self.px(36), self.px(36), 0, None, DI_NORMAL);
                self.text(dc, "RustShoter", self.rect(r, 66, 12, 16, 36), 2, t.text, DT_LEFT);
                let status = if s.recording { danger } else if s.silent { t.accent } else if s.dark { 0x6ccb5f } else { 0x0f7b0f };
                // точка состояния перед текстом
                let dot = CreateSolidBrush(rgb(status)); let old = SelectObject(dc, dot.into()); let pen = SelectObject(dc, GetStockObject(NULL_PEN));
                let (dx, dy) = (r.left + self.px(67), r.top + self.px(43));
                let _ = Ellipse(dc, dx, dy, dx + self.px(7), dy + self.px(7)); SelectObject(dc, pen); SelectObject(dc, old); let _ = DeleteObject(dot.into());
                self.text(dc, self.status(), self.rect(r, 80, 37, 16, 54), 1, t.muted, DT_LEFT);
            }
            FOOTER => {
                let band = CreateSolidBrush(rgb(t.lead)); FillRect(dc, &self.inset(r, 0, 6, 0, 0), band); let _ = DeleteObject(band.into());
                self.text(dc, &format!("RustShoter {} · локально", self.version), self.inset(r, 16, 6, 16, 0), 1, t.muted, DT_CENTER);
            }
            id if id >= 100 => { let b = CreateSolidBrush(rgb(line)); FillRect(dc, &self.rect(r, 18, 6, 18, 7), b); let _ = DeleteObject(b.into()); }
            id => {
                let Some(&(_, label, Some(command))) = find(id as usize) else { return; };
                let selected = (d.itemState.0 & ODS_SELECTED.0) != 0; let destructive = command == TrayCmd::Quit; let primary = id == 1;
                // три главных действия — «кнопками», остальное — обычными строками
                let button = matches!(id, 1 | 2 | 15);
                let fill = if primary { mix(t.bg, t.accent, if s.dark { if selected { 70 } else { 55 } } else if selected { 34 } else { 24 }) } else if selected { mix(t.bg, if destructive { danger } else { t.text }, if destructive { 30 } else { 22 }) } else if button { mix(t.bg, t.text, 12) } else { t.bg };
                let pad = if button { 3 } else { 1 };
                self.round(dc, self.inset(r, 10, pad, 10, pad), fill, 8);
                let icon = if id == 2 && s.recording { 10 } else { icons::slot(id) };
                let iy = r.top + (r.bottom - r.top - self.px(20)) / 2;
                let _ = DrawIconEx(dc, r.left + self.px(22), iy, self.icons[icon], self.px(20), self.px(20), 0, None, DI_NORMAL);
                let (title, note) = label.split_once('\t').unwrap_or((label, ""));
                let update = self.update.as_deref().map(|v| format!("Доступна версия {v}"));
                let title = if id == 2 && s.recording { "Остановить запись" } else if id == 7 { update.as_deref().unwrap_or(title) } else { title };
                // справа: подсказка клавиш, у основного пункта ещё стрелка режимов, у тихого режима — переключатель
                let right = if primary { 20 + CHEVRON } else { 22 };
                let note_w = if note.is_empty() { 0 } else { 118 };
                let switch_w = if id == 4 { 56 } else { 0 };
                let ink = if destructive { danger } else { t.text };
                self.text(dc, title, self.inset(r, 54, 0, right + note_w + switch_w, 0), 0, ink, DT_LEFT);
                if !note.is_empty() { self.text(dc, note, self.inset(r, 54, 0, right, 0), 1, if primary { t.text } else { t.muted }, DT_RIGHT); }
                if primary {
                    let b = CreateSolidBrush(rgb(mix(t.bg, t.text, 45)));
                    let sep = RECT { left: r.right - self.px(10 + CHEVRON), top: r.top + self.px(8), right: r.right - self.px(9 + CHEVRON), bottom: r.bottom - self.px(8) };
                    FillRect(dc, &sep, b); let _ = DeleteObject(b.into());
                    let zone = RECT { left: r.right - self.px(10 + CHEVRON), top: r.top, right: r.right - self.px(10), bottom: r.bottom };
                    self.text(dc, "\u{E70D}", zone, 3, t.text, DT_CENTER);
                    if !hwnd.is_invalid() {
                        let (mut a, mut b) = (POINT { x: zone.left, y: zone.top }, POINT { x: zone.right, y: zone.bottom });
                        let _ = ClientToScreen(hwnd, &mut a); let _ = ClientToScreen(hwnd, &mut b);
                        self.chevron.set(RECT { left: a.x, top: a.y, right: b.x, bottom: b.y });
                    }
                }
                if id == 4 {
                    let ty = r.top + (r.bottom - r.top - self.px(20)) / 2;
                    let track = RECT { left: r.right - self.px(62), top: ty, right: r.right - self.px(22), bottom: ty + self.px(20) };
                    self.round(dc, track, if s.silent { t.accent } else { line }, 20);
                    let k = self.px(14); let ky = track.top + self.px(3);
                    let kx = if s.silent { track.right - self.px(3) - k } else { track.left + self.px(3) };
                    let knob = CreateSolidBrush(rgb(if s.silent { t.bg } else { t.muted })); let old = SelectObject(dc, knob.into()); let pen = SelectObject(dc, GetStockObject(NULL_PEN));
                    let _ = Ellipse(dc, kx, ky, kx + k, ky + k); SelectObject(dc, pen); SelectObject(dc, old); let _ = DeleteObject(knob.into());
                }
                if (d.itemState.0 & ODS_FOCUS.0) != 0 && (d.itemState.0 & ODS_NOFOCUSRECT.0) == 0 { let _ = DrawFocusRect(dc, &self.inset(r, 12, 4, 12, 4)); }
            }
        }
        let _ = RestoreDC(dc, saved);
    } }
}
impl Drop for Paint { fn drop(&mut self) { unsafe { for f in self.fonts { if !f.is_invalid() { let _ = DeleteObject(f.into()); } } for i in self.icons { if !i.is_invalid() { let _ = DestroyIcon(i); } } if !self.brush.is_invalid() { let _ = DeleteObject(self.brush.into()); } } } }
thread_local! { static ACTIVE: RefCell<Option<Paint>> = const { RefCell::new(None) }; }
pub fn system_menu_required() -> bool { let mut h = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() }; unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, h.cbSize, Some((&mut h as *mut HIGHCONTRASTW).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err() || (h.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0 } }
pub unsafe fn handle(msg: u32, lp: LPARAM) -> Option<LRESULT> { if lp.0 == 0 { return None } ACTIVE.with(|a| { let a = a.borrow(); let p = a.as_ref()?; unsafe { match msg {
    WM_MEASUREITEM => { let m = &mut *(lp.0 as *mut MEASUREITEMSTRUCT); if m.CtlType != ODT_MENU { return None } m.itemWidth = p.px(WIDTH) as u32; m.itemHeight = p.px(match m.itemID { HEADER => 68, FOOTER => 42, id if id >= 100 => 14, 1 | 2 | 15 => 48, _ => 42 }) as u32; Some(LRESULT(1)) },
    WM_DRAWITEM => { let d = &*(lp.0 as *const DRAWITEMSTRUCT); if d.CtlType != ODT_MENU { return None } p.draw(d); Some(LRESULT(1)) }, _ => None } } }) }

/// Показать список пунктов и вернуть выбранный номер (0 — закрыли).
unsafe fn track(owner: HWND, brush: HBRUSH, rows: &[(u32, String)], at: POINT, flags: TRACK_POPUP_MENU_FLAGS) -> Result<usize, ()> { unsafe {
    let menu = CreatePopupMenu().map_err(|_| ())?;
    let info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND | MIM_STYLE, dwStyle: MNS_NOCHECK, hbrBack: brush, ..Default::default() };
    let build = (|| -> windows::core::Result<()> { SetMenuInfo(menu, &info)?;
        for (id, label) in rows {
            let mut text: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            let disabled = *id == HEADER || *id == FOOTER || *id >= 100;
            let item = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_STRING, fType: MFT_OWNERDRAW, fState: if disabled { MFS_DISABLED } else { MFS_ENABLED }, wID: *id, dwTypeData: PWSTR(text.as_mut_ptr()), cch: (text.len() - 1) as u32, ..Default::default() };
            InsertMenuItemW(menu, u32::MAX, true, &item)?;
        }
        Ok(()) })();
    if build.is_err() { let _ = DestroyMenu(menu); return Err(()) }
    let _ = SetForegroundWindow(owner);
    let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | flags, at.x, at.y, None, owner, None).0 as usize;
    let _ = DestroyMenu(menu); let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
    Ok(id)
} }

pub unsafe fn show(owner: HWND, anchor: POINT, state: State, version: &str, update: Option<String>) -> Result<Option<TrayCmd>, ()> { unsafe {
    if ACTIVE.with(|p| p.borrow().is_some()) { return Ok(None) }
    let _ = SetWindowPos(owner, None, anchor.x, anchor.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    let paint = Paint::new(owner, state, version, update.clone()).ok_or(())?; let brush = paint.brush;
    // текст пунктов — для экранного диктора; рисуем сами
    let mut rows = vec![(HEADER, format!("RustShoter {}. {}", version, paint.status()))];
    let mut separator = 100;
    for &(id, label, cmd) in MENU {
        if id == 0 { rows.push((separator, String::new())); separator += 1; continue }
        if cmd == Some(TrayCmd::Install) && !state.can_install { continue }
        if cmd == Some(TrayCmd::Update) && update.is_none() { continue }
        let label = match cmd {
            Some(TrayCmd::Video) if state.recording => "Остановить запись".to_string(),
            Some(TrayCmd::ToggleSilent) => format!("Тихий режим: {}", if state.silent { "включён" } else { "выключен" }),
            Some(TrayCmd::Update) => format!("Доступна версия {}", update.as_deref().unwrap_or("")),
            _ => label.replace('\t', ", "),
        };
        rows.push((id as u32, label));
    }
    rows.push((FOOTER, "RustShoter работает локально".into()));
    ACTIVE.with(|p| *p.borrow_mut() = Some(paint));
    let picked = track(owner, brush, &rows, anchor, TPM_RIGHTALIGN | TPM_BOTTOMALIGN);
    let mut id = picked.unwrap_or(0);
    // клик по стрелке у «Сделать скриншот» — второе меню с режимами прямо под ней
    let chevron = ACTIVE.with(|p| p.borrow().as_ref().map(|p| p.chevron.get())).unwrap_or_default();
    let mut cur = POINT::default(); let _ = GetCursorPos(&mut cur);
    if id == 1 && chevron.right > chevron.left && cur.x >= chevron.left && cur.x < chevron.right && cur.y >= chevron.top && cur.y < chevron.bottom {
        let modes: Vec<(u32, String)> = MODES.iter().map(|&(id, label, _)| (id as u32, label.replace('\t', ", "))).collect();
        id = track(owner, brush, &modes, POINT { x: chevron.right, y: chevron.bottom }, TPM_RIGHTALIGN | TPM_TOPALIGN).unwrap_or(0);
    }
    ACTIVE.with(|p| p.borrow_mut().take());
    picked?;
    Ok(find(id).and_then(|row| row.2))
} }
