//! Окно настроек: значения туда-обратно, запись сочетаний, папка, тема по системе.
use crate::{flow, frame, install, overlay, tray, Cfg, HotkeyInfo, SettingsWindow, Theme, Typed};
use rustshoter::filename::{self, NameCtx, PRESETS};
use rustshoter::hotkeys::{self, Action};
use rustshoter::settings::{AppTheme, CamSize, Hotkeys, ImageFormat, Settings, TrayClick, VideoQuality};
use rustshoter::winsys;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::PathBuf;

/// Размер окна в логических px — как SettingsWindow в ui/settings.slint.
const SIZE: (f32, f32) = (940.0, 620.0);
/// Разделы, номера — как `page` там же.
const CAM_PAGE: i32 = 3;
const PROGRAM_PAGE: i32 = 4;

/// Тёмные ли окна программы: выбор в «Программе», по умолчанию — как в Windows.
fn ui_dark() -> bool {
    match flow::settings().theme { AppTheme::Light => false, AppTheme::Dark => true, AppTheme::System => system_dark() }
}

/// Тема, движение и шрифты системы — в окно; каждое окно берёт их при показе.
pub fn dress(t: Theme<'_>) {
    t.set_dark(ui_dark());
    t.set_motion(ui_motion());
    t.set_win10(winsys::is_win10());
}

/// Windows animation preference. No registry writes or persistent setting changes.
fn ui_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};
    let mut enabled = 0i32;
    // SAFETY: this query writes one BOOL into the local output value.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut enabled as *mut i32).cast(), 0) != 0 && enabled != 0 }
}

/// Тёмная тема приложений в Windows (Параметры → Персонализация → Цвета).
fn system_dark() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let w = rustshoter::winsys::wide;
    let (key, name) = (w(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w("AppsUseLightTheme"));
    let (mut light, mut size) = (1u32, 4u32);
    // SAFETY: строки с NUL, выход — DWORD на 4 байта
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut light as *mut u32).cast(), &mut size) };
    light == 0
}

/// «Ctrl+Shift+D» → клавиши по одной.
pub fn keycaps(k: &str) -> ModelRc<SharedString> { strings(k.split('+').filter(|p| !p.is_empty()).map(str::to_string)) }

pub fn hotkey_list(h: &Hotkeys) -> [String; 8] {
    [h.region.clone(), h.window.clone(), h.monitor.clone(), h.desktop.clone(), h.record.clone(), h.pause.clone(), h.draw.clone(), h.scroll.clone()]
}

fn hotkey_slot(h: &mut Hotkeys, i: usize) -> &mut String {
    match i { 0 => &mut h.region, 1 => &mut h.window, 2 => &mut h.monitor, 3 => &mut h.desktop, 4 => &mut h.record, 5 => &mut h.pause, 6 => &mut h.draw, _ => &mut h.scroll }
}

fn strings(v: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// Клавиша Slint (текст события) → виртуальный код Windows. Русские буквы — по месту на клавиатуре.
fn vk_of(text: &str) -> Option<u32> {
    let mut cs = text.chars();
    let c = cs.next()?;
    if cs.next().is_some() { return None; }
    const RU: &str = "йцукенгшщзфывапролдячсмить";
    const EN: &str = "qwertyuiopasdfghjklzxcvbnm";
    let c = match RU.chars().position(|r| r == c.to_lowercase().next().unwrap_or(c)) { Some(i) => EN.as_bytes()[i] as char, None => c };
    Some(match c {
        'a'..='z' => c.to_ascii_uppercase() as u32,
        'A'..='Z' | '0'..='9' => c as u32,
        ' ' => 0x20,
        '\u{7f}' => 0x2E,
        '\u{F704}'..='\u{F71B}' => 0x70 + (c as u32 - 0xF704),
        '\u{F727}' => 0x2D,
        '\u{F729}' => 0x24,
        '\u{F72B}' => 0x23,
        '\u{F72C}' => 0x21,
        '\u{F72D}' => 0x22,
        '\u{F730}' => 0x13,
        '\u{F731}' => 0x2C,
        _ => return None,
    })
}

/// Форматы файла в порядке списка окна.
const FORMAT: [ImageFormat; 3] = [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp];

fn preview(template: &str, format: i32) -> String {
    let ctx = NameCtx { now: chrono::Local::now().naive_local(), counter: 1, window_title: "Блокнот" };
    format!("{}.{}", filename::render(template, &ctx), rustshoter::output::ext(FORMAT[format.clamp(0, 2) as usize]))
}

/// Строка списка устройства: 0 «Выключено», 1 «По умолчанию», дальше устройства.
fn device_index(choice: &Option<String>, ids: &[String]) -> i32 {
    match choice {
        None => 0,
        Some(id) => ids.iter().position(|x| x == id).map_or(1, |i| i as i32 + 2),
    }
}

fn device_choice(i: i32, ids: &[String]) -> Option<String> {
    if i <= 0 { return None; }
    Some((i as usize).checked_sub(2).and_then(|k| ids.get(k)).cloned().unwrap_or_default())
}

/// Камера в списке: 0 — не подключена, дальше найденные; «По умолчанию» у камер нет.
fn cam_index(choice: &Option<String>, ids: &[String]) -> i32 {
    choice.as_ref().and_then(|c| ids.iter().position(|x| x == c)).map_or(0, |i| i as i32 + 1)
}

/// Выбор устройств из списков окна. Меняется только то, что в списке действительно переключили: у отключённого
/// на время устройства там стоит замена, и любая другая галочка затирала бы ею настоящий выбор.
fn pick_devices(s: &mut Settings, (mic, sys, cam): (i32, i32, i32), ids: &[Vec<String>; 3]) {
    if mic != device_index(&s.mic, &ids[0]) { s.mic = device_choice(mic, &ids[0]); }
    if sys != device_index(&s.system_audio, &ids[1]) { s.system_audio = device_choice(sys, &ids[1]); }
    if cam != cam_index(&s.camera, &ids[2]) { s.camera = (cam as usize).checked_sub(1).and_then(|i| ids[2].get(i)).cloned(); }
}

const QUALITY: [VideoQuality; 5] = [VideoQuality::Hd720, VideoQuality::FullHd30, VideoQuality::FullHd60, VideoQuality::Qhd60, VideoQuality::Uhd60];
const CAM_SIZE: [CamSize; 3] = [CamSize::S, CamSize::M, CamSize::L];

/// Размер камеры поменяли мышью: в открытом окне настроек ни S, ни M, ни L больше не выбраны.
pub fn cam_resized() {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) { w.global::<Cfg>().set_cam_size(-1); }
}

