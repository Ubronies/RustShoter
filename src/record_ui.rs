//! Запись видео: выделение → панель управления и рамка → движок → файл.
use crate::{flow, layered::{plate, Layered}, overlay, tray, RecordPanel, SourceRow, Theme, Tip};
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

/// Говорит в заглушённый микрофон дольше этого (тиков по 500 мс) — предупредить.
const LOUD_TICKS: u32 = 2;
/// Запись короче этого крестик удаляет сразу, длиннее — со второго щелчка в течение `SURE`.
const ASK_FROM: Duration = Duration::from_secs(5);
const SURE: Duration = Duration::from_secs(4);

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
    /// подсказка у панели: середина кнопки, чья она, и окошко
    static TIP: RefCell<Option<(f32, Layered)>> = const { RefCell::new(None) };
    static SELECTING: Cell<bool> = const { Cell::new(false) };
    /// остановленные записи, которые ещё дописываются на диск
    static SAVING: RefCell<Vec<std::thread::JoinHandle<()>>> = const { RefCell::new(Vec::new()) };
}

fn add_note(ses: &mut Session, text: &str) {
    if !ses.note.is_empty() { ses.note.push('\n'); }
    ses.note += text;
    say(ses, &ses.note.clone());
}

/// Размер панели в пикселях при масштабе `k`; считает его сама панель (record.slint).
fn size(p: &RecordPanel, k: f32) -> (i32, i32) { ((p.get_need_w() * k).round() as i32, (p.get_need_h() * k).round() as i32) }

/// Поменять что-то на панели. Она растёт вправо и вниз: не даём ей уйти за экран и залезть в кадр.
fn change(s: &mut Session, f: impl FnOnce(&RecordPanel)) {
    let k = s.panel.window().scale_factor();
    let old = size(&s.panel, k);
    f(&s.panel);
    let new = size(&s.panel, k);
    // кнопки сдвинулись — подсказка больше не у своей
    if new != old { hide_tip(); }
    if new.0 <= old.0 && new.1 <= old.1 { return; }
    let pos = s.panel.window().position();
    // панель могли перетащить на другой монитор
    let (m, on) = (s.mon.rect, capture::monitor_of(overlay::hwnd_of(s.panel.window())).rect);
    let area = Rect {
        left: m.left + s.area.0 as i32, top: m.top + s.area.1 as i32,
        right: m.left + (s.area.0 + s.area.2) as i32, bottom: m.top + (s.area.1 + s.area.3) as i32,
    };
    let (x, mut y) = (pos.x.min(on.right - new.0).max(on.left), pos.y.min(on.bottom - new.1));
    if !s.hidden && !inside(area, (pos.x, pos.y), old) && inside(area, (x, y), new) {
        if area.top - 12 - new.1 >= m.top { y = area.top - 12 - new.1; } else { hide_from_capture(s); }
    }
    if (x, y) != (pos.x, pos.y) { s.panel.window().set_position(PhysicalPosition::new(x, y)); }
}

fn hide_from_capture(s: &mut Session) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    s.hidden = true;
    // SAFETY: окно панели живо, пока жива сессия
    unsafe { SetWindowDisplayAffinity(overlay::hwnd_of(s.panel.window()) as _, WDA_EXCLUDEFROMCAPTURE) };
}

fn hide_tip() { TIP.with(|t| t.borrow_mut().take()); }

/// Подсказка над панелью, нет места — под ней. `x` — середина кнопки, логические px от левого края панели.
fn show_tip(p: &RecordPanel, text: &str, x: f32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    if text.is_empty() {
        // мышь уже на соседней кнопке, и её подсказка новее этой
        if TIP.with(|t| t.borrow().as_ref().is_some_and(|(at, _)| *at == x)) { hide_tip(); }
        return;
    }
    let (k, pos, h) = (p.window().scale_factor(), p.window().position(), size(p, p.window().scale_factor()).1);
    let t = p.global::<Theme>();
    let Some(pm) = plate(text, 12.0, k, [t.get_card(), t.get_line(), t.get_text()].map(crate::editor_ui::rgb)) else { return };
    let m = capture::monitor_of(overlay::hwnd_of(p.window())).rect;
    let (tw, th, gap) = (pm.width() as i32, pm.height() as i32, (6.0 * k) as i32);
    let at = ((pos.x + (x * k) as i32 - tw / 2).min(m.right - tw).max(m.left), if pos.y - gap - th >= m.top { pos.y - gap - th } else { pos.y + h + gap });
    let Some(l) = Layered::new() else { return };
    // в записываемой области подсказку, как и саму панель, прячем от захвата
    let in_video = S.with(|c| c.borrow().as_ref().is_some_and(|s| {
        let (l, t) = (s.mon.rect.left + s.area.0 as i32, s.mon.rect.top + s.area.1 as i32);
        inside(Rect { left: l, top: t, right: l + s.area.2 as i32, bottom: t + s.area.3 as i32 }, at, (tw, th))
    }));
    // SAFETY: своё окно
    if in_video { unsafe { SetWindowDisplayAffinity(l.hwnd(), WDA_EXCLUDEFROMCAPTURE) }; }
    l.show(at.0, at.1, &pm);
    TIP.with(|t| *t.borrow_mut() = Some((x, l)));
}

