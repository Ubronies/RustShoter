//! Хоткей или трей → снимок → редактор или сразу результат. Здесь же живут текущие настройки программы.
use crate::{editor_ui, overlay, tray};
use rustshoter::capture::{self, MonitorInfo, Rect};
use rustshoter::hotkeys::Action;
use rustshoter::output;
use rustshoter::settings::{Area, Settings};
use std::cell::RefCell;

thread_local! {
    static CURRENT: RefCell<Settings> = RefCell::new(Settings::load());
}

/// Текущие настройки (копия).
pub fn settings() -> Settings { CURRENT.with(|s| s.borrow().clone()) }

/// Поменять настройки и сразу сохранить на диск.
pub fn update(f: impl FnOnce(&mut Settings)) {
    CURRENT.with(|s| {
        let mut s = s.borrow_mut();
        f(&mut s);
        if let Err(e) = s.save() { tray::toast("RustShoter", &format!("Настройки не сохранились: {e}")); }
    });
}

/// Окно целиком закрывает монитор.
fn covers(win: Rect, mon: Rect) -> bool {
    win.left <= mon.left && win.top <= mon.top && win.right >= mon.right && win.bottom >= mon.bottom
}

/// Полный экран: окно закрывает монитор и без заголовка (развёрнутое окно с заголовком при автоскрытии панели задач — не в счёт).
fn fullscreen(win: Rect, mon: Rect, style: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::WS_CAPTION;
    covers(win, mon) && style & WS_CAPTION != WS_CAPTION
}

/// На мониторе — полноэкранное приложение (игра, видео), а не рабочий стол или панель задач.
pub fn foreground_is_fullscreen(m: &MonitorInfo) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect};
    // SAFETY: без аргументов
    let h = unsafe { GetForegroundWindow() };
    if h.is_null() { return false; }
    let mut cls = [0u16; 64];
    // SAFETY: буфер на 64 символа
    let n = unsafe { GetClassNameW(h, cls.as_mut_ptr(), cls.len() as i32) }.max(0) as usize;
    let cls = String::from_utf16_lossy(&cls[..n]);
    if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&cls.as_str()) { return false; }
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: h — окно переднего плана, r — выходной RECT
    if (unsafe { GetWindowRect(h, &mut r) }) == 0 { return false; }
    // SAFETY: h — живое окно
    let style = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    fullscreen(r.into(), m.rect, style)
}

/// Горячая клавиша (или пункт трея) сработала.
pub fn on_action(a: Action) {
    // повторный PrtScr, пока открыт оверлей или идёт прокрутка, игнорируем
    if overlay::is_open() {
        // рисование под оверлеем забирает Esc себе — отдаём его оверлею
        if a == Action::Esc { overlay::escape(); }
        return;
    }
    if crate::scroll_ui::is_busy() { return; }
    let mode = match a {
        Action::Region => overlay::Mode::Region,
        Action::Window => overlay::Mode::Window,
        Action::Monitor => overlay::Mode::Monitor,
        Action::Desktop => overlay::Mode::Desktop,
        Action::Record | Action::Pause | Action::Draw | Action::Esc => return crate::record_ui::on_action(a),
        Action::Scroll => return crate::scroll_ui::start(),
    };
    let s = settings();
    let mon = capture::monitor_under_cursor();
    rustshoter::log::line(&format!("{a:?}: монитор под курсором {} {:?}", mon.device, mon.rect));
    if s.silent || (s.silent_auto_fullscreen && foreground_is_fullscreen(&mon)) {
        // тихо: ни окон, ни уведомлений — игра не сворачивается
        let title = capture::foreground_window_rect().map(|f| f.1).unwrap_or_default();
        let shot = if matches!(mode, overlay::Mode::Desktop) { capture::grab_all(s.show_cursor) } else { capture::grab_monitor(&mon, s.show_cursor) };
        let r = shot.and_then(|shot| { crate::history_ui::remember(&shot.image); output::deliver(&shot.image, &s, &title) });
        if let Err(e) = r { rustshoter::log::line(&format!("тихий снимок: {e}")); }
        return;
    }
    let region = matches!(mode, overlay::Mode::Region);
    overlay::open(mode, &s, move |o| match o {
        overlay::Outcome::Selected { shot, rect, title, flip } => {
            let mut s = settings();
            s.always_editor ^= flip;
            if region && s.remember_area {
                // монитор кадра — тот, что начинается в его начале; снимок всех экранов («Все экраны» в меню) в него не влезет
                let fits = |m: &MonitorInfo| rect.0 + rect.2 <= m.rect.width() as u32 && rect.1 + rect.3 <= m.rect.height() as u32;
                if let Some(m) = capture::monitors().into_iter().find(|m| (m.rect.left, m.rect.top) == shot.origin && fits(m)) {
                    update(|s| s.last_area = Some(Area { monitor: m.device, x: rect.0 as i32, y: rect.1 as i32, w: rect.2, h: rect.3 }));
                }
            }
            editor_ui::start(shot, rect, title, &s);
        }
        overlay::Outcome::Cancelled => overlay::close(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_whole_monitor_only() {
        let mon = Rect { left: 0, top: 0, right: 2560, bottom: 1440 };
        assert!(covers(Rect { left: 0, top: 0, right: 2560, bottom: 1440 }, mon));
        // развёрнутое окно над панелью задач — не полный экран
        assert!(!covers(Rect { left: 0, top: 0, right: 2560, bottom: 1392 }, mon));
        assert!(covers(Rect { left: -8, top: -8, right: 2568, bottom: 1448 }, mon));
    }

    #[test]
    fn maximized_window_with_title_bar_is_not_fullscreen() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{WS_CAPTION, WS_POPUP};
        let mon = Rect { left: 0, top: 0, right: 2560, bottom: 1440 };
        // панель задач скрывается сама — развёрнутое окно закрывает весь монитор
        let big = Rect { left: -8, top: -8, right: 2568, bottom: 1448 };
        assert!(!fullscreen(big, mon, WS_CAPTION));
        assert!(fullscreen(mon, mon, WS_POPUP));
    }
}
