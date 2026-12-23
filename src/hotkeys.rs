//! Глобальные горячие клавиши и «две кнопки мыши». Всё живёт в отдельном потоке со своей очередью
//! сообщений: RegisterHotKey(NULL) шлёт WM_HOTKEY этому потоку, хук мыши тоже требует цикл сообщений.
use crate::settings::Hotkeys;
use std::cell::{Cell, RefCell};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo { pub mods: u32, pub vk: u32 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Region, Window, Monitor, Desktop, Record, Pause, Draw, Scroll,
    /// Esc, пока рисуют на экране (см. `catch_esc`)
    Esc,
}

const MODS: &[(u32, &str)] = &[(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")];

fn key_name(vk: u32) -> Option<String> {
    let named: &[(u16, &str)] = &[
        (VK_SNAPSHOT, "PrtScr"), (VK_PAUSE, "Pause"), (VK_SPACE, "Space"), (VK_INSERT, "Ins"), (VK_DELETE, "Del"),
        (VK_HOME, "Home"), (VK_END, "End"), (VK_PRIOR, "PgUp"), (VK_NEXT, "PgDn"),
    ];
    if let Some((_, n)) = named.iter().find(|(v, _)| *v as u32 == vk) { return Some(n.to_string()); }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some(char::from(vk as u8).to_string()),
        v if (VK_F1 as u32..=VK_F24 as u32).contains(&v) => Some(format!("F{}", v - VK_F1 as u32 + 1)),
        _ => None,
    }
}

fn key_vk(name: &str) -> Option<u32> {
    let up = name.to_ascii_uppercase();
    (0u32..256).find(|&vk| key_name(vk).is_some_and(|n| n.to_ascii_uppercase() == up))
}

/// "Ctrl+Shift+PrtScr" → Combo; регистр и порядок модификаторов не важны.
pub fn parse(s: &str) -> Option<Combo> {
    let mut mods = 0;
    let mut vk = None;
    for part in s.split('+').map(str::trim) {
        if let Some((m, _)) = MODS.iter().find(|(_, n)| n.eq_ignore_ascii_case(part)) { mods |= m; continue; }
        if vk.is_some() { return None; }
        vk = Some(key_vk(part)?);
    }
    Some(Combo { mods, vk: vk? })
}

/// Обратно в строку, порядок всегда Ctrl+Alt+Shift+Win+Клавиша.
pub fn format(c: &Combo) -> String {
    let mut parts: Vec<String> = MODS.iter().filter(|(m, _)| c.mods & m != 0).map(|(_, n)| n.to_string()).collect();
    parts.push(key_name(c.vk).unwrap_or_else(|| format!("0x{:02X}", c.vk)));
    parts.join("+")
}

/// Для поля записи сочетания: одиночный модификатор или клавиша без имени — ещё не сочетание. Буквы, цифры
/// и пробел — только с Ctrl, Alt или Win: сочетание забирает клавишу у всех программ, и ею нельзя было бы печатать.
pub fn from_key_event(mods: u32, vk: u32) -> Option<Combo> {
    key_name(vk)?;
    if matches!(vk, 0x20 | 0x30..=0x39 | 0x41..=0x5A) && mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 { return None; }
    Some(Combo { mods: mods & (MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_WIN), vk })
}

// ---- поток горячих клавиш ----

type Job = Box<dyn FnOnce() + Send>;
struct Worker { thread: u32, jobs: Mutex<Vec<Job>> }
type Handler = Box<dyn Fn(Action) + Send + Sync>;
static WORKER: OnceLock<Worker> = OnceLock::new();
static HANDLER: OnceLock<Handler> = OnceLock::new();
const WM_JOB: u32 = WM_APP + 10;
/// У сочетаний номера с единицы, по порядку.
const ESC_ID: i32 = 100;

thread_local! {
    static REGISTERED: RefCell<Vec<(i32, Action)>> = const { RefCell::new(Vec::new()) };
    /// Все разобранные сочетания: их ловит и клавиатурный хук, даже если RegisterHotKey не дал регистрацию.
    static COMBOS: RefCell<Vec<(Combo, Action)>> = const { RefCell::new(Vec::new()) };
    static KB_HOOK: Cell<HHOOK> = const { Cell::new(std::ptr::null_mut()) };
    /// Клавиши, чьё нажатие хук отдал нам: их отпускание тоже съедаем, повтор при удержании — не новый снимок.
    static PRESSED: RefCell<Vec<(u32, bool)>> = const { RefCell::new(Vec::new()) };
    static LAST: Cell<Option<(Action, Instant)>> = const { Cell::new(None) };
    static REHOOK_TIMER: Cell<usize> = const { Cell::new(0) };
    static MOUSE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static HOOK: Cell<HHOOK> = const { Cell::new(std::ptr::null_mut()) };
    static DOWN: Cell<Chord> = const { Cell::new(Chord { left: None, right: None, eat_left: false, eat_right: false }) };
}

/// Запустить поток (один раз за процесс). События уходят в `on_action` из этого потока:
/// в UI их передаёт вызывающий (slint::invoke_from_event_loop).
pub fn start(on_action: impl Fn(Action) + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(on_action));
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("hotkeys".into()).spawn(move || {
            // SAFETY: MSG — простая C-структура
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: создаём очередь потока до того, как кто-то пошлёт ему сообщение
            unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
            tx.send(unsafe { GetCurrentThreadId() }).unwrap();
            // SAFETY: события смены активного окна приходят в очередь этого потока (OUTOFCONTEXT)
            unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, std::ptr::null_mut(), Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT) };
            // раз в 2 с встаём наверх заново: Windows молча снимает хук, если он однажды не уложился в таймаут
            // SAFETY: таймер потока без окна — WM_TIMER придёт в эту очередь
            let periodic = unsafe { SetTimer(std::ptr::null_mut(), 0, 2000, None) };
            // SAFETY: стандартный цикл сообщений потока
            while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                match msg.message {
                    WM_HOTKEY => fire_id(msg.wParam as i32),
                    WM_TIMER => {
                        if msg.wParam != periodic {
                            // SAFETY: разовый таймер из on_foreground
                            unsafe { KillTimer(std::ptr::null_mut(), msg.wParam) };
                            REHOOK_TIMER.with(|t| t.set(0));
                        }
                        rehook_keyboard();
                        rehook_mouse();
                    }
                    WM_JOB => {
                        let jobs = std::mem::take(&mut *WORKER.get().unwrap().jobs.lock().unwrap());
                        for j in jobs { j(); }
                    }
                    _ => {}
                }
            }
        }).expect("поток горячих клавиш");
        Worker { thread: rx.recv().unwrap(), jobs: Mutex::new(Vec::new()) }
    });
}

