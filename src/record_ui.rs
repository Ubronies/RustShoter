//! Запись видео: выделение → панель управления и рамка → движок → файл.
use crate::{flow, layered::Layered, overlay, tray, RecordPanel, SourceRow, Theme};
use rustshoter::capture::{self, MonitorInfo, Rect};
use rustshoter::hotkeys::Action;
use rustshoter::record::audio::{self, Meter};
use rustshoter::record::engine::Recording;
use rustshoter::record::state::{next, Effect, RecState};
use rustshoter::settings::Settings;
use slint::{ComponentHandle, Model, ModelRc, PhysicalPosition, VecModel};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Duration;

/// Размер панели в логических px — как в `record.slint`.
const PANEL: (f32, f32) = (360.0, 56.0);
/// Панель рисования без записи (`draw-only`).
const DRAW_PANEL: (f32, f32) = (384.0, 56.0);
/// Говорит в заглушённый микрофон дольше этого (тиков по 500 мс) — предупредить.
const LOUD_TICKS: u32 = 2;

struct Session {
    state: RecState,
    mon: MonitorInfo,
    /// x, y, ширина, высота в пикселях монитора
    area: (u32, u32, u32, u32),
    rec: Option<Recording>,
    panel: RecordPanel,
    _frame: Option<Layered>,
    timer: slint::Timer,
    /// предупреждения запуска (звук не открылся) — показываются, пока нет более важного
    note: String,
    loud: u32,
    _highlight: Option<crate::highlight_ui::Highlight>,
    _camera: Option<crate::camera_ui::Bubble>,
    /// микрофон и звук компьютера этой записи: сначала из настроек, на панели можно сменить
    mic: Option<String>,
    sys: Option<String>,
    /// что значат строки открытого списка: (звук компьютера, устройство); None — заголовок
    choices: Vec<Option<(bool, Option<String>)>>,
    /// уровни звука до начала записи
    meter: Option<Meter>,
    /// обновляет полоски уровней
    levels: slint::Timer,
    /// панель спрятана от захвата (стоит внутри области)
    hidden: bool,
}

thread_local! {
    static S: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// панель рисования на экране без записи
    static SCREEN: RefCell<Option<RecordPanel>> = const { RefCell::new(None) };
    static SELECTING: Cell<bool> = const { Cell::new(false) };
}

fn add_note(ses: &mut Session, text: &str) {
    if !ses.note.is_empty() { ses.note.push('\n'); }
    ses.note += text;
    say(ses, &ses.note.clone());
}

/// Высота панели — как `height` в record.slint.
fn panel_height(message: bool, drawing: bool, rows: usize) -> f32 {
    PANEL.1 + if message { 40.0 } else { 0.0 } + if drawing { 42.0 } else { 0.0 } + if rows > 0 { rows as f32 * 28.0 + 4.0 } else { 0.0 }
}

/// Поменять сообщение, строку рисования или список источников. Панель растёт вниз: не даём ей уйти за экран и залезть в кадр.
fn grow(s: &mut Session, message: &str, drawing: bool, sources: ModelRc<SourceRow>) {
    let p = &s.panel;
    let k = p.window().scale_factor();
    let size = |h: f32| ((PANEL.0 * k) as i32, (h * k) as i32);
    let old = size(panel_height(!p.get_message().is_empty(), p.get_drawing(), p.get_sources().row_count()));
    let new = size(panel_height(!message.is_empty(), drawing, sources.row_count()));
    p.set_message(message.into());
    p.set_drawing(drawing);
    p.set_sources(sources);
    if new.1 <= old.1 { return; }
    let (m, pos) = (s.mon.rect, p.window().position());
    let area = Rect {
        left: m.left + s.area.0 as i32, top: m.top + s.area.1 as i32,
        right: m.left + (s.area.0 + s.area.2) as i32, bottom: m.top + (s.area.1 + s.area.3) as i32,
    };
    let mut y = pos.y.min(m.bottom - new.1);
    if !s.hidden && !inside(area, (pos.x, pos.y), old) && inside(area, (pos.x, y), new) {
        if area.top - 12 - new.1 >= m.top { y = area.top - 12 - new.1; } else { hide_from_capture(s); }
    }
    s.panel.window().set_position(PhysicalPosition::new(pos.x, y));
}

