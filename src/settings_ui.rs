//! Окно настроек и панель у трея: значения туда-обратно, запись сочетаний, папка, тема по системе.
use crate::{flow, overlay, tray, Cfg, PickPanel, SettingsWindow, Theme};
use rustshoter::filename::{self, NameCtx, PRESETS};
use rustshoter::hotkeys::{self, Action};
use rustshoter::settings::{AppTheme, CamSize, Hotkeys, ImageFormat, Settings, TrayClick, VideoQuality};
use rustshoter::winsys;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::PathBuf;

/// Тёмные ли окна программы: выбор в «Общих», по умолчанию — как в Windows.
pub fn ui_dark() -> bool {
    match flow::settings().theme { AppTheme::Light => false, AppTheme::Dark => true, AppTheme::System => system_dark() }
}

pub fn ui_palette() -> i32 { flow::settings().palette.index() }

/// Windows animation preference. No registry writes or persistent setting changes.
pub fn ui_motion() -> bool {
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

/// Тёмный заголовок окна и подложка Mica (Windows 11; на 10 атрибутов нет — ничего не меняется).
pub fn window_chrome(w: &slint::Window, dark: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let h = overlay::hwnd_of(w);
    if h == 0 { return false; }
    let (dark, mica) = (dark as i32, 2i32);
    // SAFETY: hwnd живой; DWMWA_USE_IMMERSIVE_DARK_MODE = 20, DWMWA_SYSTEMBACKDROP_TYPE = 38 (2 — Mica), значения по 4 байта
    unsafe {
        DwmSetWindowAttribute(h as _, 20, (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(h as _, 38, (&mica as *const i32).cast(), 4) == 0
    }
}

/// «Ctrl+Shift+D» → «Ctrl + Shift + D»: так сочетание читается в поле настроек.
fn spaced(k: &str) -> String { k.replace('+', " + ") }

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

fn preview(template: &str) -> String {
    let ctx = NameCtx { now: chrono::Local::now().naive_local(), counter: 1, window_title: "Блокнот" };
    format!("{}.{}", filename::render(template, &ctx), rustshoter::output::ext(flow::settings().format))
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

const QUALITY: [VideoQuality; 5] = [VideoQuality::Hd720, VideoQuality::FullHd30, VideoQuality::FullHd60, VideoQuality::Qhd60, VideoQuality::Uhd60];
const CAM_SIZE: [CamSize; 3] = [CamSize::S, CamSize::M, CamSize::L];

/// Размер камеры поменяли мышью: в открытом окне настроек ни S, ни M, ни L больше не выбраны.
pub fn cam_resized() {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) { w.global::<Cfg>().set_cam_size(-1); }
}

thread_local! {
    /// id устройств в порядке списков окна: микрофоны, выходы звука, камеры
    /// None — вкладку «Видео» ещё не открывали: списков нет, и `read` не трогает выбор устройств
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
    // у камеры нет «По умолчанию»: 0 — не подключена; пропавшая камера — тоже 0
    cfg.set_cam(s.camera.as_ref().and_then(|c| ids[2].iter().position(|x| x == c)).map_or(0, |i| i as i32 + 1));
    DEVS.with(|d| *d.borrow_mut() = Some(ids));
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
    cfg.set_palette(s.palette.index());
    cfg.set_theme(s.theme as i32);
    cfg.set_hotkeys(strings(hotkey_list(&s.hotkeys).map(|k| spaced(&k))));
    cfg.set_default_hotkeys(strings(hotkey_list(&Hotkeys::default()).map(|k| spaced(&k))));
    cfg.set_mouse_shot(s.mouse_both_screenshot);
    cfg.set_mouse_video(s.mouse_both_video);
    cfg.set_also_save(s.also_save_file);
    cfg.set_shots_dir(s.shots_dir.to_string_lossy().as_ref().into());
    cfg.set_shot_name(s.shot_name.as_str().into());
    cfg.set_format(match s.format { ImageFormat::Png => 0, ImageFormat::Jpeg => 1, ImageFormat::Webp => 2 });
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
    s.palette = rustshoter::settings::Palette::from_index(cfg.get_palette());
    s.theme = [AppTheme::System, AppTheme::Light, AppTheme::Dark][cfg.get_theme().clamp(0, 2) as usize];
    s.mouse_both_screenshot = cfg.get_mouse_shot();
    s.mouse_both_video = cfg.get_mouse_video();
    s.also_save_file = cfg.get_also_save();
    s.format = [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp][cfg.get_format().clamp(0, 2) as usize];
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
    DEVS.with(|d| {
        let Some(d) = d.borrow().clone() else { return };
        s.mic = device_choice(cfg.get_mic(), &d[0]);
        s.system_audio = device_choice(cfg.get_sys(), &d[1]);
        s.camera = (cfg.get_cam() as usize).checked_sub(1).and_then(|i| d[2].get(i)).cloned();
    });
}

/// Действия в порядке полей окна (и `hotkey_list`).
const ORDER: [Action; 8] = [Action::Region, Action::Window, Action::Monitor, Action::Desktop, Action::Record, Action::Pause, Action::Draw, Action::Scroll];

/// Зарегистрировать хоткеи из текущих настроек; ошибки — под полями.
fn apply_hotkeys(cfg: &Cfg) {
    let s = flow::settings();
    let res = crate::apply_hotkeys(&s);
    cfg.set_hotkey_errors(strings(ORDER.iter().map(|a| {
        res.iter().find(|(x, _)| x == a).and_then(|(_, r)| r.as_ref().err().cloned()).unwrap_or_default()
    })));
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
    cfg.set_preset_names(strings(PRESETS.iter().map(|(n, t)| format!("{n} — {}", preview(t)))));
    cfg.set_preset_templates(strings(PRESETS.iter().map(|(_, t)| t.to_string())));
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
            if let Err(e) = winsys::set_autostart(now.autostart) { tray::toast("RustShoter", &format!("Автозапуск: {e}")); }
        }
        if now.silent != before.silent { tray::set_silent(now.silent); }
        if now.theme != before.theme || now.palette != before.palette {
            // окно настроек — сразу; остальные окна берут тему при следующем показе
            let dark = ui_dark();
            w.global::<Theme>().set_dark(dark);
            w.global::<Theme>().set_motion(crate::settings_ui::ui_motion());
            w.global::<Theme>().set_palette(crate::settings_ui::ui_palette());
            w.set_mica(window_chrome(w.window(), dark));
        }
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
        // одиночный модификатор — ждём настоящую клавишу
        let Some(c) = vk_of(&text).and_then(|vk| hotkeys::from_key_event(mods, vk)) else { return };
        flow::update(|s| *hotkey_slot(&mut s.hotkeys, i as usize) = hotkeys::format(&c));
        let cfg = w.global::<Cfg>();
        cfg.set_hotkeys(strings(hotkey_list(&flow::settings().hotkeys).map(|k| spaced(&k))));
        cfg.set_recording(-1);
        apply_hotkeys(&cfg);
    });
    let ww = w.as_weak();
    cfg.on_clear_hotkey(move |i| {
        let Some(w) = ww.upgrade() else { return };
        flow::update(|s| hotkey_slot(&mut s.hotkeys, i as usize).clear());
        let cfg = w.global::<Cfg>();
        cfg.set_hotkeys(strings(hotkey_list(&flow::settings().hotkeys).map(|k| spaced(&k))));
        apply_hotkeys(&cfg);
    });
    let ww = w.as_weak();
    cfg.on_reset_hotkey(move |i| {
        let Some(w) = ww.upgrade() else { return };
        flow::update(|s| *hotkey_slot(&mut s.hotkeys, i as usize) = hotkey_list(&Hotkeys::default())[i as usize].clone());
        let cfg = w.global::<Cfg>();
        cfg.set_hotkeys(strings(hotkey_list(&flow::settings().hotkeys).map(|k| spaced(&k))));
        apply_hotkeys(&cfg);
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
            let ok = if elevated {
                let exe = crate::install::installed_exe();
                if on { rustshoter::admintask::create(&exe) } else { rustshoter::admintask::delete() }.is_ok()
            } else if on {
                std::env::current_exe().ok().and_then(|e| winsys::run_elevated(&e, &format!("{} on", rustshoter::admintask::TASK_ARG))) == Some(0)
            } else {
                // shortcut: выключение без прав не удаляет задачу (лишнее окно UAC) — она просто не используется
                true
            };
            let _ = slint::invoke_from_event_loop(move || {
                if !ok { tray::toast("RustShoter", "Не получилось: права администратора не выданы"); return; }
                flow::update(|s| s.admin_start = on);
                if let Some(w) = ww.upgrade() { w.global::<Cfg>().set_admin_start(on); }
                // включили без прав — сразу перезапуститься с ними
                if on && !elevated && crate::install::is_installed() {
                    tray::release();
                    if rustshoter::admintask::run() { tray::exit_now(); }
                }
            });
        });
    });
    let ww = w.as_weak();
    cfg.on_disable_snipping(move || {
        let Some(w) = ww.upgrade() else { return };
        match winsys::disable_snipping_prtscr() {
            Ok(()) => { w.global::<Cfg>().set_prtscr_relogin(true); apply_hotkeys(&w.global::<Cfg>()); }
            Err(e) => tray::toast("RustShoter", &format!("Не получилось: {e}")),
        }
    });
    let ww = w.as_weak();
    cfg.on_set_name(move |t| {
        flow::update(|s| s.shot_name = t.to_string());
        if let Some(w) = ww.upgrade() { w.global::<Cfg>().set_shot_name(t); }
    });
    cfg.on_preview_name(|t| preview(&t).into());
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
    cfg.on_banner_update(crate::update_ui::install_pending);
    cfg.on_banner_browser(crate::update_ui::open_release_page);
    cfg.on_banner_later(|| set_banner("", Banner::Offer));
    cfg.on_open_url(|u| crate::actions::open(&u));
    SETTINGS.with(|s| *s.borrow_mut() = Some(w.as_weak()));
    cfg.on_bad_chars(|t| filename::invalid_chars(&t).into_iter().map(|c| format!("{c} ")).collect::<String>().trim_end().into());

    let ww = w.as_weak();
    let show: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
        let Some(w) = ww.upgrade() else { return };
        let dark = ui_dark();
        w.global::<Theme>().set_dark(dark);
        w.global::<Theme>().set_motion(crate::settings_ui::ui_motion());
        w.global::<Theme>().set_palette(crate::settings_ui::ui_palette());
        w.global::<Theme>().set_win10(winsys::is_win10());
        let cfg = w.global::<Cfg>();
        fill(&cfg, &flow::settings());
        if w.get_page() == 1 { refresh_devices(&cfg, &flow::settings()); }
        cfg.set_prtscr_taken(winsys::snipping_prtscr_enabled() || cfg.get_prtscr_relogin());
        let _ = w.show();
        w.set_mica(window_chrome(w.window(), dark));
        let _ = w.window().set_minimized(false);
        // уже открытое окно show() не поднимает — повторный запуск или трей должны вынести его вперёд
        // SAFETY: своё окно; право на передний план даёт трей или второй экземпляр (AllowSetForegroundWindow)
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(overlay::hwnd_of(w.window()) as _) };
    });
    SHOW.with(|s| *s.borrow_mut() = Some(show.clone()));
    show
}

