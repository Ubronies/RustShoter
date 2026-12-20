//! Движок записи: WGC монитора → обрезка/уменьшение на CPU → H.264; WASAPI → микшер → AAC. Метки времени — свои, без пауз.
use super::{audio, clock::Clock, mix, preset, sync};
use crate::capture::MonitorInfo;
use crate::settings::Settings;
use fast_image_resize as fr;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::encoder::*;
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings,
    SecondaryWindowSettings, Settings as CaptureSettings,
};

/// Ошибка — недописанный файл удаляем, чтобы в папке не лежал битый mp4.
pub fn finish_or_cleanup(r: Result<(), String>, path: &Path) -> Result<PathBuf, String> {
    match r {
        Ok(()) => Ok(path.to_path_buf()),
        Err(e) => {
            let _ = std::fs::remove_file(path);
            Err(e)
        }
    }
}

/// Итог остановки: файл дописан и кадры были — он нужен, даже если посреди записи случился сбой (тогда текст сбоя).
fn outcome(fin: Result<(), String>, error: Option<String>, got_frames: bool) -> Result<Option<String>, String> {
    fin?;
    if !got_frames { return Err(error.unwrap_or_else(|| "не пришло ни одного кадра".into())); }
    Ok(error)
}

/// Общее для потока кадров и потока звука.
struct Inner {
    enc: Option<VideoEncoder>,
    clock: Clock,
    t0: Instant,
    /// метка и сам последний кадр (уже перевёрнутый): на «Стоп» он повторяется,
    /// иначе при неподвижном экране видео кончится раньше звука (WGC шлёт кадры только на изменения)
    last: Option<(i64, Vec<u8>)>,
    audio_sent: u64,
    mic_muted: bool,
    mic_level: f32,
    sys_level: f32,
    /// на ходу выбрали другие микрофон и звук компьютера
    sources: Option<(Option<String>, Option<String>)>,
    error: Option<String>,
}

impl Inner {
    fn now(&self) -> i64 { (self.t0.elapsed().as_nanos() / 100) as i64 }
    fn fail(&mut self, e: impl ToString) { self.error.get_or_insert(e.to_string()); }
}

type Shared = Arc<Mutex<Inner>>;

struct Job {
    inner: Shared,
    crop: (u32, u32, u32, u32),
    out: (u32, u32),
    frame_ticks: i64,
}

struct Grabber {
    job: Job,
    rs: fr::Resizer,
    tmp: Vec<u8>,
}

impl Grabber {
    /// Обрезать, при нужде уменьшить и перевернуть (кодировщик ждёт BGRA снизу вверх).
    fn convert(&mut self, frame: &mut Frame) -> Result<Vec<u8>, String> {
        let (x, y, w, h) = self.job.crop;
        let out = self.job.out;
        let mut b = frame.buffer_crop(x, y, x + w, y + h).map_err(|e| e.to_string())?;
        let pitch = b.row_pitch() as usize;
        let raw = b.as_raw_buffer();
        let row = out.0 as usize * 4;
        let mut flipped = vec![0u8; row * out.1 as usize];
        if (w, h) != out {
            let src = fr::images::ImageRef::new(pitch as u32 / 4, h, raw, fr::PixelType::U8x4).map_err(|e| e.to_string())?;
            let mut dst = fr::images::Image::from_slice_u8(out.0, out.1, &mut self.tmp, fr::PixelType::U8x4).map_err(|e| e.to_string())?;
            let o = fr::ResizeOptions::new()
                .resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear))
                .use_alpha(false)
                .crop(0.0, 0.0, w as f64, h as f64);
            self.rs.resize(&src, &mut dst, &o).map_err(|e| e.to_string())?;
            for (d, s) in flipped.chunks_exact_mut(row).zip(self.tmp.chunks_exact(row).rev()) { d.copy_from_slice(s); }
        } else {
            for (d, s) in flipped.chunks_exact_mut(row).zip(raw.chunks_exact(pitch).rev()) { d.copy_from_slice(&s[..row]); }
        }
        Ok(flipped)
    }
}

impl GraphicsCaptureApiHandler for Grabber {
    type Flags = Job;
    type Error = String;

