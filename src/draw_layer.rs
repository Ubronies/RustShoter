//! Рисование поверх записи: прозрачное окно на область, фигуры мышью и текст. Попадает в видео.
use crate::editor_ui::{begin, worth_keeping, TOOLS};
use crate::layered::Layered;
use rustshoter::editor::{draw, Pt, Shape, Tool};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use tiny_skia::{Pixmap, PixmapPaint, Transform};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Сколько рисунок тает, когда его время вышло.
const FADING: f32 = 0.4;
const TIMER: usize = 1;

struct Layer {
    win: Layered,
    at: (i32, i32),
    /// готовые фигуры (точки в пикселях области) и когда их закончили
    items: Vec<(Shape, Instant)>,
    /// фигура под мышью или набираемый текст
    live: Option<Shape>,
    /// набирают текст: окно, которому потом вернуть ввод
    typing: Option<HWND>,
    /// первая половина символа вне основной плоскости (эмодзи приходят двумя WM_CHAR)
    high: u16,
    pm: Pixmap,
    tool: Tool,
    color: u32,
    thickness: u8,
    /// секунд до исчезновения, 0 — остаётся
    fade: u8,
    shown: Instant,
}

thread_local! {
    static L: RefCell<Option<Layer>> = const { RefCell::new(None) };
}

/// Непрозрачность фигуры возраста `age` секунд; None — пора убрать.
fn opacity(age: f32, fade: u8) -> Option<f32> {
    if fade == 0 { return Some(1.0); }
    let k = 1.0 - (age - fade as f32).max(0.0) / FADING;
    (k > 0.0).then_some(k)
}

/// Тающая фигура: рисуем отдельно и накладываем с прозрачностью.
fn draw_faded(pm: &mut Pixmap, s: &Shape, k: f32) {
    // запас на толщину линии и наконечник стрелки
    const PAD: f32 = 70.0;
    let (lo, hi) = s.bounds();
    let (x, y) = ((lo.x - PAD).floor(), (lo.y - PAD).floor());
    let Some(mut tmp) = Pixmap::new((hi.x + PAD - x) as u32, (hi.y + PAD - y) as u32) else { return };
    let mut s = s.clone();
    s.translate(-x, -y);
    draw(&mut tmp, &s);
    pm.draw_pixmap(x as i32, y as i32, tmp.as_ref(), &PixmapPaint { opacity: k, ..Default::default() }, Transform::identity(), None);
}

impl Layer {
    fn redraw(&mut self) {
        // фон с альфой 1/255: глазу и в видео не виден, но окно по нему ловит мышь
        self.pm.fill(tiny_skia::Color::from_rgba8(0, 0, 0, 1));
        for (s, t) in &self.items {
            match opacity(t.elapsed().as_secs_f32(), self.fade) {
                Some(k) if k < 1.0 => draw_faded(&mut self.pm, s, k),
                Some(_) => draw(&mut self.pm, s),
                None => {}
            }
        }
        match (&self.live, self.typing) {
            // пока печатают, в конце стоит черта — видно, куда попадёт буква
            (Some(Shape::Text { at, text, size, color }), Some(_)) => draw(&mut self.pm, &Shape::Text { at: *at, text: format!("{text}|"), size: *size, color: *color }),
            (Some(s), _) => draw(&mut self.pm, s),
            _ => {}
        }
        self.win.show(self.at.0, self.at.1, &self.pm);
        self.shown = Instant::now();
    }

    /// Фигура готова: время до исчезновения пошло.
    fn done(&mut self) {
        let keep = |s: &Shape| if let Shape::Text { text, .. } = s { !text.trim().is_empty() } else { worth_keeping(s) };
        if let Some(s) = self.live.take().filter(keep) { self.items.push((s, Instant::now())); }
        if let Some(prev) = self.typing.take() {
            // SAFETY: чужое окно, которое было впереди; исчезло — вызов просто не сработает
            unsafe { SetForegroundWindow(prev) };
        }
        self.clock();
        self.redraw();
    }