fn hide_from_capture(s: &mut Session) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    s.hidden = true;
    // SAFETY: окно панели живо, пока жива сессия
    unsafe { SetWindowDisplayAffinity(overlay::hwnd_of(s.panel.window()) as _, WDA_EXCLUDEFROMCAPTURE) };
}

fn say(s: &mut Session, text: &str) {
    let drawing = s.panel.get_drawing();
    if s.panel.get_message() != text { let src = s.panel.get_sources(); grow(s, text, drawing, src); }
}

/// Строки списка источников и что каждая значит.
fn source_rows(mic: &Option<String>, sys: &Option<String>) -> (Vec<SourceRow>, Vec<Option<(bool, Option<String>)>>) {
    let (mut rows, mut choices) = (Vec::new(), Vec::new());
    for (loopback, title, cur) in [(false, "Микрофон", mic), (true, "Звук компьютера", sys)] {
        rows.push(SourceRow { text: title.into(), head: true, on: false });
        choices.push(None);
        let list = audio::devices(!loopback);
        // выбранное отключили — пишется устройство по умолчанию, его и отмечаем
        let cur = cur.as_ref().map(|c| if list.iter().any(|d| d.0 == *c) { c.clone() } else { String::new() });
        let all = [(None, "Выключен".to_string()), (Some(String::new()), "По умолчанию".to_string())].into_iter().chain(list.into_iter().map(|(id, name)| (Some(id), name)));
        for (id, name) in all {
            rows.push(SourceRow { text: name.into(), head: false, on: id == cur });
            choices.push(Some((loopback, id)));
        }
    }
    (rows, choices)
}

fn toggle_sources() {
    S.with(|c| if let Some(s) = c.borrow_mut().as_mut() {
        let rows = if s.panel.get_sources().row_count() > 0 { Vec::new() } else {
            let (rows, choices) = source_rows(&s.mic, &s.sys);
            s.choices = choices;
            rows
        };
        let (m, d) = (s.panel.get_message(), s.panel.get_drawing());
        grow(s, &m, d, ModelRc::new(VecModel::from(rows)));
    });
}

/// Выбрали источник в списке: действует сразу и только для этой записи, настройки не меняются.
fn pick_source(i: i32) {
    S.with(|c| if let Some(s) = c.borrow_mut().as_mut() {
        let Some(Some((loopback, id))) = s.choices.get(i as usize).cloned() else { return };
        if loopback { s.sys = id } else { s.mic = id }
        match &s.rec {
            Some(r) => r.set_sources(s.mic.clone(), s.sys.clone()),
            None => s.meter = Some(Meter::start(s.mic.clone(), s.sys.clone())),
        }
        s.panel.set_has_mic(s.mic.is_some());
        s.panel.set_has_sys(s.sys.is_some());
    });
    toggle_sources();
}

/// Полоски уровней: до записи — от `Meter`, во время — от движка.
fn show_levels() {
    S.with(|c| {
        let c = c.borrow();
        let Some(s) = c.as_ref() else { return };
        let (mic, sys) = match (&s.rec, &s.meter) { (Some(r), _) => (r.mic_level(), r.sys_level()), (None, Some(m)) => m.levels(), _ => (0.0, 0.0) };
        // тихая речь — около 0.05: корень растягивает низ шкалы
        s.panel.set_mic_level(mic.min(1.0).sqrt());
        s.panel.set_sys_level(sys.min(1.0).sqrt());
    });
}

