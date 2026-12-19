//! Значок в трее, меню, уведомления и один экземпляр программы. Win32 напрямую (схема из NetRusty):
//! окно-невидимка ловит клики по значку и просьбу второго экземпляра открыть настройки.
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[path = "tray_actions.rs"] mod commands;
pub use commands::TrayCmd;
use commands::{MENU, MODES};
#[path = "tray_menu.rs"] mod themed_menu;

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
    // найденная новая версия: тогда в меню появляется пункт «Доступна версия …»
    static UPDATE: RefCell<Option<String>> = const { RefCell::new(None) };
}
static MUTEX: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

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
        if m.is_null() { return true; }
        if GetLastError() != ERROR_ALREADY_EXISTS { MUTEX.store(m, Ordering::Relaxed); return true; }
        CloseHandle(m);
        let class = wide(CLASS);
        let h = FindWindowW(class.as_ptr(), null());
        if !h.is_null() {
            AllowSetForegroundWindow(ASFW_ANY);
            PostMessageW(h, WM_SHOW, 0, 0);
        }
        false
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
pub fn set_update(version: Option<String>) { UPDATE.with(|u| *u.borrow_mut() = version); }

/// Попросить уже запущенную копию выйти и подождать до 3 с, пока её окно исчезнет.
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
        if p.is_null() { std::thread::sleep(Duration::from_secs(3)); return; }
        // за 3 с не закрылась — значит, зависла (так бывало на Windows 10): завершаем сами
        if WaitForSingleObject(p, 3000) != 0 { TerminateProcess(p, 0); WaitForSingleObject(p, 2000); }
        CloseHandle(p);
    }
}

/// Перед запуском новой версии: иначе она увидит занятый мьютекс и закроется.
pub fn release() {
    let m = MUTEX.swap(null_mut(), Ordering::Relaxed);
    // SAFETY: хэндл наш, закрывается один раз (swap)
    if !m.is_null() { unsafe { CloseHandle(m); } }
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
        for m in [WM_SHOW, WM_EXIT, taskbar] { ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, null_mut()); }
        set_icon(h, NIM_ADD);
    }
}

/// Галочка «Тихий режим» в меню.
pub fn set_silent(on: bool) { SILENT.with(|s| s.set(on)); }

/// Идёт запись видео — в значке трея загорается красная точка.
pub fn set_recording(on: bool) {
    if RECORDING.with(|r| r.replace(on)) == on { return; }
    let h = WND.with(Cell::get);
    // SAFETY: окно-невидимка наше, значок уже добавлен
    if !h.is_null() { unsafe { set_icon(h, NIM_MODIFY) }; }
}

/// Светлая панель задач → тёмный значок, тёмная → белый; и тема меню трея.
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
    // id из build.rs: 2/3 — белый/чёрный, 4/5 — они же с красной точкой записи
    let id: usize = if light_taskbar() { 3 } else { 2 } + if RECORDING.with(Cell::get) { 2 } else { 0 };
    // SAFETY: иконки положены в ресурсы build.rs; размер — как у значков трея
    d.hIcon = unsafe { LoadImageW(GetModuleHandleW(null()), id as _, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0) } as _;
    put(&mut d.szTip, "RustShoter");
    unsafe { Shell_NotifyIconW(op, &d) };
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

/// Убрать значок при выходе: иначе он висит в трее до наведения мыши.
/// Новая копия уже запущена — эта уходит сразу: значок из трея и конец процесса,
/// без разбора окон и видеокарты (на нём старая версия, бывало, подвисала).
/// Убрать значок и завершиться сразу. Не через обычный выход: на Windows 10 он зависал при выгрузке
/// библиотек (видеодрайвер), и окно оставалось «Не отвечает». Настройки уже на диске — пишутся при каждом изменении.
pub fn exit_now() -> ! {
    remove();
    // SAFETY: завершаем свой же процесс
    unsafe { windows_sys::Win32::System::Threading::TerminateProcess(windows_sys::Win32::System::Threading::GetCurrentProcess(), 0) };
    std::process::exit(0)
}

pub fn remove() {
    let h = WND.with(Cell::get);
    // SAFETY: тот же значок, что добавлен в install
    if !h.is_null() { unsafe { Shell_NotifyIconW(NIM_DELETE, &data(h)) }; }
}

/// Команду выполняем после текущего сообщения: изнутри оконной процедуры Slint не трогаем.
fn send(cmd: TrayCmd) {
    slint::Timer::single_shot(Duration::ZERO, move || HANDLER.with(|h| if let Some(f) = h.borrow().as_ref() { f(cmd) }));
}

