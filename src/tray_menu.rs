//! Styled Win32 menu: the OS retains navigation, dismissal, placement and accessible labels.
//! This module only returns an existing command; it does not capture, install, update or exit.
use super::commands::{find, MENU, MODES, TILES};
use super::TrayCmd;
use std::cell::{Cell, RefCell};
use windows::{core::{PWSTR, w}, Win32::{Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{Gdi::*, Dwm::*}, UI::{WindowsAndMessaging::*, Controls::*, HiDpi::GetDpiForWindow, Accessibility::{HIGHCONTRASTW, HCF_HIGHCONTRASTON}}}};
#[path = "tray_icons.rs"] mod icons;
const WIDTH: i32 = 320;
const TILES_ROW: u32 = TILES as u32;
#[derive(Clone, Copy)] pub struct State { pub dark: bool, pub silent: bool, pub recording: bool, pub can_install: bool }
fn rgb(n: u32) -> COLORREF { COLORREF(((n & 255u32) << 16) | (n & 0xff00) | ((n >> 16) & 255u32)) }
fn mix(a: u32, b: u32, n: u32) -> u32 { let channel = |shift: u32| -> u32 { (((a >> shift) & 255u32) * (255 - n) + ((b >> shift) & 255u32) * n) / 255 }; channel(16) << 16 | channel(8) << 8 | channel(0) }
struct Paint { dpi: i32, state: State, keys: [String; 8], update: Option<String>, fonts: [HFONT; 2], icons: [HICON; icons::COUNT], brush: HBRUSH, rounded: Cell<bool>,
    /// окно меню и ряд кнопок в нём; какая из четырёх под мышью
    hwnd: Cell<HWND>, tiles: Cell<RECT>, hover: Cell<Option<usize>> }