    fn undo(&mut self) { self.items.pop(); self.redraw(); }

    fn clock(&self) {
        // SAFETY: таймер своего окна
        unsafe { if self.fade > 0 && !self.items.is_empty() { SetTimer(self.win.hwnd(), TIMER, 33, None); } else { KillTimer(self.win.hwnd(), TIMER); } }
    }

    fn tick(&mut self) {
        let before = self.items.len();
        self.items.retain(|(_, t)| opacity(t.elapsed().as_secs_f32(), self.fade).is_some());
        let fading = self.items.iter().any(|(_, t)| t.elapsed().as_secs_f32() > self.fade as f32);
        if fading || self.items.len() != before { self.redraw(); }
        if self.items.is_empty() { self.clock(); }
    }

    fn key(&mut self, unit: u16) {
        match unit {
            // Shift+Enter — новая строка
            // SAFETY: чтение состояния клавиши этого потока
            0x0D if unsafe { GetKeyState(VK_SHIFT as i32) } >= 0 => return self.done(),
            0x1B => { self.live = None; return self.done(); }
            0xD800..=0xDBFF => { self.high = unit; return; }
            _ => {}
        }
        let Some(Shape::Text { text, .. }) = self.live.as_mut() else { return };
        match unit {
            0x08 => { text.pop(); }
            0x0D => text.push('\n'),
            0xDC00..=0xDFFF => text.extend(char::decode_utf16([self.high, unit]).flatten()),
            u if u >= 0x20 => text.extend(char::from_u32(u as u32)),
            _ => return,
        }
        self.redraw();
    }
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_SETCURSOR {
        // крестик — всегда, даже пока состояние занято; TRUE — система стрелку поверх не ставит
        // SAFETY: системный курсор
        unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_CROSS)) };
        return 1;
    }
    let p = Pt { x: (l & 0xffff) as i16 as f32, y: ((l >> 16) & 0xffff) as i16 as f32 };
    let handled = L.with(|c| {
        // занято — сообщение пришло синхронно изнутри нашей же обработки (ReleaseCapture шлёт WM_CAPTURECHANGED)
        let Ok(mut c) = c.try_borrow_mut() else { return false };
        let Some(ly) = c.as_mut() else { return false };
        match msg {
            WM_LBUTTONDOWN => {
                if ly.typing.is_some() { ly.done(); return true; }
                ly.live = Some(begin(ly.tool, p, ly.thickness, ly.color, 1));
                if ly.tool == Tool::Text {
                    // SAFETY: своё окно; ввод вернём прежнему окну в done()
                    unsafe { ly.typing = Some(GetForegroundWindow()); SetForegroundWindow(h); SetFocus(h); }
                    crate::record_ui::raise_panel();
                } else {
                    // SAFETY: своё окно
                    unsafe { SetCapture(h) };
                }
                ly.redraw();
            }
            WM_MOUSEMOVE if ly.live.is_some() && ly.typing.is_none() => {
                if let Some(s) = ly.live.as_mut() { s.extend(p, w & 0x0004 != 0); } // MK_SHIFT
                // игровая мышь шлёт до 1000 движений в секунду — окно обновляем не чаще 60 раз
                if ly.shown.elapsed() >= Duration::from_millis(16) { ly.redraw(); }
            }
            WM_LBUTTONUP if ly.live.is_some() && ly.typing.is_none() => {
                ly.done();
                // SAFETY: захват мыши брали сами
                unsafe { ReleaseCapture() };
            }
            // правая кнопка — убрать последнюю фигуру
            WM_RBUTTONUP => ly.undo(),
            WM_CHAR if ly.typing.is_some() => ly.key(w as u16),
            WM_TIMER if w == TIMER => ly.tick(),
            _ => return false,
        }
        true
    });
    // SAFETY: необработанное — системе
    if handled { 0 } else { unsafe { DefWindowProcW(h, msg, w, l) } }
}

