//! Захват экрана: мониторы, DXGI Desktop Duplication, курсор, геометрия виртуального рабочего стола.
//! Все координаты — физические пиксели виртуального рабочего стола (процесс Per-Monitor DPI v2).
use image::RgbaImage;
use std::ptr::{null, null_mut};
use std::cell::RefCell;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Как RECT из WinAPI, но сравнимый и печатаемый (для тестов и логов).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }

impl Rect {
    pub fn width(&self) -> i32 { self.right - self.left }
    pub fn height(&self) -> i32 { self.bottom - self.top }
    pub fn contains(&self, (x, y): (i32, i32)) -> bool { x >= self.left && x < self.right && y >= self.top && y < self.bottom }
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Rect { Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom } }
}

#[derive(Clone, Debug, PartialEq)]
/// `work` — без панели задач.
pub struct MonitorInfo { pub device: String, pub rect: Rect, pub work: Rect, pub scale: f32 }

pub struct Shot { pub image: RgbaImage, pub origin: (i32, i32) }

pub fn virtual_to_monitor_px(p: (i32, i32), m: &MonitorInfo) -> (u32, u32) {
    ((p.0 - m.rect.left).max(0) as u32, (p.1 - m.rect.top).max(0) as u32)
}

pub fn stitch_layout(rects: &[Rect]) -> (Rect, Vec<(u32, u32)>) {
    let Some(first) = rects.first() else { return (Rect::default(), vec![]) };
    let b = rects.iter().fold(*first, |b, r| Rect {
        left: b.left.min(r.left), top: b.top.min(r.top), right: b.right.max(r.right), bottom: b.bottom.max(r.bottom),
    });
    (b, rects.iter().map(|r| ((r.left - b.left) as u32, (r.top - b.top) as u32)).collect())
}

fn wstr(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
}

fn info_of(hmon: HMONITOR) -> Option<MonitorInfo> {
    // SAFETY: cbSize выставлен, MONITORINFOEXW начинается с MONITORINFO
    unsafe {
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut mi.monitorInfo) == 0 { return None; }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Some(MonitorInfo { device: wstr(&mi.szDevice), rect: mi.monitorInfo.rcMonitor.into(), work: mi.monitorInfo.rcWork.into(), scale: dx as f32 / 96.0 })
    }
}

pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        // SAFETY: out — &mut Vec из monitors(), живёт весь вызов EnumDisplayMonitors
        let v = unsafe { &mut *(out as *mut Vec<MonitorInfo>) };
        v.extend(info_of(h));
        1
    }
    let mut v = Vec::new();
    // SAFETY: колбэк синхронный
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(cb), &mut v as *mut _ as LPARAM) };
    v
}

fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: простой out-параметр
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

pub fn monitor_under_cursor() -> MonitorInfo {
    let (x, y) = cursor_pos();
    // SAFETY: MonitorFromPoint с NEAREST всегда возвращает монитор
    let h = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    info_of(h).unwrap_or_else(|| monitors().remove(0))
}

/// Монитор, на котором окно (или ближайший к нему).
pub fn monitor_of(hwnd: isize) -> MonitorInfo {
    // SAFETY: MonitorFromWindow с NEAREST всегда возвращает монитор
    let h = unsafe { MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST) };
    info_of(h).unwrap_or_else(|| monitors().remove(0))
}

/// Пиксели кадра DXGI → RGBA8. HDR (FP16 scRGB) переводим сами по уровню белого монитора.
fn frame_to_rgba(data: &[u8], w: u32, h: u32, pitch: usize, hdr: bool, device: &str) -> RgbaImage {
    if hdr { return crate::hdr::hdr_to_rgba8(data, w, h, pitch, crate::winsys::sdr_white_level(device)); }
    let mut out = RgbaImage::new(w, h);
    for (y, row) in out.rows_mut().enumerate() {
        let src = &data[y * pitch..y * pitch + w as usize * 4];
        for (px, s) in row.zip(src.chunks_exact(4)) { px.0 = [s[2], s[1], s[0], 255]; }
    }
    out
}

/// Устройство Direct3D создаётся ~200 мс — держим по одному на видеокарту. Сам захват экрана
/// (DuplicateOutput1, ~1 мс) открываем только на время снимка: постоянно открытый мешал бы играм.
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIOutput6};
struct Gpu { luid: i64, dev: ID3D11Device, ctx: ID3D11DeviceContext }