thread_local! {
    /// id устройств в порядке списков окна: микрофоны, выходы звука, камеры
    /// None — раздел «Камера и звук» ещё не открывали: списков нет, и `read` не трогает выбор устройств
    static DEVS: std::cell::RefCell<Option<[Vec<String>; 3]>> = const { std::cell::RefCell::new(None) };
}

/// Перечитать устройства и выставить списки по текущим настройкам.
fn refresh_devices(cfg: &Cfg, s: &Settings) {
    use rustshoter::record::{audio, camera};
    let audio_opts = |list: &[(String, String)]| strings(["Выключено".to_string(), "По умолчанию".to_string()].into_iter().chain(list.iter().map(|d| d.1.clone())));
    let (mics, outs, cams) = (audio::devices(true), audio::devices(false), camera::devices());
    cfg.set_mic_options(audio_opts(&mics));
    cfg.set_sys_options(audio_opts(&outs));
    cfg.set_cam_options(strings(std::iter::once("Не подключена".to_string()).chain(cams.iter().map(|d| d.1.clone()))));
    let ids = |l: &[(String, String)]| l.iter().map(|d| d.0.clone()).collect::<Vec<_>>();
    let ids = [ids(&mics), ids(&outs), ids(&cams)];
    cfg.set_mic(device_index(&s.mic, &ids[0]));
    cfg.set_sys(device_index(&s.system_audio, &ids[1]));
    cfg.set_cam(cam_index(&s.camera, &ids[2]));
    DEVS.with(|d| *d.borrow_mut() = Some(ids));
}

/// Вставка на место курсора (в байтах), отделённая пробелом от того, что перед ней. Ответ — текст и новое место курсора.
fn insert_at(text: &str, at: usize, ins: &str) -> (String, usize) {
    let (a, b) = text.split_at_checked(at).unwrap_or((text, ""));
    let gap = if a.is_empty() || a.ends_with(' ') { "" } else { " " };
    (format!("{a}{gap}{ins}{b}"), a.len() + gap.len() + ins.len())
}

fn preview_video(template: &str) -> String {
    let ctx = NameCtx { now: chrono::Local::now().naive_local(), counter: 1, window_title: "" };
    format!("{}.mp4", filename::render(template, &ctx))
}

/// Все значения настроек — в окно.
fn fill(cfg: &Cfg, s: &Settings) {
    cfg.set_silent(s.silent);
    cfg.set_silent_auto(s.silent_auto_fullscreen);
    cfg.set_autostart(s.autostart);
    cfg.set_admin_member(winsys::in_admin_group());
    cfg.set_admin_start(s.admin_start);
    cfg.set_check_updates(s.check_updates);
    cfg.set_gpu_render(s.gpu_render);
    cfg.set_tray_click(match s.tray_click { TrayClick::ShowPanel => 0, TrayClick::Region => 1, TrayClick::Video => 2 });
    cfg.set_theme(s.theme as i32);
    cfg.set_mouse_shot(s.mouse_both_screenshot);
    cfg.set_mouse_video(s.mouse_both_video);
    cfg.set_also_save(s.also_save_file);
    cfg.set_shots_dir(s.shots_dir.to_string_lossy().as_ref().into());
    cfg.set_shot_name(s.shot_name.as_str().into());
    cfg.set_format(FORMAT.iter().position(|f| *f == s.format).unwrap_or(0) as i32);
    cfg.set_jpeg_quality(s.jpeg_quality as i32);
    cfg.set_always_editor(s.always_editor);
    cfg.set_remember_area(s.remember_area);
    cfg.set_show_cursor(s.show_cursor);
    cfg.set_video_quality(QUALITY.iter().position(|q| *q == s.video_quality).unwrap_or(1) as i32);
    cfg.set_record_immediately(s.record_immediately);
    cfg.set_mute_warning(s.mute_warning);
    cfg.set_cam_size(if s.cam_px > 0 { -1 } else { CAM_SIZE.iter().position(|c| *c == s.cam_size).unwrap_or(1) as i32 });
    cfg.set_hl_cursor(s.highlight_cursor);
    cfg.set_hl_clicks(s.highlight_clicks);
    cfg.set_video_dir(s.video_dir.to_string_lossy().as_ref().into());
    cfg.set_video_name(s.video_name.as_str().into());
}

/// Простые поля (галочки, списки) из окна — в настройки.
fn read(cfg: &Cfg, s: &mut Settings) {
    s.silent = cfg.get_silent();
    s.silent_auto_fullscreen = cfg.get_silent_auto();
    s.autostart = cfg.get_autostart();
    s.check_updates = cfg.get_check_updates();
    s.gpu_render = cfg.get_gpu_render();
    s.tray_click = [TrayClick::ShowPanel, TrayClick::Region, TrayClick::Video][cfg.get_tray_click().clamp(0, 2) as usize];
    s.theme = [AppTheme::System, AppTheme::Light, AppTheme::Dark][cfg.get_theme().clamp(0, 2) as usize];
    s.mouse_both_screenshot = cfg.get_mouse_shot();
    s.mouse_both_video = cfg.get_mouse_video();
    s.also_save_file = cfg.get_also_save();
    s.format = FORMAT[cfg.get_format().clamp(0, 2) as usize];
    s.jpeg_quality = cfg.get_jpeg_quality().clamp(50, 100) as u8;
    s.always_editor = cfg.get_always_editor();
    s.remember_area = cfg.get_remember_area();
    s.show_cursor = cfg.get_show_cursor();
    s.video_quality = QUALITY[cfg.get_video_quality().clamp(0, 4) as usize];
    s.record_immediately = cfg.get_record_immediately();
    s.mute_warning = cfg.get_mute_warning();
    // -1 — размер выставлен мышью на самом окне камеры
    if let Some(c) = CAM_SIZE.get(cfg.get_cam_size() as usize) { (s.cam_size, s.cam_px) = (*c, 0); }
    s.highlight_cursor = cfg.get_hl_cursor();
    s.highlight_clicks = cfg.get_hl_clicks();
    DEVS.with(|d| if let Some(d) = d.borrow().as_ref() { pick_devices(s, (cfg.get_mic(), cfg.get_sys(), cfg.get_cam()), d); });
}

/// Действия в порядке полей окна (и `hotkey_list`).
const ORDER: [Action; 8] = [Action::Region, Action::Window, Action::Monitor, Action::Desktop, Action::Record, Action::Pause, Action::Draw, Action::Scroll];

