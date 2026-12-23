//! Оверлей выделения поверх замороженного кадра. Region — только монитор под курсором,
//! остальные мониторы живут своей жизнью; Desktop — одно окно на все мониторы.
use crate::{Overlay, PxRect};
use rustshoter::capture::{self, Rect, Shot};
use rustshoter::settings::Settings;
use slint::{ComponentHandle, Image, PhysicalPosition, PhysicalSize, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::rc::Rc;

/// Record и Scroll — выделение под запись видео и под прокрутку: как Region, но в меню только «Весь этот экран».
pub enum Mode { Region, Monitor, Desktop, Window, Record, Scroll }

pub enum Outcome {
    /// `rect` — (x, y, w, h) в пикселях `shot`.
    /// `flip` — выделяли с зажатым Ctrl: редактор наоборот (включён в настройках — не открывать, выключен — открыть).
    Selected { shot: Shot, rect: (u32, u32, u32, u32), title: String, flip: bool },
    Cancelled,
}

type Done = Rc<RefCell<Option<Box<dyn FnOnce(Outcome)>>>>;

thread_local! {
    /// Куда поставить следующее создаваемое окно (физ. пиксели): берёт ловушка `window_attributes`.
    static PLACE: std::cell::Cell<Option<(i32, i32, u32, u32)>> = const { std::cell::Cell::new(None) };
    /// Окно оверлея одно на всю программу: создаётся при запуске (`prewarm`) и дальше только прячется
    /// и показывается — новое окно Windows показывает с анимацией «выпрыгивания» и создаёт заметно дольше.
    static WIN: RefCell<Option<Overlay>> = const { RefCell::new(None) };
    /// Новое окно — обычное, с кнопкой на панели задач.
    static TASKBAR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Esc зажат с прошлого окна: ждём, пока отпустят.
    static ESC_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Пока оверлей на экране — следим за Esc сами: фокус мог уйти к ползунку толщины, и до окна Esc не дойдёт.
    static ESC: slint::Timer = slint::Timer::default();
}

/// Ловушка Slint на создание окна: оверлей сразу рождается на своём месте и своего размера,
/// без кадра «стандартное окно → прыжок на весь экран».
pub fn window_attributes(a: slint::winit_030::winit::window::WindowAttributes) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::{dpi, platform::windows::WindowAttributesExtWindows};
    match PLACE.with(|p| p.take()) {
        Some((x, y, w, h)) => a.with_position(dpi::PhysicalPosition::new(x, y)).with_inner_size(dpi::PhysicalSize::new(w, h))
            .with_decorations(false).with_skip_taskbar(!TASKBAR.with(|t| t.replace(false))),
        None => a,
    }
}

/// HWND окна Slint (0, пока winit-окно не создано).
pub fn hwnd_of(w: &slint::Window) -> isize {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    w.with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }).unwrap_or(0)
}

/// Выключить окну анимацию появления/скрытия (DWM) и дать ему свой крестик-прицел.
fn tune(ui: &Overlay) {
    let h = hwnd_of(ui.window());
    if h == 0 { return; }
    crate::cross::watch(h);
    let on: i32 = 1;
    // SAFETY: hwnd живой (окно winit), атрибут — BOOL, 4 байта
    unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            h as _, windows_sys::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED as u32, (&on as *const i32).cast(), 4)
    };
}

fn window() -> Overlay {
    if let Some(w) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) { return w; }
    // создаём за экраном и сразу прячем: окно появилось, анимацию ему выключили, дальше показываем без неё
    PLACE.with(|p| p.set(Some((-32000, -32000, 1, 1))));
    let ui = Overlay::new().expect("окно оверлея");
    let _ = ui.show();
    PLACE.with(|p| p.set(None));
    // окно winit появляется только после запуска цикла событий — анимацию выключаем чуть позже
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
        if let Some(ui) = weak.upgrade() { tune(&ui); let _ = ui.hide(); }
    });
    WIN.with(|w| *w.borrow_mut() = Some(ui.clone_strong()));
    ui
}

/// Создать окно оверлея заранее, при запуске программы.
pub fn prewarm() { let _ = window(); }

/// Оверлей сейчас на экране.
pub fn is_open() -> bool { WIN.with(|w| w.borrow().as_ref().is_some_and(|w| w.window().is_visible())) }

/// Esc, пойманный не самим окном.
pub fn escape() { if let Some(ui) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) { ui.invoke_escape(); } }

