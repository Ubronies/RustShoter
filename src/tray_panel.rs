//! Панель у значка в трее: по левой кнопке — чем снять, по правой — всё меню. Закрывается, когда теряет фокус.
use crate::{frame, overlay, settings_ui, tray, Theme, TrayPanel, TrayRow};
use rustshoter::capture::{monitor_under_cursor, Rect};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, PhysicalSize, Timer, VecModel};
use std::cell::{Cell, RefCell};
use std::time::Duration;

thread_local! {
    static PANEL: RefCell<Option<TrayPanel>> = const { RefCell::new(None) };
    static FOCUS: Timer = Timer::default();
    /// Показано всё меню, а не только режимы съёмки.
    static FULL: Cell<bool> = const { Cell::new(false) };
}

/// Размер в логических px — как TrayPanel в ui/tray.slint: ширина, пункт, черта, поля сверху и снизу вместе.
const WIDTH: f32 = 344.0;
const ROW: f32 = 36.0;
const LINE: f32 = 9.0;
const PAD: f32 = 12.0;
/// Отступ от краёв рабочей области.
const GAP: i32 = 8;

/// Над курсором, правым краем к нему (трей обычно справа внизу), целиком в рабочей области.
fn panel_pos(cur: (i32, i32), size: (i32, i32), work: Rect) -> (i32, i32) {
    let x = (cur.0 - size.0).min(work.right - size.0 - GAP).max(work.left + GAP);
    let y = (cur.1 - size.1 - 12).min(work.bottom - size.1 - GAP).max(work.top + GAP);
    (x, y)
}

#[derive(Debug, PartialEq)]
enum Tick { Keep, Refocus, Hide }

/// Когда прятать панель: окно только что создано и фокус получает не сразу —
/// прятать «потерю фокуса», которой ещё не было, нельзя (иначе первый клик по трею ничего не показывает).
#[derive(Default)]
struct Focus { seen: bool, tries: u32 }

impl Focus {
    fn tick(&mut self, focused: bool) -> Tick {
        if focused { self.seen = true; return Tick::Keep; }
        if self.seen { return Tick::Hide; }
        self.tries += 1;
        // ~1 с без фокуса — окно так и не стало активным, клик мимо не поймать; прячем
        if self.tries > 6 { Tick::Hide } else { Tick::Refocus }
    }
}

/// Пункты — в панель; ответ — её размер.
pub fn fill(p: &TrayPanel, full: bool) -> (f32, f32) {
    let v: Vec<TrayRow> = tray::rows(full).into_iter()
        .map(|(id, title, key, on)| TrayRow { id: id as i32, title: title.into(), keys: settings_ui::keycaps(&key), on }).collect();
    let h = PAD + v.iter().map(|r| if r.id == 0 { LINE } else { ROW }).sum::<f32>();
    p.set_rows(ModelRc::new(VecModel::from(v)));
    p.set_rows_height(h);
    (WIDTH, h)
}

fn pick(id: i32) {
    let Some(cmd) = tray::command(id as usize) else { return };
    tray::send(cmd);
    if cmd != tray::TrayCmd::ToggleSilent { return hide(); }
    // переключатель остаётся на виду: видно, что он сработал
    Timer::single_shot(Duration::from_millis(20), || PANEL.with(|p| if let Some(p) = p.borrow().as_ref() { fill(p, FULL.with(Cell::get)); p.invoke_grab(); }));
}