/// Сочетания для окна; `errors` — по местам `hotkey_list`.
pub fn hotkey_model(h: &Hotkeys, errors: &[String; 8]) -> ModelRc<HotkeyInfo> {
    let rows: Vec<HotkeyInfo> = hotkey_list(h).iter().zip(hotkey_list(&Hotkeys::default())).zip(errors).map(|((k, default), e)| HotkeyInfo {
        keys: keycaps(k), text: k.replace('+', " + ").into(), error: e.into(), reset: if *k == default { "".into() } else { default.into() },
    }).collect();
    ModelRc::new(VecModel::from(rows))
}

/// Зарегистрировать хоткеи из текущих настроек и показать их; ошибки — под названиями.
fn apply_hotkeys(cfg: &Cfg) {
    let s = flow::settings();
    let res = crate::apply_hotkeys(&s);
    let errors = ORDER.map(|a| res.iter().find(|(x, _)| *x == a).and_then(|(_, r)| r.as_ref().err().cloned()).unwrap_or_default());
    cfg.set_hotkeys(hotkey_model(&s.hotkeys, &errors));
}

fn pick_folder(owner: isize, start: &std::path::Path) -> Option<PathBuf> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    // SAFETY: обычная последовательность COM-диалога выбора папки на UI-потоке
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // папки по умолчанию ещё нет до первого файла — без неё диалог открылся бы в «Документах»
        let _ = std::fs::create_dir_all(start);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&windows::core::HSTRING::from(start.as_os_str()), None) {
            let _ = d.SetFolder(&item);
        }
        d.Show(Some(HWND(owner as _))).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

/// Подключить окно настроек. Возвращает функцию «показать окно».
pub fn setup(w: &SettingsWindow) -> std::rc::Rc<dyn Fn()> {
    let cfg = w.global::<Cfg>();
    cfg.set_version(env!("CARGO_PKG_VERSION").into());
    cfg.set_preset_names(strings(PRESETS.iter().map(|(n, t)| format!("{n} — {}", preview(t, 0)))));
    cfg.set_preset_templates(strings(PRESETS.iter().map(|(_, t)| t.to_string())));
    // у видео нет окна, а в начале имени — «Видео»
    let video: Vec<_> = PRESETS.iter().filter(|(_, t)| !t.contains("{w}")).map(|(n, t)| (n, t.replace("Скриншот", "Видео"))).collect();
    cfg.set_video_preset_names(strings(video.iter().map(|(n, t)| format!("{n} — {}", preview_video(t)))));
    cfg.set_video_preset_templates(strings(video.into_iter().map(|(_, t)| t)));
    cfg.set_gpu_running(flow::settings().gpu_render);
    cfg.set_can_install(tray::can_install());
    fill(&cfg, &flow::settings());
    apply_hotkeys(&cfg);

    let ww = w.as_weak();
    cfg.on_changed(move || {
        let Some(w) = ww.upgrade() else { return };
        let cfg = w.global::<Cfg>();
        let before = flow::settings();
        flow::update(|s| read(&cfg, s));
        let now = flow::settings();
        if now.autostart != before.autostart {
            if let Err(e) = winsys::set_autostart(now.autostart) {
                rustshoter::log::line(&format!("автозапуск: {e}"));
                flow::update(|s| s.autostart = before.autostart);
                cfg.set_autostart(before.autostart);
                tray::toast("RustShoter", "Автозапуск не изменился: Windows не дала записать настройку. Обычно мешает антивирус: разрешите в нём RustShoter и попробуйте ещё раз");
            }
        }
        if now.silent != before.silent { tray::set_silent(now.silent); }
        // окно настроек — сразу; остальные окна берут тему при следующем показе
        if now.theme != before.theme { dress(w.global::<Theme>()); }
        if (now.mouse_both_screenshot, now.mouse_both_video) != (before.mouse_both_screenshot, before.mouse_both_video) { apply_hotkeys(&cfg); }
    });
    cfg.on_record_start(|_| hotkeys::unregister_all());
    let ww = w.as_weak();
    cfg.on_record_stop(move || { if let Some(w) = ww.upgrade() { apply_hotkeys(&w.global::<Cfg>()); } });
    let ww = w.as_weak();
    cfg.on_record_key(move |i, text, ctrl, alt, shift, win| {
        let Some(w) = ww.upgrade() else { return };
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};
        let mods = if ctrl { MOD_CONTROL } else { 0 } | if alt { MOD_ALT } else { 0 } | if shift { MOD_SHIFT } else { 0 } | if win { MOD_WIN } else { 0 };
        // цифру узнаём по самой клавише: с Shift вместо «1» приходит «!», а цифровой блок шлёт ту же «1»
        // SAFETY: чтение состояния клавиш этого потока
        let digit = (0x30..=0x39).find(|&vk| unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(vk as i32) } < 0);
        let vk = vk_of(&text).filter(|vk| !(0x30..=0x39).contains(vk)).or(digit);
        // одиночный модификатор — ждём настоящую клавишу
        let Some(c) = vk.and_then(|vk| hotkeys::from_key_event(mods, vk)) else { return };
        flow::update(|s| *hotkey_slot(&mut s.hotkeys, i as usize) = hotkeys::format(&c));
        let cfg = w.global::<Cfg>();
        cfg.set_recording(-1);
        apply_hotkeys(&cfg);
    });
    let ww = w.as_weak();
    cfg.on_clear_hotkey(move |i| {
        let Some(w) = ww.upgrade() else { return };
        flow::update(|s| hotkey_slot(&mut s.hotkeys, i as usize).clear());
        apply_hotkeys(&w.global::<Cfg>());
    });
    let ww = w.as_weak();
    cfg.on_reset_hotkey(move |i| {
        let Some(w) = ww.upgrade() else { return };
        flow::update(|s| *hotkey_slot(&mut s.hotkeys, i as usize) = hotkey_list(&Hotkeys::default())[i as usize].clone());
        apply_hotkeys(&w.global::<Cfg>());
    });
    let ww = w.as_weak();
    cfg.on_browse_folder(move || {
        let Some(w) = ww.upgrade() else { return };
        if let Some(p) = pick_folder(overlay::hwnd_of(w.window()), &flow::settings().shots_dir) {
            flow::update(|s| s.shots_dir = p.clone());
            w.global::<Cfg>().set_shots_dir(p.to_string_lossy().as_ref().into());
        }
    });
    let ww = w.as_weak();
    cfg.on_set_admin_start(move |on| {
        let ww = ww.clone();
        // UAC ждём не в потоке окна
        std::thread::spawn(move || {
            let elevated = winsys::is_elevated();
            let ok = if !install::is_installed() {
                true // переносной копии задача не нужна: выбор сработает, когда её установят
            } else if on {
                install::ask_admin("on")
            } else {
                // shortcut: выключение без прав не удаляет задачу (лишнее окно UAC) — она просто не используется
                !elevated || rustshoter::admintask::delete().is_ok()
            };
            let _ = slint::invoke_from_event_loop(move || {
                if !ok { tray::toast("RustShoter", "Не получилось: права администратора не выданы"); return; }
                flow::update(|s| s.admin_start = on);
                if let Some(w) = ww.upgrade() { w.global::<Cfg>().set_admin_start(on); }
                // включили без прав — сразу перезапуститься с ними: новая копия сама возьмёт права и снова откроет настройки
                if on && !elevated && install::is_installed() {
                    let e = restart(install::ABOUT_ARG);
                    tray::toast("RustShoter", &format!("Права администратора включатся со следующего запуска: {e}"));
                }
            });
        });
    });
    let ww = w.as_weak();
    cfg.on_disable_snipping(move || {
        let Some(w) = ww.upgrade() else { return };
        match winsys::disable_snipping_prtscr() {
            Ok(()) => { w.global::<Cfg>().set_prtscr_relogin(true); apply_hotkeys(&w.global::<Cfg>()); }
            Err(e) => {
                rustshoter::log::line(&format!("«Ножницы»: {e}"));
                tray::toast("RustShoter", "Windows не дала отключить «Ножницы». Это можно сделать самому: Параметры, Специальные возможности, Клавиатура, PRINT SCREEN");
            }
        }
    });
    cfg.on_install(|| tray::send(tray::TrayCmd::Install));
    cfg.on_restart(|| { let e = restart(install::ABOUT_ARG); tray::toast("RustShoter", &format!("Не перезапустилось: {e}")); });
    cfg.on_report(|| {
        crate::actions::open_folder(&rustshoter::log::dir());
        crate::actions::open(&format!("{}/issues/new/choose", rustshoter::update::PAGE));
    });
    cfg.on_insert(|t, at, ins| { let (text, caret) = insert_at(&t, at as usize, &ins); Typed { text: text.into(), caret: caret as i32 } });
    let ww = w.as_weak();
    cfg.on_set_name(move |t| {
        flow::update(|s| s.shot_name = t.to_string());
        if let Some(w) = ww.upgrade() { w.global::<Cfg>().set_shot_name(t); }
    });
    cfg.on_preview_name(|t, format| preview(&t, format).into());
    cfg.on_preview_video(|t| preview_video(&t).into());
    let ww = w.as_weak();
    cfg.on_set_video_name(move |t| {
        flow::update(|s| s.video_name = t.to_string());
        if let Some(w) = ww.upgrade() { w.global::<Cfg>().set_video_name(t); }
    });
    let ww = w.as_weak();
    cfg.on_browse_video_folder(move || {
        let Some(w) = ww.upgrade() else { return };
        if let Some(p) = pick_folder(overlay::hwnd_of(w.window()), &flow::settings().video_dir) {
            flow::update(|s| s.video_dir = p.clone());
            w.global::<Cfg>().set_video_dir(p.to_string_lossy().as_ref().into());
        }
    });
    cfg.on_open_folder(|video| {
        let s = flow::settings();
        crate::actions::open_folder(if video { &s.video_dir } else { &s.shots_dir });
    });
    let ww = w.as_weak();
    cfg.on_refresh_devices(move || { if let Some(w) = ww.upgrade() { refresh_devices(&w.global::<Cfg>(), &flow::settings()); } });
    cfg.on_find_updates(|| crate::update_ui::check(true));
    cfg.on_install_update(crate::update_ui::install_pending);
    cfg.on_open_release(crate::update_ui::open_release_page);
    let ww = w.as_weak();
    w.on_minimize_clicked(move || if let Some(w) = ww.upgrade() { w.window().set_minimized(true); });
    let ww = w.as_weak();
    w.on_close_clicked(move || if let Some(w) = ww.upgrade() { w.global::<Cfg>().set_first_run(false); let _ = w.hide(); });
    cfg.on_open_url(|u| crate::actions::open(&u));
    SETTINGS.with(|s| *s.borrow_mut() = Some(w.as_weak()));
    cfg.on_bad_chars(|t| filename::invalid_chars(&t).into_iter().map(|c| format!("{c} ")).collect::<String>().trim_end().into());

    let ww = w.as_weak();
    let show: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
        let Some(w) = ww.upgrade() else { return };
        dress(w.global::<Theme>());
        let cfg = w.global::<Cfg>();
        fill(&cfg, &flow::settings());
        if w.get_page() == CAM_PAGE { refresh_devices(&cfg, &flow::settings()); }
        cfg.set_prtscr_taken(winsys::snipping_prtscr_enabled() || cfg.get_prtscr_relogin());
        // «Новее версии нет» — ответ на прошлую проверку, а не на сегодня
        if cfg.get_update_kind() == Update::Idle as i32 { cfg.set_update_text("".into()); }
        frame::show(&w, SIZE);
    });
    SHOW.with(|s| *s.borrow_mut() = Some(show.clone()));
    show
}