fn say(s: &mut Session, text: &str) {
    if s.panel.get_message() != text { change(s, |p| p.set_message(text.into())); }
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
        let all = [(None, "Выключено".to_string()), (Some(String::new()), "По умолчанию".to_string())].into_iter().chain(list.into_iter().map(|(id, name)| (Some(id), name)));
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
        change(s, |p| p.set_sources(ModelRc::new(VecModel::from(rows))));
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
        let (mic, sys) = (s.mic.is_some(), s.sys.is_some());
        change(s, |p| { p.set_has_mic(mic); p.set_has_sys(sys); });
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

/// Камера не открылась (это бывает уже после старта записи) или её отключили.
fn camera_failed(e: String) {
    S.with(|s| if let Some(ses) = s.borrow_mut().as_mut() { ses._camera = None; add_note(ses, &format!("Камера не работает: {e}")); });
}

fn state() -> RecState {
    if SELECTING.with(Cell::get) { return RecState::Selecting; }
    S.with(|s| s.borrow().as_ref().map(|s| s.state)).unwrap_or(RecState::Idle)
}

/// Хоткей или кнопка, относящиеся к видео.
pub fn on_action(a: Action) {
    rustshoter::log::line(&format!("{a:?}"));
    if a == Action::Esc && (!crate::draw_layer::is_on() || crate::draw_layer::cancel_text()) { return; }
    if matches!(a, Action::Draw | Action::Esc) && matches!(state(), RecState::Idle) { return toggle_screen_draw(); }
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
    crate::settings_ui::dress(panel.global::<Theme>());
    panel.set_draw_ink(slint::Color::from_rgb_u8((s.color >> 16) as u8, (s.color >> 8) as u8, s.color as u8));
    panel.set_draw_fade(s.draw_fade as i32);
    panel.set_key_record(s.hotkeys.record.as_str().into());
    panel.set_key_pause(s.hotkeys.pause.as_str().into());
    panel.set_key_draw(s.hotkeys.draw.as_str().into());
    panel.on_undo_draw(crate::draw_layer::undo);
    let w = panel.as_weak();
    panel.global::<Tip>().on_show(move |text, x| if let Some(p) = w.upgrade() { show_tip(&p, &text, x) });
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

/// Место и размер ещё не показанной панели.
fn put(p: &RecordPanel, (x, y): (i32, i32), (w, h): (i32, i32)) {
    p.window().set_position(PhysicalPosition::new(x, y));
    p.window().set_size(slint::PhysicalSize::new(w as u32, h as u32));
}

/// Рисование на экране без записи: слой на монитор под курсором и панель инструментов внизу.
/// Повторный вызов (или крестик) всё стирает.
fn toggle_screen_draw() {
    if screen_draw_off() { return; }
    let s = flow::settings();
    let m = capture::monitor_under_cursor();
    overlay::place_next(m.rect.left, m.rect.top, 1, 1);
    let Some(panel) = new_panel(&s) else { return };
    panel.set_draw_only(true);
    let (w, h) = size(&panel, m.scale);
    put(&panel, ((m.rect.left + m.rect.right - w) / 2, m.rect.bottom - h - (60.0 * m.scale) as i32), (w, h));
    panel.on_cancel(|| { screen_draw_off(); });
    crate::draw_layer::show(m.rect.left, m.rect.top, m.rect.width() as u32, m.rect.height() as u32, (s.color, s.thickness), panel.get_draw_tool(), s.draw_fade);
    let _ = panel.show();
    let w = panel.as_weak();
    SCREEN.with(|c| *c.borrow_mut() = Some(panel));
    // окно winit появляется на следующем проходе цикла
    slint::Timer::single_shot(Duration::from_millis(60), move || if let Some(p) = w.upgrade() { crate::frame::round(p.window()); raise(&p); });
}

/// true — рисование было включено.
fn screen_draw_off() -> bool {
    let Some(p) = SCREEN.with(|c| c.borrow_mut().take()) else { return false };
    crate::draw_layer::hide();
    hide_tip();
    let _ = p.hide();
    true
}

/// Слой рисования вышел вперёд (в нём печатают) — панель снова поверх него.
pub fn raise_panel() {
    S.with(|c| if let Some(s) = c.borrow().as_ref() { raise(&s.panel); });
    SCREEN.with(|c| if let Some(p) = c.borrow().as_ref() { raise(p); });
}

/// Слой рисования появляется выше панели и закрыл бы её от мыши.
fn raise(p: &RecordPanel) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    // SAFETY: своё окно
    unsafe { SetWindowPos(overlay::hwnd_of(p.window()) as _, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

fn open_session(mon: MonitorInfo, area: (u32, u32, u32, u32)) {
    let s = flow::settings();
    let ar = Rect {
        left: mon.rect.left + area.0 as i32, top: mon.rect.top + area.1 as i32,
        right: mon.rect.left + (area.0 + area.2) as i32, bottom: mon.rect.top + (area.1 + area.3) as i32,
    };
    overlay::place_next(mon.rect.left, mon.rect.top, 1, 1);
    let Some(panel) = new_panel(&s) else { return };
    panel.set_has_mic(s.mic.is_some());
    panel.set_has_sys(s.system_audio.is_some());
    let size = size(&panel, mon.scale);
    let pos = panel_pos(ar, size, mon.rect);
    let hide = inside(ar, pos, size);
    put(&panel, pos, size);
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
            crate::frame::round(s.panel.window());
            if hide { hide_from_capture(s); }
            true
        }));
        if immediately != Some(true) { return; }
        if s.record_immediately { return start_recording(); }
        // Enter начинает запись, Esc закрывает панель — для этого клавиши должны доходить до неё
        // SAFETY: своё окно
        S.with(|c| if let Some(s) = c.borrow().as_ref() { unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(overlay::hwnd_of(s.panel.window()) as _) }; });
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
        let can = s.mic.is_some() || s.system_audio.is_some();
        change(ses, |p| { p.set_can_switch(can); p.set_sources(ModelRc::default()); });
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
                    Err(e) => add_note(ses, &format!("Камера не работает: {e}")),
                }
            }
            change(ses, |p| p.set_started(true));
            tray::set_recording(true);
            stay_awake(true);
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
        let silent = r.source_error();
        let (time, talking) = (fmt_time(r.elapsed()), !r.paused() && r.mic_level() > 0.1);
        change(s, |p| p.set_time(time.into()));
        if let Some(e) = silent { add_note(s, &e); }
        let loud = warn && s.panel.get_muted() && talking;
        s.loud = if loud { s.loud + 1 } else { 0 };
        let msg = if s.loud >= LOUD_TICKS { "Вы говорите, а микрофон выключен".to_string() } else { s.note.clone() };
        say(s, &msg);
        None
    });
    if failed.is_some() { stop(); }
}

