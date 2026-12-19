//! Захват звука WASAPI: микрофон или loopback устройства вывода, общий режим, 48 кГц стерео f32.
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::{HSTRING, PCWSTR};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};

pub const RATE: u32 = 48_000;

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY: COM на этом потоке (MTA; повторный вызов безопасен)
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
}

/// Активные устройства: (id, имя). `capture` — микрофоны, иначе устройства вывода (для системного звука).
pub fn devices(capture: bool) -> Vec<(String, String)> {
    let list = move || -> windows::core::Result<Vec<(String, String)>> {
        let e = enumerator()?;
        // SAFETY: COM-вызовы над живыми объектами; строку id освобождаем сами
        unsafe {
            let c = e.EnumAudioEndpoints(if capture { eCapture } else { eRender }, DEVICE_STATE_ACTIVE)?;
            let mut out = Vec::new();
            for i in 0..c.GetCount()? {
                let d = c.Item(i)?;
                let id = d.GetId()?;
                let ids = id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id.0 as _));
                let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                out.push((ids, name));
            }
            Ok(out)
        }
    };
    // в своём потоке: COM здесь MTA, а вызывающий — поток интерфейса, которому нужен STA
    std::thread::spawn(move || list().unwrap_or_default()).join().unwrap_or_default()
}

pub struct Source {
    client: Option<(IAudioClient, IAudioCaptureClient)>,
}

impl Source {
    /// `id` пустой — устройство по умолчанию. `loopback` — записать то, что играет устройство вывода.
    pub fn start(id: &str, loopback: bool) -> Result<Source, String> {
        let go = || -> windows::core::Result<(IAudioClient, IAudioCaptureClient)> {
            let e = enumerator()?;
            // SAFETY: формат живёт до конца Initialize; объекты COM — свои
            unsafe {
                let dev = if id.is_empty() {
                    e.GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)?
                } else {
                    e.GetDevice(PCWSTR(HSTRING::from(id).as_ptr()))?
                };
                let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                let fmt = WAVEFORMATEX {
                    wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
                    nChannels: 2,
                    nSamplesPerSec: RATE,
                    nAvgBytesPerSec: RATE * 8,
                    nBlockAlign: 8,
                    wBitsPerSample: 32,
                    cbSize: 0,
                };
                // Windows сама переводит формат устройства в наш
                let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                if loopback { flags |= AUDCLNT_STREAMFLAGS_LOOPBACK; }
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, &fmt, None)?;
                let cap: IAudioCaptureClient = client.GetService()?;
                client.Start()?;
                Ok((client, cap))
            }
        };
        go().map(|c| Source { client: Some(c) }).map_err(|e| e.message().to_string())
    }

    /// Дописать накопленное в `out` (стерео f32). Устройство пропало — источник глохнет и дальше молчит.
    pub fn read(&mut self, out: &mut impl Extend<f32>) {
        let Some((_, cap)) = &self.client else { return };
        let r = (|| -> windows::core::Result<()> {
            // SAFETY: буфер валиден между GetBuffer и ReleaseBuffer, длина — frames × 2 f32
            unsafe {
                while cap.GetNextPacketSize()? > 0 {
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                    cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let n = frames as usize * 2;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        out.extend(std::iter::repeat_n(0.0, n));
                    } else {
                        out.extend(std::slice::from_raw_parts(data as *const f32, n).iter().copied());
                    }
                    cap.ReleaseBuffer(frames)?;
                }
            }
            Ok(())
        })();
        if r.is_err() { self.client = None; }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        // SAFETY: свой клиент
        if let Some((c, _)) = &self.client { unsafe { let _ = c.Stop(); } }
    }
}

/// Уровни микрофона и системного звука до начала записи: видно, что звук идёт.
pub struct Meter { stop: Arc<AtomicBool>, levels: Arc<Mutex<(f32, f32)>> }

impl Meter {
    /// None — источник выключен; не открылся — его уровень просто останется нулём (об ошибке скажет запись).
    pub fn start(mic: Option<String>, sys: Option<String>) -> Meter {
        let m = Meter { stop: Arc::default(), levels: Arc::default() };
        let (stop, levels) = (m.stop.clone(), m.levels.clone());
        std::thread::spawn(move || {
            let mut src = [(mic, false), (sys, true)].map(|(id, loopback)| id.and_then(|id| Source::start(&id, loopback).ok()));
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let l = src.each_mut().map(|s| { let mut b = Vec::new(); if let Some(s) = s { s.read(&mut b); } super::mix::level(&b) });
                *levels.lock().unwrap() = (l[0], l[1]);
            }
        });
        m
    }
    pub fn levels(&self) -> (f32, f32) { *self.levels.lock().unwrap() }
}

impl Drop for Meter { fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); } }

#[cfg(test)]
mod tests {
    /// Системный звук Windows должен сдвинуть уровень системного звука: `cargo test --lib -- --ignored meter_hears_system_sound --nocapture`.
    #[test]
    #[ignore]
    fn meter_hears_system_sound() {
        let m = super::Meter::start(Some(String::new()), Some(String::new()));
        std::thread::sleep(std::time::Duration::from_millis(700));
        let mut ding = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "[Media.SoundPlayer]::new($env:windir + '\\Media\\ding.wav').PlaySync()"]).spawn().unwrap();
        let mut top = (0f32, 0f32);
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let l = m.levels();
            top = (top.0.max(l.0), top.1.max(l.1));
        }
        let _ = ding.wait();
        println!("микрофон {}, система {}", top.0, top.1);
        assert!(top.1 > 0.01, "уровень системного звука не сдвинулся: {top:?}");
    }

    /// Список устройств зовут из потока интерфейса: он не должен становиться MTA, иначе winit не создаст окно.
    #[test]
    fn devices_leave_caller_apartment_alone() {
        std::thread::spawn(|| {
            let _ = super::devices(true);
            let _ = crate::record::camera::devices();
            // SAFETY: проверка режима COM этого потока
            let hr = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
            assert!(hr.is_ok(), "поток уже MTA: {hr:?}");
        }).join().unwrap();
    }
}