pub fn show(full: bool) {
    FULL.with(|f| f.set(full));
    let p = PANEL.with(|p| p.borrow().as_ref().map(|p| p.clone_strong())).or_else(|| {
        overlay::place_next(-32000, -32000, 1, 1);
        let p = TrayPanel::new().ok()?;
        p.on_pick(pick);
        p.on_dismiss(hide);
        PANEL.with(|c| *c.borrow_mut() = Some(p.clone_strong()));
        Some(p)
    });
    let Some(p) = p else { return };
    settings_ui::dress(p.global::<Theme>());
    p.set_current(-1);
    let size = fill(&p, full);
    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: выходная структура
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
    let m = monitor_under_cursor();
    let k = frame::fit_scale(m.scale, (m.work.width() - 2 * GAP, m.work.height() - 2 * GAP), size);
    let px = ((size.0 * k).round() as i32, (size.1 * k).round() as i32);
    let (x, y) = panel_pos((pt.x, pt.y), px, m.work);
    // окно создаётся один раз — каждый показ у текущего курсора и своей высоты
    p.window().set_position(PhysicalPosition::new(x, y));
    p.window().set_size(PhysicalSize::new(px.0 as u32, px.1 as u32));
    let _ = p.show();
    // строки созданы заново, и клавиатура осталась у пропавшей
    p.invoke_grab();
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
    // SAFETY: своё окно — на передний план, чтобы клик мимо снимал с него фокус
    unsafe { SetForegroundWindow(overlay::hwnd_of(p.window()) as _) };
    // окно winit первый раз появляется на следующем проходе цикла
    let pw = p.as_weak();
    Timer::single_shot(Duration::from_millis(30), move || if let Some(p) = pw.upgrade() {
        frame::round(p.window());
        frame::rescale(p.window(), size, k);
    });
    // фокус ушёл — прячем (у окна Slint нет события «потерял фокус»)
    let (pw, mut st) = (p.as_weak(), Focus::default());
    FOCUS.with(|t| t.start(slint::TimerMode::Repeated, Duration::from_millis(150), move || {
        let Some(p) = pw.upgrade() else { return };
        // hwnd появляется не сразу — берём заново каждый раз
        let h = overlay::hwnd_of(p.window());
        // SAFETY: без аргументов
        let fg = unsafe { GetForegroundWindow() } as isize;
        match st.tick(h != 0 && fg == h) {
            Tick::Keep => {}
            // SAFETY: своё окно
            Tick::Refocus => unsafe { SetForegroundWindow(h as _); },
            Tick::Hide => hide(),
        }
    }));
}

fn hide() {
    FOCUS.with(|t| t.stop());
    PANEL.with(|p| if let Some(p) = p.borrow().as_ref() { let _ = p.hide(); });
}

#[cfg(test)]
pub fn hwnd() -> isize { PANEL.with(|p| p.borrow().as_ref().map_or(0, |p| overlay::hwnd_of(p.window()))) }
#[cfg(test)]
pub fn is_open() -> bool { PANEL.with(|p| p.borrow().as_ref().is_some_and(|p| p.window().is_visible())) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_stays_in_work_area() {
        let work = Rect { left: 0, top: 0, right: 1920, bottom: 1040 };
        // обычный трей справа внизу — над панелью задач, правым краем к курсору
        assert_eq!(panel_pos((1800, 1060), (300, 80), work), (1500, 952));
        // панель задач слева — не вылезает влево
        assert_eq!(panel_pos((20, 1060), (300, 80), work), (8, 952));
        // панель задач сверху — не уходит за верх
        assert_eq!(panel_pos((1800, 10), (300, 80), work), (1500, 8));
    }

    #[test]
    fn waits_for_focus_before_hiding() {
        let mut st = Focus::default();
        // только что создано: фокуса ещё нет — не прятать, а просить фокус снова
        assert_eq!(st.tick(false), Tick::Refocus);
        assert_eq!(st.tick(false), Tick::Refocus);
        assert_eq!(st.tick(true), Tick::Keep);
        // фокус был и ушёл (клик мимо) — прятать
        assert_eq!(st.tick(false), Tick::Hide);
        // фокус так и не пришёл — через несколько попыток всё-таки прятать
        let mut st = Focus::default();
        let n = (0..20).take_while(|_| st.tick(false) == Tick::Refocus).count();
        assert!(n >= 3 && n < 20, "{n}");
    }
}
