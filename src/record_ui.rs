//! Запись видео: выделение → панель управления и рамка → движок → файл.
use crate::{flow, layered::Layered, overlay, tray, RecordPanel, Theme};
use rustshoter::capture::{self, MonitorInfo, Rect};
use rustshoter::hotkeys::Action;
use rustshoter::record::engine::Recording;
use rustshoter::record::state::{next, Effect, RecState};
use rustshoter::settings::Settings;
use slint::{ComponentHandle, PhysicalPosition};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Duration;

/// Размер панели в логических px — как в `record.slint`.
const PANEL: (f32, f32) = (336.0, 56.0);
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
}

thread_local! {
    static S: RefCell<Option<Session>> = const { RefCell::new(None) };
    static SELECTING: Cell<bool> = const { Cell::new(false) };
}

fn add_note(ses: &mut Session, text: &str) {
    if !ses.note.is_empty() { ses.note.push('\n'); }
    ses.note += text;
    ses.panel.set_message(ses.note.as_str().into());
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
fn panel_pos(area: Rect, size: (i32, i32), mon: Rect) -> (i32, i32) {
    let gap = 12;
    let y = if area.bottom + gap + size.1 <= mon.bottom { area.bottom + gap }
        else if area.top - gap - size.1 >= mon.top { area.top - gap - size.1 }
        else { area.bottom - gap - size.1 };
    (area.left.clamp(mon.left, mon.right - size.0), y.clamp(mon.top, mon.bottom - size.1))
}

/// Панель залезает в записываемую область (запись на весь экран)? Только тогда её прячем от захвата:
/// спрятанное окно не видно и через Parsec/AnyDesk/RDP, а вне области оно в видео и так не попадёт.
fn inside(area: Rect, (x, y): (i32, i32), (w, h): (i32, i32)) -> bool {
    x < area.right && x + w > area.left && y < area.bottom && y + h > area.top
}

/// Пунктирная красная рамка вокруг области (снаружи, 3 px) — в кадр не входит, поэтому от захвата не прячем.
fn frame(mon: &MonitorInfo, a: (u32, u32, u32, u32)) -> Option<Layered> {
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
    let Ok(panel) = RecordPanel::new() else { return tray::toast("RustShoter", "Панель записи не открылась") };
    panel.global::<Theme>().set_dark(crate::settings_ui::ui_dark());
    panel.global::<Theme>().set_motion(crate::settings_ui::ui_motion());
    panel.global::<Theme>().set_palette(crate::settings_ui::ui_palette());
    panel.global::<Theme>().set_win10(rustshoter::winsys::is_win10());
    panel.set_has_mic(s.mic.is_some());
    panel.on_begin(start_recording);
    panel.on_cancel(cancel);
    panel.on_stop(stop);
    panel.on_toggle_pause(|| on_action(Action::Pause));
    panel.on_toggle_mute(toggle_mute);
    panel.on_toggle_draw(toggle_draw);
    let w = panel.as_weak();
    panel.on_drag(move |dx, dy| {
        let Some(p) = w.upgrade() else { return };
        let k = p.window().scale_factor();
        let pos = p.window().position();
        p.window().set_position(PhysicalPosition::new(pos.x + (dx * k) as i32, pos.y + (dy * k) as i32));
    });
    let _ = panel.show();
    let frame = frame(&mon, area);
    S.with(|c| *c.borrow_mut() = Some(Session {
        state: RecState::Ready, mon, area, rec: None, panel, _frame: frame,
        timer: slint::Timer::default(), note: String::new(), loud: 0, _highlight: None, _camera: None,
    }));
    // окно winit появляется на следующем проходе цикла: тогда прячем его от захвата и только потом пишем
    slint::Timer::single_shot(Duration::from_millis(60), move || {
        let immediately = S.with(|c| c.borrow().as_ref().map(|s| {
            let h = overlay::hwnd_of(s.panel.window());
            // SAFETY: окно панели живо, пока жива сессия; DWMWA_WINDOW_CORNER_PREFERENCE = 33, 2 — скруглить (Windows 11, на 10 не действует)
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(h as _, 33, (&2i32 as *const i32).cast(), 4);
                if hide { windows_sys::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(h as _, windows_sys::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE); }
            }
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
    let s = flow::settings();
    let started = S.with(|c| {
        let mut c = c.borrow_mut();
        let ses = c.as_mut()?;
        if ses.rec.is_some() { return None; }
        Some(Recording::start(&ses.mon, ses.area, &s, video_path(&s)).map(|r| {
            ses.note = r.warnings.join("\n");
            ses.panel.set_message(ses.note.as_str().into());
            ses.rec = Some(r);
            ses.state = RecState::Recording;
            ses._highlight = crate::highlight_ui::start(s.highlight_cursor, s.highlight_clicks);
            if let Some(id) = s.camera.as_deref() {
                let at = (ses.mon.rect.left + ses.area.0 as i32, ses.mon.rect.top + (ses.area.1 + ses.area.3) as i32);
                match crate::camera_ui::start(id, s.cam_size, ses.mon.scale, at, camera_failed) {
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
        let msg = if s.loud >= LOUD_TICKS { "Вы говорите, а микрофон выключен" } else { s.note.as_str() };
        if s.panel.get_message() != msg { s.panel.set_message(msg.into()); }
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

/// Рисование поверх области: окно-слой попадает в запись; выключение стирает штрихи.
fn toggle_draw() {
    if crate::draw_layer::is_on() {
        crate::draw_layer::hide();
    } else {
        let st = flow::settings();
        S.with(|c| {
            let c = c.borrow();
            let Some(s) = c.as_ref() else { return };
            let (x, y) = (s.mon.rect.left + s.area.0 as i32, s.mon.rect.top + s.area.1 as i32);
            crate::draw_layer::show(x, y, s.area.2, s.area.3, st.color, st.thickness);
        });
    }
    let on = crate::draw_layer::is_on();
    S.with(|c| if let Some(s) = c.borrow().as_ref() { s.panel.set_drawing(on) });
}

#[cfg(test)]
mod tests {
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