fn fire(a: Action) {
    // одно нажатие может прийти и хуком, и WM_HOTKEY — второе не считаем
    let now = Instant::now();
    if LAST.with(|l| l.replace(Some((a, now)))).is_some_and(|(p, t)| p == a && now.duration_since(t).as_millis() < 300) { return; }
    if let Some(h) = HANDLER.get() { h(a); }
}

/// Поставить клавиатурный хук заново, чтобы он стал первым в цепочке. Хуки зовутся от последнего
/// поставленного к первому, а RDP, Parsec и игры ставят свой, когда получают фокус, и съедают PrtScr
/// раньше RegisterHotKey. Новый ставим до снятия старого — без окна, где клавиша проскочит мимо.
fn rehook_keyboard() { rehook(&KB_HOOK, WH_KEYBOARD_LL, key_proc, !COMBOS.with(|c| c.borrow().is_empty())); }
fn rehook_mouse() { rehook(&HOOK, WH_MOUSE_LL, mouse_proc, MOUSE.with(Cell::get) != (false, false)); }

fn rehook(slot: &'static std::thread::LocalKey<Cell<HHOOK>>, kind: i32, f: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT, want: bool) {
    // SAFETY: низкоуровневый хук на потоке с циклом сообщений (этот)
    let new = if want { unsafe { SetWindowsHookExW(kind, Some(f), std::ptr::null_mut(), 0) } } else { std::ptr::null_mut() };
    if want && new.is_null() { return; } // не поставился — держим старый
    let old = slot.replace(new);
    // SAFETY: хук наш
    if !old.is_null() { unsafe { UnhookWindowsHookEx(old) }; }
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: windows_sys::Win32::Foundation::HWND, _: i32, _: i32, _: u32, _: u32) {
    rehook_keyboard();
    // новое окно ставит свой хук чуть позже, когда обработает активацию, — встаём над ним ещё раз
    if REHOOK_TIMER.with(Cell::get) == 0 {
        // SAFETY: разовый таймер потока, снимается в цикле сообщений
        REHOOK_TIMER.with(|t| t.set(unsafe { SetTimer(std::ptr::null_mut(), 0, 400, None) }));
    }
}

