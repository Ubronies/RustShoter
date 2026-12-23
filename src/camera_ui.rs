//! Окно с камерой на время записи: попадает в видео. Мышью — перетащить, за край или колёсиком — размер, двойной щелчок — форма.
use crate::layered::Layered;
use image::imageops::{self, FilterType};
use rustshoter::record::camera::Camera;
use rustshoter::settings::{CamShape, CamSize, Settings};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, Transform};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub struct Bubble { _cam: Camera }

/// Высота окна в физических px (у круга — диаметр) и форма. Читает поток камеры, меняет мышь.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View { d: u32, shape: CamShape }

struct Win {
    win: Layered,
    view: Arc<Mutex<View>>,
    scale: f32,
    /// левый нижний угол первого показа
    start: (i32, i32),
    /// тянут за край: расстояние от центра до курсора и высота в начале
    drag: Option<(f32, u32)>,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
}

/// Высота в физических px.
fn height(s: &Settings, scale: f32) -> u32 {
    let d = match (s.cam_px, s.cam_size) { (0, CamSize::S) => 160.0, (0, CamSize::M) => 240.0, (0, CamSize::L) => 320.0, (px, _) => px as f32 };
    clamp(d * scale, scale)
}

fn clamp(d: f32, scale: f32) -> u32 { d.clamp(80.0 * scale, 640.0 * scale) as u32 }

/// Точка (x, y) окна w×h — у края: за него тянут размер.
fn at_edge(shape: CamShape, (w, h): (f32, f32), (x, y): (f32, f32), grip: f32) -> bool {
    if shape == CamShape::Circle { return (x - w / 2.0).hypot(y - h / 2.0) > w / 2.0 - grip; }
    x.min(y).min(w - x).min(h - y) < grip
}

impl Win {
    fn rect(&self) -> RECT {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: своё окно
        unsafe { GetWindowRect(self.win.hwnd(), &mut r) };
        r
    }

    /// Расстояние от центра окна до курсора.
    fn reach(&self) -> f32 {
        let (r, mut p) = (self.rect(), POINT { x: 0, y: 0 });
        // SAFETY: выходная структура
        unsafe { GetCursorPos(&mut p) };
        (p.x as f32 - (r.left + r.right) as f32 / 2.0).hypot(p.y as f32 - (r.top + r.bottom) as f32 / 2.0).max(1.0)
    }

    fn resize(&self, d: f32) { self.view.lock().unwrap().d = clamp(d, self.scale); }

    /// Показать кадр; новый размер — вокруг прежнего центра.
    fn put(&self, pm: &Pixmap) {
        let (r, w, h) = (self.rect(), pm.width() as i32, pm.height() as i32);
        // до первого кадра у окна размер 1×1
        let (x, y) = if r.right - r.left <= 1 { (self.start.0, self.start.1 - h) } else { (r.left + (r.right - r.left - w) / 2, r.top + (r.bottom - r.top - h) / 2) };
        self.win.show(x, y, pm);
    }
}