thread_local! { static GPUS: RefCell<Vec<Gpu>> = const { RefCell::new(Vec::new()) }; }

fn hmon_of(m: &MonitorInfo) -> HMONITOR {
    let c = ((m.rect.left + m.rect.right) / 2, (m.rect.top + m.rect.bottom) / 2);
    // SAFETY: точка внутри монитора
    unsafe { MonitorFromPoint(POINT { x: c.0, y: c.1 }, MONITOR_DEFAULTTONEAREST) }
}

/// Создать устройство заранее (при старте), чтобы первый снимок не ждал.
pub fn warm_up() { let _ = with_gpu(hmon_of(&monitor_under_cursor()), |_, _| Ok(())); }

/// Видеокарта, к которой подключён монитор (их может быть две: встроенная и дискретная), и её выход.
fn adapter_of(hmon: HMONITOR) -> windows::core::Result<(IDXGIAdapter1, IDXGIOutput6, i64)> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    // SAFETY: COM-вызовы над живыми объектами
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
            for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                if o.GetDesc().is_ok_and(|d| d.Monitor.0 == hmon) {
                    let l = a.GetDesc1()?.AdapterLuid;
                    return Ok((a.clone(), o.cast()?, (l.HighPart as i64) << 32 | l.LowPart as i64));
                }
            }
        }
        Err(DXGI_ERROR_NOT_FOUND.into())
    }
}

fn device_on(a: &IDXGIAdapter1, luid: i64) -> windows::core::Result<Gpu> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    let (mut dev, mut ctx) = (None, None);
    // SAFETY: выходные параметры — локальные Option
    unsafe {
        D3D11CreateDevice(a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None,
            D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
    }
    let none = || windows::core::Error::from(windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_FOUND);
    Ok(Gpu { luid, dev: dev.ok_or_else(none)?, ctx: ctx.ok_or_else(none)? })
}

fn with_gpu<T>(hmon: HMONITOR, f: impl FnOnce(&Gpu, &IDXGIOutput6) -> windows::core::Result<T>) -> Result<T, String> {
    let (a, out, luid) = adapter_of(hmon).map_err(|e| format!("DXGI: {e}"))?;
    GPUS.with(|g| {
        let mut g = g.borrow_mut();
        if !g.iter().any(|x| x.luid == luid) { g.push(device_on(&a, luid).map_err(|e| format!("Direct3D: {e}"))?); }
        let r = f(g.iter().find(|x| x.luid == luid).expect("добавлено выше"), &out);
        // видеокарта сброшена (драйвер обновился) — в следующий раз создадим заново
        if r.is_err() { g.retain(|x| x.luid != luid); }
        r.map_err(|e| format!("DXGI: {e}"))
    })
}

/// Сырой кадр монитора: (байты, ширина, высота, шаг строки, это FP16, поворот монитора по часовой в четвертях).
fn duplicate(gpu: &Gpu, output: &IDXGIOutput6) -> windows::core::Result<(Vec<u8>, u32, u32, usize, bool, u8)> {
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    // SAFETY: COM-вызовы над живыми объектами; кадр отпускаем до Map, буфер Map читаем до Unmap
    unsafe {
        // FP16 первым: на HDR-мониторе Windows отдаст его без своей (блёклой) конвертации
        let dup = output.DuplicateOutput1(&gpu.dev, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM])?;
        // портретный или перевёрнутый монитор: кадр приходит в положении панели, «лёжа»
        let turns = match dup.GetDesc().Rotation {
            DXGI_MODE_ROTATION_ROTATE90 => 1, DXGI_MODE_ROTATION_ROTATE180 => 2, DXGI_MODE_ROTATION_ROTATE270 => 3, _ => 0,
        };
        let mut tex = None;
        // первый кадр бывает «пустым» (LastPresentTime == 0) — даём ещё 4 попытки, потом берём что есть
        for attempt in 0..5 {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match dup.AcquireNextFrame(33, &mut info, &mut res) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            if info.LastPresentTime == 0 && attempt < 4 { dup.ReleaseFrame()?; continue; }
            let src: ID3D11Texture2D = res.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_NOT_FOUND))?.cast()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            let sd = D3D11_TEXTURE2D_DESC {
                MipLevels: 1, ArraySize: 1, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..d
            };
            let mut staging = None;
            gpu.dev.CreateTexture2D(&sd, None, Some(&mut staging))?;
            let staging = staging.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_NOT_FOUND))?;
            gpu.ctx.CopyResource(&staging, &src);
            dup.ReleaseFrame()?;
            tex = Some((staging, d));
            break;
        }
        let (staging, d) = tex.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_WAIT_TIMEOUT))?;
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let pitch = m.RowPitch as usize;
        let data = std::slice::from_raw_parts(m.pData as *const u8, pitch * d.Height as usize).to_vec();
        gpu.ctx.Unmap(&staging, 0);
        Ok((data, d.Width, d.Height, pitch, d.Format == DXGI_FORMAT_R16G16B16A16_FLOAT, turns))
    }
}