fn mods_now() -> u32 {
    let mut m = 0;
    if held(VK_CONTROL) { m |= MOD_CONTROL; }
    if held(VK_MENU) { m |= MOD_ALT; }
    if held(VK_SHIFT) { m |= MOD_SHIFT; }
    if held(VK_LWIN) || held(VK_RWIN) { m |= MOD_WIN; }
    m
}

/// Событие клавиши → (съесть ли, сработавшее действие). `pressed` — нажатые клавиши из сочетаний
/// и наше ли было нажатие.
fn key_step(combos: &[(Combo, Action)], pressed: &mut Vec<(u32, bool)>, vk: u32, down: bool, mods: u32) -> (bool, Option<Action>) {
    if !combos.iter().any(|(c, _)| c.vk == vk) { return (false, None); }
    let hit = combos.iter().find(|(c, _)| c.vk == vk && c.mods == mods).map(|(_, a)| *a);
    let was = pressed.iter().position(|&(k, _)| k == vk);
    match (down, was) {
        // нажатие всегда новое: отпускание могло до нас не дойти (Windows пропускает хук, пока его
        // переставляют), и «удержание» съело бы следующий снимок. Автоповтор гасит fire()
        (true, _) => {
            if let Some(i) = was { pressed.remove(i); }
            pressed.push((vk, hit.is_some()));
            (hit.is_some(), hit)
        }
        (false, Some(i)) => (pressed.remove(i).1, None),
        // отпускание без нажатия: часть клавиатур шлёт PrtScr только так. Остальные клавиши так срабатывать не должны:
        // нажали, чтобы назначить сочетание, — и отпускание сразу его запускало
        (false, None) if vk == VK_SNAPSHOT as u32 => (hit.is_some(), hit),
        (false, None) => (false, None),
    }
}

unsafe extern "system" fn key_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: для WH_KEYBOARD_LL lParam — KBDLLHOOKSTRUCT
        let k = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        let down = matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let (eat, action) = COMBOS.with(|c| PRESSED.with(|p| key_step(&c.borrow(), &mut p.borrow_mut(), k.vkCode, down, mods_now())));
        if let Some(a) = action {
            // пустое нажатие от нас: Windows разрешает выводить на передний план окно того, кто дал последний
            // ввод, — иначе оверлей откроется без фокуса и Esc уйдёт в чужое окно. Заодно при зажатом Win
            // не откроется «Пуск»
            tap_dummy();
            fire(a);
        }
        if eat { return 1; }
    }
    // SAFETY: передаём дальше по цепочке хуков
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
}

fn tap_dummy() {
    let key = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: 0xE8, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    let inputs = [key(0), key(KEYEVENTF_KEYUP)];
    // SAFETY: два готовых INPUT; 0xE8 не назначен ни одной клавише
    unsafe { SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
}

fn fire_id(id: i32) {
    let a = REGISTERED.with(|r| r.borrow().iter().find(|(i, _)| *i == id).map(|(_, a)| *a));
    if let Some(a) = a { fire(a); }
}

/// Выполнить на потоке горячих клавиш и дождаться результата.
fn on_worker<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    let w = WORKER.get().expect("hotkeys::start не вызван");
    let (tx, rx) = mpsc::channel();
    w.jobs.lock().unwrap().push(Box::new(move || { let _ = tx.send(f()); }));
    // SAFETY: поток жив всё время работы программы, очередь создана в start
    unsafe { PostThreadMessageW(w.thread, WM_JOB, 0, 0) };
    rx.recv().expect("поток горячих клавиш остановился")
}

