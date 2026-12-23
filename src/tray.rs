//! Значок в трее, меню, уведомления и один экземпляр программы. Win32 напрямую (схема из NetRusty):
//! окно-невидимка ловит клики по значку и просьбу второго экземпляра открыть настройки.
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[path = "tray_actions.rs"] mod commands;
pub use commands::TrayCmd;
use commands::MENU;

const CLASS: &str = "RustShoter.tray";
const WM_TRAY: u32 = WM_APP + 1;
/// Второй экземпляр просит первый открыть настройки.
const WM_SHOW: u32 = WM_APP + 2;
/// Просьба выйти от `--uninstall`.
const WM_EXIT: u32 = WM_APP + 3;

thread_local! {
    static HANDLER: RefCell<Option<Box<dyn Fn(TrayCmd)>>> = const { RefCell::new(None) };
    static WND: Cell<HWND> = const { Cell::new(null_mut()) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
    static SILENT: Cell<bool> = const { Cell::new(false) };
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    static CAN_INSTALL: Cell<bool> = const { Cell::new(false) };
}
static MUTEX: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

use rustshoter::settings::TrayClick;
use rustshoter::winsys::wide;

fn put(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst.iter_mut().zip(s.encode_utf16().take(n).chain(std::iter::repeat(0))) { *d = c; }
}

fn data(h: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW — простая C-структура, нули в ней допустимы
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    (d.cbSize, d.hWnd, d.uID) = (size_of::<NOTIFYICONDATAW>() as u32, h, 1);
    d
}

/// false — программа уже запущена: у неё открыты настройки, этому экземпляру надо выйти.
pub fn single() -> bool {
    let name = wide("RustShoter.single");
    // SAFETY: имя — строка с NUL, атрибуты по умолчанию
    unsafe {
        let m = CreateMutexW(null(), 0, name.as_ptr());
        // «нет доступа» — мьютекс держит копия с правами выше наших
        let busy = GetLastError() == if m.is_null() { ERROR_ACCESS_DENIED } else { ERROR_ALREADY_EXISTS };
        if !busy { MUTEX.store(m, Ordering::Relaxed); return true; }
        if !m.is_null() { CloseHandle(m); }
    }
    ask_to_show();
    false
}

/// Попросить запущенную копию открыть настройки; false — её пока нет.
pub fn ask_to_show() -> bool {
    let class = wide(CLASS);
    // SAFETY: имя класса — строка с NUL
    unsafe {
        let h = FindWindowW(class.as_ptr(), null());
        if h.is_null() { return false; }
        AllowSetForegroundWindow(ASFW_ANY);
        PostMessageW(h, WM_SHOW, 0, 0) != 0
    }
}

/// Уже запущена копия (с любыми правами: окно трея видно всем).
pub fn running() -> bool {
    let class = wide(CLASS);
    // SAFETY: имя класса — строка с NUL
    !unsafe { FindWindowW(class.as_ptr(), null()) }.is_null()
}

/// Подождать до 10 с, пока прошлая копия уйдёт (её перезапускают с правами администратора).
pub fn wait_gone() {
    for _ in 0..100 {
        if !running() { return; }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Показывать ли в меню «Установить в систему».
pub fn set_can_install(on: bool) { CAN_INSTALL.with(|c| c.set(on)); }
pub fn can_install() -> bool { CAN_INSTALL.with(Cell::get) }

/// Пункты для показа: номер, текст, сочетание, включён ли («Тихий режим», идёт запись); номер 0 — черта.
/// `full` — всё меню, иначе только способы съёмки, то есть всё до первой черты.
pub fn rows(full: bool) -> Vec<(usize, String, String, bool)> {
    let keys = crate::settings_ui::hotkey_list(&crate::flow::settings().hotkeys);
    let recording = RECORDING.with(Cell::get);
    MENU.iter()
        .take_while(|(id, ..)| full || *id != 0)
        .filter(|(_, _, cmd, _)| *cmd != Some(TrayCmd::Install) || can_install())
        .map(|&(id, text, cmd, key)| {
            // во время записи тот же пункт её останавливает — и называется так
            let stop = cmd == Some(TrayCmd::Video) && recording;
            let on = stop || cmd == Some(TrayCmd::ToggleSilent) && SILENT.with(Cell::get);
            (id, if stop { "Остановить запись" } else { text }.to_string(), key.map_or(String::new(), |k| keys[k].clone()), on)
        }).collect()
}

/// Команда пункта меню.
pub fn command(id: usize) -> Option<TrayCmd> { MENU.iter().find(|r| r.0 == id && id != 0).and_then(|r| r.2) }

/// Попросить уже запущенную копию выйти и подождать до 10 с: она может дописывать видео.
pub fn ask_running_to_quit() {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
    let class = wide(CLASS);
    // ждём сам процесс, а не окно: окно исчезает раньше, чем отпускается мьютекс единственной копии
    // SAFETY: имя класса — строка с NUL; хэндл процесса закрываем в конце
    unsafe {
        let h = FindWindowW(class.as_ptr(), null());
        if h.is_null() { return; }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        let p = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
        PostMessageW(h, WM_EXIT, 0, 0);
        if p.is_null() { return wait_gone(); }
        // не закрылась — значит, зависла (так бывало на Windows 10): завершаем сами
        if WaitForSingleObject(p, 10_000) != 0 { TerminateProcess(p, 0); WaitForSingleObject(p, 2000); }
        CloseHandle(p);
    }
}

/// Уступить место новой копии и выйти. Возврат — только если она не запустилась: текст ошибки, а мы работаем дальше.
pub fn hand_over(start: impl FnOnce() -> Result<(), String>) -> String {
    // мьютекс отпускаем заранее, иначе новая копия решит, что она вторая, и закроется
    let m = MUTEX.swap(null_mut(), Ordering::Relaxed);
    // SAFETY: хэндл наш, закрывается один раз (swap)
    if !m.is_null() { unsafe { CloseHandle(m); } }
    let Err(e) = start() else { exit_now() };
    single();
    e
}

/// Окно-невидимка и значок; вызывать в потоке UI. Команды приходят в `on_cmd` после текущего сообщения.
pub fn install(on_cmd: impl Fn(TrayCmd) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(on_cmd)));
    let (class, tb) = (wide(CLASS), wide("TaskbarCreated"));
    // SAFETY: строки живут до конца вызовов, класс регистрируется один раз за запуск
    unsafe {
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(0, class.as_ptr(), null(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
        WND.with(|w| w.set(h));
        let taskbar = RegisterWindowMessageW(tb.as_ptr());
        TASKBAR.with(|t| t.set(taskbar));
        // с правами администратора: иначе UIPI не пропустит команды от обычной копии и пересоздание значка
        for m in [WM_SHOW, WM_EXIT, taskbar, WM_SETTINGCHANGE] { ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, null_mut()); }
        set_icon(h, NIM_ADD);
    }
}

/// Тихий режим: галочка в меню, луна и подпись у значка — иначе PrtScr кажется сломанным.
pub fn set_silent(on: bool) { if SILENT.with(|s| s.replace(on)) != on { redraw_icon(); } }

/// Идёт запись видео — в значке трея загорается красная точка.
pub fn set_recording(on: bool) {
    if RECORDING.with(|r| r.replace(on)) != on { redraw_icon(); }
}

fn redraw_icon() {
    let h = WND.with(Cell::get);
    // SAFETY: окно-невидимка наше, значок уже добавлен
    if !h.is_null() { unsafe { set_icon(h, NIM_MODIFY) }; }
}

/// Светлая панель задач → тёмный значок, тёмная → белый.
fn light_taskbar() -> bool {
    let (key, val) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("SystemUsesLightTheme"));
    let (mut v, mut n) = (0u32, 4u32);
    // SAFETY: буфер на 4 байта под DWORD
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut n) };
    r == 0 && v == 1
}

