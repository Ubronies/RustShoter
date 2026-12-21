//! Готовая картинка → байты PNG/JPEG/WebP, буфер обмена, файл по шаблону имени.
use crate::settings::{ImageFormat, Settings};
use image::RgbaImage;
use std::path::PathBuf;

pub fn ext(fmt: ImageFormat) -> &'static str {
    match fmt { ImageFormat::Png => "png", ImageFormat::Jpeg => "jpg", ImageFormat::Webp => "webp" }
}

pub fn encode(img: &RgbaImage, fmt: ImageFormat, jpeg_quality: u8) -> Result<Vec<u8>, String> {
    use image::codecs::{jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder};
    use image::ImageEncoder;
    let mut out = Vec::new();
    let (w, h) = img.dimensions();
    let r = match fmt {
        ImageFormat::Png => PngEncoder::new(&mut out).write_image(img, w, h, image::ExtendedColorType::Rgba8),
        // в JPEG нет прозрачности: пустоты склейки мониторов — белые, а не чёрные
        ImageFormat::Jpeg => {
            let rgb = image::RgbImage::from_fn(w, h, |x, y| {
                let p = img.get_pixel(x, y);
                let a = p[3] as u32;
                image::Rgb([0, 1, 2].map(|i| ((p[i] as u32 * a + 255 * (255 - a)) / 255) as u8))
            });
            JpegEncoder::new_with_quality(&mut out, jpeg_quality.clamp(1, 100)).write_image(&rgb, w, h, image::ExtendedColorType::Rgb8)
        }
        ImageFormat::Webp => WebPEncoder::new_lossless(&mut out).write_image(img, w, h, image::ExtendedColorType::Rgba8),
    };
    r.map_err(|e| e.to_string())?;
    Ok(out)
}