/// Включить рисование над областью (экранные пиксели). `tool` — номер из `editor_ui::TOOLS`.
pub fn show(x: i32, y: i32, w: u32, h: u32, (color, thickness): (u32, u8), tool: i32, fade: u8) {
    let Some(win) = Layered::with("RustShoter.draw", 0, proc_) else { return };
    let Some(pm) = Pixmap::new(w.max(1), h.max(1)) else { return };
    let mut ly = Layer { win, at: (x, y), items: Vec::new(), live: None, typing: None, high: 0, pm, tool: TOOLS[tool.clamp(0, 8) as usize], color, thickness, fade, shown: Instant::now() };
    ly.redraw();
    L.with(|c| *c.borrow_mut() = Some(ly));
    rustshoter::hotkeys::catch_esc(true);
}

/// «Убрать последний рисунок» на панели.
pub fn undo() { L.with(|c| if let Some(ly) = c.borrow_mut().as_mut() { ly.undo(); }); }

/// Esc бросает недопечатанный текст; false — текста не было.
pub fn cancel_text() -> bool {
    L.with(|c| c.borrow_mut().as_mut().filter(|ly| ly.typing.is_some()).map(|ly| ly.key(0x1B)).is_some())
}

/// Поменять инструмент, цвет и время исчезновения на ходу; недопечатанный текст остаётся на экране.
pub fn set(tool: i32, color: u32, fade: u8) {
    L.with(|c| if let Some(ly) = c.borrow_mut().as_mut() {
        if ly.typing.is_some() { ly.done(); }
        (ly.tool, ly.color, ly.fade) = (TOOLS[tool.clamp(0, 8) as usize], color, fade);
        ly.clock();
    });
}

/// Выключить: окно и рисунки исчезают, клики снова проходят к окнам под областью.
pub fn hide() {
    let ly = L.with(|c| c.borrow_mut().take());
    if ly.is_some() { rustshoter::hotkeys::catch_esc(false); }
    // SAFETY: окно, у которого забирали ввод на время текста
    if let Some(prev) = ly.and_then(|l| l.typing) { unsafe { SetForegroundWindow(prev) }; }
}

pub fn is_on() -> bool { L.with(|c| c.borrow().is_some()) }

#[cfg(test)]
mod tests {
    use super::*;

