//! Окно «История»: последние снимки. Клик — снова в буфер, двойной клик — в редактор поверх текущего экрана.
use crate::{editor_ui, flow, overlay, settings_ui, HistoryWindow, Theme};
use image::RgbaImage;
use rustshoter::{capture, history, output};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;

thread_local! {
    static WIN: RefCell<Option<HistoryWindow>> = const { RefCell::new(None) };
    /// файлы в порядке миниатюр
    static PATHS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Размер окна в логических px — как HistoryWindow в ui/history.slint: 20 снимков, 5 × 4.
const SIZE: (f32, f32) = (940.0, 620.0);

fn to_slint(img: &RgbaImage) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

/// Снимок ушёл пользователю (буфер, файл, печать, закрепить) — положить в историю.
/// PNG кадра 4K жмётся сотни миллисекунд — в фоне, интерфейс не замирает.
pub fn remember(img: &RgbaImage) {
    let img = img.clone();
    std::thread::spawn(move || {
        history::add(&img);
        let _ = slint::invoke_from_event_loop(|| {
            if WIN.with(|w| w.borrow().as_ref().is_some_and(|w| w.window().is_visible())) { reload(); }
        });
    });
}

thread_local! { static GEN: Cell<u32> = const { Cell::new(0) }; }

/// Миниатюры читаются в фоне; ответ устаревшей загрузки (пришёл после более новой) отбрасывается.
fn reload() {
    let ticket = GEN.with(|g| { g.set(g.get() + 1); g.get() });
    if let Some(w) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) { w.set_loading(true); }
    std::thread::spawn(move || {
        let paths = history::list_in(&history::dir());
        // миниатюры 2× от ячейки: чётко на экранах 150–200 %
        let thumbs: Vec<Option<RgbaImage>> = paths.iter().map(|p| image::open(p).ok().map(|i| i.thumbnail(308, 172).to_rgba8())).collect();
        let times: Vec<slint::SharedString> = paths.iter().map(|p| history::taken(p).into()).collect();
        let _ = slint::invoke_from_event_loop(move || {
            if GEN.with(|g| g.get()) != ticket { return; }
            let Some(w) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) else { return };
            let thumbs: Vec<Image> = thumbs.iter().map(|t| t.as_ref().map(to_slint).unwrap_or_default()).collect();
            w.set_times(ModelRc::new(VecModel::from(times)));
            w.set_shots(ModelRc::new(VecModel::from(thumbs)));
            w.set_loading(false);
            PATHS.with(|p| *p.borrow_mut() = paths);
        });
    });
}

fn load(i: i32) -> Option<RgbaImage> {
    let p = PATHS.with(|p| p.borrow().get(i as usize).cloned())?;
    image::open(p).ok().map(|i| i.to_rgba8())
}

/// Ответ у снимка (`copied` — его номер) или строкой сверху; через две секунды пропадает.
fn say(w: &HistoryWindow, copied: i32, status: &str) {
    thread_local! { static CLEAR: slint::Timer = slint::Timer::default(); }
    w.set_copied(copied);
    w.set_status(status.into());
    let ww = w.as_weak();
    // таймер один: новый ответ живёт свои две секунды
    CLEAR.with(|t| t.start(slint::TimerMode::SingleShot, Duration::from_secs(if status.is_empty() { 2 } else { 6 }), move || {
        if let Some(w) = ww.upgrade() { w.set_copied(-1); w.set_status("".into()); }
    }));
}

const GONE: &str = "Снимок не открылся: файл удалён или повреждён";

/// Поместить `img` по центру кадра; больше кадра — уменьшить. Возвращает прямоугольник картинки.
fn place(frame: &mut RgbaImage, img: &RgbaImage) -> (u32, u32, u32, u32) {
    let (fw, fh) = frame.dimensions();
    let k = (fw as f32 / img.width() as f32).min(fh as f32 / img.height() as f32).min(1.0);
    let img = if k < 1.0 {
        image::imageops::resize(img, ((img.width() as f32 * k) as u32).max(1), ((img.height() as f32 * k) as u32).max(1), image::imageops::FilterType::Triangle)
    } else { img.clone() };
    let (x, y) = ((fw - img.width()) / 2, (fh - img.height()) / 2);
    image::imageops::replace(frame, &img, x as i64, y as i64);
    (x, y, img.width(), img.height())
}

/// Открыть снимок в редакторе: оверлей на мониторе под курсором, снимок по центру.
fn edit(img: RgbaImage) {
    if overlay::is_open() { return; }
    let m = capture::monitor_under_cursor();
    let mut shot = capture::grab_monitor(&m, false).unwrap_or_else(|_| capture::Shot {
        image: RgbaImage::from_pixel(m.rect.width() as u32, m.rect.height() as u32, image::Rgba([32, 33, 40, 255])),
        origin: (m.rect.left, m.rect.top),
    });
    let rect = place(&mut shot.image, &img);
    let mut s = flow::settings();
    s.always_editor = true;
    editor_ui::start(shot, rect, String::new(), &s);
}