thread_local! {
    static SETTINGS: std::cell::RefCell<Option<slint::Weak<SettingsWindow>>> = const { std::cell::RefCell::new(None) };
    static SHOW: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Открыть настройки на «О программе».
pub fn show_about() {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) { w.set_page(2); }
    if let Some(f) = SHOW.with(|s| s.borrow().clone()) { f(); }
}

/// Что показывает полоска обновления сверху окна (номера — как `banner-kind` в settings.slint).
#[derive(Clone, Copy)]
pub enum Banner { Offer = 0, Progress = 1, Failed = 2 }

/// Полоска обновления сверху окна настроек; пустой текст — уехать наверх.
pub fn set_banner(text: &str, kind: Banner) {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) {
        let cfg = w.global::<Cfg>();
        cfg.set_banner(text.into());
        cfg.set_banner_kind(kind as i32);
    }
}

/// Полоска загрузки обновления в «О программе»: доля 0..1, `None` — убрать.
pub fn set_update_progress(p: Option<f32>) {
    if let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) { w.global::<Cfg>().set_update_progress(p.unwrap_or(-1.0)); }
}

/// Строка о проверке обновлений в «О программе». `true` — окно настроек сейчас на экране.
pub fn set_update_status(text: &str, busy: bool) -> bool {
    let Some(w) = SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| w.upgrade())) else { return false };
    let cfg = w.global::<Cfg>();
    cfg.set_update_status(text.into());
    cfg.set_update_busy(busy);
    w.window().is_visible()
}