/// Запомнить выставленное мышью до следующей записи.
fn remember(v: View, scale: f32, size: bool) {
    // тесты не трогают настройки пользователя
    if cfg!(test) { return; }
    crate::flow::update(|s| { s.cam_shape = v.shape; if size { s.cam_px = (v.d as f32 / scale).round() as u16; } });
    if size { crate::settings_ui::cam_resized(); }
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // занято — сообщение пришло синхронно изнутри показа кадра
    let with = |f: &mut dyn FnMut(&mut Win) -> Option<(View, f32, bool)>| WIN.with(|c| {
        let save = c.try_borrow_mut().ok().and_then(|mut c| c.as_mut().and_then(f));
        if let Some((v, scale, size)) = save { remember(v, scale, size); }
    });
    match msg {
        // середина — «заголовок»: Windows сама таскает окно мышью
        WM_NCHITTEST => {
            let mut edge = false;
            with(&mut |c| {
                let r = c.rect();
                let p = (((l & 0xffff) as i16 as i32 - r.left) as f32, (((l >> 16) & 0xffff) as i16 as i32 - r.top) as f32);
                edge = at_edge(c.view.lock().unwrap().shape, ((r.right - r.left) as f32, (r.bottom - r.top) as f32), p, 10.0 * c.scale);
                None
            });
            return if edge { HTCLIENT } else { HTCAPTION } as LRESULT;
        }
        WM_SETCURSOR if (l & 0xffff) as u32 == HTCLIENT => {
            // SAFETY: системный курсор
            unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_SIZENWSE)) };
            return 1;
        }
        WM_LBUTTONDOWN => {
            with(&mut |c| { c.drag = Some((c.reach(), c.view.lock().unwrap().d)); None });
            // SAFETY: своё окно
            unsafe { SetCapture(h) };
        }
        WM_MOUSEMOVE => with(&mut |c| { if let Some((from, d)) = c.drag { c.resize(d as f32 * c.reach() / from); } None }),
        WM_LBUTTONUP => {
            with(&mut |c| c.drag.take().map(|_| (*c.view.lock().unwrap(), c.scale, true)));
            // SAFETY: захват мыши брали сами
            unsafe { ReleaseCapture() };
        }
        WM_CAPTURECHANGED => with(&mut |c| { c.drag = None; None }),
        WM_MOUSEWHEEL => with(&mut |c| {
            let d = c.view.lock().unwrap().d as f32 * 1.1f32.powf((w >> 16) as i16 as f32 / WHEEL_DELTA as f32);
            c.resize(d);
            Some((*c.view.lock().unwrap(), c.scale, true))
        }),
        WM_NCLBUTTONDBLCLK => with(&mut |c| {
            let mut v = c.view.lock().unwrap();
            v.shape = match v.shape { CamShape::Circle => CamShape::Square, CamShape::Square => CamShape::Wide, CamShape::Wide => CamShape::Circle };
            Some((*v, c.scale, false))
        }),
        // SAFETY: остальное — системе
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}

pub fn rounded(w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let mut p = PathBuilder::new();
    p.move_to(r, 0.0);
    p.line_to(w - r, 0.0);
    p.quad_to(w, 0.0, w, r);
    p.line_to(w, h - r);
    p.quad_to(w, h, w - r, h);
    p.line_to(r, h);
    p.quad_to(0.0, h, 0.0, h - r);
    p.line_to(0.0, r);
    p.quad_to(0.0, 0.0, r, 0.0);
    p.close();
    p.finish()
}

/// Кадр в нужной форме: круг и квадрат — из середины, `Wide` — целиком, со скруглёнными углами.
fn cut(img: &image::RgbaImage, v: View) -> Option<Pixmap> {
    let (iw, ih) = img.dimensions();
    let side = iw.min(ih);
    let (cw, ch) = if v.shape == CamShape::Wide { (iw, ih) } else { (side, side) };
    let (w, h) = ((v.d as u64 * cw as u64 / ch.max(1) as u64) as u32, v.d);
    let part = imageops::crop_imm(img, (iw - cw) / 2, (ih - ch) / 2, cw, ch);
    let small = imageops::resize(&*part, w, h, FilterType::Triangle);
    let mut pm = Pixmap::from_vec(small.into_raw(), tiny_skia::IntSize::from_wh(w, h)?)?;
    let mut mask = Mask::new(w, h)?;
    let (fw, fh) = (w as f32, h as f32);
    let path = match v.shape { CamShape::Circle => PathBuilder::from_circle(fw / 2.0, fh / 2.0, fw / 2.0 - 1.0)?, _ => rounded(fw, fh, fh * 0.12)? };
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    pm.apply_mask(&mask);
    Some(pm)
}

fn open(view: View, scale: f32, at: (i32, i32)) -> Option<Arc<Mutex<View>>> {
    let win = Layered::with("RustShoter.cam", 0, proc_)?;
    let gap = (16.0 * scale) as i32;
    let view = Arc::new(Mutex::new(view));
    WIN.with(|w| *w.borrow_mut() = Some(Win { win, view: view.clone(), scale, start: (at.0 + gap, at.1 - gap), drag: None }));
    Some(view)
}

