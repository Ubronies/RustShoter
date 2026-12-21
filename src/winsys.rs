//! Мелкие обёртки над Windows: известные папки, автозапуск, перехват PrtScr Ножницами.
use std::io;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Pictures, FOLDERID_ProgramFiles, FOLDERID_RoamingAppData, FOLDERID_Videos, SHGetKnownFolderPath};
use windows_sys::core::GUID;

/// Строка для WinAPI: UTF-16 с нулём на конце.
pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

fn known_folder(id: &GUID) -> PathBuf {
    let mut p = null_mut();
    // SAFETY: p заполняет Shell, освобождаем CoTaskMemFree в любом случае (так велит MSDN)
    unsafe {
        let ok = SHGetKnownFolderPath(id, 0, null_mut(), &mut p) == 0;
        let path = if ok {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            Some(PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, len))))
        } else { None };
        CoTaskMemFree(p.cast());
        // нарочно: без Shell (служба, урезанная система) — профиль пользователя
        path.unwrap_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()))
    }
}

pub fn known_folder_pictures() -> PathBuf { known_folder(&FOLDERID_Pictures) }
pub fn known_folder_videos() -> PathBuf { known_folder(&FOLDERID_Videos) }
pub fn known_folder_local_appdata() -> PathBuf { known_folder(&FOLDERID_LocalAppData) }
/// Не из переменной окружения: её пользователь может подменить, а сюда ставит копия с правами администратора.
pub fn known_folder_program_files() -> PathBuf { known_folder(&FOLDERID_ProgramFiles) }
/// %APPDATA% от самой Windows: переменная окружения у процесса бывает странной (MSIX-песочница).
pub fn known_folder_roaming_appdata() -> PathBuf { known_folder(&FOLDERID_RoamingAppData) }

/// Записать файл и дождаться диска: после внезапного выключения он не окажется пустым.
pub fn write_file(p: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = std::fs::File::create(p)?;
    io::Write::write_all(&mut f, bytes)?;
    f.sync_all()
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const KEYBOARD: &str = r"Control Panel\Keyboard";
const SNIP: &str = "PrintScreenKeyForSnippingEnabled";

fn check(r: u32) -> io::Result<()> {
    if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r as i32)) }
}

/// Автозапуск через HKCU\...\Run; путь — к текущему exe, в кавычках.
pub fn set_autostart(on: bool) -> io::Result<()> {
    let (key, name) = (wide(RUN), wide("RustShoter"));
    // SAFETY: строки с NUL живут до конца вызова
    unsafe {
        if !on {
            let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
            return if r == 2 /* ERROR_FILE_NOT_FOUND */ { Ok(()) } else { check(r) };
        }
        let exe = std::env::current_exe()?;
        let val = wide(&format!("\"{}\"", exe.display()));
        check(RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, val.as_ptr().cast(), (val.len() * 2) as u32))
    }
}

/// Windows 10: сборка ниже 22000 (11-я так и осталась «10.0» в номере версии).
pub fn is_win10() -> bool {
    let (key, val) = (wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), wide("CurrentBuildNumber"));
    let mut buf = [0u16; 16];
    let mut n = (buf.len() * 2) as u32;
    // SAFETY: буфер на 16 UTF-16 символов, размер в байтах передан
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut n) };
    let build: u32 = String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]).parse().unwrap_or(22000);
    r == 0 && build < 22000
}

/// Windows отдаёт PrtScr Ножницам («Использовать клавишу PRINT SCREEN для открытия захвата экрана»).
pub fn snipping_prtscr_enabled() -> bool {
    let (key, val) = (wide(KEYBOARD), wide(SNIP));
    let (mut v, mut n) = (0u32, 4u32);
    // SAFETY: буфер на 4 байта под DWORD
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut n) };
    // без значения функция включена по умолчанию только на Windows 11
    if r == 0 { v == 1 } else { !is_win10() }
}