pub fn show() {
    let w = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())).or_else(|| {
        overlay::place_hidden();
        let w = HistoryWindow::new().ok()?;
        let ww = w.as_weak();
        w.on_minimize_clicked(move || if let Some(w) = ww.upgrade() { w.window().set_minimized(true); });
        let ww = w.as_weak();
        w.on_close_clicked(move || if let Some(w) = ww.upgrade() { let _ = w.hide(); });
        let ww = w.as_weak();
        let last = Cell::new((-1, Instant::now()));
        w.on_copy(move |i| {
            let Some(w) = ww.upgrade() else { return };
            // второй щелчок двойного: снимок уже в буфере
            let (was, at) = last.replace((i, Instant::now()));
            // SAFETY: без аргументов
            if was == i && at.elapsed().as_millis() < unsafe { GetDoubleClickTime() } as u128 { return; }
            match load(i).map(|img| output::to_clipboard(&img)) {
                Some(Ok(())) => say(&w, i, ""),
                Some(Err(e)) => say(&w, -1, &e),
                None => say(&w, -1, GONE),
            }
        });
        let ww = w.as_weak();
        w.on_remove(move |i| {
            let (Some(w), Some(p)) = (ww.upgrade(), PATHS.with(|p| p.borrow().get(i as usize).cloned())) else { return };
            if crate::actions::recycle(&p) { say(&w, -1, "Снимок в корзине"); } else { say(&w, -1, "Снимок не удалился: файл занят другой программой"); }
            reload();
        });
        let ww = w.as_weak();
        w.on_edit(move |i| {
            let Some(w) = ww.upgrade() else { return };
            let Some(img) = load(i) else { return say(&w, -1, GONE) };
            let _ = w.hide();
            // окно истории успевает исчезнуть с экрана до снимка подложки
            slint::Timer::single_shot(Duration::from_millis(200), move || edit(img));
        });
        w.on_open_folder(|| {
            let d = history::dir();
            let _ = std::fs::create_dir_all(&d);
            crate::actions::open(&d.to_string_lossy());
        });
        WIN.with(|c| *c.borrow_mut() = Some(w.clone_strong()));
        Some(w)
    });
    let Some(w) = w else { return };
    settings_ui::dress(w.global::<Theme>());
    w.set_status("".into());
    w.set_copied(-1);
    w.set_focus_at(-1);
    w.set_hotkey(flow::settings().hotkeys.region.replace('+', " + ").into());
    reload();
    crate::frame::show(&w, SIZE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_shot_centered_big_shot_shrunk() {
        let mut f = RgbaImage::new(100, 80);
        let small = RgbaImage::from_pixel(20, 10, image::Rgba([255, 0, 0, 255]));
        assert_eq!(place(&mut f, &small), (40, 35, 20, 10));
        assert_eq!(f.get_pixel(40, 35)[0], 255);
        let mut f = RgbaImage::new(100, 80);
        let big = RgbaImage::new(400, 100);
        assert_eq!(place(&mut f, &big), (0, 27, 100, 25));
    }

    #[test]
    fn empty_history_shows_hint_and_thumbs_render() {
        crate::test_ui::init();
        let w = HistoryWindow::new().unwrap();
        w.window().set_size(slint::PhysicalSize::new(940, 620));
        w.show().unwrap();
        let empty = crate::test_ui::render(940, 620);
        w.set_shots(ModelRc::new(VecModel::from(vec![to_slint(&RgbaImage::from_pixel(40, 30, image::Rgba([255, 0, 0, 255])))])));
        let one = crate::test_ui::render(940, 620);
        assert!(one.iter().any(|p| p[0] > 200 && p[1] < 50 && p[2] < 50), "миниатюра нарисована");
        assert_ne!(empty, one);
    }

    #[test]
    fn keyboard_edits_and_removes() {
        use slint::platform::{Key, WindowEvent};
        crate::test_ui::init();
        let w = HistoryWindow::new().unwrap();
        w.window().set_size(slint::PhysicalSize::new(940, 620));
        w.show().unwrap();
        let log = std::rc::Rc::new(RefCell::new(Vec::new()));
        let (a, b, c) = (log.clone(), log.clone(), log.clone());
        w.on_edit(move |i| a.borrow_mut().push(("правка", i)));
        w.on_remove(move |i| b.borrow_mut().push(("корзина", i)));
        w.on_copy(move |i| c.borrow_mut().push(("буфер", i)));
        let shots = |n: usize| { w.set_shots(ModelRc::new(VecModel::from(vec![to_slint(&RgbaImage::new(4, 4)); n]))); crate::test_ui::render(940, 620); };
        shots(3);
        w.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        let tap = |k: Key| for e in [WindowEvent::KeyPressed { text: k.into() }, WindowEvent::KeyReleased { text: k.into() }] { w.window().dispatch_event(e); };
        // «Открыть папку» и три снимка
        for _ in 0..4 { tap(Key::Tab); }
        tap(Key::F2);
        tap(Key::Delete);
        // список перечитан без последнего: клавиатура у нового последнего
        shots(2);
        tap(Key::Return);
        assert_eq!(*log.borrow(), [("правка", 2), ("корзина", 2), ("буфер", 1)]);
    }
}
