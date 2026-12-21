//! Окна со своей шапкой (настройки, история): за шапку их таскает сама Windows, углы скруглены, размер один.
//! На маленьком экране окно уменьшается целиком, поэтому всё его содержимое видно всегда.
use crate::overlay::hwnd_of;
use rustshoter::capture::{monitor_of, monitor_under_cursor, MonitorInfo};
use slint::{ComponentHandle, PhysicalPosition, PhysicalSize, Timer, Weak};
use std::cell::Cell;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Высота шапки, место значка слева и кнопок справа — как TitleBar в ui/controls.slint.
const TITLE: f32 = 34.0;
const LOGO: f32 = 40.0;
const BUTTONS: f32 = 92.0;
const SUBCLASS: usize = 0x5253;

/// Место шапки, за которое тащат окно: значок и кнопки остаются программе.
fn on_title(x: f32, y: f32, width: f32) -> bool { y < TITLE && x >= LOGO && x < width - BUTTONS }

/// Масштаб монитора, а если окно `size` (логические px) не влезает в рабочую область `work` — меньше, чтобы влезло.
pub fn fit_scale(dpi: f32, work: (i32, i32), size: (f32, f32)) -> f32 {
    dpi.min(work.0 as f32 / size.0).min(work.1 as f32 / size.1)
}

/// Привести масштаб и размер окна к монитору.
pub fn rescale(w: &slint::Window, size: (f32, f32), k: f32) {
    let px = PhysicalSize::new((size.0 * k).round() as u32, (size.1 * k).round() as u32);
    // масштаб тот же, а размер мог остаться от другого монитора
    if (w.scale_factor() - k).abs() < 0.001 && w.size() == px { return; }
    w.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: k });
    w.set_size(px);
}

fn scale_on(m: &MonitorInfo, size: (f32, f32)) -> f32 { fit_scale(m.scale, (m.work.width(), m.work.height()), size) }

/// Скруглить системное окно (Windows 11; на 10 углы скруглены прозрачностью самого окна).
pub fn round(w: &slint::Window) {
    // SAFETY: своё окно; DWMWA_WINDOW_CORNER_PREFERENCE = 33, 2 — скруглить
    unsafe { windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd_of(w) as _, 33, (&2i32 as *const i32).cast(), 4) };
}

/// Показать окно впереди остальных: первый раз — по центру монитора с мышью, потом — где его оставили.
/// Создавать окно — после `overlay::place_hidden`: до первой расстановки оно ждёт за экраном.
pub fn show<T: ComponentHandle + 'static>(w: &T, size: (f32, f32)) {
    let _ = w.show();
    let _ = w.window().set_minimized(false);
    settle(w.as_weak(), size, 40);
}

/// Окно winit появляется не сразу, а на следующем проходе цикла — ждём его до секунды.
fn settle<T: ComponentHandle + 'static>(weak: Weak<T>, size: (f32, f32), tries: u32) {
    let Some(c) = weak.upgrade() else { return };
    let w = c.window();
    let h = hwnd_of(w);
    if h == 0 {
        if tries > 0 { Timer::single_shot(Duration::from_millis(25), move || settle(weak, size, tries - 1)); }
        return;
    }
    let weak2 = weak.clone();
    subclass(h, size, move |back| {
        let weak = weak2.clone();
        Timer::single_shot(Duration::ZERO, move || if let Some(c) = weak.upgrade() { fit(c.window(), size, back); });
    });
    fit(w, size, true);
    round(w);
    // SAFETY: своё окно; право на передний план даёт клик по трею или второй экземпляр (AllowSetForegroundWindow)
    unsafe { SetForegroundWindow(h as _) };
}

/// Подогнать окно под его монитор; `back` — и вернуть целиком в рабочую область.
fn fit(w: &slint::Window, size: (f32, f32), back: bool) {
    let pos = w.position();
    let m = if pos.x <= -30000 { monitor_under_cursor() } else { monitor_of(hwnd_of(w)) };
    let k = scale_on(&m, size);
    let (x, y) = place((pos.x, pos.y), ((size.0 * k).round() as i32, (size.1 * k).round() as i32), m.work);
    if back && (x, y) != (pos.x, pos.y) { w.set_position(PhysicalPosition::new(x, y)); }
    rescale(w, size, k);
}