impl Paint {
    fn px(&self, n: i32) -> i32 { (n * self.dpi + 48) / 96 }
    unsafe fn new(owner: HWND, state: State, keys: [String; 8], update: Option<String>) -> Option<Self> { unsafe {
        let dpi = GetDpiForWindow(owner).max(96) as i32;
        let mut metrics = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let system_font = SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, metrics.cbSize, Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok();
        let font = |size: i32, weight: i32| { if system_font { let mut f = metrics.lfMenuFont; f.lfHeight = -(size * dpi + 48) / 96; f.lfWidth = 0; f.lfWeight = weight; CreateFontIndirectW(&f) } else { CreateFontW(-(size * dpi + 48) / 96, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI")) } };
        let t = crate::design_tokens::tokens(state.dark);
        let mut p = Self { dpi, state, keys, update, fonts: [font(14, 400), font(12, 400)], icons: [HICON::default(); icons::COUNT], brush: CreateSolidBrush(rgb(t.bg)), rounded: Cell::new(false), hwnd: Cell::new(HWND::default()), tiles: Cell::new(RECT::default()), hover: Cell::new(None) };
        for (i, data) in icons::images(state.dark).into_iter().enumerate() {
            let size = p.px(if i == 1 || (12..=14).contains(&i) { 24 } else { 20 });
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
    /// Кнопка `i` в ряду режимов.
    fn tile(&self, r: RECT, i: usize) -> RECT {
        let (left, gap) = (r.left + self.px(10), self.px(6));
        let w = (r.right - self.px(10) - left - 3 * gap) / 4;
        RECT { left: left + i as i32 * (w + gap), top: r.top + self.px(8), right: left + i as i32 * (w + gap) + w, bottom: r.bottom - self.px(4) }
    }
    /// Кнопка под мышью; None — мышь не на кнопках (ряд выбран с клавиатуры).
    fn pointed(&self) -> Option<usize> {
        let mut p = POINT::default();
        // SAFETY: выходная структура; окно меню живо, пока меню открыто
        unsafe { GetCursorPos(&mut p).ok()?; if self.hwnd.get().is_invalid() || !ScreenToClient(self.hwnd.get(), &mut p).as_bool() { return None; } }
        let (r, first) = (self.tiles.get(), self.tile(self.tiles.get(), 0));
        // зазоры и поля относим к ближайшей кнопке: мимо в этом ряду не нажать
        let step = first.right - first.left + self.px(6);
        (p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom).then(|| ((p.x - first.left + self.px(3)) / step).clamp(0, MODES.len() as i32 - 1) as usize)
    }
    unsafe fn width(&self, dc: HDC, s: &str, font: usize) -> i32 { unsafe { SelectObject(dc, self.fonts[font].into()); let mut r = RECT::default(); DrawTextW(dc, &mut s.encode_utf16().collect::<Vec<_>>(), &mut r, DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX); r.right } }
    unsafe fn text(&self, dc: HDC, s: &str, mut r: RECT, font: usize, color: u32, flags: DRAW_TEXT_FORMAT) { unsafe { SelectObject(dc, self.fonts[font].into()); SetTextColor(dc, rgb(color)); DrawTextW(dc, &mut s.encode_utf16().collect::<Vec<_>>(), &mut r, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | flags); } }
    unsafe fn round(&self, dc: HDC, r: RECT, color: u32, radius: i32) { unsafe { let brush = CreateSolidBrush(rgb(color)); let old = SelectObject(dc, brush.into()); let pen = SelectObject(dc, GetStockObject(NULL_PEN)); let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, self.px(radius), self.px(radius)); SelectObject(dc, pen); SelectObject(dc, old); let _ = DeleteObject(brush.into()); } }
    unsafe fn draw(&self, d: &DRAWITEMSTRUCT) { unsafe {
        let dc = d.hDC; let r = d.rcItem; let s = self.state; let t = crate::design_tokens::tokens(s.dark);
        let danger = if s.dark { 0xff9b9b } else { 0xb92d43 }; let line = mix(t.bg, t.text, 30);
        let saved = SaveDC(dc); SetBkMode(dc, TRANSPARENT); FillRect(dc, &r, self.brush);
        let hwnd = WindowFromDC(dc);
        if !self.rounded.replace(true) && !hwnd.is_invalid() { let dark = s.dark as i32; let corner = 2i32; let border = rgb(line).0; let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const i32).cast(), 4); let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&corner as *const i32).cast(), 4); let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&border as *const u32).cast(), 4); }
        match d.itemID {
            TILES_ROW => {
                self.hwnd.set(hwnd); self.tiles.set(r);
                // с клавиатуры ряд выбирается целиком — это «Область»
                let hot = self.pointed().or(((d.itemState.0 & ODS_SELECTED.0) != 0).then_some(0));
                self.hover.set(self.pointed());
                for (i, (id, title, ..)) in MODES.iter().enumerate() {
                    let b = self.tile(r, i);
                    self.round(dc, b, if hot == Some(i) { mix(t.bg, t.accent, if s.dark { 60 } else { 34 }) } else { mix(t.bg, t.text, 12) }, 8);
                    let _ = DrawIconEx(dc, (b.left + b.right - self.px(24)) / 2, b.top + self.px(12), self.icons[icons::slot(*id as u32)], self.px(24), self.px(24), 0, None, DI_NORMAL);
                    self.text(dc, title, RECT { top: b.top + self.px(40), bottom: b.bottom - self.px(4), ..b }, 1, t.text, DT_CENTER);
                }
            }
            id if id >= 100 => { let b = CreateSolidBrush(rgb(line)); FillRect(dc, &RECT { left: r.left + self.px(18), top: (r.top + r.bottom) / 2, right: r.right - self.px(18), bottom: (r.top + r.bottom) / 2 + self.px(1) }, b); let _ = DeleteObject(b.into()); }
            id => {
                let Some(&(_, title, Some(command), key)) = find(id as usize) else { return; };
                let selected = (d.itemState.0 & ODS_SELECTED.0) != 0; let destructive = command == TrayCmd::Quit;
                if selected { self.round(dc, self.inset(r, 10, 1, 10, 1), mix(t.bg, if destructive { danger } else { t.text }, if destructive { 30 } else { 22 }), 8); }
                let icon = if id == 2 && s.recording { 10 } else { icons::slot(id) };
                let iy = r.top + (r.bottom - r.top - self.px(20)) / 2;
                let _ = DrawIconEx(dc, r.left + self.px(20), iy, self.icons[icon], self.px(20), self.px(20), 0, None, DI_NORMAL);
                let update = self.update.as_deref().map(|v| format!("Доступна версия {v}"));
                let title = if id == 2 && s.recording { "Остановить запись" } else if id == 7 { update.as_deref().unwrap_or(title) } else { title };
                let note = key.map_or("", |k| self.keys[k].as_str());
                // названию — всё, что осталось от сочетания или переключателя справа
                let note_w = if note.is_empty() { 0 } else { self.width(dc, note, 1) + self.px(10) };
                let mut tr = self.inset(r, 50, 0, if id == 4 { 76 } else { 20 }, 0); tr.right -= note_w;
                self.text(dc, title, tr, 0, if destructive { danger } else { t.text }, DT_LEFT);
                if !note.is_empty() { self.text(dc, note, self.inset(r, 50, 0, 20, 0), 1, t.muted, DT_RIGHT); }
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
    WM_MEASUREITEM => { let m = &mut *(lp.0 as *mut MEASUREITEMSTRUCT); if m.CtlType != ODT_MENU { return None } m.itemWidth = p.px(WIDTH) as u32; m.itemHeight = p.px(match m.itemID { TILES_ROW => 80, id if id >= 100 => 11, _ => 38 }) as u32; Some(LRESULT(1)) },
    WM_DRAWITEM => { let d = &*(lp.0 as *const DRAWITEMSTRUCT); if d.CtlType != ODT_MENU { return None } p.draw(d); Some(LRESULT(1)) }, _ => None } } }) }