thread_local! {
    static PICK: std::cell::RefCell<Option<PickPanel>> = const { std::cell::RefCell::new(None) };
    static PICK_TIMER: slint::Timer = slint::Timer::default();
}

/// Размер панели у трея в логических px — как PickPanel в settings.slint.
const PICK_SIZE: (f32, f32) = (344.0, 182.0);

/// Панель режимов у курсора (клик по трею). Закрывается, когда теряет фокус.
/// Над курсором (трей обычно внизу), правым краем к курсору, целиком на мониторе.
fn panel_pos(cur: (i32, i32), size: (i32, i32), mon: rustshoter::capture::Rect) -> (i32, i32) {
    let x = (cur.0 - size.0).clamp(mon.left, mon.right - size.0);
    let y = (cur.1 - size.1 - 12).clamp(mon.top, mon.bottom - size.1);
    (x, y)
}

#[derive(Debug, PartialEq)]
enum PickTick { Keep, Refocus, Hide }

/// Когда прятать панель у трея: окно только что создано и фокус получает не сразу —
/// прятать «потерю фокуса», которой ещё не было, нельзя (иначе первый клик по трею ничего не показывает).
#[derive(Default)]
struct PickFocus { seen: bool, tries: u32 }

impl PickFocus {
    fn tick(&mut self, focused: bool) -> PickTick {
        if focused { self.seen = true; return PickTick::Keep; }
        if self.seen { return PickTick::Hide; }
        self.tries += 1;
        // ~1 с без фокуса — окно так и не стало активным, клик мимо не поймать; прячем
        if self.tries > 6 { PickTick::Hide } else { PickTick::Refocus }
    }
}