unsafe fn set_icon(h: HWND, op: u32) {
    let mut d = data(h);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    // id из build.rs: 2/3 — белый/чёрный, 4/5 — они же с красной точкой записи, 6/7 — с луной тихого режима
    let (add, tip) = if RECORDING.with(Cell::get) { (2, "RustShoter: идёт запись") } else if SILENT.with(Cell::get) { (4, "RustShoter: тихий режим") } else { (0, "RustShoter") };
    let id: usize = if light_taskbar() { 3 } else { 2 } + add;
    // SAFETY: иконки положены в ресурсы build.rs; размер — как у значков трея
    d.hIcon = unsafe { LoadImageW(GetModuleHandleW(null()), id as _, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0) } as _;
    put(&mut d.szTip, tip);
    unsafe {
        // при входе в Windows панель задач бывает ещё занята — значок добавим чуть позже
        if Shell_NotifyIconW(op, &d) == 0 && op == NIM_ADD { SetTimer(h, 1, 2000, None); }
        DestroyIcon(d.hIcon);
    }
}

thread_local! {
    /// Файл, который покажет Проводник по клику на последнее уведомление.
    static TOAST_FILE: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Уведомление; клик по нему открывает папку с выделенным файлом.
pub fn toast_file(title: &str, text: &str, file: std::path::PathBuf) {
    toast(title, text);
    TOAST_FILE.with(|f| *f.borrow_mut() = Some(file));
}

/// Уведомление у значка; без значка — молча ничего.
pub fn toast(title: &str, text: &str) {
    rustshoter::log::line(&format!("уведомление «{title}»: {}", text.replace('\n', " / ")));
    TOAST_FILE.with(|f| *f.borrow_mut() = None);
    let h = WND.with(Cell::get);
    if h.is_null() { return; }
    let mut d = data(h);
    (d.uFlags, d.dwInfoFlags) = (NIF_INFO, NIIF_INFO);
    put(&mut d.szInfoTitle, title);
    put(&mut d.szInfo, text);
    // SAFETY: d заполнена для нашего окна и значка
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// Дописать видео, убрать значок и завершиться сразу. Не через обычный выход: на Windows 10 он зависал при выгрузке
/// библиотек (видеодрайвер), и окно оставалось «Не отвечает». Настройки уже на диске — пишутся при каждом изменении.
pub fn exit_now() -> ! {
    crate::record_ui::finish_now();
    remove();
    // SAFETY: завершаем свой же процесс
    unsafe { windows_sys::Win32::System::Threading::TerminateProcess(windows_sys::Win32::System::Threading::GetCurrentProcess(), 0) };
    std::process::exit(0)
}

/// Убрать значок: иначе он висит в трее до наведения мыши.
fn remove() {
    let h = WND.with(Cell::get);
    // SAFETY: тот же значок, что добавлен в install
    if !h.is_null() { unsafe { Shell_NotifyIconW(NIM_DELETE, &data(h)) }; }
}

/// Команду выполняем после текущего сообщения: изнутри оконной процедуры Slint не трогаем.
pub fn send(cmd: TrayCmd) {
    slint::Timer::single_shot(Duration::ZERO, move || HANDLER.with(|h| if let Some(f) = h.borrow().as_ref() { f(cmd) }));
}

/// Высокая контрастность: цвета там задаёт Windows — показываем её собственное меню.
fn high_contrast() -> bool {
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    // SAFETY: простая C-структура, размер указан
    unsafe {
        let mut h: HIGHCONTRASTW = std::mem::zeroed();
        h.cbSize = size_of::<HIGHCONTRASTW>() as u32;
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, h.cbSize, (&mut h as *mut HIGHCONTRASTW).cast(), 0) != 0 && h.dwFlags & HCF_HIGHCONTRASTON != 0
    }
}

unsafe fn system_menu(h: HWND, full: bool) {
    unsafe {
        let m = CreatePopupMenu();
        for (id, text, key, on) in rows(full) {
            if id == 0 { AppendMenuW(m, MF_SEPARATOR, 0, null()); continue; }
            // после таба — сочетание справа
            let t = wide(&if key.is_empty() { text } else { format!("{text}\t{key}") });
            AppendMenuW(m, MF_STRING | if on { MF_CHECKED } else { 0 }, id, t.as_ptr());
        }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(h); // без этого меню не закрывается кликом мимо
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, null()) as usize;
        DestroyMenu(m);
        PostMessageW(h, WM_NULL, 0, 0); // MSDN: иначе меню при следующем вызове может не закрыться
        if let Some(cmd) = command(id) { send(cmd); }
    }
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SHOW => send(TrayCmd::Settings),
        WM_EXIT => send(TrayCmd::Quit),
        WM_TRAY => match l as u32 {
            WM_LBUTTONUP if high_contrast() && crate::flow::settings().tray_click == TrayClick::ShowPanel => unsafe { system_menu(h, false) },
            WM_LBUTTONUP => send(TrayCmd::Click),
            WM_RBUTTONUP => if high_contrast() { unsafe { system_menu(h, true) } } else { send(TrayCmd::Menu) },
            // NIN_BALLOONUSERCLICK
            0x405 => if let Some(f) = TOAST_FILE.with(|f| f.borrow_mut().take()) { crate::actions::show_in_folder(&f); },
            _ => {}
        },
        WM_SETTINGCHANGE => unsafe { set_icon(h, NIM_MODIFY) }, // могла смениться тема панели задач
        WM_TIMER => unsafe { KillTimer(h, w); set_icon(h, NIM_ADD) },
        // Windows выключается: на видео есть несколько секунд, потом процесс убьют
        WM_ENDSESSION => if w != 0 { crate::record_ui::finish_now(); },
        // сон (PBT_APMSUSPEND): без паузы в видео попали бы все часы простоя
        WM_POWERBROADCAST => {
            if w == 4 { crate::record_ui::pause_for_sleep(); }
            return 1;
        }
        m if m != 0 && m == TASKBAR.with(Cell::get) => unsafe { set_icon(h, NIM_ADD) },
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_rows_follow_state() {
        let ids = |full| rows(full).iter().map(|r| r.0).collect::<Vec<_>>();
        assert_eq!(ids(false), [21, 22, 23, 24, 16, 2, 15], "левая кнопка — только съёмка");
        assert!(ids(true).ends_with(&[0, 8]) && !ids(true).contains(&9), "установленной программе не предлагаем установку");
        SILENT.with(|s| s.set(true));
        RECORDING.with(|r| r.set(true));
        let on: Vec<_> = rows(true).into_iter().filter(|r| r.3).map(|r| r.1).collect();
        assert_eq!(on, ["Остановить запись", "Тихий режим"]);
        // у каждого пункта есть команда
        assert!(rows(true).iter().all(|r| r.0 == 0 || command(r.0).is_some()));
    }
}