pub fn grab_monitor(m: &MonitorInfo, with_cursor: bool) -> Result<Shot, String> {
    let hmon = hmon_of(m);
    // одна повторная попытка — на случай, если сохранённое устройство «протухло»
    let (data, w, h, pitch, hdr, turns) = with_gpu(hmon, duplicate).or_else(|_| with_gpu(hmon, duplicate))?;
    let mut image = turn(frame_to_rgba(&data, w, h, pitch, hdr, &m.device), turns);
    // у части видеокарт и виртуальных экранов (Parsec, RDP) DXGI на неподвижном экране отдаёт пустой чёрный кадр
    if is_black(&image) {
        match grab_gdi(m.rect) {
            Some(g) => { crate::log::line(&format!("{}: DXGI дал чёрный кадр, снято через GDI", m.device)); image = g; }
            None => crate::log::line(&format!("{}: DXGI дал чёрный кадр, GDI тоже не снял", m.device)),
        }
    }
    if (image.width() as i32, image.height() as i32) != (m.rect.width(), m.rect.height()) {
        return Err(format!("размер кадра {}x{} (поворот {}°) не совпал с монитором {} {:?}", image.width(), image.height(), turns as u32 * 90, m.device, m.rect));
    }
    if with_cursor {
        if let Some((cur, x, y)) = cursor_image() {
            blend_over(&mut image, &cur, x - m.rect.left, y - m.rect.top);
        }
    }
    Ok(Shot { image, origin: (m.rect.left, m.rect.top) })
}

fn is_black(img: &RgbaImage) -> bool { img.pixels().all(|p| p[0] | p[1] | p[2] == 0) }

/// Запасной снимок прямоугольника экрана через GDI (без HDR, зато не зависит от DXGI).
fn grab_gdi(r: Rect) -> Option<RgbaImage> {
    let (w, h) = (r.width(), r.height());
    if w <= 0 || h <= 0 { return None; }
    // SAFETY: GDI-объекты создаём и освобождаем здесь же; буфер ровно w*h*4 под 32-битный DIB сверху вниз
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() { return None; }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);
        let ok = BitBlt(mem, 0, 0, w, h, screen, r.left, r.top, SRCCOPY | CAPTUREBLT) != 0;
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        let lines = GetDIBits(mem, bmp, 0, h as u32, buf.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        (ok && lines == h).then(|| frame_to_rgba(&buf, w as u32, h as u32, w as usize * 4, false, ""))
    }
}

/// Прямоугольник монитора, без курсора: при прокрутке кадры идут один за другим, а DXGI на неподвижном экране ждёт.
pub fn grab_rect(m: &MonitorInfo, r: Rect) -> Result<RgbaImage, String> {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    // SAFETY: COM-вызов над живым объектом
    let hdr = adapter_of(hmon_of(m)).and_then(|(_, o, _)| unsafe { o.GetDesc1() }).is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
    if !hdr { return grab_gdi(r).ok_or_else(|| "экран не снялся".into()); }
    // у GDI на HDR-мониторе цвета блёклые
    let s = grab_monitor(m, false)?;
    Ok(image::imageops::crop_imm(&s.image, (r.left - m.rect.left) as u32, (r.top - m.rect.top) as u32, r.width() as u32, r.height() as u32).to_image())
}

/// Кадр DXGI в положении панели → как его видит пользователь (монитор повёрнут на `turns` четвертей по часовой).
fn turn(img: RgbaImage, turns: u8) -> RgbaImage {
    use image::imageops::{rotate90, rotate180, rotate270};
    match turns { 1 => rotate90(&img), 2 => rotate180(&img), 3 => rotate270(&img), _ => img }
}