/// Снять старые и зарегистрировать все непустые сочетания. Ошибка — у конкретного действия (занято, не разобрано).
pub fn register_all(h: &Hotkeys) -> Vec<(Action, Result<(), String>)> {
    let list: Vec<(Action, String)> = [
        (Action::Region, &h.region), (Action::Window, &h.window), (Action::Monitor, &h.monitor),
        (Action::Desktop, &h.desktop), (Action::Record, &h.record), (Action::Pause, &h.pause), (Action::Draw, &h.draw),
        (Action::Scroll, &h.scroll),
    ].into_iter().filter(|(_, s)| !s.trim().is_empty()).map(|(a, s)| (a, s.clone())).collect();
    on_worker(move || {
        unregister_here();
        let r = list.into_iter().enumerate().map(|(i, (a, s))| {
            let Some(c) = parse(&s) else { return (a, Err(format!("Не понимаю сочетание «{s}»"))) };
            if COMBOS.with(|cs| cs.borrow().iter().any(|(x, _)| *x == c)) { return (a, Err("Уже занято другим действием RustShoter".into())); }
            let id = i as i32 + 1;
            COMBOS.with(|cs| cs.borrow_mut().push((c, a)));
            // запасной путь, когда хук не видит клавиш (окно с правами выше наших). Не дали — сочетание
            // всё равно ловит хук, он стоит раньше чужих регистраций
            register(id, c, a);
            (a, Ok(()))
        }).collect();
        rehook_keyboard();
        r
    })
}

fn register(id: i32, c: Combo, a: Action) {
    // SAFETY: NULL-окно — WM_HOTKEY придёт в очередь этого потока
    if unsafe { RegisterHotKey(std::ptr::null_mut(), id, c.mods | MOD_NOREPEAT, c.vk) } != 0 {
        REGISTERED.with(|r| r.borrow_mut().push((id, a)));
    }
}

fn unregister_here() {
    REGISTERED.with(|r| for (id, _) in r.borrow_mut().drain(..) {
        // SAFETY: id зарегистрирован этим же потоком
        unsafe { UnregisterHotKey(std::ptr::null_mut(), id) };
    });
    COMBOS.with(|c| c.borrow_mut().clear());
    PRESSED.with(|p| p.borrow_mut().clear());
    rehook_keyboard();
}

pub fn unregister_all() { on_worker(unregister_here); }

/// Пока на экране рисуют, Esc — наш: ввод остаётся у чужого окна (показ слайдов), и закрыться по этому Esc оно не должно.
pub fn catch_esc(on: bool) {
    if WORKER.get().is_none() { return; } // в тестах потока нет
    on_worker(move || {
        let esc = Combo { mods: 0, vk: VK_ESCAPE as u32 };
        COMBOS.with(|c| {
            let mut c = c.borrow_mut();
            c.retain(|(_, a)| *a != Action::Esc);
            if on { c.push((esc, Action::Esc)); }
        });
        // хук временами клавишу не видит (рядом чужие хуки), поэтому и здесь нужен запасной путь
        REGISTERED.with(|r| r.borrow_mut().retain(|(_, a)| *a != Action::Esc));
        // SAFETY: id только наш; не зарегистрирован — вызов ничего не делает
        unsafe { UnregisterHotKey(std::ptr::null_mut(), ESC_ID) };
        if on { register(ESC_ID, esc, Action::Esc); }
        rehook_keyboard();
    });
}

