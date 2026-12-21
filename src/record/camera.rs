//! Веб-камера через Media Foundation Source Reader: кадры RGB32 в своём потоке.
use image::RgbaImage;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::core::PWSTR;

/// Кадр RGB32 (BGRX) → RGBA. `stride` < 0 — строки в буфере снизу вверх.
pub fn bgrx_to_rgba(src: &[u8], w: u32, h: u32, stride: i32) -> Option<RgbaImage> {
    let pitch = stride.unsigned_abs() as usize;
    if w == 0 || h == 0 || pitch < w as usize * 4 || src.len() < pitch * (h as usize - 1) + w as usize * 4 { return None; }
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        let row = if stride < 0 { h as usize - 1 - y } else { y };
        for px in src[row * pitch..][..w as usize * 4].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
    }
    RgbaImage::from_raw(w, h, out)
}

fn mf_start() -> windows::core::Result<()> {
    // SAFETY: инициализация COM/MF на этом потоке; повторные вызовы безвредны (счётчик)
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE)
    }
}

fn empty_err(msg: &str) -> windows::core::Error {
    windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), msg)
}

/// Источники видеозахвата системы.
fn sources() -> windows::core::Result<Vec<IMFActivate>> {
    mf_start()?;
    // SAFETY: массив от MFEnumDeviceSources освобождается CoTaskMemFree после того, как элементы забраны
    unsafe {
        let mut attr = None;
        MFCreateAttributes(&mut attr, 1)?;
        let attr = attr.ok_or_else(|| empty_err("MF"))?;
        attr.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let (mut arr, mut n) = (std::ptr::null_mut(), 0u32);
        MFEnumDeviceSources(&attr, &mut arr, &mut n)?;
        if arr.is_null() { return Ok(Vec::new()); }
        let list = (0..n as usize).filter_map(|i| (*arr.add(i)).take()).collect();
        CoTaskMemFree(Some(arr as _));
        Ok(list)
    }
}

fn string(a: &IMFActivate, key: &windows::core::GUID) -> String {
    let (mut p, mut n) = (PWSTR::null(), 0u32);
    // SAFETY: строку выделила MF, освобождаем после копирования
    unsafe {
        if a.GetAllocatedString(key, &mut p, &mut n).is_err() { return String::new(); }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// Камеры: (символическая ссылка — id для настроек, имя).
pub fn devices() -> Vec<(String, String)> {
    // в своём потоке: COM здесь MTA, а вызывающий — поток интерфейса, которому нужен STA
    std::thread::spawn(|| sources().unwrap_or_default().iter().map(|a| (
        string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK),
        string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
    )).collect()).join().unwrap_or_default()
}

/// Читает кадры, пока жив; `Drop` останавливает поток.
pub struct Camera { stop: Arc<AtomicBool>, thread: Option<JoinHandle<()>> }

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

struct Opened { r: IMFSourceReader, src: IMFMediaSource, w: u32, h: u32, stride: i32 }

fn open(id: &str) -> windows::core::Result<Opened> {
    let act = sources()?.into_iter().find(|a| string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK) == id)
        .ok_or_else(|| empty_err("камера не найдена"))?;
    // SAFETY: объекты MF этого потока
    unsafe {
        let src: IMFMediaSource = act.ActivateObject()?;
        let mut attr = None;
        MFCreateAttributes(&mut attr, 1)?;
        let attr = attr.ok_or_else(|| empty_err("MF"))?;
        attr.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let r = MFCreateSourceReaderFromMediaSource(&src, &attr)?;
        // родной режим, ближайший к 640×480 по площади
        let (mut best, mut best_d) = (None, u64::MAX);
        for i in 0.. {
            let Ok(t) = r.GetNativeMediaType(STREAM, i) else { break };
            let Ok(fs) = t.GetUINT64(&MF_MT_FRAME_SIZE) else { continue };
            let d = ((fs >> 32) * (fs & 0xffff_ffff)).abs_diff(640 * 480);
            if d < best_d { (best, best_d) = (Some((t, fs)), d); }
        }
        let (native, fs) = best.ok_or_else(|| empty_err("у камеры нет видеорежимов"))?;
        r.SetCurrentMediaType(STREAM, None, &native)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, fs)?;
        r.SetCurrentMediaType(STREAM, None, &t)?;
        let (w, h) = ((fs >> 32) as u32, fs as u32);
        let stride = r.GetCurrentMediaType(STREAM)?.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(w as i32 * 4);
        Ok(Opened { r, src, w, h, stride })
    }
}

