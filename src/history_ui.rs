//! Окно «История»: последние снимки. Клик — снова в буфер, двойной клик — в редактор поверх текущего экрана.
use crate::{editor_ui, flow, overlay, settings_ui, HistoryWindow, Theme};
use image::RgbaImage;
use rustshoter::{capture, history, output};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;

thread_local! {
    static WIN: RefCell<Option<HistoryWindow>> = const { RefCell::new(None) };
    /// файлы в порядке миниатюр
    static PATHS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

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

thread_local! { static GEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }

/// Миниатюры читаются в фоне; ответ устаревшей загрузки (пришёл после более новой) отбрасывается.
fn reload() {
    let ticket = GEN.with(|g| { g.set(g.get() + 1); g.get() });
    if let Some(w) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) { w.set_loading(true); }
    std::thread::spawn(move || {
        let paths = history::list_in(&history::dir());
        // миниатюры 2× от ячейки: чётко на экранах 150–200 %
        let thumbs: Vec<Option<RgbaImage>> = paths.iter().map(|p| image::open(p).ok().map(|i| i.thumbnail(340, 236).to_rgba8())).collect();
        let _ = slint::invoke_from_event_loop(move || {
            if GEN.with(|g| g.get()) != ticket { return; }
            let Some(w) = WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) else { return };
            let thumbs: Vec<Image> = thumbs.iter().map(|t| t.as_ref().map(to_slint).unwrap_or_default()).collect();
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
        let w = HistoryWindow::new().ok()?;
        let ww = w.as_weak();
        w.on_copy(move |i| {
            let Some(w) = ww.upgrade() else { return };
            let msg = match load(i).map(|img| output::to_clipboard(&img)) {
                Some(Ok(())) => "Скопировано в буфер обмена".to_string(),
                Some(Err(e)) => e,
                None => "Файл не открылся".to_string(),
            };
            w.set_status(msg.as_str().into());
            let ww = w.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_secs(2), move || {
                if let Some(w) = ww.upgrade() { if w.get_status() == msg.as_str() { w.set_status("".into()); } }
            });
        });
        let ww = w.as_weak();
        w.on_edit(move |i| {
            let (Some(w), Some(img)) = (ww.upgrade(), load(i)) else { return };
            let _ = w.hide();
            // окно истории успевает исчезнуть с экрана до снимка подложки
            slint::Timer::single_shot(std::time::Duration::from_millis(200), move || edit(img));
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
    let dark = settings_ui::ui_dark();
    w.global::<Theme>().set_dark(dark);
    w.global::<Theme>().set_motion(crate::settings_ui::ui_motion());
    w.global::<Theme>().set_palette(crate::settings_ui::ui_palette());
    w.global::<Theme>().set_win10(rustshoter::winsys::is_win10());
    w.set_status("".into());
    reload();
    let _ = w.show();
    w.set_mica(settings_ui::window_chrome(w.window(), dark));
    let _ = w.window().set_minimized(false);
    // SAFETY: своё окно; право на передний план даёт клик по меню трея
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(overlay::hwnd_of(w.window()) as _) };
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
        w.window().set_size(slint::PhysicalSize::new(800, 500));
        w.show().unwrap();
        let empty = crate::test_ui::render(800, 500);
        w.set_shots(ModelRc::new(VecModel::from(vec![to_slint(&RgbaImage::from_pixel(40, 30, image::Rgba([255, 0, 0, 255])))])));
        let one = crate::test_ui::render(800, 500);
        assert!(one.iter().any(|p| p[0] > 200 && p[1] < 50 && p[2] < 50), "миниатюра нарисована");
        assert_ne!(empty, one);
    }
}