/// Камера не открылась уже после старта записи (она открывается в фоне).
fn camera_failed(e: String) {
    S.with(|s| if let Some(ses) = s.borrow_mut().as_mut() { ses._camera = None; add_note(ses, &format!("Камера не подключилась: {e}")); });
}

fn state() -> RecState {
    if SELECTING.with(Cell::get) { return RecState::Selecting; }
    S.with(|s| s.borrow().as_ref().map(|s| s.state)).unwrap_or(RecState::Idle)
}

/// Хоткей или кнопка, относящиеся к видео.
pub fn on_action(a: Action) {
    rustshoter::log::line(&format!("{a:?}"));
    if a == Action::Draw && matches!(state(), RecState::Idle) { return toggle_screen_draw(); }
    match next(state(), a) {
        Effect::OpenSelect => { end_session(); select() }
        Effect::Stop => stop(),
        Effect::Pause => set_paused(true),
        Effect::Resume => set_paused(false),
        Effect::ToggleDraw => toggle_draw(),
        Effect::Ignore => {}
    }
}

fn select() {
    if overlay::is_open() { return; }
    screen_draw_off();
    SELECTING.with(|c| c.set(true));
    overlay::open(overlay::Mode::Record, &flow::settings(), |o| {
        SELECTING.with(|c| c.set(false));
        overlay::close();
        let overlay::Outcome::Selected { shot, rect, .. } = o else { return };
        // монитор кадра — тот, что начинается в его начале
        if let Some(mon) = capture::monitors().into_iter().find(|m| (m.rect.left, m.rect.top) == shot.origin) {
            open_session(mon, rect);
        }
    });
}

/// Панель под областью, если влезает; иначе над ней; иначе внутри у нижнего края. Целиком на мониторе.
pub fn panel_pos(area: Rect, size: (i32, i32), mon: Rect) -> (i32, i32) {
    let gap = 12;
    let y = if area.bottom + gap + size.1 <= mon.bottom { area.bottom + gap }
        else if area.top - gap - size.1 >= mon.top { area.top - gap - size.1 }
        else { area.bottom - gap - size.1 };
    (area.left.clamp(mon.left, mon.right - size.0), y.clamp(mon.top, mon.bottom - size.1))
}

/// Панель залезает в записываемую область (запись на весь экран)? Только тогда её прячем от захвата:
/// спрятанное окно не видно и через Parsec/AnyDesk/RDP, а вне области оно в видео и так не попадёт.
pub fn inside(area: Rect, (x, y): (i32, i32), (w, h): (i32, i32)) -> bool {
    x < area.right && x + w > area.left && y < area.bottom && y + h > area.top
}

/// Пунктирная красная рамка вокруг области (снаружи, 3 px) — в кадр не входит, поэтому от захвата не прячем.
pub fn frame(mon: &MonitorInfo, a: (u32, u32, u32, u32)) -> Option<Layered> {
    use tiny_skia::*;
    let pad = 3.0;
    let (w, h) = (a.2 as f32 + 2.0 * pad, a.3 as f32 + 2.0 * pad);
    let mut pm = Pixmap::new(w as u32, h as u32)?;
    let r = tiny_skia::Rect::from_xywh(1.5, 1.5, w - 3.0, h - 3.0)?;
    let mut p = Paint::default();
    let stroke = Stroke { width: 2.0, dash: StrokeDash::new(vec![8.0, 6.0], 0.0), ..Default::default() };
    p.set_color_rgba8(0xe5, 0x48, 0x3b, 255);
    pm.stroke_path(&PathBuilder::from_rect(r), &p, &stroke, Transform::identity(), None);
    let l = Layered::new()?;
    l.show(mon.rect.left + a.0 as i32 - pad as i32, mon.rect.top + a.1 as i32 - pad as i32, &pm);
    Some(l)
}

