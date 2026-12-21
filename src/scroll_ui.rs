//! Скриншот с прокруткой: выделили область — сами крутим колёсико, снимаем и склеиваем, пока страница не кончится.
use crate::{flow, layered::Layered, overlay, record_ui, tray};
use rustshoter::capture::{self, MonitorInfo, Rect};
use rustshoter::editor::{draw, text_size, Pt, Shape};
use rustshoter::stitch::{settled, signature, Step, Stitcher};
use rustshoter::{output, settings::ImageFormat};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WHEEL_DELTA};

/// Больше ~40 Мпикс буфер обмена и редакторы картинок переваривают с трудом.
const MAX_PIXELS: u32 = 40_000_000;

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// рамка и подпись, пока идёт прокрутка
    static MARKS: RefCell<Vec<Layered>> = const { RefCell::new(Vec::new()) };
    /// уменьшенная картинка того, что уже склеено
    static PREVIEW: RefCell<Option<Layered>> = const { RefCell::new(None) };
}

/// Страница сейчас прокручивается и снимается.
pub fn is_busy() -> bool { BUSY.with(Cell::get) }

pub fn start() {
    overlay::open(overlay::Mode::Scroll, &flow::settings(), |o| {
        overlay::close();
        let overlay::Outcome::Selected { shot, rect, .. } = o else { return };
        let Some(mon) = capture::monitors().into_iter().find(|m| (m.rect.left, m.rect.top) == shot.origin) else { return };
        if rect.2 < 60 || rect.3 < 100 { return tray::toast("RustShoter", "Для прокрутки выделите область побольше"); }
        let (l, t) = (mon.rect.left + rect.0 as i32, mon.rect.top + rect.1 as i32);
        let area = Rect { left: l, top: t, right: l + rect.2 as i32, bottom: t + rect.3 as i32 };
        BUSY.with(|b| b.set(true));
        MARKS.with(|m| *m.borrow_mut() = record_ui::frame(&mon, rect).into_iter().chain(label(&mon, area)).collect());
        let webp = flow::settings().format == ImageFormat::Webp;
        std::thread::spawn(move || {
            // окно выделения успевает исчезнуть с экрана
            std::thread::sleep(Duration::from_millis(200));
            let r = run(&mon, area, webp, &|st| {
                let (img, size) = (thumb(&mon, st), (st.tail(1).width(), st.height()));
                let mon = mon.clone();
                let _ = slint::invoke_from_event_loop(move || preview(&mon, area, &img, size));
            });
            let _ = slint::invoke_from_event_loop(move || {
                BUSY.with(|b| b.set(false));
                MARKS.with(|m| m.borrow_mut().clear());
                PREVIEW.with(|p| p.borrow_mut().take());
                finish(r);
            });
        });
    });
}

fn finish(r: Result<(image::RgbaImage, bool), String>) {
    let (img, lost) = match r { Ok(v) => v, Err(e) => return tray::toast("RustShoter", &format!("Прокрутка не вышла: {e}")) };
    crate::history_ui::remember(&img);
    let size = format!("{} × {}", img.width(), img.height());
    let note = if lost { "\nДальше страница не сошлась — проверьте низ снимка" } else { "" };
    match output::deliver(&img, &flow::settings(), "") {
        Ok(Some(p)) => tray::toast_file("Скриншот с прокруткой сохранён", &format!("{size}{note}"), p),
        Ok(None) => tray::toast("Скриншот с прокруткой скопирован", &format!("{size}{note}")),
        Err(e) => tray::toast("RustShoter", &format!("Не сохранилось: {e}")),
    }
}