    /// Рисунки и текст на живом экране на полсекунды: `cargo test --bin rustshoter -- --ignored draw_live` → %TEMP%\\rustshoter-shots\\draw.png.
    #[test]
    #[ignore]
    fn draw_live() {
        show(100, 100, 500, 300, (0xe5483b, 4), 0, 1);
        let h = L.with(|c| c.borrow().as_ref().unwrap().win.hwnd());
        let at = |x: i32, y: i32| ((y << 16) | x) as LPARAM;
        // SAFETY: сообщения своему окну; разбираем очередь, чтобы сработал таймер
        let pump = |ms| unsafe {
            let end = Instant::now() + Duration::from_millis(ms);
            let mut m = std::mem::zeroed();
            while Instant::now() < end {
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 { TranslateMessage(&m); DispatchMessageW(&m); }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let drag = |a, b| for (msg, l) in [(WM_LBUTTONDOWN, a), (WM_MOUSEMOVE, b), (WM_LBUTTONUP, b)] { unsafe { SendMessageW(h, msg, 0, l) }; };
        drag(at(40, 60), at(200, 60));
        set(4, 0x2e9e4f, 1);
        drag(at(40, 100), at(200, 200));
        set(6, 0x005fb8, 1);
        unsafe { SendMessageW(h, WM_LBUTTONDOWN, 0, at(240, 100)) };
        for u in "Проверка 😀".encode_utf16() { unsafe { SendMessageW(h, WM_CHAR, u as usize, 0) }; }
        unsafe { SendMessageW(h, WM_CHAR, 0x0D, 0) };
        pump(300);
        let dir = std::env::temp_dir().join("rustshoter-shots");
        std::fs::create_dir_all(&dir).unwrap();
        let m = rustshoter::capture::monitor_under_cursor();
        rustshoter::capture::grab_rect(&m, rustshoter::capture::Rect { left: 100, top: 100, right: 600, bottom: 400 }).unwrap().save(dir.join("draw.png")).unwrap();
        let count = || L.with(|c| c.borrow().as_ref().unwrap().items.len());
        // начатый текст Esc бросает, готовое не трогает
        let n = count();
        unsafe { SendMessageW(h, WM_LBUTTONDOWN, 0, at(20, 20)); SendMessageW(h, WM_CHAR, 'я' as usize, 0) };
        assert!(cancel_text() && !cancel_text() && count() == n);
        let before = count();
        pump(2200);
        let after = count();
        hide();
        assert_eq!((before, after), (3, 0), "три фигуры нарисованы и через секунду растаяли");
    }

    /// ReleaseCapture/DestroyWindow шлют сообщения в процедуру синхронно, пока состояние занято.
    #[test]
    fn reentrant_message_does_not_panic() {
        show(0, 0, 8, 8, (0xff0000, 3), 2, 3);
        assert!(is_on());
        L.with(|c| {
            let _busy = c.borrow_mut();
            // SAFETY: процедура вызывается напрямую; окно не нужно — уйдёт в DefWindowProc
            unsafe { proc_(std::ptr::null_mut(), WM_LBUTTONUP, 0, 0) };
        });
        hide();
        assert!(!is_on());
    }
    /// Крестик ставится всегда, даже пока состояние занято, и сообщение считается обработанным (TRUE).
    #[test]
    fn cursor_is_cross_even_while_busy() {
        show(0, 0, 8, 8, (0xff0000, 3), 2, 3);
        L.with(|c| {
            let _busy = c.borrow_mut();
            // SAFETY: процедура вызывается напрямую
            assert_eq!(unsafe { proc_(std::ptr::null_mut(), WM_SETCURSOR, 0, 0) }, 1);
        });
        hide();
    }

    #[test]
    fn shapes_fade_after_their_time() {
        assert_eq!(opacity(2.9, 3), Some(1.0));
        assert!(opacity(3.2, 3).is_some_and(|k| k > 0.0 && k < 1.0));
        assert_eq!(opacity(3.5, 3), None);
        assert_eq!(opacity(500.0, 0), Some(1.0), "0 — не исчезает");
    }

    #[test]
    fn arrow_and_text_are_drawn_with_mouse_and_keys() {
        show(0, 0, 200, 100, (0xff0000, 3), 0, 3);
        let h = L.with(|c| c.borrow().as_ref().unwrap().win.hwnd());
        let at = |x: isize, y: isize| y << 16 | x;
        // SAFETY: процедура своего окна вызывается напрямую
        let send = |m, w, l| unsafe { proc_(h, m, w, l) };
        send(WM_LBUTTONDOWN, 0, at(10, 50));
        send(WM_MOUSEMOVE, 4, at(90, 60)); // с Shift — ровно по горизонтали
        send(WM_LBUTTONUP, 0, at(90, 60));
        L.with(|c| assert!(matches!(c.borrow().as_ref().unwrap().items[0].0, Shape::Arrow { b: Pt { x: 90.0, y: 50.0 }, .. })));
        L.with(|c| {
            let mut c = c.borrow_mut();
            let ly = c.as_mut().unwrap();
            ly.live = Some(begin(Tool::Text, Pt { x: 5.0, y: 5.0 }, 3, 0, 1));
            for u in "Даа\u{8}😀".encode_utf16() { ly.key(u); }
            ly.key(0x0D);
            assert!(matches!(&ly.items[1].0, Shape::Text { text, .. } if text == "Да😀"));
        });
        hide();
    }
}