/// Панель с темой, рисованием и перетаскиванием; место берёт из `overlay::place_next`.
fn new_panel(s: &Settings) -> Option<RecordPanel> {
    let Ok(panel) = RecordPanel::new() else { tray::toast("RustShoter", "Панель записи не открылась"); return None };
    panel.global::<Theme>().set_dark(crate::settings_ui::ui_dark());
    panel.global::<Theme>().set_motion(crate::settings_ui::ui_motion());
    panel.global::<Theme>().set_palette(crate::settings_ui::ui_palette());
    panel.global::<Theme>().set_win10(rustshoter::winsys::is_win10());
    panel.set_draw_ink(slint::Color::from_rgb_u8((s.color >> 16) as u8, (s.color >> 8) as u8, s.color as u8));
    panel.set_draw_fade(s.draw_fade as i32);
    let w = panel.as_weak();
    panel.on_draw_changed(move || if let Some(p) = w.upgrade() { draw_changed(&p) });
    let w = panel.as_weak();
    panel.on_drag(move |dx, dy| {
        let Some(p) = w.upgrade() else { return };
        let k = p.window().scale_factor();
        let pos = p.window().position();
        p.window().set_position(PhysicalPosition::new(pos.x + (dx * k) as i32, pos.y + (dy * k) as i32));
    });
    Some(panel)
}

/// Рисование на экране без записи: слой на монитор под курсором и панель инструментов внизу.
/// Повторный вызов (или крестик) всё стирает.
fn toggle_screen_draw() {
    if screen_draw_off() { return; }
    let s = flow::settings();
    let m = capture::monitor_under_cursor();
    let (w, h) = ((DRAW_PANEL.0 * m.scale) as i32, (DRAW_PANEL.1 * m.scale) as i32);
    overlay::place_next((m.rect.left + m.rect.right - w) / 2, m.rect.bottom - h - (60.0 * m.scale) as i32, w as u32, h as u32);
    let Some(panel) = new_panel(&s) else { return };
    panel.set_draw_only(true);
    panel.on_cancel(|| { screen_draw_off(); });
    crate::draw_layer::show(m.rect.left, m.rect.top, m.rect.width() as u32, m.rect.height() as u32, (s.color, s.thickness), panel.get_draw_tool(), s.draw_fade);
    let _ = panel.show();
    let w = panel.as_weak();
    SCREEN.with(|c| *c.borrow_mut() = Some(panel));
    // окно winit появляется на следующем проходе цикла
    slint::Timer::single_shot(Duration::from_millis(60), move || if let Some(p) = w.upgrade() { dress(&p); raise(&p); });
}

/// true — рисование было включено.
fn screen_draw_off() -> bool {
    let Some(p) = SCREEN.with(|c| c.borrow_mut().take()) else { return false };
    crate::draw_layer::hide();
    let _ = p.hide();
    true
}

/// Скруглить окно (Windows 11; на 10 не действует).
fn dress(p: &RecordPanel) {
    // SAFETY: своё окно; DWMWA_WINDOW_CORNER_PREFERENCE = 33, 2 — скруглить
    unsafe { windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(overlay::hwnd_of(p.window()) as _, 33, (&2i32 as *const i32).cast(), 4) };
}