/// Уровень белого для SDR-контента на мониторе (ползунок «Яркость SDR-контента»), в единицах scRGB
/// (1.0 = 80 нит). Монитор — GDI-имя вида `\\.\DISPLAY1`. Не нашли или HDR выключен — 1.0.
pub fn sdr_white_level(gdi_device: &str) -> f32 {
    use windows_sys::Win32::Devices::Display::*;
    let (mut np, mut nm) = (0u32, 0u32);
    // SAFETY: размеры буферов от той же функции; структуры — простые C-структуры
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 { return 1.0; }
        let mut paths = vec![std::mem::zeroed::<DISPLAYCONFIG_PATH_INFO>(); np as usize];
        let mut modes = vec![std::mem::zeroed::<DISPLAYCONFIG_MODE_INFO>(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), null_mut()) != 0 { return 1.0; }
        for p in &paths[..np as usize] {
            let mut src: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
            src.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId, id: p.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 { continue; }
            let len = src.viewGdiDeviceName.iter().position(|&c| c == 0).unwrap_or(32);
            if String::from_utf16_lossy(&src.viewGdiDeviceName[..len]) != gdi_device { continue; }
            let mut white: DISPLAYCONFIG_SDR_WHITE_LEVEL = std::mem::zeroed();
            white.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: p.targetInfo.adapterId, id: p.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut white.header) != 0 || white.SDRWhiteLevel == 0 { return 1.0; }
            // MSDN: SDRWhiteLevel / 1000 * 80 нит, т.е. в scRGB это SDRWhiteLevel / 1000
            return white.SDRWhiteLevel as f32 / 1000.0;
        }
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdr_white_unknown_monitor_is_default() { assert_eq!(sdr_white_level(r"\\.\DISPLAY99"), 1.0); }

    #[test]
    fn sdr_white_primary_is_sane() {
        let w = sdr_white_level(r"\\.\DISPLAY1");
        assert!((1.0..=6.25).contains(&w), "{w}"); // 80..500 нит
    }
}

pub fn disable_snipping_prtscr() -> io::Result<()> {
    let (key, val) = (wide(KEYBOARD), wide(SNIP));
    let zero = 0u32;
    // SAFETY: DWORD по указателю, 4 байта
    check(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), REG_DWORD, (&zero as *const u32).cast(), 4) })
}

/// Тип токена: 1 — обычный (UAC выключен или не администратор), 2 — повышенный, 3 — урезанный администратор.
fn elevation_type() -> i32 {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevationType, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: свой токен, закрываем сами; выход — i32 своего размера
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 { return 1; }
        let (mut t, mut n) = (1i32, 0u32);
        GetTokenInformation(tok, TokenElevationType, (&mut t as *mut i32).cast(), 4, &mut n);
        CloseHandle(tok);
        t
    }
}

/// Запущены с правами администратора (UAC их включил).
pub fn is_elevated() -> bool { elevation_type() == 2 }

/// Пользователь — администратор, которому права даёт UAC (без чужого пароля).
pub fn in_admin_group() -> bool { matches!(elevation_type(), 2 | 3) }

/// Запустить с правами администратора (окно UAC) и дождаться; None — в UAC отказались, иначе код выхода.
pub fn run_elevated(exe: &std::path::Path, args: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(args));
    // SAFETY: строки живут до конца функции; хэндл процесса закрываем сами
    unsafe {
        let mut si: SHELLEXECUTEINFOW = std::mem::zeroed();
        si.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        si.fMask = SEE_MASK_NOCLOSEPROCESS;
        (si.lpVerb, si.lpFile, si.lpParameters, si.nShow) = (verb.as_ptr(), file.as_ptr(), params.as_ptr(), 1);
        if ShellExecuteExW(&mut si) == 0 || si.hProcess.is_null() { return None; }
        WaitForSingleObject(si.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(si.hProcess, &mut code);
        CloseHandle(si.hProcess);
        Some(code)
    }
}

#[cfg(test)]
mod elevation_tests {
    #[test]
    fn elevated_implies_admin() {
        // повышенный процесс всегда у администратора; обратное — не обязательно
        assert!(!super::is_elevated() || super::in_admin_group());
    }
}