/// Пока идёт запись, компьютер сам не засыпает и экран не гаснет.
fn stay_awake(on: bool) {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
    // SAFETY: только флаги; действуют, пока жив этот поток (поток интерфейса)
    unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS }) };
}

/// Компьютер усыпляют посреди записи — ставим паузу; продолжат сами, когда вернутся.
pub fn pause_for_sleep() { if state() == RecState::Recording { set_paused(true); } }

/// Программа закрывается: дописать видео здесь же, а не в фоне — иначе процесс исчезнет раньше, чем файл готов.
pub fn finish_now() {
    if let Some(r) = end_session() { let _ = r.stop(); }
    for t in SAVING.with(|v| std::mem::take(&mut *v.borrow_mut())) { let _ = t.join(); }
}

/// Дописать или выбросить файл в фоне; `finish_now` дождётся.
fn in_background(f: impl FnOnce() + Send + 'static) {
    SAVING.with(|v| {
        let mut v = v.borrow_mut();
        v.retain(|t| !t.is_finished());
        v.push(std::thread::spawn(f));
    });
}

/// Закрыть сессию и отдать запись (если шла).
fn end_session() -> Option<Recording> {
    crate::draw_layer::hide();
    hide_tip();
    tray::set_recording(false);
    stay_awake(false);
    let mut s = S.with(|c| c.borrow_mut().take())?;
    s.timer.stop();
    s.levels.stop();
    let _ = s.panel.hide();
    s.rec.take()
}

