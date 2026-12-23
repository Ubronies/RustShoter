//! Действия боковой панели редактора: сохранить как, печать, распознать текст, закрепить.
use crate::Pin;
use image::RgbaImage;
use rustshoter::output;
use rustshoter::settings::{ImageFormat, Settings};
use slint::{ComponentHandle, Image, PhysicalPosition, PhysicalSize, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::path::PathBuf;

use rustshoter::winsys::wide;

/// Формат по расширению файла; без расширения — по выбранному в диалоге фильтру (1-based).
fn format_for(p: &std::path::Path, filter: u32) -> ImageFormat {
    match p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("jpg" | "jpeg") => ImageFormat::Jpeg,
        Some("webp") => ImageFormat::Webp,
        Some("png") => ImageFormat::Png,
        _ => [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp][(filter.max(1) as usize - 1).min(2)],
    }
}

/// Имя без известного расширения — дописать расширение выбранного в диалоге формата.
fn with_ext(p: PathBuf, filter: u32) -> PathBuf {
    let known = p.extension().is_some_and(|e| ["png", "jpg", "jpeg", "webp"].contains(&e.to_string_lossy().to_lowercase().as_str()));
    if known { return p; }
    let mut s = p.into_os_string();
    s.push(".");
    s.push(output::ext(format_for(std::path::Path::new(""), filter)));
    s.into()
}

/// Левый верхний угол окна w×h по центру области (left, top, right, bottom); большое окно — в угол области.
fn centered(a: (i32, i32, i32, i32), w: i32, h: i32) -> (i32, i32) {
    (a.0 + ((a.2 - a.0 - w) / 2).max(0), a.1 + ((a.3 - a.1 - h) / 2).max(0))
}

thread_local! {
    // окно-владелец диалога и хук, который ставит диалог на его монитор
    static CENTER: std::cell::Cell<(isize, isize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Диалог Windows встаёт на основной монитор, даже если владелец на другом:
/// при первой активации переносим его в центр монитора владельца. Хук диалога не годится — он включает старый вид.
unsafe extern "system" fn center_dialog(code: i32, w: usize, l: isize) -> isize {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let (owner, hook) = CENTER.get();
    // SAFETY: окна этого потока; хук снимается один раз
    unsafe {
        if code == HCBT_ACTIVATE as i32 && hook != 0 {
            let dlg = w as windows_sys::Win32::Foundation::HWND;
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            let mut r = std::mem::zeroed();
            if GetMonitorInfoW(MonitorFromWindow(owner as _, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 && GetWindowRect(dlg, &mut r) != 0 {
                let a = mi.rcWork;
                let (x, y) = centered((a.left, a.top, a.right, a.bottom), r.right - r.left, r.bottom - r.top);
                SetWindowPos(dlg, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            UnhookWindowsHookEx(hook as _);
            CENTER.set((owner, 0));
        }
        CallNextHookEx(std::ptr::null_mut(), code, w, l)
    }
}

/// Системный диалог «Сохранить как»; `owner` — окно, над которым он встанет. `Ok(None)` — пользователь передумал.
pub fn save_as_dialog(owner: isize, img: &RgbaImage, s: &Settings, title: &str) -> Result<Option<PathBuf>, String> {
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let ctx = rustshoter::filename::NameCtx { now: chrono::Local::now().naive_local(), counter: 1, window_title: title };
    let mut file = wide(&rustshoter::filename::render(&s.shot_name, &ctx));
    file.resize(1024, 0);
    let filter: Vec<u16> = "PNG (*.png)\0*.png\0JPEG (*.jpg)\0*.jpg;*.jpeg\0WebP (*.webp)\0*.webp\0\0".encode_utf16().collect();
    let dir = wide(&s.shots_dir.to_string_lossy());
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner as _;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.nFilterIndex = match s.format { ImageFormat::Png => 1, ImageFormat::Jpeg => 2, ImageFormat::Webp => 3 };
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrInitialDir = dir.as_ptr();
    // расширение не дописывает диалог (он взял бы формат из настроек) — дописываем по выбранному фильтру
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    let _ = std::fs::create_dir_all(&s.shots_dir);
    // SAFETY: все буферы живут до конца вызова, размеры указаны; хук — только на этот поток
    let ok = unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, UnhookWindowsHookEx, WH_CBT};
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        let hook = SetWindowsHookExW(WH_CBT, Some(center_dialog), std::ptr::null_mut(), GetCurrentThreadId());
        CENTER.set((owner, hook as isize));
        let ok = GetSaveFileNameW(&mut ofn);
        // диалог так и не активировался — снять хук самим
        if CENTER.get().1 != 0 { UnhookWindowsHookEx(hook); CENTER.set((0, 0)); }
        ok
    };
    if ok == 0 { return Ok(None); }
    let n = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    // shortcut: для имени без расширения диалог не спросит о перезаписи — сойдёт, имя по шаблону уникально
    let path = with_ext(PathBuf::from(String::from_utf16_lossy(&file[..n])), ofn.nFilterIndex);
    let bytes = output::encode(img, format_for(&path, ofn.nFilterIndex), s.jpeg_quality)?;
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(path))
}

/// Картинка для печати. Удалить сразу нельзя — её ещё читает печать; уберёт следующий запуск.
pub fn print_file() -> PathBuf { rustshoter::history::dir().with_file_name("print.png") }

/// PNG в папку программы и системная команда «Печать» для него.
pub fn print(img: &RgbaImage) -> Result<(), String> {
    let p = print_file();
    std::fs::write(&p, output::encode(img, ImageFormat::Png, 90)?).map_err(|e| e.to_string())?;
    if !shell("print", &p.to_string_lossy()) { return Err("нет программы для печати картинок".into()); }
    Ok(())
}

/// Системное действие для файла, папки или ссылки (как двойной клик в Проводнике).
fn shell(verb: &str, target: &str) -> bool {
    let (verb, file) = (wide(verb), wide(target));
    // SAFETY: строки с NUL
    let r = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1)
    };
    r as isize > 32
}

/// Открыть ссылку в браузере или папку в Проводнике.
pub fn open(target: &str) {
    if !shell("open", target) { crate::tray::toast("RustShoter", &format!("Не открылось: {target}")); }
}

/// Проводник с выделенным файлом. Кавычки — вокруг пути, а не всего `/select,…`: иначе (std так кавычит
/// аргумент с пробелом) Проводник не понимает ключ и открывает «Документы».
pub fn show_in_folder(file: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", file.display())).spawn();
}

/// Открыть папку в Проводнике; нет её — создать (папка по умолчанию появляется только с первым файлом).
pub fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    open(&dir.to_string_lossy());
}