/// Запустить себя заново с ключом и выйти; возврат — только если не вышло.
fn restart(arg: &str) -> String {
    tray::hand_over(|| std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| install::launch(&exe, arg)))
}

thread_local! {
    static SETTINGS: std::cell::RefCell<Option<slint::Weak<SettingsWindow>>> = const { std::cell::RefCell::new(None) };
    static SHOW: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Настройку поменяли не в окне («Тихий режим» в трее) — открытое окно показывает новое, а не затирает его старым.
pub fn refresh() {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) { fill(&w.global::<Cfg>(), &flow::settings()); }
}

/// Открыть настройки на «Программе».
pub fn show_about() {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) { w.set_page(PROGRAM_PAGE); }
    if let Some(f) = SHOW.with(|s| s.borrow().clone()) { f(); }
}

/// Низ меню в окне настроек (номера — как `update-kind` в settings.slint).
#[derive(Clone, Copy)]
pub enum Update { Idle = 0, Checking = 1, Offer = 2, Loading = 3, Failed = 4 }

/// Показать состояние обновления; `progress` — доля скачанного.
pub fn set_update(kind: Update, text: &str, progress: f32) {
    let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) else { return };
    let cfg = w.global::<Cfg>();
    cfg.set_update_kind(kind as i32);
    cfg.set_update_text(text.into());
    cfg.set_update_progress(progress);
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Окно со всем, что в нём бывает: предупреждения, ошибки сочетаний, все зависимые строки.
    pub fn full_window() -> SettingsWindow {
        crate::test_ui::init();
        let w = SettingsWindow::new().unwrap();
        w.window().set_size(slint::PhysicalSize::new(940, 620));
        w.global::<Theme>().set_motion(false); // иначе кадр застаёт начало анимации
        w.global::<Theme>().set_win10(winsys::is_win10());
        let cfg = w.global::<Cfg>();
        let mut keys = Hotkeys::default();
        keys.window = "Ctrl+Alt+W".into();
        cfg.set_hotkeys(hotkey_model(&keys, &Default::default()));
        cfg.set_version(env!("CARGO_PKG_VERSION").into());
        cfg.set_cam(1);
        cfg.set_cam_options(strings(["Не подключена".to_string(), "HD Webcam".to_string()]));
        cfg.set_cam_size(1);
        for set in [Cfg::set_mic_options, Cfg::set_sys_options] { set(&cfg, strings(["Выключено", "По умолчанию"].map(str::to_string))); }
        cfg.set_mic(1);
        cfg.set_hl_cursor(true);
        cfg.set_admin_member(true);
        cfg.set_admin_start(true);
        cfg.set_also_save(true);
        cfg.set_always_editor(true);
        cfg.set_show_cursor(true);
        cfg.set_check_updates(true);
        cfg.set_video_quality(2);
        cfg.on_preview_name(|_, _| "2026-12-21 10-42-05.png".into());
        cfg.on_preview_video(|_| "2026-12-21 10-42-05.mp4".into());
        cfg.set_preset_names(strings(PRESETS.iter().map(|(n, t)| format!("{n} — {}", preview(t, 0)))));
        cfg.set_shots_dir(r"C:\Users\User\Pictures\RustShoter".into());
        cfg.set_video_dir(r"C:\Users\User\Videos\RustShoter".into());
        w.show().unwrap();
        w
    }

    #[test]
    fn unplugged_device_stays_chosen() {
        let ids = [vec!["m1".to_string()], vec![], vec!["c1".to_string()]];
        let mut s = Settings { mic: Some("m-usb".into()), system_audio: None, camera: Some("c-usb".into()), ..Settings::default() };
        let shown = |s: &Settings| (device_index(&s.mic, &ids[0]), device_index(&s.system_audio, &ids[1]), cam_index(&s.camera, &ids[2]));
        assert_eq!(shown(&s), (1, 0, 0), "вместо отключённых видна замена");
        let v = shown(&s);
        pick_devices(&mut s, v, &ids);
        assert_eq!((s.mic.as_deref(), s.camera.as_deref()), (Some("m-usb"), Some("c-usb")), "в списках ничего не меняли");
        pick_devices(&mut s, (2, 1, 1), &ids);
        assert_eq!((s.mic.as_deref(), s.system_audio.as_deref(), s.camera.as_deref()), (Some("m1"), Some(""), Some("c1")));
        pick_devices(&mut s, (0, 0, 0), &ids);
        assert_eq!((s.mic, s.system_audio, s.camera), (None, None, None));
    }

    #[test]
    fn every_page_fits() {
        let w = full_window();
        let cfg = w.global::<Cfg>();
        cfg.set_format(1);
        cfg.set_prtscr_taken(true);
        cfg.set_gpu_render(true); // «Перезапустить» в строке
        cfg.set_hotkeys(hotkey_model(&Hotkeys::default(), &std::array::from_fn(|_| "Сочетание занято другой программой, выберите другое".to_string())));
        cfg.set_update_kind(Update::Failed as i32);
        cfg.set_update_text("Не обновилось: соединение разорвано на середине, файл скачан не полностью. Попробуйте ещё раз".into());
        for page in 0..5 {
            w.set_page(page);
            crate::test_ui::render(940, 620);
            assert!(w.get_fits(), "раздел {page} не помещается");
        }
        cfg.set_can_install(true);
        crate::test_ui::render(940, 620);
        assert!(w.get_fits(), "«Программа» с плашкой «Установить»");
        // предложение обновиться выше ошибки: ссылка, кнопка и пояснение
        cfg.set_update_kind(Update::Offer as i32);
        cfg.set_update_text("Вышла версия 0.10.10".into());
        crate::test_ui::render(940, 620);
        assert!(w.get_fits());
        // сама мерка работает: лишнее она замечает
        cfg.set_update_text("слово ".repeat(400).into());
        crate::test_ui::render(940, 620);
        assert!(!w.get_fits());
    }

    #[test]
    fn own_update_check_is_silent() {
        use rustshoter::update::Release;
        let w = full_window();
        SETTINGS.with(|s| *s.borrow_mut() = Some(w.as_weak()));
        let state = || { let c = w.global::<Cfg>(); (c.get_update_kind(), c.get_update_text().to_string()) };
        let release = |v: &str| Release { version: v.into(), exe_url: Some("https://example.com/RustShoter.exe".into()) };
        // сама проверила: нет сети, нет выпуска, версия та же — в окне ничего
        for r in [Err("нет сети".to_string()), Ok(None), Ok(Some(release(env!("CARGO_PKG_VERSION"))))] {
            crate::update_ui::done(r, false);
            assert_eq!(state(), (0, String::new()));
        }
        crate::update_ui::done(Ok(Some(release("99.0.0"))), false);
        assert_eq!(state(), (Update::Offer as i32, "Вышла версия 99.0.0".into()));
        // следующая проверка без сети найденное не прячет
        crate::update_ui::done(Err("нет сети".into()), false);
        assert_eq!(state().0, Update::Offer as i32);
        // по кнопке отвечаем всегда
        crate::update_ui::done(Ok(None), true);
        assert_eq!(state(), (0, "Новее версии нет".into()));
    }

    #[test]
    fn leaving_page_returns_hotkeys() {
        let w = full_window();
        let cfg = w.global::<Cfg>();
        let stops = std::rc::Rc::new(std::cell::Cell::new(0));
        let n = stops.clone();
        cfg.on_record_stop(move || n.set(n.get() + 1));
        let turn = |page| { w.set_page(page); crate::test_ui::render(940, 620); slint::platform::update_timers_and_animations(); };
        turn(0);
        cfg.set_recording(0);
        turn(1);
        assert_eq!((stops.get(), cfg.get_recording()), (1, -1), "иначе PrtScr и остальные клавиши молчали бы до перезапуска");
        turn(2);
        assert_eq!(stops.get(), 1);
    }

    #[test]
    fn toggle_follows_settings_after_click() {
        use slint::platform::{PointerEventButton, WindowEvent};
        let w = full_window();
        let cfg = w.global::<Cfg>();
        w.set_page(0);
        let shot = |on: bool| { cfg.set_show_cursor(on); crate::test_ui::render(940, 620) };
        let (off, on) = (shot(false), shot(true));
        assert!(off != on);
        // последняя строка раздела — «Показывать курсор на снимке»: ищем переключатель по отличию картинок
        let i = (0..off.len()).find(|&i| off[i] != on[i]).unwrap();
        let position = slint::LogicalPosition::new((i % 940) as f32 + 4.0, (i / 940) as f32 + 8.0);
        shot(false);
        w.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        w.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        assert!(cfg.get_show_cursor(), "щелчок включил");
        // щелчок по названию строки — то же самое
        let position = slint::LogicalPosition::new(300.0, position.y);
        w.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        w.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        assert!(!cfg.get_show_cursor(), "вся строка нажимается");
        w.window().dispatch_event(WindowEvent::PointerExited);
        assert!(shot(false) == off, "настройку выключили не здесь — переключатель это показал");
    }

    /// Нажатие видно на всём, что нажимается, и сразу: подсветки под мышью мало.
    #[test]
    fn press_is_visible() {
        use slint::platform::{PointerEventButton, WindowEvent};
        let w = full_window();
        for (page, what, x, y) in [
            (1, "раздел слева", 100.0, 65.0), (0, "свернуть", 870.0, 17.0), (0, "проверить обновления", 130.0, 592.0),
            (0, "строка с переключателем", 400.0, 410.0), (0, "клавиши", 900.0, 110.0), (4, "список", 850.0, 314.0),
        ] {
            w.set_page(page);
            let position = slint::LogicalPosition::new(x, y);
            let shot = |e| { w.window().dispatch_event(e); crate::test_ui::render(940, 620) };
            let away = shot(WindowEvent::PointerExited);
            let over = shot(WindowEvent::PointerMoved { position });
            let down = shot(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            assert!(over != down && away != down, "нажатие не видно: {what}");
            // отпустить в стороне — ничего не сработало
            shot(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(500.0, 615.0) });
            shot(WindowEvent::PointerReleased { position: slint::LogicalPosition::new(500.0, 615.0), button: PointerEventButton::Left });
        }
    }

    /// Ползунок взяли за край кружка — значение не прыгает, а дальше едет вместе с мышью.
    #[test]
    fn slider_keeps_grip() {
        use slint::platform::{PointerEventButton, WindowEvent};
        let w = full_window();
        let cfg = w.global::<Cfg>();
        cfg.set_format(1);
        cfg.set_jpeg_quality(90);
        w.set_page(1);
        // середина кружка: ползунок 668–868, 90 из 50–100
        const X: usize = 823;
        let px = crate::test_ui::render(940, 620);
        let y = (60..600).find(|y| { let p = px[y * 940 + X]; p[2] > 150 && p[0] < 100 }).expect("кружка нет") as f32 + 8.0;
        let at = |dx: f32| slint::LogicalPosition::new(X as f32 + dx, y);
        w.window().dispatch_event(WindowEvent::PointerMoved { position: at(6.0) });
        w.window().dispatch_event(WindowEvent::PointerPressed { position: at(6.0), button: PointerEventButton::Left });
        assert_eq!(cfg.get_jpeg_quality(), 90, "взяли за край — значение прыгнуло");
        w.window().dispatch_event(WindowEvent::PointerMoved { position: at(6.0 - 36.8) });
        assert_eq!(cfg.get_jpeg_quality(), 80);
        w.window().dispatch_event(WindowEvent::PointerReleased { position: at(6.0 - 36.8), button: PointerEventButton::Left });
    }

    /// Наборы значков для двух тем — одни и те же рисунки: правка одного не должна забыть другой.
    #[test]
    fn icon_sets_match() {
        let names = |set: &str| {
            let mut n: Vec<_> = std::fs::read_dir(format!("ui/icons/{set}")).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            n.sort();
            n
        };
        assert_eq!(names("dark"), names("light"));
        for f in names("dark") {
            let read = |set: &str| std::fs::read_to_string(format!("ui/icons/{set}/{f}")).unwrap();
            let dark = read("dark").replace("#ffffff", "#1b1b1b").replace("#4cc2ff", "#005fb8").replace("#ff9089", "#c0362c");
            assert_eq!(dark, read("light"), "{f}");
        }
    }

    fn tap(w: &SettingsWindow, k: impl Into<SharedString>) {
        use slint::platform::WindowEvent;
        let text = k.into();
        for e in [WindowEvent::KeyPressed { text: text.clone() }, WindowEvent::KeyReleased { text }] { w.window().dispatch_event(e); }
    }

    fn click(w: &SettingsWindow, x: f32, y: f32) {
        use slint::platform::{PointerEventButton, WindowEvent};
        let position = slint::LogicalPosition::new(x, y);
        for e in [WindowEvent::PointerPressed { position, button: PointerEventButton::Left }, WindowEvent::PointerReleased { position, button: PointerEventButton::Left }] { w.window().dispatch_event(e); }
    }

    /// «Изменить» у имени файла на «Сохранении».
    const NAME_BUTTON: (f32, f32) = (863.0, 198.0);

    #[test]
    fn insert_goes_to_caret() {
        assert_eq!(insert_at("Снимок {n}", "Снимок ".len(), "{w}"), ("Снимок {w}{n}".into(), "Снимок {w}".len()));
        assert_eq!(insert_at("Снимок", 100, "{n}"), ("Снимок {n}".into(), "Снимок {n}".len()), "курсор дальше конца");
        assert_eq!(insert_at("", 0, "{n}"), ("{n}".into(), 3));
    }

    #[test]
    fn name_dialog_works_from_keyboard() {
        use slint::platform::{Key, WindowEvent};
        let w = full_window();
        let cfg = w.global::<Cfg>();
        cfg.set_shot_name("abc".into());
        cfg.set_preset_names(strings(["первый", "второй", "третий"].map(str::to_string)));
        cfg.set_preset_templates(strings(["t1", "t2", "t3"].map(str::to_string)));
        let saved = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let s = saved.clone();
        cfg.on_set_name(move |t| s.borrow_mut().push(t.to_string()));
        w.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        w.set_page(1);
        let open = || { crate::test_ui::render(940, 620); click(&w, NAME_BUTTON.0, NAME_BUTTON.1); crate::test_ui::render(940, 620); };
        open();
        // курсор в конце, Enter сохраняет
        tap(&w, "d");
        tap(&w, Key::Return);
        assert_eq!(*saved.borrow(), ["abcd"]);
        // список вариантов: Shift+Tab из поля, пробел, стрелка, Enter
        open();
        tap(&w, Key::Backtab);
        tap(&w, Key::Space);
        crate::test_ui::render(940, 620);
        tap(&w, Key::DownArrow);
        tap(&w, Key::Return);
        crate::test_ui::render(940, 620);
        // Tab обходит диалог по кругу и под затемнение не уходит: переключатели разделов и строк молчат
        let (page, save) = (w.get_page(), cfg.get_also_save());
        let ring: Vec<_> = (0..12).map(|_| { tap(&w, Key::Tab); crate::test_ui::render(940, 620) }).collect();
        // поле, четыре вставки, «Отмена», «Сохранить», список — и снова поле (первый и девятый шаг, курсор в поле не мигает в счёт)
        assert!(ring[1] == ring[9] && ring[2] == ring[10] && ring[1] != ring[2], "круг из восьми остановок");
        assert_eq!((w.get_page(), cfg.get_also_save()), (page, save));
        // 12 шагов = круг и ещё четыре: поле, «Дата», «Время», «Номер»; назад в поле
        for _ in 0..3 { tap(&w, Key::Backtab); }
        tap(&w, Key::Return);
        assert_eq!(*saved.borrow(), ["abcd", "t2"]);
    }

    #[test]
    fn hotkey_is_cleared_and_reset_from_keyboard() {
        use slint::platform::{Key, WindowEvent};
        let w = full_window();
        let cfg = w.global::<Cfg>();
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (a, b) = (log.clone(), log.clone());
        cfg.on_clear_hotkey(move |i| a.borrow_mut().push(("убрать", i)));
        cfg.on_reset_hotkey(move |i| b.borrow_mut().push(("вернуть", i)));
        cfg.on_record_start(|_| {});
        w.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        w.set_page(0);
        crate::test_ui::render(940, 620);
        // сочетание «Окно» изменено: у него есть обе кнопки. Щелчок начинает запись, Esc её отменяет, клавиатура остаётся у поля
        click(&w, 880.0, 154.0);
        assert_eq!(cfg.get_recording(), 1);
        tap(&w, Key::Escape);
        tap(&w, Key::Delete);
        tap(&w, Key::Backtab);
        tap(&w, Key::Return);
        tap(&w, Key::Backtab);
        tap(&w, Key::Backtab);
        tap(&w, Key::Return);
        assert_eq!(*log.borrow(), [("убрать", 1), ("убрать", 1), ("вернуть", 1)]);
    }

    #[test]
    fn logo_clicks_show_easter_egg() {
        use slint::platform::{PointerEventButton, WindowEvent};
        let w = full_window();
        let before = crate::test_ui::render(940, 620);
        let position = slint::LogicalPosition::new(22.0, 17.0);
        for _ in 0..7 {
            w.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            w.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        }
        assert!(crate::test_ui::render(940, 620) != before);
    }

    /// Снимки окон для глаза: `cargo test --bin rustshoter -- --ignored settings_shots`, PNG в %TEMP%\rustshoter-shots.
    #[test]
    #[ignore]
    fn settings_shots() {
        use slint::platform::{PointerEventButton, WindowEvent};
        let dir = std::env::temp_dir().join("rustshoter-shots");
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str, w: u32, h: u32| image::RgbaImage::from_raw(w, h, crate::test_ui::render(w, h).concat()).unwrap().save(dir.join(name)).unwrap();
        let w = full_window();
        for (dark, th) in [(true, "dark"), (false, "light")] {
            w.global::<Theme>().set_dark(dark);
            for page in 0..5 { w.set_page(page); save(&format!("p{page}-{th}.png"), 940, 620); }
        }
        w.set_page(1);
        crate::test_ui::render(940, 620);
        let press = |x, y| {
            let position = slint::LogicalPosition::new(x, y);
            for e in [WindowEvent::PointerPressed { position, button: PointerEventButton::Left }, WindowEvent::PointerReleased { position, button: PointerEventButton::Left }] { w.window().dispatch_event(e); }
        };
        press(NAME_BUTTON.0, NAME_BUTTON.1);
        save("p1-name.png", 940, 620);
        // открытый список вариантов, потом Esc — список, ещё Esc — диалог
        for k in [slint::platform::Key::Backtab, slint::platform::Key::Space] { tap(&w, k); }
        save("p1-list.png", 940, 620);
        for _ in 0..2 { tap(&w, slint::platform::Key::Escape); }
        w.set_page(4);
        w.global::<Cfg>().set_can_install(true);
        w.global::<Cfg>().set_gpu_render(true);
        save("p4-portable.png", 940, 620);
        w.set_page(0);
        w.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(790.0, 154.0) });
        save("p0-tip.png", 940, 620);
        w.global::<Cfg>().set_first_run(true);
        save("p0-first.png", 940, 620);
        w.global::<Cfg>().set_prtscr_taken(true);
        w.global::<Cfg>().set_prtscr_relogin(true);
        save("p0-ours.png", 940, 620);
        w.global::<Cfg>().set_prtscr_relogin(false);
        w.global::<Cfg>().set_prtscr_taken(true);
        w.global::<Cfg>().set_update_kind(Update::Offer as i32);
        w.global::<Cfg>().set_update_text("Вышла версия 0.7.1".into());
        save("p0-offer.png", 940, 620);
        let h = crate::HistoryWindow::new().unwrap();
        h.window().set_size(slint::PhysicalSize::new(940, 620));
        h.global::<Theme>().set_win10(winsys::is_win10());
        h.show().unwrap();
        h.set_hotkey("PrtScr".into());
        save("hist-empty.png", 940, 620);
        h.set_times(strings(["21.12, 10:42", "21.12, 10:40"].map(str::to_string)));
        h.set_shots(ModelRc::new(VecModel::from(vec![slint::Image::from_rgba8(slint::SharedPixelBuffer::new(160, 90)); 2])));
        h.set_copied(0);
        save("hist.png", 940, 620);
        let pin = crate::Pin::new().unwrap();
        pin.window().set_size(slint::PhysicalSize::new(320, 180));
        let mut b = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(320, 180);
        b.make_mut_slice().fill(slint::Rgba8Pixel::new(205, 215, 225, 255));
        pin.set_img(slint::Image::from_rgba8(b));
        pin.show().unwrap();
        crate::test_ui::render(320, 180);
        pin.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(100.0, 100.0) });
        save("pin.png", 320, 180);
        let o = crate::Overlay::new().unwrap();
        o.window().set_size(slint::PhysicalSize::new(1100, 640));
        o.global::<Theme>().set_dark(true);
        o.global::<Theme>().set_win10(winsys::is_win10());
        let mut b = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(1100, 640);
        b.make_mut_slice().fill(slint::Rgba8Pixel::new(205, 215, 225, 255));
        o.set_shot(slint::Image::from_rgba8(b));
        o.set_sel(crate::PxRect { x: 200, y: 120, w: 640, h: 380 });
        o.set_has_sel(true);
        o.set_done(true);
        o.set_editing(true);
        o.set_tool(2);
        o.set_home(crate::PxRect { x: 0, y: 0, w: 1100, h: 640 });
        o.show().unwrap();
        save("editor.png", 1100, 640);
        o.set_status("Не сохранилось: в папку C:\\Снимки нельзя писать. Выберите другую в настройках".into());
        save("ov-status.png", 1100, 640);
        // рамка во весь кадр: подсказка над панелью
        o.set_status("".into());
        o.set_sel(crate::PxRect { x: 0, y: 0, w: 1100, h: 640 });
        crate::test_ui::render(1100, 640);
        o.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(640.0, 612.0) });
        save("ov-tip.png", 1100, 640);
        o.set_editing(false);
        o.set_done(false);
        o.set_sel(crate::PxRect { x: 200, y: 120, w: 640, h: 380 });
        save("ov-size.png", 1100, 640);
        o.set_has_sel(false);
        o.set_sel(Default::default());
        o.set_hint("Видео: выделите область. Микрофон включён".into());
        save("ov-hint.png", 1100, 640);
        let position = slint::LogicalPosition::new(300.0, 300.0);
        o.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Right });
        o.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(340.0, 350.0) });
        save("ov-menu.png", 1100, 640);
        for (dark, th) in [(true, "dark"), (false, "light")] {
            for full in [false, true] {
                let p = crate::TrayPanel::new().unwrap();
                p.global::<Theme>().set_dark(dark);
                p.global::<Theme>().set_win10(winsys::is_win10());
                tray::set_can_install(true);
                let h = crate::tray_panel::fill(&p, full).1 as u32;
                p.set_current(1);
                p.window().set_size(slint::PhysicalSize::new(344, h));
                p.show().unwrap();
                save(&format!("tray-{}-{th}.png", if full { "right" } else { "left" }), 344, h);
            }
            let r = crate::RecordPanel::new().unwrap();
            r.global::<Theme>().set_dark(dark);
            r.global::<Theme>().set_win10(winsys::is_win10());
            r.global::<Theme>().set_motion(false); // иначе кадр застаёт середину анимации
            r.set_has_mic(true);
            r.set_has_sys(true);
            r.set_mic_level(0.6);
            r.set_sys_level(0.3);
            r.set_draw_ink(slint::Color::from_rgb_u8(0xe5, 0x48, 0x3b));
            r.show().unwrap();
            let save = |name: &str| {
                let (w, h) = (r.get_need_w() as u32, r.get_need_h() as u32);
                r.window().set_size(slint::PhysicalSize::new(w, h));
                save(&format!("{name}-{th}.png"), w, h);
            };
            save("rec-ready");
            r.set_has_sys(false);
            r.set_message("Микрофон не записывается: устройство не открылось. Выберите другое по стрелке справа от микрофона".into());
            save("rec-mic");
            r.set_message("".into());
            r.set_has_mic(false);
            save("rec-silent");
            r.set_has_mic(true);
            r.set_started(true);
            r.set_sure(true);
            save("rec-sure");
            r.set_sure(false);
            r.set_has_sys(true);
            r.set_started(true);
            r.set_drawing(true);
            save("rec-draw");
            r.set_drawing(false);
            r.set_time("1:02:05".into());
            save("rec-started");
            let row = |text: &str, head, on| crate::SourceRow { text: text.into(), head, on };
            r.set_sources(slint::ModelRc::new(slint::VecModel::from(vec![
                row("Микрофон", true, false), row("Выключено", false, false), row("По умолчанию", false, true), row("Гарнитура (USB Audio Device) с очень длинным именем", false, false),
                row("Звук компьютера", true, false), row("Выключено", false, true), row("По умолчанию", false, false), row("Динамики (Realtek Audio)", false, false),
            ])));
            save("rec-src");
            r.set_sources(Default::default());
            r.set_started(false);
            r.set_draw_only(true);
            save("draw-only");
        }
    }

    #[test]
    fn keys_to_vk() {
        assert_eq!(vk_of("d"), Some(0x44));
        assert_eq!(vk_of("в"), Some(0x44), "русская раскладка: «в» на месте D");
        assert_eq!(vk_of("7"), Some(0x37));
        assert_eq!(vk_of("\u{F731}"), Some(0x2C), "PrtScr");
        assert_eq!(vk_of("\u{F704}"), Some(0x70), "F1");
        assert_eq!(vk_of("\u{10}"), None, "одиночный Shift — не клавиша");
    }

    #[test]
    fn device_choice_roundtrip() {
        let ids = vec!["mic-a".to_string(), "mic-b".to_string()];
        // строки списка: «Выключено», «По умолчанию», затем устройства
        assert_eq!(device_index(&None, &ids), 0);
        assert_eq!(device_index(&Some(String::new()), &ids), 1);
        assert_eq!(device_index(&Some("mic-b".into()), &ids), 3);
        assert_eq!(device_index(&Some("пропал".into()), &ids), 1, "пропавшее устройство — «По умолчанию»");
        for i in 0..4 { assert_eq!(device_index(&device_choice(i, &ids), &ids), i); }
        assert_eq!(device_choice(1, &ids), Some(String::new()));
        assert_eq!(device_choice(2, &ids), Some("mic-a".into()));
    }

    #[test]
    fn keycaps_and_reset() {
        let mut h = Hotkeys::default();
        h.window = "Ctrl+Alt+W".into();
        let m = hotkey_model(&h, &Default::default());
        let get = |i| slint::Model::row_data(&m, i).unwrap();
        assert_eq!(slint::Model::iter(&get(1).keys).collect::<Vec<_>>(), ["Ctrl", "Alt", "W"]);
        assert_eq!(get(1).reset, hotkey_list(&Hotkeys::default())[1], "изменённое сочетание можно вернуть");
        assert_eq!(get(0).reset, "", "по умолчанию — возвращать нечего");
        assert_eq!(slint::Model::row_count(&keycaps("")), 0);
    }

    #[test]
    fn hotkey_slots_follow_ui_order() {
        let mut h = Hotkeys::default();
        *hotkey_slot(&mut h, 3) = "X".into();
        assert_eq!(hotkey_list(&h)[3], "X");
        assert_eq!(h.desktop, "X");
    }
}