/// Слой рисования появляется выше панели и закрыл бы её от мыши.
fn raise(p: &RecordPanel) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    // SAFETY: своё окно
    unsafe { SetWindowPos(overlay::hwnd_of(p.window()) as _, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

fn open_session(mon: MonitorInfo, area: (u32, u32, u32, u32)) {
    let s = flow::settings();
    let k = mon.scale;
    let size = ((PANEL.0 * k) as i32, (PANEL.1 * k) as i32);
    let ar = Rect {
        left: mon.rect.left + area.0 as i32, top: mon.rect.top + area.1 as i32,
        right: mon.rect.left + (area.0 + area.2) as i32, bottom: mon.rect.top + (area.1 + area.3) as i32,
    };
    let (x, y) = panel_pos(ar, size, mon.rect);
    let hide = inside(ar, (x, y), size);
    overlay::place_next(x, y, size.0 as u32, size.1 as u32);
    let Some(panel) = new_panel(&s) else { return };
    panel.set_has_mic(s.mic.is_some());
    panel.set_has_sys(s.system_audio.is_some());
    panel.on_begin(start_recording);
    panel.on_cancel(cancel);
    panel.on_stop(stop);
    panel.on_toggle_pause(|| on_action(Action::Pause));
    panel.on_toggle_mute(toggle_mute);
    panel.on_toggle_draw(toggle_draw);
    panel.on_toggle_sources(toggle_sources);
    panel.on_pick_source(pick_source);
    let _ = panel.show();
    let frame = frame(&mon, area);
    S.with(|c| *c.borrow_mut() = Some(Session {
        state: RecState::Ready, mon, area, rec: None, panel, _frame: frame,
        timer: slint::Timer::default(), note: String::new(), loud: 0, _highlight: None, _camera: None,
        mic: s.mic.clone(), sys: s.system_audio.clone(), choices: Vec::new(),
        meter: (!s.record_immediately).then(|| Meter::start(s.mic.clone(), s.system_audio.clone())), levels: slint::Timer::default(), hidden: false,
    }));
    S.with(|c| if let Some(s) = c.borrow().as_ref() { s.levels.start(slint::TimerMode::Repeated, Duration::from_millis(80), show_levels); });
    // окно winit появляется на следующем проходе цикла: тогда прячем его от захвата и только потом пишем
    slint::Timer::single_shot(Duration::from_millis(60), move || {
        let immediately = S.with(|c| c.borrow_mut().as_mut().map(|s| {
            dress(&s.panel);
            if hide { hide_from_capture(s); }
            true
        }));
        if immediately == Some(true) && s.record_immediately { start_recording(); }
    });
}

/// Файл видео по шаблону в папке видео; `{n}` — сколько mp4 уже лежит, плюс один.
fn video_path(s: &Settings) -> PathBuf {
    let counter = std::fs::read_dir(&s.video_dir).map(|d| d.flatten()
        .filter(|f| f.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4"))).count() as u32 + 1).unwrap_or(1);
    let ctx = rustshoter::filename::NameCtx { now: chrono::Local::now().naive_local(), counter, window_title: "" };
    rustshoter::filename::unique_path(&s.video_dir, &rustshoter::filename::render(&s.video_name, &ctx), "mp4")
}

fn fmt_time(d: Duration) -> String {
    let t = d.as_secs();
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{:02}:{:02}", t / 60, t % 60) }
}

fn start_recording() {
    let mut s = flow::settings();
    let started = S.with(|c| {
        let mut c = c.borrow_mut();
        let ses = c.as_mut()?;
        if ses.rec.is_some() { return None; }
        ses.meter = None;
        (s.mic, s.system_audio) = (ses.mic.clone(), ses.sys.clone());
        // без звука на старте в файле нет звуковой дорожки — добавить её на ходу нельзя
        ses.panel.set_can_switch(s.mic.is_some() || s.system_audio.is_some());
        let m = ses.panel.get_message();
        grow(ses, &m, false, ModelRc::default());
        Some(Recording::start(&ses.mon, ses.area, &s, video_path(&s)).map(|r| {
            ses.note = r.warnings.join("\n");
            say(ses, &ses.note.clone());
            ses.rec = Some(r);
            ses.state = RecState::Recording;
            ses._highlight = crate::highlight_ui::start(s.highlight_cursor, s.highlight_clicks);
            if let Some(id) = s.camera.as_deref() {
                let at = (ses.mon.rect.left + ses.area.0 as i32, ses.mon.rect.top + (ses.area.1 + ses.area.3) as i32);
                match crate::camera_ui::start(id, &s, ses.mon.scale, at, camera_failed) {
                    Ok(b) => ses._camera = Some(b),
                    Err(e) => add_note(ses, &format!("Камера не подключилась: {e}")),
                }
            }
            ses.panel.set_started(true);
            tray::set_recording(true);
            ses.timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), tick);
        }))
    });
    if let Some(Err(e)) = started {
        // окно панели живёт, пока его не спрятали: без hide оставался «призрак» с мёртвыми кнопками
        end_session();
        tray::toast("RustShoter", &format!("Запись не началась: {e}"));
    }
}

/// Раз в полсекунды: таймер, сбой кодировщика, «говорите в выключенный микрофон».
fn tick() {
    let warn = flow::settings().mute_warning;
    let failed = S.with(|c| {
        let mut c = c.borrow_mut();
        let s = c.as_mut()?;
        let r = s.rec.as_ref()?;
        if r.error().is_some() { return Some(()); }
        s.panel.set_time(fmt_time(r.elapsed()).into());
        let loud = warn && s.panel.get_muted() && !r.paused() && r.mic_level() > 0.1;
        s.loud = if loud { s.loud + 1 } else { 0 };
        let msg = if s.loud >= LOUD_TICKS { "Вы говорите, а микрофон выключен".to_string() } else { s.note.clone() };
        say(s, &msg);
        None
    });
    if failed.is_some() { stop(); }
}

/// Закрыть сессию и отдать запись (если шла).
fn end_session() -> Option<Recording> {
    crate::draw_layer::hide();
    tray::set_recording(false);
    let mut s = S.with(|c| c.borrow_mut().take())?;
    s.timer.stop();
    s.levels.stop();
    let _ = s.panel.hide();
    s.rec.take()
}

fn stop() {
    let Some(rec) = end_session() else { return };
    // дописывание файла занимает время — не в потоке интерфейса
    std::thread::spawn(move || {
        let r = rec.stop();
        let _ = slint::invoke_from_event_loop(move || match r {
            Ok((p, warn)) => {
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                // видео, как и снимок, сразу в буфере обмена
                let clip = rustshoter::output::file_to_clipboard(&p).err();
                let text = match (warn, clip) {
                    (Some(e), _) => format!("{name}
Запись прервалась: {e}"),
                    (None, Some(e)) => format!("{name}
Не попало в {e}"),
                    (None, None) => format!("{name}
Скопировано в буфер обмена"),
                };
                tray::toast_file("Видео сохранено", &text, p.clone());
            }
            Err(e) => tray::toast("RustShoter", &format!("Видео не сохранилось: {e}")),
        });
    });
}

/// Крестик: запись выбросить, файла не будет.
fn cancel() {
    if let Some(rec) = end_session() { std::thread::spawn(move || rec.cancel()); }
}

fn set_paused(on: bool) {
    S.with(|c| {
        let mut c = c.borrow_mut();
        let Some(s) = c.as_mut() else { return };
        let Some(r) = s.rec.as_ref() else { return };
        if on { r.pause() } else { r.resume() }
        s.state = if on { RecState::Paused } else { RecState::Recording };
        s.panel.set_paused(on);
    });
}

fn toggle_mute() {
    S.with(|c| {
        let c = c.borrow();
        let Some(s) = c.as_ref() else { return };
        let m = !s.panel.get_muted();
        s.panel.set_muted(m);
        if let Some(r) = s.rec.as_ref() { r.set_mic_muted(m); }
    });
}

/// На панели выбрали инструмент, цвет или время исчезновения.
fn draw_changed(p: &RecordPanel) {
    let (tool, ink, fade) = (p.get_draw_tool(), p.get_draw_ink(), p.get_draw_fade() as u8);
    crate::draw_layer::set(tool, crate::editor_ui::rgb(ink), fade);
    if flow::settings().draw_fade != fade { flow::update(|s| s.draw_fade = fade); }
}

/// Рисование поверх области: окно-слой попадает в запись; выключение стирает нарисованное.
fn toggle_draw() {
    if crate::draw_layer::is_on() {
        crate::draw_layer::hide();
    } else {
        let st = flow::settings();
        S.with(|c| {
            let c = c.borrow();
            let Some(s) = c.as_ref() else { return };
            let (x, y) = (s.mon.rect.left + s.area.0 as i32, s.mon.rect.top + s.area.1 as i32);
            crate::draw_layer::show(x, y, s.area.2, s.area.3, (crate::editor_ui::rgb(s.panel.get_draw_ink()), st.thickness), s.panel.get_draw_tool(), st.draw_fade);
            raise(&s.panel);
        });
    }
    let on = crate::draw_layer::is_on();
    S.with(|c| if let Some(s) = c.borrow_mut().as_mut() { let (m, src) = (s.panel.get_message(), s.panel.get_sources()); grow(s, &m, on, src) });
}

#[cfg(test)]
mod tests {
    /// Панель рисования без записи на живом экране: `cargo test --bin rustshoter -- --ignored screen_draw_live` → %TEMP%\\rustshoter-shots\\screen-draw.png.
    #[test]
    #[ignore]
    fn screen_draw_live() {
        use super::*;
        use slint::winit_030::winit::platform::windows::EventLoopBuilderExtWindows;
        let mut b = slint::winit_030::winit::event_loop::EventLoop::with_user_event();
        b.with_any_thread(true);
        slint::BackendSelector::new().with_winit_window_attributes_hook(overlay::window_attributes).with_winit_event_loop_builder(b).renderer_name("software".into()).select().unwrap();
        let after = |ms, f: fn()| slint::Timer::single_shot(Duration::from_millis(ms), f);
        after(100, toggle_screen_draw);
        after(1000, || {
            let m = capture::monitor_under_cursor();
            let dir = std::env::temp_dir().join("rustshoter-shots");
            std::fs::create_dir_all(&dir).unwrap();
            capture::grab_rect(&m, m.rect).unwrap().save(dir.join("screen-draw.png")).unwrap();
            let p = SCREEN.with(|c| c.borrow().as_ref().map(|p| overlay::hwnd_of(p.window()) as isize)).expect("панели нет");
            // панель, а не слой рисования, должна ловить мышь в своём прямоугольнике
            // SAFETY: свои окна
            let hit = unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, WindowFromPoint};
                let mut r = std::mem::zeroed();
                GetWindowRect(p as _, &mut r);
                WindowFromPoint(windows_sys::Win32::Foundation::POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }) as isize
            };
            assert_eq!(hit, p, "панель под слоем рисования");
            toggle_screen_draw();
            assert!(!crate::draw_layer::is_on() && SCREEN.with(|c| c.borrow().is_none()));
        });
        after(1300, || { let _ = slint::quit_event_loop(); });
        slint::run_event_loop_until_quit().unwrap();
    }
    use super::*;

    #[test]
    fn panel_below_or_inside() {
        let mon = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };
        let size = (300, 50);
        // под областью, по её левому краю
        assert_eq!(panel_pos(Rect { left: 100, top: 100, right: 900, bottom: 600 }, size, mon), (100, 612));
        // снизу нет места — над областью
        assert_eq!(panel_pos(Rect { left: 100, top: 300, right: 900, bottom: 1060 }, size, mon), (100, 238));
        // весь экран — внутри, у нижнего края
        assert_eq!(panel_pos(mon, size, mon), (0, 1018));
        // не вылезает вправо
        assert_eq!(panel_pos(Rect { left: 1800, top: 100, right: 1900, bottom: 200 }, size, mon), (1620, 212));
    }

    #[test]
    fn panel_hidden_from_capture_only_inside_area() {
        let mon = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };
        let area = Rect { left: 100, top: 100, right: 900, bottom: 600 };
        assert!(!inside(area, (100, 612), (300, 50)));
        assert!(!inside(area, (100, 50), (300, 50))); // вплотную над областью
        assert!(inside(mon, (0, 1018), (300, 50)));
    }

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(Duration::from_secs(65)), "01:05");
        assert_eq!(fmt_time(Duration::from_secs(3725)), "1:02:05");
    }
}