/// Файл — в корзину; false — не вышло.
pub fn recycle(file: &std::path::Path) -> bool {
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    // список путей кончается вторым нулём
    let from: Vec<u16> = wide(&file.to_string_lossy()).into_iter().chain([0]).collect();
    // SAFETY: простая C-структура, список путей живёт до конца вызова
    unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        (op.wFunc, op.pFrom, op.fFlags) = (FO_DELETE, from.as_ptr(), (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16);
        SHFileOperationW(&mut op) == 0 && !file.exists()
    }
}

/// Распознать текст встроенным распознавателем Windows (языки — из профиля пользователя). Строки — через \n.
pub fn ocr(img: &RgbaImage) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Security::Cryptography::CryptographicBuffer;
    let e = |e: windows::core::Error| e.message().to_string();
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| "в Windows не установлен язык распознавания".to_string())?;
    let max = OcrEngine::MaxImageDimension().map_err(e)?;
    // движок уверенно читает буквы от ~20 px: экранный шрифт увеличиваем втрое, огромные кадры — до предела движка
    let k = 3.0f32.min(max as f32 / img.width().max(img.height()) as f32);
    let img = if k != 1.0 {
        image::imageops::resize(img, (img.width() as f32 * k) as u32, (img.height() as f32 * k) as u32, image::imageops::FilterType::CatmullRom)
    } else { img.clone() };
    // светлое на тёмном (тёмные темы) движок путает — переворачиваем в тёмное на светлом
    let luma = |p: &[u8]| (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
    let dark = img.as_raw().chunks_exact(4).map(|p| luma(p) as u64).sum::<u64>() / (img.width() as u64 * img.height() as u64).max(1) < 128;
    let bgra: Vec<u8> = img.as_raw().chunks_exact(4).flat_map(|p| {
        let v = luma(p) as u8;
        let v = if dark { 255 - v } else { v };
        [v, v, v, 255]
    }).collect();
    let buf = CryptographicBuffer::CreateFromByteArray(&bgra).map_err(e)?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Bgra8, img.width() as i32, img.height() as i32).map_err(e)?;
    let res = engine.RecognizeAsync(&bmp).map_err(e)?.join().map_err(e)?;
    let lines = res.Lines().map_err(e)?;
    let mut out = Vec::new();
    for i in 0..lines.Size().map_err(e)? { out.push(lines.GetAt(i).and_then(|l| l.Text()).map_err(e)?.to_string()); }
    Ok(out.join("\n"))
}