/// Включить камеру; окно у левого нижнего угла области (`at` — левый нижний угол в экранных px).
/// Камера не открылась — `on_error` в потоке UI, окно убирается.
pub fn start(id: &str, s: &Settings, scale: f32, at: (i32, i32), on_error: impl FnOnce(String) + Send + 'static) -> Result<Bubble, String> {
    let view = open(View { d: height(s, scale), shape: s.cam_shape }, scale, at).ok_or("окно камеры не создалось")?;
    let cam = Camera::start(id, move |img| {
        let v = *view.lock().unwrap();
        let Some(pm) = cut(&img, v) else { return };
        let _ = slint::invoke_from_event_loop(move || WIN.with(|w| if let Some(win) = w.borrow().as_ref() { win.put(&pm) }));
    }, move |e| {
        let _ = slint::invoke_from_event_loop(move || { WIN.with(|w| w.borrow_mut().take()); on_error(e); });
    });
    Ok(Bubble { _cam: cam })
}

impl Drop for Bubble {
    fn drop(&mut self) { WIN.with(|w| w.borrow_mut().take()); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_cut_frame() {
        let img = image::RgbaImage::from_pixel(640, 480, image::Rgba([200, 100, 50, 255]));
        let a = |pm: &Pixmap, x: u32, y: u32| pm.pixel(x, y).unwrap().alpha();
        let c = cut(&img, View { d: 120, shape: CamShape::Circle }).unwrap();
        assert_eq!((c.width(), c.height(), a(&c, 10, 10), a(&c, 60, 60)), (120, 120, 0, 255));
        let s = cut(&img, View { d: 120, shape: CamShape::Square }).unwrap();
        assert_eq!((s.width(), a(&s, 10, 10), a(&s, 0, 0)), (120, 255, 0));
        let w = cut(&img, View { d: 120, shape: CamShape::Wide }).unwrap();
        assert_eq!((w.width(), w.height(), a(&w, 159, 60)), (160, 120, 255));
    }

    #[test]
    fn edge_resizes_and_middle_moves() {
        for s in [CamShape::Circle, CamShape::Square] {
            assert!(at_edge(s, (200.0, 200.0), (195.0, 100.0), 10.0));
            assert!(!at_edge(s, (200.0, 200.0), (100.0, 100.0), 10.0));
        }
    }

    /// Сообщения мыши настоящему окну (без камеры): колёсико — размер вокруг центра, двойной щелчок — форма по кругу.
    #[test]
    fn mouse_changes_size_and_shape() {
        let img = image::RgbaImage::from_pixel(640, 480, image::Rgba([200, 100, 50, 255]));
        let view = open(View { d: 200, shape: CamShape::Circle }, 1.0, (100, 500)).unwrap();
        let put = || WIN.with(|w| { let w = w.borrow(); let w = w.as_ref().unwrap(); w.put(&cut(&img, *view.lock().unwrap()).unwrap()); let r = w.rect(); (r.left, r.top, r.right, r.bottom) });
        assert_eq!(put(), (116, 284, 316, 484));
        let h = WIN.with(|w| w.borrow().as_ref().unwrap().win.hwnd());
        // SAFETY: сообщения своему окну
        let send = |msg, w, l| unsafe { SendMessageW(h, msg, w, l) };
        send(WM_MOUSEWHEEL, (WHEEL_DELTA as usize) << 16, 0);
        assert_eq!(put(), (106, 274, 326, 494), "на 10% больше, центр на месте");
        for _ in 0..40 { send(WM_MOUSEWHEEL, (-(WHEEL_DELTA as i32) as u16 as usize) << 16, 0); }
        assert_eq!(view.lock().unwrap().d, 80, "меньше не бывает");
        for want in [CamShape::Square, CamShape::Wide, CamShape::Circle] {
            send(WM_NCLBUTTONDBLCLK, HTCAPTION as usize, 0);
            assert_eq!(view.lock().unwrap().shape, want);
        }
        let (l, t, r, b) = put();
        let at = |x: i32, y: i32| ((y << 16) | (x & 0xffff)) as LPARAM;
        assert_eq!(send(WM_NCHITTEST, 0, at((l + r) / 2, (t + b) / 2)), HTCAPTION as LRESULT);
        assert_eq!(send(WM_NCHITTEST, 0, at(r - 3, (t + b) / 2)), HTCLIENT as LRESULT);
        WIN.with(|w| w.borrow_mut().take());
    }
}