/// Меню в цвет панели задач, как у значков Windows. Документированного способа нет: uxtheme.dll
/// по номерам — 135 SetPreferredAppMode (2 — тёмные, 3 — светлые), 136 FlushMenuThemes. Нет функций — меню светлое.
fn theme_menus() {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let dll = wide("uxtheme.dll");
    // SAFETY: системная библиотека; сигнатуры функций по номерам стабильны с Windows 10 1903
    unsafe {
        let m = LoadLibraryW(dll.as_ptr());
        if m.is_null() { return; }
        if let Some(f) = GetProcAddress(m, 135usize as *const u8) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(if light_taskbar() { 3 } else { 2 });
        }
        if let Some(f) = GetProcAddress(m, 136usize as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

unsafe fn menu(h: HWND) {
    let high_contrast = themed_menu::system_menu_required();
    if !high_contrast {
        let mut anchor = POINT { x: 0, y: 0 };
        // SAFETY: local output pointer; no settings or input changes.
        unsafe { GetCursorPos(&mut anchor); }
        let state = themed_menu::State { dark: crate::settings_ui::ui_dark(),
            silent: SILENT.with(Cell::get), recording: RECORDING.with(Cell::get), can_install: CAN_INSTALL.with(Cell::get) };
        let keys = crate::settings_ui::hotkey_list(&crate::flow::settings().hotkeys);
        // SAFETY: owner belongs to this UI thread; existing commands are dispatched after dismissal.
        if let Ok(command) = unsafe { themed_menu::show(windows::Win32::Foundation::HWND(h), windows::Win32::Foundation::POINT { x: anchor.x, y: anchor.y }, state, keys, UPDATE.with(|u| u.borrow().clone())) } {
            if let Some(command) = command { send(command); }
            return;
        }
        theme_menus();
    }
    unsafe {
        let m = CreatePopupMenu();
        let keys = crate::settings_ui::hotkey_list(&crate::flow::settings().hotkeys);
        // после таба — сочетание справа
        let with_key = |text: &str, key: Option<usize>| match key.map(|k| &keys[k]) { Some(k) if !k.is_empty() => format!("{text}\t{k}"), _ => text.to_string() };
        for &(id, text, cmd, key) in MENU {
            if id == 0 { AppendMenuW(m, MF_SEPARATOR, 0, null()); continue; }
            if cmd == Some(TrayCmd::Install) && !CAN_INSTALL.with(Cell::get) { continue; }
            let update = UPDATE.with(|u| u.borrow().clone());
            if cmd == Some(TrayCmd::Update) && update.is_none() { continue; }
            let checked = cmd == Some(TrayCmd::ToggleSilent) && SILENT.with(Cell::get);
            // во время записи тот же пункт её останавливает — и называется так
            let t = wide(&if cmd == Some(TrayCmd::Video) && RECORDING.with(Cell::get) { with_key("Остановить запись", key) }
                else if let (Some(TrayCmd::Update), Some(v)) = (cmd, &update) { format!("Доступна версия {v}") } else { with_key(text, key) });
            AppendMenuW(m, MF_STRING | if checked { MF_CHECKED } else { 0 }, id, t.as_ptr());
            if id == commands::TILES {
                let sub = CreatePopupMenu();
                for &(mid, mtext, _, mkey) in MODES { let mt = wide(&with_key(mtext, mkey)); AppendMenuW(sub, MF_STRING, mid, mt.as_ptr()); }
                let st = wide("Режим скриншота");
                AppendMenuW(m, MF_POPUP, sub as usize, st.as_ptr());
            }
        }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(h); // без этого меню не закрывается кликом мимо
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, null()) as usize;
        DestroyMenu(m);
        PostMessageW(h, WM_NULL, 0, 0); // MSDN: иначе меню при следующем вызове может не закрыться
        if let Some(cmd) = commands::find(id).and_then(|e| e.2) { send(cmd); }
    }
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(msg, WM_MEASUREITEM | WM_DRAWITEM) {
        // SAFETY: these messages provide the matching Win32 owner-draw structures.
        if let Some(result) = unsafe { themed_menu::handle(msg, windows::Win32::Foundation::LPARAM(l)) } { return result.0; }
    }
    match msg {
        WM_SHOW => send(TrayCmd::Settings),
        WM_EXIT => send(TrayCmd::Quit),
        WM_TRAY => match l as u32 {
            WM_LBUTTONUP => send(TrayCmd::Click),
            WM_RBUTTONUP => unsafe { menu(h) },
            // NIN_BALLOONUSERCLICK
            0x405 => if let Some(f) = TOAST_FILE.with(|f| f.borrow_mut().take()) { crate::actions::show_in_folder(&f); },
            _ => {}
        },
        WM_SETTINGCHANGE => unsafe { set_icon(h, NIM_MODIFY) }, // могла смениться тема панели задач
        m if m != 0 && m == TASKBAR.with(Cell::get) => unsafe { set_icon(h, NIM_ADD) },
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}