/// Окно, которое ещё не ставили, — в центр; остальные целиком возвращаем в рабочую область.
fn place(pos: (i32, i32), size: (i32, i32), work: rustshoter::capture::Rect) -> (i32, i32) {
    if pos.0 <= -30000 { return (work.left + (work.width() - size.0) / 2, work.top + (work.height() - size.1) / 2); }
    (pos.0.min(work.right - size.0).max(work.left), pos.1.min(work.bottom - size.1).max(work.top))
}

struct Frame { size: (f32, f32), moved: Box<dyn Fn(bool)>, dragging: Cell<bool> }

fn subclass(h: isize, size: (f32, f32), moved: impl Fn(bool) + 'static) {
    // SAFETY: своё окно этого потока; Frame живёт до WM_NCDESTROY, там же и освобождается
    unsafe {
        if GetWindowSubclass(h as _, Some(frame_proc), SUBCLASS, std::ptr::null_mut()) != 0 { return; }
        let f = Box::into_raw(Box::new(Frame { size, moved: Box::new(moved), dragging: Cell::new(false) }));
        if SetWindowSubclass(h as _, Some(frame_proc), SUBCLASS, f as usize) == 0 { drop(Box::from_raw(f)); }
    }
}

unsafe extern "system" fn frame_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, data: usize) -> LRESULT {
    // SAFETY: data — Frame из subclass, жив до WM_NCDESTROY
    unsafe {
        let f = &*(data as *const Frame);
        match msg {
            // шапку отдаём Windows: она сама тащит окно, липнет к краям и помнит отпускание кнопки
            WM_NCHITTEST => {
                let mut r = std::mem::zeroed();
                GetWindowRect(h, &mut r);
                let k = (r.bottom - r.top) as f32 / f.size.1;
                let (x, y) = ((l & 0xffff) as i16 as i32 - r.left, (l >> 16) as i16 as i32 - r.top);
                if on_title(x as f32 / k, y as f32 / k, f.size.0) { return HTCAPTION as LRESULT; }
            }
            // перетащили на другой монитор — там окно тоже должно влезть
            WM_ENTERSIZEMOVE => f.dragging.set(true),
            WM_EXITSIZEMOVE => { f.dragging.set(false); (f.moved)(false); }
            // сменили масштаб или разрешение при открытом окне. Пока тащат — не вмешиваемся, подгоним в конце
            WM_DPICHANGED | WM_DISPLAYCHANGE if !f.dragging.get() => (f.moved)(true),
            // панель задач подросла вслед за масштабом или её передвинули
            WM_SETTINGCHANGE if w == SPI_SETWORKAREA as usize && !f.dragging.get() => (f.moved)(true),
            WM_NCDESTROY => {
                RemoveWindowSubclass(h, Some(frame_proc), id);
                drop(Box::from_raw(data as *mut Frame));
            }
            _ => {}
        }
        DefSubclassProc(h, msg, w, l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustshoter::capture::Rect;

    /// Окна на живом экране: `cargo test --bin rustshoter -- --ignored windows_live` → %TEMP%\\rustshoter-shots\\live-*.png.
    #[test]
    #[ignore]
    fn windows_live() {
        use crate::{HistoryWindow, SettingsWindow, Theme};
        use slint::winit_030::winit::platform::windows::EventLoopBuilderExtWindows;
        use std::{cell::RefCell, rc::Rc};
        const SIZE: (f32, f32) = (940.0, 620.0);
        let mut b = slint::winit_030::winit::event_loop::EventLoop::with_user_event();
        b.with_any_thread(true);
        slint::BackendSelector::new().with_winit_window_attributes_hook(crate::overlay::window_attributes).with_winit_event_loop_builder(b).renderer_name("software".into()).select().unwrap();
        let after = |ms, f: Box<dyn FnOnce()>| Timer::single_shot(Duration::from_millis(ms), f);
        let rect = |h: isize| { let mut r = unsafe { std::mem::zeroed() }; unsafe { GetWindowRect(h as _, &mut r) }; r };
        let grab = move |r: windows_sys::Win32::Foundation::RECT| {
            let m = monitor_under_cursor();
            let r = Rect { left: (r.left - 12).max(m.rect.left), top: (r.top - 12).max(m.rect.top), right: (r.right + 12).min(m.rect.right), bottom: (r.bottom + 12).min(m.rect.bottom) };
            rustshoter::capture::grab_rect(&m, r).unwrap()
        };
        let dir = std::env::temp_dir().join("rustshoter-shots");
        std::fs::create_dir_all(&dir).unwrap();
        let at = |x: f32, y: f32| ((y as i32) << 16 | x as i32) as LPARAM;
        let click = move |h: isize, x: f32, y: f32| unsafe {
            PostMessageW(h as _, WM_MOUSEMOVE, 0, at(x, y));
            PostMessageW(h as _, WM_LBUTTONDOWN, 1, at(x, y));
            PostMessageW(h as _, WM_LBUTTONUP, 0, at(x, y));
        };
        let win: Rc<RefCell<Option<SettingsWindow>>> = Rc::default();
        let get = { let win = win.clone(); move || win.borrow().as_ref().unwrap().clone_strong() };
        after(100, { let win = win.clone(); Box::new(move || {
            crate::overlay::place_hidden();
            let w = SettingsWindow::new().unwrap();
            let ww = w.as_weak();
            w.on_close_clicked(move || { ww.unwrap().hide().unwrap(); });
            crate::settings_ui::dress(w.global::<Theme>());
            show(&w, SIZE);
            *win.borrow_mut() = Some(w);
        }) });
        after(1000, { let (get, dir) = (get.clone(), dir.clone()); Box::new(move || {
            let h = hwnd_of(get().window());
            let r = rect(h);
            assert_eq!((r.right - r.left, r.bottom - r.top), (940, 620));
            let img = grab(r);
            img.save(dir.join("live-settings.png")).unwrap();
            assert_ne!(img.get_pixel(12, 12), img.get_pixel(12 + 200, 12 + 3), "угол окна прозрачный");
            let hit = |x: i32, y: i32| unsafe { SendMessageW(h as _, WM_NCHITTEST, 0, at((r.left + x) as f32, (r.top + y) as f32)) };
            assert_eq!([hit(300, 10), hit(20, 10), hit(920, 10), hit(300, 100)], [HTCAPTION as isize, HTCLIENT as isize, HTCLIENT as isize, HTCLIENT as isize]);
            // двойной щелчок по шапке и край экрана не разворачивают окно единого размера
            assert_eq!(unsafe { GetWindowLongW(h as _, GWL_STYLE) } as u32 & (WS_MAXIMIZEBOX | WS_THICKFRAME), 0);
            // свёрнутое возвращается туда же
            get().window().set_position(PhysicalPosition::new(60, 40));
            get().window().set_minimized(true);
            assert!(unsafe { IsIconic(h as _) } != 0);
            show(&get(), SIZE);
            click(h, 100.0, 141.0);
        }) });
        after(1300, { let get = get.clone(); Box::new(move || {
            assert_eq!(get().get_page(), 2, "один щелчок по разделу");
            let r = rect(hwnd_of(get().window()));
            assert_eq!((r.left, r.top, r.right - r.left), (60, 40, 940), "после сворачивания — на прежнем месте");
            click(hwnd_of(get().window()), 830.0, 276.0);
        }) });
        after(1600, { let (get, dir) = (get.clone(), dir.clone()); Box::new(move || {
            grab(rect(hwnd_of(get().window()))).save(dir.join("live-list.png")).unwrap();
            click(hwnd_of(get().window()), 830.0, 276.0 + 19.0 + 4.0 + 45.0);
        }) });
        after(1800, { let get = get.clone(); Box::new(move || {
            assert_eq!(get().global::<crate::Cfg>().get_video_quality(), 1, "выбран второй пункт списка");
            // окно на маленьком экране
            rescale(get().window(), SIZE, 0.8);
        }) });
        after(2200, { let (get, dir) = (get.clone(), dir.clone()); Box::new(move || {
            let h = hwnd_of(get().window());
            let r = rect(h);
            assert_eq!((r.right - r.left, r.bottom - r.top), (752, 496));
            grab(r).save(dir.join("live-small.png")).unwrap();
            click(h, 917.0 * 0.8, 17.0 * 0.8);
        }) });
        after(2400, Box::new(move || { assert!(!get().window().is_visible(), "крестик закрывает с первого щелчка"); crate::tray::set_can_install(true); crate::tray_panel::show(true) }));
        let shot = move |name: &'static str, dir: std::path::PathBuf| {
            let h = crate::tray_panel::hwnd();
            let img = grab(rect(h));
            img.save(dir.join(name)).unwrap();
        };
        after(3000, { let dir = dir.clone(); Box::new(move || {
            shot("live-menu.png", dir);
            unsafe { PostMessageW(crate::tray_panel::hwnd() as _, WM_KEYDOWN, 0x28, 0x0150_0001); PostMessageW(crate::tray_panel::hwnd() as _, WM_KEYDOWN, 0x28, 0x0150_0001) };
        }) });
        after(3200, { let dir = dir.clone(); Box::new(move || {
            shot("live-menu-keys.png", dir);
            unsafe { PostMessageW(crate::tray_panel::hwnd() as _, WM_KEYDOWN, 0x1B, 0x0001_0001) };
        }) });
        after(3900, Box::new(|| { assert!(!crate::tray_panel::is_open(), "Esc закрывает"); crate::tray_panel::show(false) }));
        after(3900, { let dir = dir.clone(); Box::new(move || shot("live-left.png", dir)) });
        let hist: Rc<RefCell<Option<HistoryWindow>>> = Rc::default();
        after(4100, { let hist = hist.clone(); Box::new(move || {
            crate::overlay::place_hidden();
            let w = HistoryWindow::new().unwrap();
            crate::settings_ui::dress(w.global::<Theme>());
            let img = |i: u8| { let mut b = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(if i % 3 == 0 { 60 } else { 308 }, 172); b.make_mut_slice().fill(slint::Rgba8Pixel::new(90 + i * 7, 140, 200 - i * 5, 255)); slint::Image::from_rgba8(b) };
            w.set_shots(slint::ModelRc::new(slint::VecModel::from((0..20).map(img).collect::<Vec<_>>())));
            w.set_times(slint::ModelRc::new(slint::VecModel::from((0..20).map(|i| format!("21.12, 10:{:02}", 59 - i).into()).collect::<Vec<slint::SharedString>>())));
            show(&w, SIZE);
            *hist.borrow_mut() = Some(w);
        }) });
        after(4900, Box::new(move || {
            grab(rect(hwnd_of(hist.borrow().as_ref().unwrap().window()))).save(dir.join("live-history.png")).unwrap();
            slint::quit_event_loop().unwrap();
        }));
        slint::run_event_loop_until_quit().unwrap();
    }

    #[test]
    fn small_screen_shrinks_window() {
        let size = (940.0, 620.0);
        assert_eq!(fit_scale(1.0, (1920, 1040), size), 1.0);
        assert_eq!(fit_scale(1.5, (2560, 1400), size), 1.5);
        // 1366×768 при 125 %: по высоте помещается 728 px вместо 775
        let k = fit_scale(1.25, (1366, 728), size);
        assert!(k < 1.25 && (620.0 * k).round() <= 728.0 && (940.0 * k).round() <= 1366.0, "{k}");
    }

    #[test]
    fn title_drags_but_logo_and_buttons_do_not() {
        assert!(on_title(300.0, 10.0, 940.0));
        assert!(!on_title(20.0, 10.0, 940.0) && !on_title(860.0, 10.0, 940.0) && !on_title(930.0, 10.0, 940.0) && !on_title(300.0, 40.0, 940.0));
    }

    #[test]
    fn window_centered_first_then_kept_on_screen() {
        let work = Rect { left: 0, top: 0, right: 1280, bottom: 760 };
        assert_eq!(place((-32000, -32000), (940, 620), work), (170, 70));
        assert_eq!(place((100, 50), (940, 620), work), (100, 50));
        assert_eq!(place((900, 700), (940, 620), work), (340, 140));
    }
}