pub fn show_pick_panel() {
    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: выходная структура
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
    let m = rustshoter::capture::monitor_under_cursor();
    let (w, h) = ((PICK_SIZE.0 * m.scale) as i32, (PICK_SIZE.1 * m.scale) as i32);
    let (x, y) = panel_pos((pt.x, pt.y), (w, h), m.rect);
    let p = PICK.with(|p| p.borrow().as_ref().map(|p| p.clone_strong())).or_else(|| {
        overlay::place_next(x, y, w as u32, h as u32);
        let p = PickPanel::new().ok()?;
        p.on_pick(|i| {
            hide_pick_panel();
            let a = ORDER[i.clamp(0, 7) as usize];
            // панель должна исчезнуть с экрана до снимка, иначе она попадает в кадр
            slint::Timer::single_shot(std::time::Duration::from_millis(200), move || flow::on_action(a));
        });
        PICK.with(|c| *c.borrow_mut() = Some(p.clone_strong()));
        Some(p)
    });
    let Some(p) = p else { return };
    p.global::<Theme>().set_dark(ui_dark());
    p.global::<Theme>().set_motion(crate::settings_ui::ui_motion());
    p.global::<Theme>().set_palette(crate::settings_ui::ui_palette());
    p.global::<Theme>().set_win10(winsys::is_win10());
    p.set_keys(strings(hotkey_list(&flow::settings().hotkeys)));
    // окно создаётся один раз — каждый показ у текущего курсора
    p.window().set_position(slint::PhysicalPosition::new(x, y));
    let _ = p.show();
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
    // SAFETY: своё окно — на передний план, чтобы клик мимо снимал с него фокус
    unsafe { SetForegroundWindow(overlay::hwnd_of(p.window()) as _) };
    // фокус ушёл — прячем (у окна Slint нет события «потерял фокус»)
    let (pw, mut st) = (p.as_weak(), PickFocus::default());
    PICK_TIMER.with(|t| t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(150), move || {
        let Some(p) = pw.upgrade() else { return };
        // окно при первом показе получает hwnd не сразу — берём заново каждый раз
        let h = overlay::hwnd_of(p.window());
        // SAFETY: без аргументов
        let fg = unsafe { GetForegroundWindow() } as isize;
        match st.tick(h != 0 && fg == h) {
            PickTick::Keep => {}
            // SAFETY: своё окно
            PickTick::Refocus => unsafe { SetForegroundWindow(h as _); },
            PickTick::Hide => hide_pick_panel(),
        }
    }));
}

