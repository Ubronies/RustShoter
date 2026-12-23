//! Прозрачные окна поверх всего, сквозные для мыши: рамка записи, подсветка курсора. Картинка — tiny-skia.
use std::ptr::{null, null_mut};
use tiny_skia::Pixmap;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub struct Layered(HWND);

/// Плашка с надписью: подсказки панели записи, «Прокручиваю…». `size` — кегль и `k` — масштаб монитора,
/// цвета — фон, рамка, текст.
pub fn plate(text: &str, size: f32, k: f32, [back, line, ink]: [u32; 3]) -> Option<Pixmap> {
    use rustshoter::editor::{draw, text_size, Pt, Shape};
    use tiny_skia::*;
    let pad = 8.0 * k;
    let (tw, th) = text_size(text, size * k);
    let (w, h) = ((tw + 2.0 * pad).ceil(), (th + pad).ceil());
    let mut pm = Pixmap::new(w as u32, h as u32)?;
    let paint = |c: u32| { let mut p = Paint { anti_alias: true, ..Default::default() }; p.set_color_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 255); p };
    let box_ = crate::camera_ui::rounded(w - 1.0, h - 1.0, 5.0 * k)?;
    let at = Transform::from_translate(0.5, 0.5);
    pm.fill_path(&box_, &paint(back), FillRule::Winding, at, None);
    pm.stroke_path(&box_, &paint(line), &Stroke::default(), at, None);
    draw(&mut pm, &Shape::Text { at: Pt { x: pad, y: pad / 2.0 }, text: text.into(), size: size * k, color: ink });
    Some(pm)
}

thread_local! { static FLASH: std::cell::RefCell<Option<Layered>> = const { std::cell::RefCell::new(None) }; }

/// Короткое подтверждение у середины области, без уведомления Windows. Следующему снимку не мешает: от захвата спрятано.
pub fn flash(text: &str, k: f32, (cx, cy): (i32, i32)) {
    let Some(pm) = plate(text, 14.0, k, [0x26282b, 0x3d4045, 0xf0f1f2]) else { return };
    let Some(l) = Layered::new() else { return };
    // SAFETY: своё окно
    unsafe { SetWindowDisplayAffinity(l.hwnd(), WDA_EXCLUDEFROMCAPTURE) };
    l.show(cx - pm.width() as i32 / 2, cy - pm.height() as i32 / 2, &pm);
    let me = l.hwnd();
    FLASH.with(|f| *f.borrow_mut() = Some(l));
    // за это время могла появиться следующая плашка — чужую не трогаем
    slint::Timer::single_shot(std::time::Duration::from_millis(1200), move || FLASH.with(|f| { f.borrow_mut().take_if(|l| l.hwnd() == me); }));
}

type WndProcFn = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

impl Layered {
    /// Сквозное для мыши окно (рамка, подсветка).
    pub fn new() -> Option<Layered> { Self::with("RustShoter.layer", WS_EX_TRANSPARENT, DefWindowProcW) }

    /// `extra` — добавочные стили; без WS_EX_TRANSPARENT окно ловит мышь там, где альфа не ноль.
    pub fn with(class: &str, extra: u32, proc_: WndProcFn) -> Option<Layered> {
        let class = rustshoter::winsys::wide(class);
        // SAFETY: класс регистрируется повторно без вреда (ошибка «уже есть» игнорируется), строки живут до конца
        let h = unsafe {
            let inst = GetModuleHandleW(null());
            let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
            RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | extra,
                class.as_ptr(), null(), WS_POPUP, 0, 0, 1, 1, null_mut(), null_mut(), inst, null(),
            )
        };
        (!h.is_null()).then_some(Layered(h))
    }

    pub fn hwnd(&self) -> HWND { self.0 }

    /// Поставить картинку (с прозрачностью) левым верхним углом в (x, y) экрана и показать.
    pub fn show(&self, x: i32, y: i32, pm: &Pixmap) {
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        // SAFETY: DIB-секция на w×h×4, копируем ровно столько; всё созданное освобождаем
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32,
                biCompression: BI_RGB, ..std::mem::zeroed()
            };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() { DeleteDC(dc); return; }
            // tiny-skia: RGBA с умноженной альфой; Windows ждёт BGRA с умноженной альфой
            let dst = std::slice::from_raw_parts_mut(bits as *mut u8, pm.data().len());
            for (d, s) in dst.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) { d.copy_from_slice(&[s[2], s[1], s[0], s[3]]); }
            let old = SelectObject(dc, bmp);
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let (pos, size, src) = (POINT { x, y }, SIZE { cx: w, cy: h }, POINT { x: 0, y: 0 });
            UpdateLayeredWindow(self.0, null_mut(), &pos, &size, dc, &src, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            ShowWindow(self.0, SW_SHOWNOACTIVATE);
        }
    }

    pub fn hide(&self) {
        // SAFETY: своё окно
        unsafe { ShowWindow(self.0, SW_HIDE) };
    }
}

impl Drop for Layered {
    fn drop(&mut self) {
        // SAFETY: своё окно, уничтожается один раз
        unsafe { DestroyWindow(self.0) };
    }
}