/// ЛКМ+ПКМ одновременно: без модификаторов — скриншот области, с Ctrl+Shift — запись видео.
pub fn set_mouse_both(screenshot: bool, video: bool) {
    on_worker(move || {
        MOUSE.with(|m| m.set((screenshot, video)));
        rehook_mouse();
    });
}

fn held(vk: u16) -> bool {
    // SAFETY: чтение состояния клавиши
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

/// Состояние сочетания ЛКМ+ПКМ: когда нажата каждая кнопка и чьё нажатие съели.
#[derive(Clone, Copy, Default)]
struct Chord { left: Option<Instant>, right: Option<Instant>, eat_left: bool, eat_right: bool }

impl Chord {
    /// Одно событие мыши → (съесть ли его, сработавшее действие). Съедаем только нажатие второй кнопки
    /// и её же отпускание: первая кнопка программе уже досталась, её отпускание тоже должно дойти.
    fn step(&mut self, msg: u32, now: Instant, shot: bool, video: bool, ctrl_shift: bool) -> (bool, Option<Action>) {
        const CHORD_MS: u128 = 150;
        let left = matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONUP);
        match msg {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let other = if left { self.right } else { self.left };
                *(if left { &mut self.left } else { &mut self.right }) = Some(now);
                if !other.is_some_and(|t| now.duration_since(t).as_millis() <= CHORD_MS) { return (false, None); }
                let action = if ctrl_shift && video { Some(Action::Record) } else if !ctrl_shift && shot { Some(Action::Region) } else { None };
                if action.is_some() { *(if left { &mut self.eat_left } else { &mut self.eat_right }) = true; }
                (action.is_some(), action)
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                *(if left { &mut self.left } else { &mut self.right }) = None;
                (std::mem::take(if left { &mut self.eat_left } else { &mut self.eat_right }), None)
            }
            _ => (false, None),
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let (shot, video) = MOUSE.with(Cell::get);
        let mut c = DOWN.with(Cell::get);
        let (eat, action) = c.step(w as u32, Instant::now(), shot, video, held(VK_CONTROL) && held(VK_SHIFT));
        DOWN.with(|d| d.set(c));
        if let Some(a) = action { fire(a); }
        if eat { return 1; } // нажатие ушло на сочетание — программам под курсором его не отдаём
    }
    // SAFETY: передаём дальше по цепочке хуков
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Hotkeys;

    #[test]
    fn parse_roundtrip() {
        for s in ["PrtScr", "Alt+PrtScr", "Ctrl+Shift+PrtScr", "Shift+Pause", "Ctrl+Shift+D", "Win+F12", "Ctrl+Alt+7"] {
            assert_eq!(format(&parse(s).unwrap()), s);
        }
    }

    #[test]
    fn parse_normalizes_order() { assert_eq!(format(&parse("Shift+Ctrl+d").unwrap()), "Ctrl+Shift+D"); }

    #[test]
    fn parse_rejects() {
        assert!(parse("").is_none());
        assert!(parse("Ctrl+").is_none());
        assert!(parse("Ctrl+Банан").is_none());
        assert!(parse("Ctrl+Shift").is_none());
    }

    #[test]
    fn chord_eats_only_second_button() {
        let t0 = Instant::now();
        let ms = |n| t0 + std::time::Duration::from_millis(n);
        let mut c = Chord::default();
        // левая нажата — уходит программе
        assert_eq!(c.step(WM_LBUTTONDOWN, ms(0), true, false, false), (false, None));
        // правая через 50 мс — сочетание, её нажатие съедаем
        assert_eq!(c.step(WM_RBUTTONDOWN, ms(50), true, false, false), (true, Some(Action::Region)));
        // отпускание левой программе нужно, иначе у неё «залипнет» кнопка
        assert_eq!(c.step(WM_LBUTTONUP, ms(90), true, false, false).0, false);
        // отпускание правой — съедаем, раз съели её нажатие
        assert_eq!(c.step(WM_RBUTTONUP, ms(100), true, false, false).0, true);
        // дальше обычный клик правой не трогаем
        assert_eq!(c.step(WM_RBUTTONDOWN, ms(900), true, false, false), (false, None));
        assert_eq!(c.step(WM_RBUTTONUP, ms(950), true, false, false).0, false);
    }

    #[test]
    fn modifier_only_is_none() {
        assert!(from_key_event(MOD_CONTROL, VK_CONTROL as u32).is_none());
        assert!(from_key_event(0, VK_LSHIFT as u32).is_none());
        assert_eq!(format(&from_key_event(MOD_CONTROL, VK_SNAPSHOT as u32).unwrap()), "Ctrl+PrtScr");
    }

    #[test]
    fn typing_keys_need_a_modifier() {
        for vk in [0x20, 0x31, 0x51] {
            assert!(from_key_event(0, vk).is_none() && from_key_event(MOD_SHIFT, vk).is_none(), "{vk:#x} нужна для набора текста");
            assert!(from_key_event(MOD_CONTROL | MOD_SHIFT, vk).is_some());
        }
        assert!(from_key_event(0, VK_F9 as u32).is_some() && from_key_event(0, VK_PAUSE as u32).is_some());
    }

    // Регистрации глобальны для процесса: тесты с ними не должны идти параллельно.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn register_conflict_reports() {
        let _g = SERIAL.lock().unwrap();
        start(|_| {});
        let c = parse("Ctrl+Alt+F23").unwrap();
        // чужая регистрация того же сочетания — на этом потоке, без окна
        assert_ne!(unsafe { RegisterHotKey(std::ptr::null_mut(), 0x7000, c.mods, c.vk) }, 0);
        let hk = Hotkeys { region: "Ctrl+Alt+F23".into(), window: "Ctrl+Alt+F22".into(), ..Hotkeys::default() };
        let r = register_all(&hk);
        unsafe { UnregisterHotKey(std::ptr::null_mut(), 0x7000) };
        unregister_all();
        // занято чужой регистрацией — не ошибка: сочетание всё равно ловит клавиатурный хук
        assert!(r.iter().all(|(_, e)| e.is_ok()));
        // одно сочетание на два действия сработало бы только у первого
        let r = register_all(&Hotkeys { region: "Ctrl+Alt+F23".into(), window: "Ctrl+Alt+F23".into(), ..Hotkeys::default() });
        unregister_all();
        assert_eq!(r.iter().filter(|(_, e)| e.is_err()).map(|(a, _)| *a).collect::<Vec<_>>(), [Action::Window]);
    }

    #[test]
    fn bad_combo_reports() {
        let _g = SERIAL.lock().unwrap();
        start(|_| {});
        let hk = Hotkeys { region: "Ctrl+Банан".into(), window: String::new(), monitor: String::new(), desktop: String::new(), record: String::new(), pause: String::new(), draw: String::new(), scroll: String::new() };
        let r = register_all(&hk);
        unregister_all();
        assert!(r[0].1.is_err());
    }

    /// Чужой хук (как у RDP) ест клавишу, а наш, поставленный позже, всё равно получает её первым.
    /// Жмёт настоящие клавиши на рабочем столе — запуск вручную: cargo test --release -- --ignored beats
    #[test]
    #[ignore]
    fn beats_foreign_keyboard_hook() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static HITS: AtomicU32 = AtomicU32::new(0);
        static FOREIGN: AtomicU32 = AtomicU32::new(0);
        let _g = SERIAL.lock().unwrap();
        unsafe extern "system" fn eat_f20(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
            let k = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
            if code == HC_ACTION as i32 && k.vkCode == VK_F20 as u32 { FOREIGN.fetch_add(1, Ordering::SeqCst); return 1; }
            unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
        }
        // «RDP»: свой поток с хуком, который съедает F20
        std::thread::spawn(|| unsafe {
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(eat_f20), std::ptr::null_mut(), 0);
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {}
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        start(|a| if a == Action::Region { HITS.fetch_add(1, Ordering::SeqCst); });
        let hk = Hotkeys { region: "F20".into(), window: String::new(), monitor: String::new(), desktop: String::new(), record: String::new(), pause: String::new(), draw: String::new(), scroll: String::new() };
        register_all(&hk);
        let key = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_F20, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
        unsafe { SendInput(2, [key(0), key(KEYEVENTF_KEYUP)].as_ptr(), std::mem::size_of::<INPUT>() as i32) };
        std::thread::sleep(std::time::Duration::from_millis(300));
        unregister_all();
        assert_eq!(HITS.load(Ordering::SeqCst), 1, "снимок сработал ровно один раз");
        assert_eq!(FOREIGN.load(Ordering::SeqCst), 0, "чужой хук клавишу не увидел");
    }

    #[test]
    fn esc_has_second_way_while_drawing() {
        let _g = SERIAL.lock().unwrap();
        start(|_| {});
        // занять Esc со своего потока получается, только если он свободен
        let free = || unsafe {
            let ok = RegisterHotKey(std::ptr::null_mut(), 1, MOD_NOREPEAT, VK_ESCAPE as u32) != 0;
            if ok { UnregisterHotKey(std::ptr::null_mut(), 1); }
            ok
        };
        assert!(free(), "Esc занят другой программой");
        catch_esc(true);
        assert!(!free(), "пока рисуют, Esc зарегистрирован в Windows");
        catch_esc(true);
        catch_esc(false);
        assert!(free(), "рисовать закончили — Esc снова у всех");
    }

    #[test]
    fn key_hook_steps() {
        let prt = VK_SNAPSHOT as u32;
        let combos = [(parse("PrtScr").unwrap(), Action::Region), (parse("Alt+PrtScr").unwrap(), Action::Window)];
        let mut p = Vec::new();
        // нажатие — снимок, отпускание тоже наше
        assert_eq!(key_step(&combos, &mut p, prt, true, 0), (true, Some(Action::Region)));
        assert_eq!(key_step(&combos, &mut p, prt, false, 0), (true, None));
        // отпускание потерялось — следующее нажатие всё равно снимок, а не «удержание»
        assert_eq!(key_step(&combos, &mut p, prt, true, 0), (true, Some(Action::Region)));
        assert_eq!(key_step(&combos, &mut p, prt, true, 0), (true, Some(Action::Region)));
        assert_eq!(key_step(&combos, &mut p, prt, false, 0), (true, None));
        // модификатор выбирает своё действие; отпустили Alt раньше PrtScr — отпускание всё равно съедаем
        assert_eq!(key_step(&combos, &mut p, prt, true, MOD_ALT), (true, Some(Action::Window)));
        assert_eq!(key_step(&combos, &mut p, prt, false, 0), (true, None));
        // клавиатура шлёт только отпускание
        assert_eq!(key_step(&combos, &mut p, prt, false, 0), (true, Some(Action::Region)));
        // чужое сочетание проходит целиком, и его отпускание без Ctrl снимком не становится
        assert_eq!(key_step(&combos, &mut p, prt, true, MOD_CONTROL), (false, None));
        assert_eq!(key_step(&combos, &mut p, prt, false, 0), (false, None));
        assert_eq!(key_step(&combos, &mut p, 0x41, true, 0), (false, None));
        assert!(p.is_empty());
        // F9 только что назначили в настройках: её отпускание — ещё не команда
        let f9 = [(parse("F9").unwrap(), Action::Record)];
        assert_eq!(key_step(&f9, &mut p, VK_F9 as u32, false, 0), (false, None));
        assert_eq!(key_step(&f9, &mut p, VK_F9 as u32, true, 0), (true, Some(Action::Record)));
    }

    #[test]
    fn empty_hotkey_is_skipped() {
        let _g = SERIAL.lock().unwrap();
        start(|_| {});
        let hk = Hotkeys { region: String::new(), window: "Ctrl+Alt+F21".into(), monitor: String::new(), desktop: String::new(), record: String::new(), pause: String::new(), draw: String::new(), scroll: String::new() };
        let r = register_all(&hk);
        unregister_all();
        assert_eq!(r.len(), 1);
    }
}