/// Показать список пунктов и вернуть выбранный номер (0 — закрыли).
unsafe fn track(owner: HWND, brush: HBRUSH, rows: &[(u32, String)], at: POINT, flags: TRACK_POPUP_MENU_FLAGS) -> Result<usize, ()> { unsafe {
    let menu = CreatePopupMenu().map_err(|_| ())?;
    let info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND | MIM_STYLE, dwStyle: MNS_NOCHECK, hbrBack: brush, ..Default::default() };
    let build = (|| -> windows::core::Result<()> { SetMenuInfo(menu, &info)?;
        for (id, label) in rows {
            let mut text: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            let disabled = *id >= 100;
            let item = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_STRING, fType: MFT_OWNERDRAW, fState: if disabled { MFS_DISABLED } else { MFS_ENABLED }, wID: *id, dwTypeData: PWSTR(text.as_mut_ptr()), cch: (text.len() - 1) as u32, ..Default::default() };
            InsertMenuItemW(menu, u32::MAX, true, &item)?;
        }
        Ok(()) })();
    if build.is_err() { let _ = DestroyMenu(menu); return Err(()) }
    let _ = SetForegroundWindow(owner);
    // пока меню открыто, система перерисовывает ряд кнопок только при входе в него — подсветку ведём сами
    const HOVER: usize = 0x5253;
    unsafe extern "system" fn hover(_: HWND, _: u32, _: usize, _: u32) {
        ACTIVE.with(|a| if let Some(p) = a.borrow().as_ref() {
            if !p.hwnd.get().is_invalid() && p.pointed() != p.hover.get() { unsafe { let _ = InvalidateRect(Some(p.hwnd.get()), Some(&p.tiles.get()), false); } }
        });
    }
    SetTimer(Some(owner), HOVER, 30, Some(hover));
    let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | flags, at.x, at.y, None, owner, None).0 as usize;
    let _ = KillTimer(Some(owner), HOVER); let _ = DestroyMenu(menu); let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
    Ok(id)
} }