/// Все мониторы одной картинкой; места, где мониторов нет, прозрачные. Один монитор не снялся —
/// остальные всё равно в кадре (его место прозрачное), ошибка — только если не снялся ни один.
pub fn grab_all(with_cursor: bool) -> Result<Shot, String> {
    let ms = monitors();
    let (b, off) = stitch_layout(&ms.iter().map(|m| m.rect).collect::<Vec<_>>());
    let mut image = RgbaImage::new(b.width() as u32, b.height() as u32);
    let mut errors = Vec::new();
    for (m, (x, y)) in ms.iter().zip(off) {
        match grab_monitor(m, with_cursor) {
            Ok(s) => image::imageops::replace(&mut image, &s.image, x as i64, y as i64),
            Err(e) => { crate::log::line(&format!("снимок {}: {e}", m.device)); errors.push(e); }
        }
    }
    if errors.len() == ms.len() { return Err(errors.into_iter().next().unwrap_or_else(|| "мониторов нет".into())); }
    Ok(Shot { image, origin: (b.left, b.top) })
}

/// Курсор рисуем сами: DXGI его не включает. Рисуем дважды — на чёрном и на белом —
/// и из разницы получаем прозрачность (так работают и цветные, и монохромные курсоры).
fn cursor_image() -> Option<(RgbaImage, i32, i32)> {
    // SAFETY: GDI-объекты создаём и удаляем здесь же; буфер DIB живёт, пока жив bmp
    unsafe {
        let mut ci: CURSORINFO = std::mem::zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() { return None; }
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(ci.hCursor, &mut ii) == 0 { return None; }
        let mut bm: BITMAP = std::mem::zeroed();
        let src = if ii.hbmColor.is_null() { ii.hbmMask } else { ii.hbmColor };
        GetObjectW(src, size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast());
        // у монохромного курсора маска двойной высоты (AND + XOR)
        let (w, h) = (bm.bmWidth, if ii.hbmColor.is_null() { bm.bmHeight / 2 } else { bm.bmHeight });
        if !ii.hbmColor.is_null() { DeleteObject(ii.hbmColor); }
        if !ii.hbmMask.is_null() { DeleteObject(ii.hbmMask); }
        if w <= 0 || h <= 0 { return None; }

        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32,
            biCompression: BI_RGB, ..std::mem::zeroed()
        };
        let dc = CreateCompatibleDC(null_mut());
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() { DeleteDC(dc); return None; }
        let old = SelectObject(dc, bmp);
        let n = (w * h * 4) as usize;
        let buf = std::slice::from_raw_parts_mut(bits as *mut u8, n);
        let mut draw = |bg: u8| {
            buf.fill(bg);
            DrawIconEx(dc, 0, 0, ci.hCursor, w, h, 0, null_mut(), DI_NORMAL);
            GdiFlush();
            buf.to_vec()
        };
        let (black, white) = (draw(0), draw(255));
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        Some((cursor_from_bw(&black, &white, w as u32, h as u32), ci.ptScreenPos.x - ii.xHotspot as i32, ci.ptScreenPos.y - ii.yHotspot as i32))
    }
}

/// BGRA на чёрном и на белом фоне → RGBA с прозрачностью: α = 1 − (белый − чёрный).
fn cursor_from_bw(black: &[u8], white: &[u8], w: u32, h: u32) -> RgbaImage {
    let mut out = RgbaImage::new(w, h);
    for (px, (b, wh)) in out.pixels_mut().zip(black.chunks_exact(4).zip(white.chunks_exact(4))) {
        let a = 255 - (wh[1] as i32 - b[1] as i32).clamp(0, 255);
        // на чёрном фоне цвет уже умножен на α — делим обратно
        let un = |c: u8| if a == 0 { 0 } else { (c as i32 * 255 / a).min(255) as u8 };
        px.0 = [un(b[2]), un(b[1]), un(b[0]), a as u8];
    }
    out
}

/// Наложить `src` (обычная, не премультиплицированная альфа) на непрозрачную `dst` в точке (x, y); вылезающее за край обрезается.
fn blend_over(dst: &mut RgbaImage, src: &RgbaImage, x: i32, y: i32) {
    for (sx, sy, s) in src.enumerate_pixels() {
        let (dx, dy) = (x + sx as i32, y + sy as i32);
        if dx < 0 || dy < 0 || dx >= dst.width() as i32 || dy >= dst.height() as i32 { continue; }
        let d = dst.get_pixel_mut(dx as u32, dy as u32);
        let a = s[3] as u32;
        for i in 0..3 { d[i] = ((s[i] as u32 * a + d[i] as u32 * (255 - a) + 127) / 255) as u8; }
    }
}