/// Буфер обмена на миг отбирают другие программы (менеджеры буфера, удалённый рабочий стол) — пробуем четыре раза.
fn clipboard(mut put: impl FnMut(&mut arboard::Clipboard) -> Result<(), arboard::Error>) -> Result<(), String> {
    let mut go = || arboard::Clipboard::new().and_then(|mut c| put(&mut c));
    for _ in 0..3 {
        if go().is_ok() { return Ok(()); }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    go().map_err(|e| format!("буфер обмена: {e}"))
}

pub fn to_clipboard(img: &RgbaImage) -> Result<(), String> {
    let (width, height) = (img.width() as usize, img.height() as usize);
    clipboard(|c| c.set_image(arboard::ImageData { width, height, bytes: img.as_raw().into() }))
}

/// Файл в буфер обмена (как «Копировать» в Проводнике): вставляется в мессенджер, письмо, папку.
pub fn file_to_clipboard(path: &std::path::Path) -> Result<(), String> {
    // file_list в arboard добавляет файл к прежнему содержимому: без очистки вставлялось бы старое
    clipboard(|c| { c.clear()?; c.set().file_list(&[path]) })
}

/// Файл в папке скриншотов по шаблону имени; папку создаёт, существующие файлы не затирает.
pub fn save_auto(img: &RgbaImage, s: &Settings, title: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(&s.shots_dir).map_err(|e| format!("папка {}: {e}", s.shots_dir.display()))?;
    let e = ext(s.format);
    // {n} — порядковый номер: сколько таких файлов уже лежит в папке, плюс один
    let counter = std::fs::read_dir(&s.shots_dir).map(|d| d.flatten()
        .filter(|f| f.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(e))).count() as u32 + 1).unwrap_or(1);
    let ctx = crate::filename::NameCtx { now: chrono::Local::now().naive_local(), counter, window_title: title };
    let path = crate::filename::unique_path(&s.shots_dir, &crate::filename::render(&s.shot_name, &ctx), e);
    std::fs::write(&path, encode(img, s.format, s.jpeg_quality)?).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Обычный итог снимка: всегда в буфер, в файл — если включено «Также сохранять на компьютер».
/// Файл — первым: буфер обмена бывает занят чужой программой, и тогда снимок не должен пропасть.
pub fn deliver(img: &RgbaImage, s: &Settings, title: &str) -> Result<Option<PathBuf>, String> {
    let file = if s.also_save_file { Some(save_auto(img, s, title)?) } else { None };
    to_clipboard(img).map_err(|e| match &file { Some(p) => format!("{e} (файл сохранён: {})", p.display()), None => e })?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RgbaImage { RgbaImage::from_fn(8, 4, |x, y| image::Rgba([x as u8 * 30, y as u8 * 60, 200, 255])) }
    fn noise(w: u32, h: u32) -> RgbaImage {
        let mut v = 12345u32;
        RgbaImage::from_fn(w, h, |_, _| { v = v.wrapping_mul(1_103_515_245).wrapping_add(12345); let b = v.to_le_bytes(); image::Rgba([b[1], b[2], b[3], 255]) })
    }

    #[test]
    fn png_roundtrip() {
        let img = sample();
        let b = encode(&img, ImageFormat::Png, 90).unwrap();
        assert_eq!(image::load_from_memory(&b).unwrap().to_rgba8(), img);
    }

    #[test]
    fn jpeg_quality_affects_size() {
        let img = noise(256, 256);
        assert!(encode(&img, ImageFormat::Jpeg, 50).unwrap().len() < encode(&img, ImageFormat::Jpeg, 100).unwrap().len());
    }

    #[test]
    fn jpeg_transparent_becomes_white() {
        // склейка «Все экраны» с прозрачными пустотами: в JPEG — белые, не чёрные
        let img = RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 0]));
        let back = image::load_from_memory(&encode(&img, ImageFormat::Jpeg, 90).unwrap()).unwrap().to_rgb8();
        assert!(back.get_pixel(8, 8)[0] > 240);
    }

    #[test]
    fn webp_lossless_roundtrip() {
        let img = sample();
        let b = encode(&img, ImageFormat::Webp, 90).unwrap();
        assert_eq!(image::load_from_memory(&b).unwrap().to_rgba8(), img);
    }

    #[test]
    fn busy_clipboard_still_saves_file() {
        use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
        let d = tempfile::tempdir().unwrap();
        let s = Settings { shots_dir: d.path().to_path_buf(), also_save_file: true, ..Default::default() };
        // буфер держит «другая программа» — пока идёт deliver
        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, HWND_MESSAGE};
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: окно-невидимка этого потока; буфер открываем и закрываем в нём же
            unsafe {
                let h = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
                assert_ne!(OpenClipboard(h), 0);
            }
            tx.send(()).unwrap();
            let _ = done_rx.recv();
            unsafe { CloseClipboard() };
        });
        rx.recv().unwrap();
        let r = deliver(&sample(), &s, "t");
        done_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(r.is_err(), "занятый буфер — ошибка");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "но файл сохранён");
    }

    /// Своя оконная станция — свой буфер обмена, пользовательский не трогаем. Меняет весь процесс, поэтому только отдельно:
    /// `cargo test --lib -- --ignored video_replaces_old_clipboard`.
    #[test]
    #[ignore]
    fn video_replaces_old_clipboard() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, sa: *const std::ffi::c_void) -> *mut std::ffi::c_void;
            fn SetProcessWindowStation(h: *mut std::ffi::c_void) -> i32;
        }
        // SAFETY: безымянная станция этого процесса; 0x37F — WINSTA_ALL_ACCESS
        unsafe { assert_ne!(SetProcessWindowStation(CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null())), 0) };
        let f = tempfile::NamedTempFile::new().unwrap();
        arboard::Clipboard::new().unwrap().set_text("старое").unwrap();
        file_to_clipboard(f.path()).unwrap();
        let mut c = arboard::Clipboard::new().unwrap();
        assert_eq!(c.get().file_list().unwrap().len(), 1);
        assert!(c.get_text().is_err(), "старый текст остался в буфере рядом с файлом");
    }

    #[test]
    fn save_auto_creates_dir() {
        let d = tempfile::tempdir().unwrap();
        let s = Settings { shots_dir: d.path().join("a/b"), ..Default::default() };
        let p = save_auto(&sample(), &s, "t").unwrap();
        assert!(p.exists() && p.starts_with(d.path().join("a/b")), "{}", p.display());
        let p2 = save_auto(&sample(), &s, "t").unwrap();
        assert_ne!(p, p2, "второй снимок в ту же секунду не затирает первый");
    }
}