thread_local! {
    static PINS: RefCell<Vec<Pin>> = const { RefCell::new(Vec::new()) };
}

/// Окно с картинкой поверх всех, на месте выделения (`at` — экранные пиксели).
pub fn pin(img: RgbaImage, at: (i32, i32)) {
    let (w, h) = img.dimensions();
    crate::overlay::place_next(at.0, at.1, w, h);
    let Ok(p) = Pin::new() else { return };
    crate::settings_ui::dress(p.global::<crate::Theme>());
    p.set_img(Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h)));
    let scale = std::rc::Rc::new(std::cell::Cell::new(1.0f32));
    let weak = p.as_weak();
    p.on_drag(move |dx, dy| {
        let Some(p) = weak.upgrade() else { return };
        let k = p.window().scale_factor();
        let pos = p.window().position();
        p.window().set_position(PhysicalPosition::new(pos.x + (dx * k) as i32, pos.y + (dy * k) as i32));
    });
    let weak = p.as_weak();
    p.on_zoom(move |f| {
        let Some(p) = weak.upgrade() else { return };
        scale.set((scale.get() * f).clamp(0.1, 8.0));
        p.window().set_size(PhysicalSize::new(((w as f32 * scale.get()) as u32).max(16), ((h as f32 * scale.get()) as u32).max(16)));
    });
    let weak = p.as_weak();
    p.on_dismiss(move || {
        let Some(p) = weak.upgrade() else { return };
        let _ = p.hide();
        // окно убираем из списка позже: сейчас мы внутри его же обработчика
        slint::Timer::single_shot(std::time::Duration::ZERO, move || PINS.with(|v| v.borrow_mut().retain(|x| x.window().is_visible())));
    });
    let _ = p.show();
    // Slint мог подогнать окно под свой логический размер — ставим ровно пиксели снимка
    p.window().set_size(PhysicalSize::new(w, h));
    PINS.with(|v| v.borrow_mut().push(p));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn format_from_extension_then_filter() {
        assert_eq!(format_for(Path::new("a.JPG"), 1), ImageFormat::Jpeg);
        assert_eq!(format_for(Path::new("a.webp"), 1), ImageFormat::Webp);
        assert_eq!(format_for(Path::new("a"), 2), ImageFormat::Jpeg);
        assert_eq!(format_for(Path::new("a.txt"), 0), ImageFormat::Png);
    }

    #[test]
    fn dialog_centered_on_overlay_monitor() {
        // левый монитор -2560..0, диалог 800×600
        assert_eq!(centered((-2560, 0, 0, 1400), 800, 600), (-1680, 400));
        // больше области — левым верхним углом в область
        assert_eq!(centered((0, 0, 1000, 500), 1200, 700), (0, 0));
    }

    #[test]
    fn missing_extension_comes_from_chosen_filter() {
        assert_eq!(with_ext(PathBuf::from("a"), 2), PathBuf::from("a.jpg"));
        assert_eq!(with_ext(PathBuf::from("a.png"), 2), PathBuf::from("a.png"));
        assert_eq!(with_ext(PathBuf::from("v1.2"), 3), PathBuf::from("v1.2.webp"));
    }

    #[test]
    fn ocr_reads_text_from_background_thread() {
        use rustshoter::editor::{Doc, Pt, Shape};
        let mut d = Doc::new(image::RgbaImage::from_pixel(400, 80, image::Rgba([255, 255, 255, 255])));
        d.push(Shape::Text { at: Pt { x: 10.0, y: 10.0 }, text: "Hello world".into(), size: 32.0, color: 0 });
        let img = d.render();
        let t = std::thread::spawn(move || ocr(&img)).join().unwrap().unwrap();
        assert!(t.to_lowercase().contains("hello"), "{t:?}");
    }
    /// Тёмная тема и мелкий шрифт на широком кадре — как Блокнот на 1440p.
    #[test]
    fn ocr_reads_small_light_text_on_dark() {
        use rustshoter::editor::{Doc, Pt, Shape};
        let mut d = Doc::new(image::RgbaImage::from_pixel(900, 120, image::Rgba([40, 40, 40, 255])));
        d.push(Shape::Text { at: Pt { x: 8.0, y: 10.0 }, text: "Hello world RustShoter 12345".into(), size: 13.0, color: 0xD0D0D0 });
        let img = d.render();
        let t = std::thread::spawn(move || ocr(&img)).join().unwrap().unwrap();
        assert!(t.contains("Hello world RustShoter 12345"), "{t:?}");
    }
}