/// Подпись у области. Если снаружи места нет — внутри, но спрятана от захвата.
fn label(mon: &MonitorInfo, area: Rect) -> Option<Layered> {
    const TEXT: &str = "Прокручиваю… Esc — закончить";
    let size = 14.0 * mon.scale;
    let (w, h) = text_size(TEXT, size);
    let pad = 10.0 * mon.scale;
    let (w, h) = ((w + 2.0 * pad) as i32, (h + pad) as i32);
    let mut pm = tiny_skia::Pixmap::new(w as u32, h as u32)?;
    pm.fill(tiny_skia::Color::from_rgba8(0x20, 0x20, 0x20, 255));
    draw(&mut pm, &Shape::Text { at: Pt { x: pad, y: pad / 2.0 }, text: TEXT.into(), size, color: 0xFFFFFF });
    let at = record_ui::panel_pos(area, (w, h), mon.rect);
    let l = Layered::new()?;
    // SAFETY: своё окно
    if record_ui::inside(area, at, (w, h)) { unsafe { SetWindowDisplayAffinity(l.hwnd(), WDA_EXCLUDEFROMCAPTURE) }; }
    l.show(at.0, at.1, &pm);
    Some(l)
}

/// Ширина предпросмотра и самая большая его высота, физические px.
fn thumb_max(mon: &MonitorInfo) -> (u32, u32) { ((160.0 * mon.scale) as u32, (mon.rect.height() as f32 * 0.6) as u32) }

/// Низ склеенного, уменьшенный до полосы сбоку: видно, что страница идёт и где она сейчас.
fn thumb(mon: &MonitorInfo, st: &Stitcher) -> image::RgbaImage {
    let (tw, th) = thumb_max(mon);
    let w = st.tail(1).width();
    let k = (tw as f32 / w as f32).min(1.0);
    let part = st.tail((th as f32 / k) as u32);
    image::imageops::thumbnail(&part, ((w as f32 * k) as u32).max(1), ((part.height() as f32 * k) as u32).max(1))
}

/// Полоса справа от области, нет места — слева, иначе внутри, но спрятана от захвата.
fn preview(mon: &MonitorInfo, area: Rect, img: &image::RgbaImage, size: (u32, u32)) {
    let (pad, font) = ((8.0 * mon.scale) as i32, 12.0 * mon.scale);
    let text = format!("{} × {}", size.0, size.1);
    let (tw, th) = text_size(&text, font);
    let max = thumb_max(mon);
    let (w, h) = (max.0 as i32 + 2 * pad, img.height() as i32 + th as i32 + 2 * pad + pad / 2);
    let Some(mut pm) = tiny_skia::Pixmap::new(w as u32, h as u32) else { return };
    pm.fill(tiny_skia::Color::from_rgba8(0x20, 0x20, 0x20, 255));
    let Some(pic) = tiny_skia::IntSize::from_wh(img.width(), img.height()).and_then(|s| tiny_skia::Pixmap::from_vec(img.as_raw().clone(), s)) else { return };
    pm.draw_pixmap((w - img.width() as i32) / 2, pad, pic.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
    draw(&mut pm, &Shape::Text { at: Pt { x: (w as f32 - tw) / 2.0, y: (pad + img.height() as i32 + pad / 2) as f32 }, text, size: font, color: 0xFFFFFF });
    let gap = 12;
    let x = if area.right + gap + w <= mon.rect.right { area.right + gap }
        else if area.left - gap - w >= mon.rect.left { area.left - gap - w }
        else { area.right - gap - w };
    // верх не прыгает, пока полоса растёт
    let y = area.top.min(mon.rect.bottom - gap - max.1 as i32 - th as i32 - 3 * pad).max(mon.rect.top + gap);
    PREVIEW.with(|p| {
        let mut p = p.borrow_mut();
        if p.is_none() {
            *p = Layered::new();
            // SAFETY: своё окно
            if let Some(l) = p.as_ref() && x < area.right && x + w > area.left { unsafe { SetWindowDisplayAffinity(l.hwnd(), WDA_EXCLUDEFROMCAPTURE) }; }
        }
        if let Some(l) = p.as_ref() { l.show(x, y, &pm); }
    });
}

fn down(vk: u16) -> bool {
    // SAFETY: чтение состояния клавиши
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

/// Подождать, следя за Esc: true — просят закончить.
fn wait(ms: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        if down(VK_ESCAPE) { return true; }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn wheel(notches: i32) {
    let i = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: (-notches * WHEEL_DELTA as i32) as _, dwFlags: MOUSEEVENTF_WHEEL, time: 0, dwExtraInfo: 0 } } };
    // SAFETY: один готовый INPUT
    unsafe { SendInput(1, &i, size_of::<INPUT>() as i32) };
}