/// Закрыть оверлей. Окно не уничтожаем, а прячем; кадр стираем, чтобы при следующем показе
/// не мелькнул старый снимок.
pub fn close() {
    let Some(ui) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) else { return };
    ESC.with(|t| t.stop());
    let _ = ui.hide();
    ui.set_shot(Image::default());
    ui.set_preview(Image::default());
}

fn finish(done: &Done, o: Outcome) {
    if let Some(f) = done.borrow_mut().take() { f(o); }
}

/// Пересечение окна с кадром, в пикселях кадра.
fn to_local(r: Rect, shot: &Shot) -> Option<(u32, u32, u32, u32)> {
    let (ox, oy) = shot.origin;
    let x0 = (r.left - ox).clamp(0, shot.image.width() as i32);
    let y0 = (r.top - oy).clamp(0, shot.image.height() as i32);
    let x1 = (r.right - ox).clamp(0, shot.image.width() as i32);
    let y1 = (r.bottom - oy).clamp(0, shot.image.height() as i32);
    (x1 > x0 && y1 > y0).then(|| (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
}

pub fn open(mode: Mode, settings: &Settings, done: impl FnOnce(Outcome) + 'static) {
    open_with(mode, settings, Rc::new(RefCell::new(Some(Box::new(done)))));
}

fn open_with(mode: Mode, settings: &Settings, done: Done) {
    close();
    let cursor = settings.show_cursor;
    // активное окно запоминаем до того, как оверлей сам станет активным
    let fg = capture::foreground_window_rect();
    let grabbed = match mode {
        Mode::Region | Mode::Monitor | Mode::Record | Mode::Scroll => { let m = capture::monitor_under_cursor(); capture::grab_monitor(&m, cursor).map(|s| (s, Some(m))) }
        Mode::Desktop | Mode::Window => capture::grab_all(cursor).map(|s| (s, None)),
    };
    let (shot, mon) = match grabbed {
        Ok(v) => v,
        Err(e) => { crate::tray::toast("RustShoter", &format!("Не удалось снять экран: {e}")); return finish(&done, Outcome::Cancelled); }
    };
    let (w, h) = (shot.image.width(), shot.image.height());
    let title = fg.as_ref().map(|f| f.1.clone()).unwrap_or_default();
    match mode {
        // весь кадр сразу в редактор: там рамку можно ужать
        Mode::Monitor | Mode::Desktop => return finish(&done, Outcome::Selected { rect: (0, 0, w, h), shot, title, flip: false }),
        Mode::Window => {
            return match fg.as_ref().and_then(|(r, t)| to_local(*r, &shot).map(|rc| (rc, t.clone()))) {
                Some((rect, title)) => finish(&done, Outcome::Selected { shot, rect, title, flip: false }),
                None => finish(&done, Outcome::Cancelled),
            };
        }
        Mode::Region | Mode::Record | Mode::Scroll => {}
    }

    // область под запись и прокрутку не запоминаем и в редактор не отдаём
    let area_only = matches!(mode, Mode::Record | Mode::Scroll);
    let ui = prepare(&shot);
    ui.set_record_mode(area_only);
    ui.set_hint(match mode {
        Mode::Record => format!("Видео: выделите область. {}", match (&settings.mic, &settings.system_audio) {
            (Some(_), Some(_)) => "Микрофон и звук компьютера включены",
            (Some(_), None) => "Микрофон включён",
            (None, Some(_)) => "Звук компьютера включён",
            (None, None) => "Без звука",
        }),
        Mode::Scroll => "Снимок с прокруткой: выделите часть страницы, которая прокручивается".into(),
        _ => "Выделите область. Enter снимет весь экран, правая кнопка откроет меню".into(),
    }.into());
    if let Some(m) = mon.filter(|_| settings.remember_area && !area_only) {
        if let Some(a) = settings.last_area.as_ref().filter(|a| a.monitor == m.device).and_then(|a| a.clamp_to(w, h)) {
            ui.set_sel(PxRect { x: a.x, y: a.y, w: a.w as i32, h: a.h as i32 });
            ui.set_has_sel(true);
        }
    }

    let shot = Rc::new(RefCell::new(Some(shot)));
    {
        let (done, shot, title) = (done.clone(), shot.clone(), title.clone());
        ui.on_finished(move |r, flip| {
            let Some(s) = shot.borrow_mut().take() else { return };
            finish(&done, Outcome::Selected { shot: s, rect: (r.x as u32, r.y as u32, r.w as u32, r.h as u32), title: title.clone(), flip });
        });
    }
    {
        let done = done.clone();
        ui.on_cancel(move || { close(); finish(&done, Outcome::Cancelled); });
    }
    {
        let (done, settings, shot) = (done.clone(), settings.clone(), shot.clone());
        ui.on_menu(move |i| {
            let Some(s) = shot.borrow_mut().take() else { return };
            let full = (0, 0, s.image.width(), s.image.height());
            match i {
                0 => finish(&done, Outcome::Selected { shot: s, rect: full, title: title.clone(), flip: false }),
                1 => {
                    // done ещё не вызван — передаём его новому оверлею на все экраны. Не отсюда же:
                    // open_with переназначает on_menu, а Slint падает, если обработчик меняют, пока он работает
                    let (settings, done) = (settings.clone(), done.clone());
                    slint::Timer::single_shot(std::time::Duration::ZERO, move || open_with(Mode::Desktop, &settings, done));
                }
                _ => match fg.as_ref().and_then(|(r, t)| to_local(*r, &s).map(|rc| (rc, t.clone()))) {
                    Some((rect, title)) => finish(&done, Outcome::Selected { shot: s, rect, title, flip: false }),
                    None => { close(); finish(&done, Outcome::Cancelled); }
                },
            }
        });
    }

    reveal(&ui);
}

/// Окно оверлея с кадром, сброшенное в начальное состояние и поставленное на место кадра (пока спрятано).
pub fn prepare(shot: &Shot) -> Overlay {
    let (w, h) = (shot.image.width(), shot.image.height());
    let ui = window();
    crate::settings_ui::dress(ui.global::<crate::Theme>());
    ui.invoke_reset();
    ui.set_done(false);
    ui.set_has_sel(false);
    ui.set_editing(false);
    ui.set_status("".into());
    ui.set_hint("".into());
    ui.set_home(PxRect { x: 0, y: 0, w: w as i32, h: h as i32 });
    ui.set_locked(false);
    ui.set_sel(PxRect { x: 0, y: 0, w: 0, h: 0 });
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(shot.image.as_raw(), w, h);
    ui.set_shot(Image::from_rgba8(buf));
    // окно ровно на прямоугольник кадра; на 1 px выше монитора: окно ровно во весь экран драйвер
    // (NVIDIA/OpenGL) считает полноэкранной игрой — монитор мигает и выключается HDR
    ui.window().set_position(PhysicalPosition::new(shot.origin.0, shot.origin.1));
    ui.window().set_size(PhysicalSize::new(w, h + 1));
    ui
}

/// Показать подготовленный оверлей без анимации.
pub fn reveal(ui: &Overlay) {
    rustshoter::winsys::close_start();
    if let Err(e) = ui.show() { crate::tray::toast("RustShoter", &format!("Оверлей не открылся: {e}")); }
    tune(ui); // на случай, если оверлей открыли раньше, чем сработал таймер из window()
    let hwnd = hwnd_of(ui.window());
    // клавишу съел наш хук, и Windows сама окно не активирует; право на это дало пустое нажатие из хука
    // SAFETY: hwnd — наше живое окно
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd as _) };
    let weak = ui.as_weak();
    ignore_esc();
    ESC.with(|t| t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(40), move || {
        // Slint ставит курсор позже, чем приходит движение мыши: остановись она сразу — остался бы системный крестик
        crate::cross::fix(hwnd as _);
        // SAFETY: просто чтение состояния клавиши
        let down = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x1B) } < 0;
        let pressed = down && !ESC_HELD.with(|h| h.replace(down));
        // фокус у самого редактора — он и так получил Esc, второй раз не зовём. Но «фокус» Slint — внутри окна:
        // если окно не активно в Windows, Esc до него не дошёл
        // SAFETY: без аргументов
        let active = hwnd == 0 || unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } as isize == hwnd;
        if let Some(ui) = weak.upgrade().filter(|_| pressed) { if !(ui.get_keys_own() && active) { ui.invoke_escape(); } }
    }));
}