fn frame_bounds(hwnd: HWND) -> Option<Rect> {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: размер буфера — RECT, как требует DWMWA_EXTENDED_FRAME_BOUNDS
    let ok = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32) } == 0;
    let r = Rect::from(r);
    (ok && r.width() > 0 && r.height() > 0).then_some(r)
}

fn title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: длина буфера передана
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Активное окно без тени (рамка DWM), с заголовком.
pub fn foreground_window_rect() -> Option<(Rect, String)> {
    // SAFETY: без аргументов
    let h = unsafe { GetForegroundWindow() };
    if h.is_null() { return None; }
    frame_bounds(h).map(|r| (r, title(h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect { Rect { left, top, right, bottom } }

    #[test]
    fn stitch_two_side_by_side() {
        let (b, off) = stitch_layout(&[r(0, 0, 1920, 1080), r(1920, 0, 4480, 1440)]);
        assert_eq!(b, r(0, 0, 4480, 1440));
        assert_eq!(off, vec![(0, 0), (1920, 0)]);
    }

    #[test]
    fn stitch_negative_left() {
        let (b, off) = stitch_layout(&[r(-2560, 0, 0, 1440), r(0, 0, 1920, 1080)]);
        assert_eq!(b.left, -2560);
        assert_eq!(off[1], (2560, 0));
    }

    #[test]
    fn cursor_alpha_from_two_backgrounds() {
        // пиксели BGRA: 1) непрозрачный красный, 2) прозрачный, 3) белый на 50%
        let black = [0, 0, 255, 0, 0, 0, 0, 0, 128, 128, 128, 0];
        let white = [0, 0, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0];
        let img = cursor_from_bw(&black, &white, 3, 1);
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1, 0)[3], 0);
        let p = img.get_pixel(2, 0).0;
        assert!((p[3] as i32 - 128).abs() <= 1 && p[0] >= 254, "{p:?}");
    }

    #[test]
    fn blend_clips_and_mixes() {
        let mut dst = RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255]));
        let src = RgbaImage::from_pixel(2, 2, image::Rgba([255, 255, 255, 128]));
        blend_over(&mut dst, &src, 1, -1); // торчит вправо и вверх
        assert_eq!(dst.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(dst.get_pixel(1, 0).0, [128, 128, 128, 255]);
        assert_eq!(dst.get_pixel(1, 1).0, [0, 0, 0, 255]);
    }

    #[test]
    fn portrait_frame_turned_upright() {
        // панель 3×2 «лёжа», монитор повёрнут на 90° по часовой: левый верхний пиксель панели — справа вверху
        let mut img = RgbaImage::new(3, 2);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        let up = turn(img.clone(), 1);
        assert_eq!(up.dimensions(), (2, 3));
        assert_eq!(up.get_pixel(1, 0).0, [255, 0, 0, 255]);
        assert_eq!(turn(img.clone(), 3).get_pixel(0, 2).0, [255, 0, 0, 255]);
        assert_eq!(turn(img.clone(), 2).get_pixel(2, 1).0, [255, 0, 0, 255]);
        assert_eq!(turn(img, 0).get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn black_frame_detected_and_gdi_grabs_real_monitor() {
        assert!(is_black(&RgbaImage::from_pixel(3, 2, image::Rgba([0, 0, 0, 255]))));
        assert!(!is_black(&RgbaImage::from_pixel(3, 2, image::Rgba([0, 1, 0, 255]))));
        let m = &monitors()[0];
        let g = grab_gdi(m.rect).expect("GDI не снял монитор");
        assert_eq!((g.width() as i32, g.height() as i32), (m.rect.width(), m.rect.height()));
        assert!(!is_black(&g), "GDI тоже дал чёрный кадр");
    }

    #[test]
    fn real_monitors_present() {
        let ms = monitors();
        assert!(!ms.is_empty());
        assert!(ms.iter().all(|m| m.rect.width() > 0 && m.device.starts_with(r"\\.\")), "{ms:?}");
    }

    #[test]
    fn virtual_to_monitor_px_scaled() {
        let m = MonitorInfo { device: "B".into(), rect: r(1920, 0, 4800, 1620), work: r(1920, 0, 4800, 1580), scale: 1.5 };
        assert_eq!(virtual_to_monitor_px((1920 + 300, 150), &m), (300, 150));
    }
}