/// Кадр, когда плавная прокрутка остановилась (или через 1,2 с, если на странице что-то движется само).
fn still(mon: &MonitorInfo, area: Rect) -> Result<image::RgbaImage, String> {
    let t = Instant::now();
    let mut img = capture::grab_rect(mon, area)?;
    let mut sig = signature(&img);
    loop {
        std::thread::sleep(Duration::from_millis(60));
        let next = capture::grab_rect(mon, area)?;
        let s = signature(&next);
        let stop = settled(&sig, &s) || t.elapsed() > Duration::from_millis(1200);
        (img, sig) = (next, s);
        if stop { return Ok(img); }
    }
}

/// Картинка и «дальше не сошлось». `grown` — склеенное подросло.
fn run(mon: &MonitorInfo, area: Rect, webp: bool, grown: &dyn Fn(&Stitcher)) -> Result<(image::RgbaImage, bool), String> {
    let (w, h) = (area.width() as u32, area.height() as u32);
    // WebP не бывает выше 16383 строк, JPEG — 65535
    let max = (MAX_PIXELS / w).min(if webp { 16_000 } else { 60_000 });
    let mut back = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: выходная структура
    unsafe { GetCursorPos(&mut back) };
    // колёсико получает окно под курсором
    let aim = || unsafe { SetCursorPos((area.left + area.right) / 2, (area.top + area.bottom) / 2); };
    aim();
    let r = (|| {
        let mut st = Stitcher::new(&still(mon, area)?);
        grown(&st);
        let (mut notches, mut per, mut tries) = (1, 100.0 * mon.scale, 0);
        while st.height() + h <= max {
            // с зажатым Ctrl колёсико меняло бы масштаб
            while [VK_CONTROL, VK_SHIFT, VK_MENU].into_iter().any(down) { if wait(20) { return Ok((st.finish(), false)); } }
            // вторая попытка без прокрутки: страница могла ещё догружаться
            if tries == 0 { aim(); wheel(notches); }
            if wait(if tries == 0 { 80 } else { 600 }) { break; }
            match st.add(&still(mon, area)?, per * notches as f32) {
                Step::Added(d) => {
                    per = (d as f32 / notches as f32).max(1.0);
                    notches = ((h as f32 * 0.6 / per) as i32).clamp(1, 10);
                    tries = 0;
                    grown(&st);
                }
                Step::Same | Step::Lost if tries == 0 => tries = 1,
                Step::Same => break,
                Step::Lost => return Ok((st.finish(), true)),
            }
        }
        Ok((st.finish(), false))
    })();
    // SAFETY: вернуть курсор, где был
    unsafe { SetCursorPos(back.x, back.y) };
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Живая проверка: прокручивает то, что под областью SCROLL_AREA="x,y,w,h" на первом мониторе, и пишет PNG в SCROLL_OUT.
    #[test]
    #[ignore]
    fn scroll_live() {
        let v: Vec<i32> = std::env::var("SCROLL_AREA").unwrap().split(',').map(|s| s.parse().unwrap()).collect();
        let mon = capture::monitors().remove(0);
        let area = Rect { left: v[0], top: v[1], right: v[0] + v[2], bottom: v[1] + v[3] };
        let (img, lost) = run(&mon, area, false, &|st| preview(&mon, area, &thumb(&mon, st), (st.tail(1).width(), st.height()))).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        capture::grab_rect(&mon, mon.rect).unwrap().save(std::env::var("SCROLL_OUT").unwrap() + ".screen.png").unwrap();
        println!("{}x{} lost={lost}", img.width(), img.height());
        img.save(std::env::var("SCROLL_OUT").unwrap()).unwrap();
    }
}