/// Esc, зажатый сейчас, — не нам: им закрыли прошлое окно или диалог «Сохранить как».
pub fn ignore_esc() { ESC_HELD.with(|h| h.set(true)); }

/// Монитор для панелей редактора, в пикселях кадра: под мышью, если рамка его задевает, иначе — где рамки больше.
/// На снимке всех экранов угол рамки бывает там, где экрана нет вовсе.
pub fn home(shot: &Shot, sel: &PxRect) -> PxRect {
    let mouse = capture::monitor_under_cursor().rect;
    let all: Vec<Rect> = capture::monitors().iter().map(|m| m.rect).collect();
    home_of(&all, mouse, shot, sel)
}

fn home_of(all: &[Rect], mouse: Rect, shot: &Shot, sel: &PxRect) -> PxRect {
    let share = |m: &Rect| to_local(*m, shot).map_or(0, |(x, y, w, h)| {
        let side = |a0: i32, a1: i32, b0: i32, b1: i32| (a1.min(b1) - a0.max(b0)).max(0) as i64;
        side(sel.x, sel.x + sel.w, x as i32, (x + w) as i32) * side(sel.y, sel.y + sel.h, y as i32, (y + h) as i32)
    });
    let best = if share(&mouse) > 0 { Some(mouse) } else { all.iter().copied().max_by_key(share).filter(|m| share(m) > 0) };
    let (x, y, w, h) = best.and_then(|m| to_local(m, shot)).unwrap_or((0, 0, shot.image.width(), shot.image.height()));
    PxRect { x: x as i32, y: y as i32, w: w as i32, h: h as i32 }
}