    fn new(ctx: Context<Job>) -> Result<Self, String> {
        let tmp = vec![0; (ctx.flags.out.0 * ctx.flags.out.1 * 4) as usize];
        Ok(Grabber { job: ctx.flags, rs: fr::Resizer::new(), tmp })
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Result<(), String> {
        let ts = {
            let i = self.job.inner.lock().unwrap();
            if i.clock.paused() || i.enc.is_none() { return Ok(()); }
            let ts = i.clock.active(i.now());
            // чаще fps пресета не пишем
            if i.last.as_ref().is_some_and(|(t, _)| ts - t < self.job.frame_ticks) { return Ok(()); }
            ts
        };
        // кадр готовим без блокировки: поток звука в это время не ждёт
        let f = self.convert(frame);
        let mut i = self.job.inner.lock().unwrap();
        match f {
            Ok(f) => {
                let r = i.enc.as_mut().map(|e| e.send_frame_buffer(&f, ts));
                if let Some(Err(e)) = r { i.fail(e); }
                i.last = Some((ts, f));
            }
            Err(e) => i.fail(e),
        }
        Ok(())
    }
}

pub struct Recording {
    inner: Shared,
    stop: Arc<AtomicBool>,
    capture: Option<CaptureControl<Grabber, String>>,
    audio: Option<std::thread::JoinHandle<()>>,
    path: PathBuf,
    /// звук не открылся и т.п.: запись идёт, но пользователю надо сказать
    pub warnings: Vec<String>,
}

fn hmonitor(m: &MonitorInfo) -> *mut std::ffi::c_void {
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    let c = windows_sys::Win32::Foundation::POINT { x: (m.rect.left + m.rect.right) / 2, y: (m.rect.top + m.rect.bottom) / 2 };
    // SAFETY: без указателей
    unsafe { MonitorFromPoint(c, MONITOR_DEFAULTTONEAREST) }
}

impl Recording {
    /// `area` — x, y, ширина, высота в пикселях монитора `mon`.
    pub fn start(mon: &MonitorInfo, area: (u32, u32, u32, u32), s: &Settings, path: PathBuf) -> Result<Recording, String> {
        let (mw, mh) = (mon.rect.width().max(2) as u32, mon.rect.height().max(2) as u32);
        let (x, y) = (area.0.min(mw - 2), area.1.min(mh - 2));
        let (w, h) = (area.2.clamp(2, mw - x), area.3.clamp(2, mh - y));
        let out = preset::fit((w, h), s.video_quality);
        // не уменьшаем — просто обрезаем до чётного размера, без пересчёта пикселей
        let crop = if w - out.0 <= 1 && h - out.1 <= 1 { (x, y, out.0, out.1) } else { (x, y, w, h) };
        let (_, _, fps, bitrate) = preset::limits(s.video_quality);
        let sound = s.mic.is_some() || s.system_audio.is_some();
        if let Some(d) = path.parent() { std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?; }
        let enc = VideoEncoder::new(
            VideoSettingsBuilder::new(out.0, out.1).sub_type(VideoSettingsSubType::H264).bitrate(bitrate).frame_rate(fps),
            AudioSettingsBuilder::default().sample_rate(audio::RATE).channel_count(2).bit_per_sample(16).bitrate(192_000).disabled(!sound),
            ContainerSettingsBuilder::default(),
            &path,
        )
        .map_err(|e| format!("кодировщик: {e}"))?;
        let inner = Arc::new(Mutex::new(Inner {
            enc: Some(enc), clock: Clock::new(0), t0: Instant::now(), last: None,
            audio_sent: 0, mic_muted: false, mic_level: 0.0, sys_level: 0.0, sources: None, error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let mut warnings = Vec::new();

        let audio = if sound {
            let (inner, stop, mic, sys) = (inner.clone(), stop.clone(), s.mic.clone(), s.system_audio.clone());
            let (tx, rx) = std::sync::mpsc::channel();
            let h = std::thread::spawn(move || audio_loop(inner, stop, mic, sys, tx));
            // ошибки открытия устройств — сразу, до начала записи
            warnings.extend(rx.recv_timeout(Duration::from_secs(3)).unwrap_or_default());
            Some(h)
        } else {
            None
        };

        let item = Monitor::from_raw_hmonitor(hmonitor(mon));
        // Windows 10 не умеет часть настроек захвата — там оставляем системные значения, иначе захват не стартует
        let ok = |f: fn() -> Result<bool, windows_capture::graphics_capture_api::Error>| f().unwrap_or(false);
        let cursor = if !ok(GraphicsCaptureApi::is_cursor_settings_supported) { CursorCaptureSettings::Default }
            else if s.show_cursor { CursorCaptureSettings::WithCursor } else { CursorCaptureSettings::WithoutCursor };
        let border = if ok(GraphicsCaptureApi::is_border_settings_supported) { DrawBorderSettings::WithoutBorder } else { DrawBorderSettings::Default };
        let interval = if ok(GraphicsCaptureApi::is_minimum_update_interval_supported) {
            MinimumUpdateIntervalSettings::Custom(Duration::from_millis(500 / fps as u64))
        } else { MinimumUpdateIntervalSettings::Default };
        let cs = CaptureSettings::new(
            item, cursor, border, SecondaryWindowSettings::Default, interval, DirtyRegionSettings::Default,
            ColorFormat::Bgra8, Job { inner: inner.clone(), crop, out, frame_ticks: 10_000_000 / fps as i64 },
        );
        match Grabber::start_free_threaded(cs) {
            Ok(c) => Ok(Recording { inner, stop, capture: Some(c), audio, path, warnings }),
            Err(e) => {
                stop.store(true, Ordering::Relaxed);
                if let Some(a) = audio { let _ = a.join(); }
                let enc = inner.lock().unwrap().enc.take();
                if let Some(enc) = enc { let _ = enc.finish(); }
                let _ = std::fs::remove_file(&path);
                Err(format!("захват экрана: {e}"))
            }
        }
    }

    pub fn pause(&self) {
        let mut i = self.inner.lock().unwrap();
        let n = i.now();
        i.clock.pause(n);
    }
    pub fn resume(&self) {
        let mut i = self.inner.lock().unwrap();
        let n = i.now();
        i.clock.resume(n);
    }
    pub fn paused(&self) -> bool { self.inner.lock().unwrap().clock.paused() }
    pub fn set_mic_muted(&self, m: bool) { self.inner.lock().unwrap().mic_muted = m; }
    /// Сменить микрофон и звук компьютера, не прерывая запись (если она началась со звуком).
    pub fn set_sources(&self, mic: Option<String>, sys: Option<String>) { self.inner.lock().unwrap().sources = Some((mic, sys)); }
    pub fn mic_level(&self) -> f32 { self.inner.lock().unwrap().mic_level }
    pub fn sys_level(&self) -> f32 { self.inner.lock().unwrap().sys_level }
    /// Записанное время без пауз.
    pub fn elapsed(&self) -> Duration {
        let i = self.inner.lock().unwrap();
        Duration::from_nanos(i.clock.active(i.now()).max(0) as u64 * 100)
    }
    /// Кодировщик или захват сломались посреди записи.
    pub fn error(&self) -> Option<String> { self.inner.lock().unwrap().error.clone() }

    /// Отменить: остановить и ничего не оставить на диске.
    pub fn cancel(self) {
        let path = self.path.clone();
        let _ = self.stop();
        let _ = std::fs::remove_file(path);
    }

    /// Остановить и дописать файл. Ok — путь и, если запись прервалась сбоем, его текст; Err — файл удалён.
    pub fn stop(mut self) -> Result<(PathBuf, Option<String>), String> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(a) = self.audio.take() { let _ = a.join(); }
        if let Some(c) = self.capture.take() { let _ = c.stop(); }
        let mut i = self.inner.lock().unwrap();
        let end = i.clock.active(i.now());
        let r = match i.enc.take() {
            None => Err("запись уже остановлена".to_string()),
            Some(mut enc) => {
                // последний кадр ещё раз — длина видео равна длине записи
                if let Some((t, f)) = &i.last && *t < end { let _ = enc.send_frame_buffer(f, end); }
                let fin = enc.finish().map_err(|e| e.to_string());
                outcome(fin, i.error.take(), i.last.is_some())
            }
        };
        drop(i);
        let warn = r.as_ref().ok().cloned().flatten();
        finish_or_cleanup(r.map(drop), &self.path).map(|p| (p, warn))
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(c) = self.capture.take() { let _ = c.stop(); }
    }
}

/// Поток звука: раз в 10 мс забирает накопленное у источников и отдаёт кодировщику ровно столько, сколько должны часы.
fn audio_loop(inner: Shared, stop: Arc<AtomicBool>, mic: Option<String>, sys: Option<String>, tx: std::sync::mpsc::Sender<Vec<String>>) {
    let mut warn = Vec::new();
    let (mut m, mut s) = (audio::Slot::new(mic, false), audio::Slot::new(sys, true));
    for (slot, what) in [(&mut m, "Микрофон"), (&mut s, "Системный звук")] {
        if let Err(e) = slot.poll() { warn.push(format!("{what}: {e}")); }
    }
    let _ = tx.send(warn);
    let (mut qm, mut qs) = (VecDeque::new(), VecDeque::new());
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
        if let Some((mic, sys)) = inner.lock().unwrap().sources.take() { m.set(mic); s.set(sys); }
        // не открылось — попробует ещё раз через полсекунды; пока на его месте тишина
        let _ = (m.poll(), s.poll());
        m.read(&mut qm);
        s.read(&mut qs);
        let mut i = inner.lock().unwrap();
        // на паузе звук не копим: после «Продолжить» он не должен догонять
        if i.clock.paused() { qm.clear(); qs.clear(); continue; }
        let n = sync::frames_due(i.audio_sent, i.clock.active(i.now()), audio::RATE);
        if n == 0 { continue; }
        let (a, b) = (mix::take(&mut qm, n), mix::take(&mut qs, n));
        (i.mic_level, i.sys_level) = (mix::level(&a), mix::level(&b));
        let pcm: Vec<u8> = mix::mix(Some(&a), Some(&b), i.mic_muted, n).iter().flat_map(|v| v.to_le_bytes()).collect();
        i.audio_sent += n as u64;
        let r = i.enc.as_mut().map(|e| e.send_audio_buffer(&pcm, 0));
        if let Some(Err(e)) = r { i.fail(e); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_finish_removes_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v.mp4");
        std::fs::write(&p, b"half").unwrap();
        assert_eq!(finish_or_cleanup(Err("диск полон".into()), &p), Err("диск полон".to_string()));
        assert!(!p.exists());
        std::fs::write(&p, b"ok").unwrap();
        assert_eq!(finish_or_cleanup(Ok(()), &p), Ok(p.clone()));
        assert!(p.exists());
    }

    /// Настоящая запись на 3 секунды со сменой источников: звуковая дорожка не короче видео и сбоев нет.
    #[test]
    #[ignore]
    fn switch_sources_live() {
        let d = tempfile::tempdir().unwrap();
        let s = Settings { mic: None, system_audio: Some(String::new()), camera: None, ..Settings::default() };
        let mon = crate::capture::monitors().remove(0);
        let r = Recording::start(&mon, (0, 0, 640, 480), &s, d.path().join("v.mp4")).unwrap();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        std::thread::sleep(Duration::from_secs(1));
        r.set_sources(None, None);
        std::thread::sleep(Duration::from_secs(1));
        r.set_sources(None, Some("пропавшее".into()));
        std::thread::sleep(Duration::from_secs(1));
        let (sent, total) = { let i = r.inner.lock().unwrap(); (i.audio_sent as f64 / audio::RATE as f64, i.clock.active(i.now()) as f64 / 1e7) };
        assert!((total - sent).abs() < 0.2, "звук отстал: {sent} из {total} с");
        let (p, warn) = r.stop().unwrap();
        assert_eq!(warn, None);
        assert!(std::fs::metadata(p).unwrap().len() > 1000);
    }

    #[test]
    fn mid_recording_error_keeps_finished_file() {
        // сбой на 20-й минуте, но файл дописан — запись остаётся, ошибка уходит предупреждением
        assert_eq!(outcome(Ok(()), Some("кодировщик".into()), true), Ok(Some("кодировщик".into())));
        assert_eq!(outcome(Ok(()), None, true), Ok(None));
        // файл не дописался или кадров нет — удалять
        assert!(outcome(Err("диск полон".into()), None, true).is_err());
        assert!(outcome(Ok(()), None, false).is_err());
    }
}