pub unsafe fn show(owner: HWND, anchor: POINT, state: State, keys: [String; 8], update: Option<String>) -> Result<Option<TrayCmd>, ()> { unsafe {
    if ACTIVE.with(|p| p.borrow().is_some()) { return Ok(None) }
    let _ = SetWindowPos(owner, None, anchor.x, anchor.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    let paint = Paint::new(owner, state, keys, update.clone()).ok_or(())?; let brush = paint.brush;
    // текст пунктов — для экранного диктора; рисуем сами
    let mut rows = Vec::new();
    let mut separator = 100;
    for &(id, label, cmd, _) in MENU {
        if id == 0 { rows.push((separator, String::new())); separator += 1; continue }
        if cmd == Some(TrayCmd::Install) && !state.can_install { continue }
        if cmd == Some(TrayCmd::Update) && update.is_none() { continue }
        let label = match cmd {
            Some(TrayCmd::Video) if state.recording => "Остановить запись".to_string(),
            Some(TrayCmd::ToggleSilent) => format!("Тихий режим: {}", if state.silent { "включён" } else { "выключен" }),
            Some(TrayCmd::Update) => format!("Доступна версия {}", update.as_deref().unwrap_or("")),
            _ => label.to_string(),
        };
        rows.push((id as u32, label));
    }
    ACTIVE.with(|p| *p.borrow_mut() = Some(paint));
    let picked = track(owner, brush, &rows, anchor, TPM_RIGHTALIGN | TPM_BOTTOMALIGN);
    let mut id = picked.unwrap_or(0);
    // ряд режимов: какая кнопка была под мышью, когда нажали; с клавиатуры — «Область»
    if id == TILES { if let Some(i) = ACTIVE.with(|p| p.borrow().as_ref().and_then(|p| p.hover.get())) { id = MODES[i].0; } }
    ACTIVE.with(|p| p.borrow_mut().take());
    picked?;
    Ok(find(id).and_then(|row| row.2))
} }

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { handle(msg, l).unwrap_or_else(|| DefWindowProcW(h, msg, w, l)) }
    }

    /// Живое меню на полсекунды на экране: `cargo test --bin rustshoter -- --ignored tray_menu_live` → %TEMP%\\rustshoter-shots.
    #[test]
    #[ignore]
    fn tray_menu_live() {
        let dir = std::env::temp_dir().join("rustshoter-shots");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, dark, recording) in [("menu-dark", true, false), ("menu-light", false, true)] {
            // SAFETY: своё окно и своё меню; всё закрывается здесь же
            unsafe {
                let owner = CreateWindowExW(WS_EX_TOOLWINDOW, windows::core::w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None).unwrap();
                SetWindowLongPtrW(owner, GWLP_WNDPROC, proc as *const () as isize);
                let file = dir.join(format!("{name}.png"));
                let h = owner.0 as isize;
                let shot = std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let m = rustshoter::capture::monitor_under_cursor();
                    let r = rustshoter::capture::Rect { left: 260, top: 200, right: 660, bottom: 700 };
                    let img = rustshoter::capture::grab_rect(&m, r);
                    let _ = PostMessageW(Some(HWND(h as _)), WM_CANCELMODE, WPARAM(0), LPARAM(0));
                    img.unwrap().save(file).unwrap();
                });
                let keys = crate::settings_ui::hotkey_list(&rustshoter::settings::Hotkeys::default());
                let got = show(owner, POINT { x: 640, y: 680 }, State { dark, silent: true, recording, can_install: true }, keys, Some("0.6.1".into()));
                shot.join().unwrap();
                let _ = DestroyWindow(owner);
                assert_eq!(got, Ok(None));
            }
        }
    }
}