/// Следующее окно родится за экраном, но с кнопкой на панели задач; на место его ставит `frame::show`.
pub fn place_hidden() {
    TASKBAR.with(|t| t.set(true));
    place_next(-32000, -32000, 940, 620);
}

/// Следующее создаваемое окно (закреплённый снимок) родится здесь и такого размера.
pub fn place_next(x: i32, y: i32, w: u32, h: u32) { PLACE.with(|p| p.set(Some((x, y, w, h)))); }

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(ox: i32, oy: i32, w: u32, h: u32) -> Shot { Shot { image: image::RgbaImage::new(w, h), origin: (ox, oy) } }

    #[test]
    fn window_rect_clipped_to_shot() {
        let s = shot(-2560, 0, 2560, 1440);
        let r = Rect { left: -100, top: 100, right: 300, bottom: 200 };
        assert_eq!(to_local(r, &s), Some((2460, 100, 100, 100)));
        assert_eq!(to_local(Rect { left: 10, top: 0, right: 20, bottom: 10 }, &s), None);
    }

    #[test]
    fn panels_stay_on_real_monitor() {
        // слева 2560×1440, справа 1920×1080 по верхнему краю: под правым экрана нет
        let (a, b) = (Rect { left: 0, top: 0, right: 2560, bottom: 1440 }, Rect { left: 2560, top: 0, right: 4480, bottom: 1080 });
        let s = shot(0, 0, 4480, 1440);
        let full = PxRect { x: 0, y: 0, w: 4480, h: 1440 };
        assert_eq!(home_of(&[a, b], b, &s, &full), PxRect { x: 2560, y: 0, w: 1920, h: 1080 }, "под мышью");
        // мышь на левом, рамка целиком на правом
        assert_eq!(home_of(&[a, b], a, &s, &PxRect { x: 3000, y: 100, w: 500, h: 500 }).x, 2560);
        // снимок одного монитора
        assert_eq!(home_of(&[a, b], a, &shot(2560, 0, 1920, 1080), &PxRect { x: 5, y: 5, w: 50, h: 50 }), PxRect { x: 0, y: 0, w: 1920, h: 1080 });
    }

    #[test]
    fn keyboard_only_selection() {
        use slint::platform::{Key, WindowEvent};
        crate::test_ui::init();
        let ui = Overlay::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        ui.set_shot(slint::Image::from_rgba8(slint::SharedPixelBuffer::new(400, 300)));
        ui.show().unwrap();
        ui.invoke_reset();
        let (menu, got) = (Rc::new(std::cell::Cell::new(-1)), Rc::new(RefCell::new(None)));
        let (m, g) = (menu.clone(), got.clone());
        ui.on_menu(move |i| m.set(i));
        ui.on_finished(move |r, _| *g.borrow_mut() = Some(r));
        let w = ui.window();
        w.dispatch_event(WindowEvent::WindowActiveChanged(true));
        let tap = |k: Key| for e in [WindowEvent::KeyPressed { text: k.into() }, WindowEvent::KeyReleased { text: k.into() }] { w.dispatch_event(e); };
        tap(Key::Return);
        assert_eq!(menu.replace(-1), 0, "без рамки — весь экран");
        // меню правой кнопки с клавиатуры: второй пункт — «Все экраны»
        tap(Key::Menu);
        tap(Key::DownArrow);
        tap(Key::Return);
        assert_eq!(menu.get(), 1);
        tap(Key::RightArrow);
        assert_eq!(ui.get_sel(), PxRect { x: 100, y: 75, w: 200, h: 150 }, "первая стрелка ставит рамку в середину");
        w.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
        tap(Key::RightArrow);
        w.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
        tap(Key::Return);
        assert_eq!(*got.borrow(), Some(PxRect { x: 120, y: 75, w: 200, h: 150 }));
    }

    #[test]
    fn handle_drag_follows_every_move() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::LogicalPosition;
        crate::test_ui::init();
        let ui = Overlay::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        ui.set_shot(slint::Image::from_rgba8(slint::SharedPixelBuffer::new(400, 300)));
        ui.set_sel(PxRect { x: 100, y: 100, w: 100, h: 100 });
        ui.set_has_sel(true);
        ui.set_done(true);
        ui.set_editing(true);
        ui.show().unwrap();
        let w = ui.window();
        let at = |x: f32, y: f32| LogicalPosition::new(x, y);
        // правый нижний маркер — в (200, 200)
        w.dispatch_event(WindowEvent::PointerPressed { position: at(200.0, 200.0), button: PointerEventButton::Left });
        for p in [210.0, 220.0, 230.0] { w.dispatch_event(WindowEvent::PointerMoved { position: at(p, p) }); }
        w.dispatch_event(WindowEvent::PointerReleased { position: at(230.0, 230.0), button: PointerEventButton::Left });
        assert_eq!(ui.get_sel(), PxRect { x: 100, y: 100, w: 130, h: 130 });
    }
    /// Правая кнопка открыла меню, снимок бросили: в следующем меню быть не должно, а выделение работает с первого раза.
    #[test]
    fn next_shot_starts_clean() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::LogicalPosition;
        crate::test_ui::init();
        let ui = Overlay::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        ui.set_shot(slint::Image::from_rgba8(slint::SharedPixelBuffer::new(400, 300)));
        ui.show().unwrap();
        let clean = crate::test_ui::render(400, 300);
        let w = ui.window();
        let at = |x: f32, y: f32| LogicalPosition::new(x, y);
        w.dispatch_event(WindowEvent::PointerPressed { position: at(50.0, 50.0), button: PointerEventButton::Right });
        w.dispatch_event(WindowEvent::PointerReleased { position: at(50.0, 50.0), button: PointerEventButton::Right });
        assert!(crate::test_ui::render(400, 300) != clean, "меню открылось");
        ui.invoke_reset();
        let got = Rc::new(RefCell::new(None));
        let g = got.clone();
        ui.on_finished(move |r, _| *g.borrow_mut() = Some(r));
        w.dispatch_event(WindowEvent::PointerPressed { position: at(100.0, 100.0), button: PointerEventButton::Left });
        w.dispatch_event(WindowEvent::PointerMoved { position: at(150.0, 140.0) });
        w.dispatch_event(WindowEvent::PointerReleased { position: at(150.0, 140.0), button: PointerEventButton::Left });
        assert_eq!(*got.borrow(), Some(PxRect { x: 100, y: 100, w: 51, h: 41 }));
    }

    #[test]
    fn arrows_nudge_frame_and_shift_draws_square() {
        use slint::platform::{Key, PointerEventButton, WindowEvent};
        use slint::LogicalPosition;
        crate::test_ui::init();
        let ui = Overlay::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        ui.set_shot(slint::Image::from_rgba8(slint::SharedPixelBuffer::new(400, 300)));
        ui.show().unwrap();
        let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let g = got.clone();
        ui.on_finished(move |r, flip| g.borrow_mut().push((r, flip)));
        let w = ui.window();
        w.dispatch_event(WindowEvent::WindowActiveChanged(true));
        let press = |k: Key| w.dispatch_event(WindowEvent::KeyPressed { text: k.into() });
        let release = |k: Key| w.dispatch_event(WindowEvent::KeyReleased { text: k.into() });
        let tap = |k: Key| { press(k); release(k) };
        ui.set_sel(PxRect { x: 100, y: 100, w: 100, h: 50 });
        ui.set_has_sel(true);
        ui.set_done(true);
        ui.set_editing(true);
        tap(Key::RightArrow);
        tap(Key::UpArrow);
        assert_eq!(ui.get_sel(), PxRect { x: 101, y: 99, w: 100, h: 50 });
        press(Key::Shift);
        tap(Key::LeftArrow);
        tap(Key::DownArrow);
        release(Key::Shift);
        assert_eq!(ui.get_sel(), PxRect { x: 101, y: 99, w: 99, h: 51 });

        // новая рамка с Shift — квадрат по большей стороне
        ui.set_editing(false);
        ui.set_done(false);
        ui.set_has_sel(false);
        press(Key::Shift);
        let at = |x: f32, y: f32| LogicalPosition::new(x, y);
        w.dispatch_event(WindowEvent::PointerPressed { position: at(50.0, 50.0), button: PointerEventButton::Left });
        for p in [60.0, 90.0, 120.0] { w.dispatch_event(WindowEvent::PointerMoved { position: at(p, 70.0) }); }
        w.dispatch_event(WindowEvent::PointerReleased { position: at(120.0, 70.0), button: PointerEventButton::Left });
        release(Key::Shift);
        let (r, flip) = got.borrow().last().cloned().expect("рамка не закончена");
        assert_eq!((r.w, r.h, flip), (71, 71, false));
    }
    #[test]
    fn hand_moves_whole_frame_from_center() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::LogicalPosition;
        crate::test_ui::init();
        let ui = Overlay::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        ui.set_shot(slint::Image::from_rgba8(slint::SharedPixelBuffer::new(400, 300)));
        ui.set_sel(PxRect { x: 100, y: 100, w: 100, h: 100 });
        ui.set_has_sel(true);
        ui.set_done(true);
        ui.set_editing(true);
        ui.set_tool(9);
        ui.show().unwrap();
        let w = ui.window();
        let at = |x: f32, y: f32| LogicalPosition::new(x, y);
        // середина рамки: не маркер и не край
        w.dispatch_event(WindowEvent::PointerPressed { position: at(150.0, 150.0), button: PointerEventButton::Left });
        for p in [160.0, 170.0, 180.0] { w.dispatch_event(WindowEvent::PointerMoved { position: at(p, p - 20.0) }); }
        w.dispatch_event(WindowEvent::PointerReleased { position: at(180.0, 160.0), button: PointerEventButton::Left });
        assert_eq!(ui.get_sel(), PxRect { x: 130, y: 110, w: 100, h: 100 });
    }
    #[test]
    fn number_preview_hides_after_click_until_mouse_moves() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::LogicalPosition;
        crate::test_ui::init();
        let ui = Overlay::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        let mut black = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(400, 300);
        for p in black.make_mut_slice() { *p = slint::Rgba8Pixel { r: 0, g: 0, b: 0, a: 255 }; }
        ui.set_shot(slint::Image::from_rgba8(black));
        ui.set_sel(PxRect { x: 0, y: 0, w: 400, h: 300 });
        ui.set_has_sel(true);
        ui.set_done(true);
        ui.set_editing(true);
        ui.set_locked(true);
        ui.set_tool(7);
        ui.set_thickness(4);
        ui.show().unwrap();
        let w = ui.window();
        let at = |x: f32, y: f32| LogicalPosition::new(x, y);
        // кружок стоит на 21 px правее и ниже курсора (радиус 16): берём белое слева от цифры
        let white = || { let b = crate::test_ui::render(400, 300); let p = b[121 * 400 + 111]; p[0] > 200 && p[1] > 200 };
        let got = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        let g = got.clone();
        ui.on_draw_begin(move |x, y| g.set((x, y)));
        w.dispatch_event(WindowEvent::PointerMoved { position: at(100.0, 100.0) });
        assert!(white(), "превью у курсора");
        w.dispatch_event(WindowEvent::PointerPressed { position: at(100.0, 100.0), button: PointerEventButton::Left });
        w.dispatch_event(WindowEvent::PointerReleased { position: at(100.0, 100.0), button: PointerEventButton::Left });
        assert!(!white(), "поставленный номер не закрыт превью следующего");
        assert_eq!(got.get(), (121, 121), "номер ставится там, где был виден");
        w.dispatch_event(WindowEvent::PointerMoved { position: at(101.0, 100.0) });
        assert!(white(), "сдвинули мышь — превью вернулось");
        ui.set_sel(PxRect { x: 0, y: 0, w: 220, h: 300 });
        // у правого края рамки кружок переходит на другую сторону курсора и остаётся внутри
        w.dispatch_event(WindowEvent::PointerMoved { position: at(200.0, 100.0) });
        w.dispatch_event(WindowEvent::PointerPressed { position: at(200.0, 100.0), button: PointerEventButton::Left });
        w.dispatch_event(WindowEvent::PointerReleased { position: at(200.0, 100.0), button: PointerEventButton::Left });
        assert_eq!(got.get(), (179, 121));
    }
}