/// Чьё окно впереди: имя exe в нижнем регистре.
fn foreground_exe() -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let (mut buf, mut n, mut pid) = ([0u16; 512], 512u32, 0u32);
    // SAFETY: буфер на 512 символов, хэндл процесса закрываем сами
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if p.is_null() { return String::new(); }
        if QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut n) == 0 { n = 0; }
        CloseHandle(p);
    }
    String::from_utf16_lossy(&buf[..n as usize]).rsplit('\\').next().unwrap_or_default().to_lowercase()
}

/// «Пуск», поиск, центр уведомлений: Windows держит их выше любых обычных окон «поверх всех».
fn is_shell_flyout(exe: &str) -> bool {
    ["searchapp.exe", "searchhost.exe", "searchui.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe"].contains(&exe)
}

/// Закрыть открытый «Пуск» (Esc), чтобы окно выделения не оказалось под ним. Снимок к этому моменту уже сделан.
/// Подняться над «Пуском» может только подписанная программа (uiAccess), поэтому закрываем.
pub fn close_start() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    if !is_shell_flyout(&foreground_exe()) { return; }
    let key = |vk: u16, flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    // Esc с набранным в поиске текстом сначала стирает текст — поэтому до трёх раз
    for _ in 0..3 {
        // зажатые от сочетания клавиши отпускаем: Ctrl+Esc снова открыл бы «Пуск», Alt+Esc переключил бы окно.
        // Назад не нажимаем: если их отпустят в этот миг, клавиша «залипла» бы
        let held = [VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN];
        // пустая клавиша между нажатием и отпусканием Alt/Win — иначе откроется меню окна или сам «Пуск»
        let mut inputs = vec![key(0xE8, 0), key(0xE8, KEYEVENTF_KEYUP)];
        for vk in held {
            // SAFETY: чтение состояния клавиши
            if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
                let ext = matches!(vk, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN);
                inputs.push(key(vk, KEYEVENTF_KEYUP | if ext { KEYEVENTF_EXTENDEDKEY } else { 0 }));
            }
        }
        inputs.extend([key(VK_ESCAPE, 0), key(VK_ESCAPE, KEYEVENTF_KEYUP)]);
        // SAFETY: готовый массив INPUT и его длина
        unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
        for _ in 0..15 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if !is_shell_flyout(&foreground_exe()) { return; }
        }
    }
    crate::log::line("«Пуск» не закрылся");
}

#[cfg(test)]
mod start_tests {
    use super::*;
    #[test]
    fn only_shell_flyouts_get_esc() {
        assert!(is_shell_flyout("searchapp.exe") && is_shell_flyout("startmenuexperiencehost.exe"));
        assert!(!is_shell_flyout("explorer.exe") && !is_shell_flyout("") && !is_shell_flyout("chrome.exe"));
        // впереди всегда чьё-то окно, и имя процесса читается без пути
        assert!(!foreground_exe().contains('\\'));
    }

    /// Открывает настоящий «Пуск» (без и с зажатыми клавишами сочетаний) и закрывает: `cargo test --lib -- --ignored start_closes`.
    #[test]
    #[ignore]
    fn start_closes() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        // SAFETY: имитация клавиш; всё нажатое отпускается
        let press = |vk: u16, up: bool| unsafe { keybd_event(vk as u8, 0, if up { KEYEVENTF_KEYUP } else { 0 }, 0) };
        let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        for held in [0, VK_LCONTROL, VK_LSHIFT, VK_LMENU] {
            press(VK_LWIN, false);
            press(VK_LWIN, true);
            wait(900);
            let opened = foreground_exe();
            if held != 0 { press(held, false); }
            let t = std::time::Instant::now();
            close_start();
            let took = t.elapsed();
            wait(300);
            let (after, down) = (foreground_exe(), held != 0 && unsafe { GetAsyncKeyState(held as i32) } < 0);
            if held != 0 { press(held, true); }
            println!("{held:#x}: {opened} -> {after}, {took:?}");
            assert!(is_shell_flyout(&opened), "«Пуск» не открылся: {opened}");
            assert!(!is_shell_flyout(&after) && !down, "клавиша {held:#x}: впереди {after}, зажата {down}");
        }
    }
}