fn hide_pick_panel() {
    PICK_TIMER.with(|t| t.stop());
    PICK.with(|p| if let Some(p) = p.borrow().as_ref() { let _ = p.hide(); });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_panel_stays_on_monitor() {
        let mon = rustshoter::capture::Rect { left: 0, top: 0, right: 1920, bottom: 1080 };
        // обычный трей справа внизу — над курсором, правым краем к курсору
        assert_eq!(panel_pos((1800, 1060), (300, 80), mon), (1500, 968));
        // панель задач слева — не вылезает влево
        assert_eq!(panel_pos((20, 1060), (300, 80), mon), (0, 968));
        // панель задач сверху — под экраном не уходит вверх
        assert_eq!(panel_pos((1800, 10), (300, 80), mon), (1500, 0));
    }

    #[test]
    fn pick_panel_waits_for_focus_before_hiding() {
        let mut st = PickFocus::default();
        // только что создано: фокуса ещё нет — не прятать, а просить фокус снова
        assert_eq!(st.tick(false), PickTick::Refocus);
        assert_eq!(st.tick(false), PickTick::Refocus);
        assert_eq!(st.tick(true), PickTick::Keep);
        // фокус был и ушёл (клик мимо) — прятать
        assert_eq!(st.tick(false), PickTick::Hide);
        // фокус так и не пришёл — через несколько попыток всё-таки прятать
        let mut st = PickFocus::default();
        let n = (0..20).take_while(|_| st.tick(false) == PickTick::Refocus).count();
        assert!(n >= 3 && n < 20, "{n}");
    }

    #[test]
    fn long_page_scrolls_with_wheel() {
        use slint::platform::WindowEvent;
        crate::test_ui::init();
        let w = SettingsWindow::new().unwrap();
        w.window().set_size(slint::PhysicalSize::new(900, 640));
        // как вживую: окно открылось на «Снимке», потом переход на длинную страницу «Видео»
        w.show().unwrap();
        crate::test_ui::render(900, 640);
        w.set_page(1);
        // наведение — до первого снимка: подсветка под мышью не должна сойти за прокрутку
        w.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(500.0, 300.0) });
        let before = crate::test_ui::render(900, 640);
        w.window().dispatch_event(WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(500.0, 300.0), delta_x: 0.0, delta_y: -200.0 });
        assert!(crate::test_ui::render(900, 640) != before, "страница не прокрутилась");
    }

    /// Снимки страниц настроек для глаза: `cargo test --release --lib -- --ignored settings_shots`, PNG в %TEMP%\rustshoter-shots.
    #[test]
    #[ignore]
    fn settings_shots() {
        crate::test_ui::init();
        let dir = std::env::temp_dir().join("rustshoter-shots");
        std::fs::create_dir_all(&dir).unwrap();
        let w = SettingsWindow::new().unwrap();
        w.window().set_size(slint::PhysicalSize::new(980, 700));
        // как вживую: сочетания по умолчанию, одно изменено, сохранение в файл включено
        let cfg = w.global::<Cfg>();
        let mut keys = hotkey_list(&Hotkeys::default());
        cfg.set_default_hotkeys(strings(keys.clone().map(|k| spaced(&k))));
        keys[1] = "Ctrl+Alt+W".into();
        cfg.set_hotkeys(strings(keys.map(|k| spaced(&k))));
        cfg.set_version(env!("CARGO_PKG_VERSION").into());
        cfg.set_cam(1);
        cfg.set_hl_cursor(true);
        cfg.set_hl_clicks(true);
        cfg.set_admin_member(true);
        cfg.set_also_save(true);
        w.global::<Theme>().set_motion(false); // иначе кадр застаёт начало анимации
        w.global::<Theme>().set_win10(rustshoter::winsys::is_win10());
        cfg.set_shots_dir(r"C:\Users\User\Pictures\RustShoter".into());
        w.show().unwrap();
        for dark in [true, false] {
            w.global::<Theme>().set_dark(dark);
            for page in 0..3 {
                w.set_page(page);
                let px: Vec<u8> = crate::test_ui::render(980, 700).concat();
                let name = format!("p{page}-{}.png", if dark { "dark" } else { "light" });
                image::RgbaImage::from_raw(980, 700, px).unwrap().save(dir.join(name)).unwrap();
            }
        }
        let save = |name: &str, w: u32, h: u32| image::RgbaImage::from_raw(w, h, crate::test_ui::render(w, h).concat()).unwrap().save(dir.join(name)).unwrap();
        for dark in [true, false] {
            let th = if dark { "dark" } else { "light" };
            let p = PickPanel::new().unwrap();
            p.window().set_size(slint::PhysicalSize::new(PICK_SIZE.0 as u32, PICK_SIZE.1 as u32));
            p.global::<Theme>().set_dark(dark);
            p.set_keys(strings(hotkey_list(&Hotkeys::default())));
            p.show().unwrap();
            save(&format!("pick-{th}.png"), PICK_SIZE.0 as u32, PICK_SIZE.1 as u32);
            let r = crate::RecordPanel::new().unwrap();
            r.global::<Theme>().set_dark(dark);
            r.global::<Theme>().set_win10(rustshoter::winsys::is_win10());
            r.set_has_mic(true);
            r.set_has_sys(true);
            r.set_mic_level(0.6);
            r.set_sys_level(0.3);
            r.set_draw_ink(slint::Color::from_rgb_u8(0xe5, 0x48, 0x3b));
            r.window().set_size(slint::PhysicalSize::new(360, 56));
            r.show().unwrap();
            save(&format!("rec-ready-{th}.png"), 360, 56);
            r.set_started(true);
            r.set_drawing(true);
            r.window().set_size(slint::PhysicalSize::new(360, 98));
            save(&format!("rec-draw-{th}.png"), 360, 98);
            r.set_drawing(false);
            let row = |text: &str, head, on| crate::SourceRow { text: text.into(), head, on };
            r.set_sources(slint::ModelRc::new(slint::VecModel::from(vec![
                row("Микрофон", true, false), row("Выключен", false, false), row("По умолчанию", false, true), row("Гарнитура (USB Audio Device) с очень длинным именем", false, false),
                row("Звук компьютера", true, false), row("Выключен", false, true), row("По умолчанию", false, false), row("Динамики (Realtek Audio)", false, false),
            ])));
            r.window().set_size(slint::PhysicalSize::new(360, 284));
            save(&format!("rec-src-{th}.png"), 360, 284);
            r.set_sources(Default::default());
            r.set_draw_only(true);
            r.window().set_size(slint::PhysicalSize::new(384, 56));
            save(&format!("draw-only-{th}.png"), 384, 56);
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
    fn hotkey_slots_follow_ui_order() {
        let mut h = Hotkeys::default();
        *hotkey_slot(&mut h, 3) = "X".into();
        assert_eq!(hotkey_list(&h)[3], "X");
        assert_eq!(h.desktop, "X");
    }
}