fn stop() {
    let Some(rec) = end_session() else { return };
    // дописывание файла занимает время — не в потоке интерфейса
    in_background(move || {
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

/// Крестик: запись выбросить, файла не будет. Уже есть что терять — только со второго щелчка.
fn cancel() {
    let ask = S.with(|c| c.borrow().as_ref().is_some_and(|s| {
        if s.panel.get_sure() || s.rec.as_ref().is_none_or(|r| r.elapsed() < ASK_FROM) { return false; }
        s.panel.set_sure(true);
        let p = s.panel.as_weak();
        slint::Timer::single_shot(SURE, move || if let Some(p) = p.upgrade() { p.set_sure(false) });
        true
    }));
    if ask { return; }
    if let Some(rec) = end_session() { in_background(move || rec.cancel()); }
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
    S.with(|c| if let Some(s) = c.borrow_mut().as_mut() { change(s, |p| p.set_drawing(on)) });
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

    /// Панель у правого края экрана раскрывает инструменты и не уезжает за него: `--ignored panel_grows_live`.
    #[test]
    #[ignore]
    fn panel_grows_live() {
        use super::*;
        use slint::winit_030::winit::platform::windows::EventLoopBuilderExtWindows;
        let mut b = slint::winit_030::winit::event_loop::EventLoop::with_user_event();
        b.with_any_thread(true);
        slint::BackendSelector::new().with_winit_window_attributes_hook(overlay::window_attributes).with_winit_event_loop_builder(b).renderer_name("software".into()).select().unwrap();
        let after = |ms, f: fn()| slint::Timer::single_shot(Duration::from_millis(ms), f);
        /// Прямоугольник окна панели; он же — снимок экрана вокруг неё.
        fn rect(name: &str) -> Rect {
            S.with(|c| {
                let c = c.borrow();
                let s = c.as_ref().unwrap();
                let mut r = unsafe { std::mem::zeroed() };
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(overlay::hwnd_of(s.panel.window()) as _, &mut r) };
                let r = Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
                assert_eq!((r.width(), r.height()), size(&s.panel, s.panel.window().scale_factor()), "{name}: окно по размеру содержимого");
                assert!(r.right <= s.mon.rect.right && r.left >= s.mon.rect.left, "{name}: за краем экрана");
                capture::grab_rect(&s.mon, r).unwrap().save(std::env::temp_dir().join("rustshoter-shots").join(format!("live-{name}.png"))).unwrap();
                r
            })
        }
        let on = |f: fn(&RecordPanel)| S.with(|c| change(c.borrow_mut().as_mut().unwrap(), f));
        after(100, || {
            let mon = capture::monitor_under_cursor();
            let (w, h) = (mon.rect.width() as u32, mon.rect.height() as u32);
            let area = (w - 500, h / 4, 480, h / 4);
            overlay::place_next(mon.rect.left, mon.rect.top, 1, 1);
            let panel = new_panel(&Settings::default()).unwrap();
            panel.set_has_mic(true);
            let size = size(&panel, mon.scale);
            put(&panel, panel_pos(Rect { left: mon.rect.left + area.0 as i32, top: mon.rect.top + area.1 as i32, right: mon.rect.right - 20, bottom: mon.rect.top + (area.1 + area.3) as i32 }, size, mon.rect), size);
            panel.show().unwrap();
            S.with(|c| *c.borrow_mut() = Some(Session {
                state: RecState::Ready, mon, area, rec: None, panel, _frame: None, timer: slint::Timer::default(), note: String::new(), loud: 0,
                _highlight: None, _camera: None, mic: None, sys: None, choices: Vec::new(), meter: None, levels: slint::Timer::default(), hidden: false,
            }));
        });
        after(700, || { rect("panel-ready"); });
        slint::Timer::single_shot(Duration::from_millis(800), move || on(|p| p.set_started(true)));
        slint::Timer::single_shot(Duration::from_millis(1100), move || { rect("panel-rec"); on(|p| p.set_drawing(true)); });
        slint::Timer::single_shot(Duration::from_millis(1500), move || { rect("panel-draw"); on(|p| p.set_drawing(false)); });
        after(1900, || { rect("panel-back"); end_session(); let _ = slint::quit_event_loop(); });
        slint::run_event_loop_until_quit().unwrap();
    }

    /// Панель считает ширину сама, до вёрстки: числа должны сойтись с кнопками, иначе справа пусто или кнопка срезана.
    #[test]
    fn panel_width_fits_buttons() {
        crate::test_ui::init();
        let p = super::RecordPanel::new().unwrap();
        p.window().set_size(slint::PhysicalSize::new(700, 60));
        p.show().unwrap();
        for bits in 0..64 {
            let on = |b: i32| bits & (1 << b) != 0;
            p.set_draw_only(on(0));
            p.set_started(on(1) && !on(0));
            p.set_drawing(on(2) && on(1) && !on(0));
            p.set_has_mic(on(3));
            p.set_has_sys(on(4));
            p.set_can_switch(on(5));
            p.set_time(if on(4) { "1:02:05" } else { "00:00" }.into());
            // условные кнопки появляются в первый проход, их вёрстка — во второй
            for _ in 0..2 { crate::test_ui::render(700, 60); }
            assert!((p.get_need_w() - p.get_laid_w()).abs() < 0.1, "{bits:06b}: {} и {}", p.get_need_w(), p.get_laid_w());
        }
    }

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