/// Один кадр; `Ok(None)` — кадра в этот раз нет (пропуск потока).
fn read(o: &Opened) -> windows::core::Result<Option<RgbaImage>> {
    let (mut flags, mut sample) = (0u32, None);
    // SAFETY: буфер заблокирован только на время копирования
    unsafe {
        o.r.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))?;
        if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
            return Err(empty_err("камера остановилась"));
        }
        let Some(sample) = sample else { return Ok(None) };
        let buf = sample.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        buf.Lock(&mut p, None, Some(&mut len))?;
        let img = bgrx_to_rgba(std::slice::from_raw_parts(p, len as usize), o.w, o.h, o.stride);
        buf.Unlock()?;
        Ok(img)
    }
}

/// Поток прошлой записи: пока он не закончил, камера занята нами же.
static LAST: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

impl Camera {
    /// Не ждёт камеру: открытие идёт в своём потоке (до секунды). Камера не найдена, занята
    /// другой программой или отключилась посреди записи — `on_error`.
    pub fn start(id: &str, on_frame: impl Fn(RgbaImage) + Send + 'static, on_error: impl FnOnce(String) + Send + 'static) -> Camera {
        let (id, stop) = (id.to_owned(), Arc::new(AtomicBool::new(false)));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            // прошлая запись могла ещё не отпустить камеру
            let before = LAST.lock().unwrap().take();
            if let Some(t) = before { let _ = t.join(); }
            // камера занята — об этом скажет первое же чтение; выдернули посреди записи — следующее
            let r = open(&id).and_then(|o| {
                let r = loop {
                    if flag.load(Ordering::Relaxed) { break Ok(()); }
                    match read(&o) {
                        Ok(Some(f)) => on_frame(f),
                        Ok(None) => {}
                        Err(e) => break Err(e),
                    }
                };
                // SAFETY: источник наш, чтение уже остановлено
                unsafe { let _ = o.src.Shutdown(); }
                r
            });
            if let Err(e) = r && !flag.load(Ordering::Relaxed) {
                let e = e.message();
                on_error(if e.is_empty() { "камера недоступна".into() } else { e });
            }
        });
        Camera { stop, thread: Some(thread) }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // не ждём: камера открывается до секунды, и всё это время окна стояли бы. Дождётся следующий запуск
        *LAST.lock().unwrap() = self.thread.take();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bgrx_to_rgba() {
        // 2×2, строка с запасом до 12 байт; B,G,R,X
        let row0 = [1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9];
        let row1 = [7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9];
        let top = [row0, row1].concat();
        let img = super::bgrx_to_rgba(&top, 2, 2, 12).unwrap();
        assert_eq!(img.as_raw(), &vec![3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]);
        // снизу вверх: в памяти сначала нижняя строка
        let bottom = [row1, row0].concat();
        assert_eq!(super::bgrx_to_rgba(&bottom, 2, 2, -12).unwrap(), img);
        // короткий буфер — не паника, а None
        assert!(super::bgrx_to_rgba(&top[..18], 2, 2, 12).is_none());
    }
    #[test]
    fn missing_camera_reports_error_without_blocking() {
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::time::Instant::now();
        let cam = super::Camera::start("нет-такой-камеры", |_| {}, move |e| { let _ = tx.send(e); });
        assert!(t.elapsed() < std::time::Duration::from_millis(50), "start не ждёт камеру");
        let e = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("ошибка пришла колбэком");
        assert!(!e.is_empty());
        drop(cam);
    }
}
