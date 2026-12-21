//! «Установка» без установщика: exe копируется в папку программ, ярлыки — в «Пуск → Rusty Inc» (общая папка
//! моих программ; «Пуск» показывает только один уровень папок, поэтому «Удалить RustShoter» лежит рядом,
//! а не в подпапке). Плюс запись в «Параметры → Приложения». Ярлыки, запись и автозапуск — у пользователя.
//!
//! Папок две. С правами администратора — Program Files: exe оттуда планировщик запускает с правами, и подменить
//! его может только администратор. Без прав — %LOCALAPPDATA%\Programs, туда Windows пускает без вопросов.
use rustshoter::{admintask, settings::Settings, update, winsys};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, RRF_RT_REG_SZ, HKEY_CURRENT_USER, REG_DWORD, REG_SZ};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO};

pub const UNINSTALL_ARG: &str = "--uninstall";
/// Новая копия после установки — сразу с окном настроек: видно, что программа на месте.
pub const SETTINGS_ARG: &str = "--settings";
/// После обновления — «О программе» с новой версией.
pub const ABOUT_ARG: &str = "--about";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustShoter";

use rustshoter::winsys::wide;

/// Копия, которую планировщик запускает с правами администратора.
pub fn machine_exe() -> PathBuf { winsys::known_folder_program_files().join(r"RustShoter\RustShoter.exe") }
/// Копия без прав. До 0.7.1 все ставились сюда.
fn profile_exe() -> PathBuf { winsys::known_folder_local_appdata().join(r"Programs\RustShoter\RustShoter.exe") }

fn rusty_inc() -> PathBuf { winsys::known_folder_roaming_appdata().join(r"Microsoft\Windows\Start Menu\Programs\Rusty Inc") }
fn shortcut_path() -> PathBuf { rusty_inc().join("RustShoter.lnk") }
fn uninstall_shortcut_path() -> PathBuf { rusty_inc().join("Удалить RustShoter.lnk") }
fn pinned_path() -> PathBuf { winsys::known_folder_roaming_appdata().join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\RustShoter.lnk") }

/// PowerShell-строка в одинарных кавычках.
fn ps_quote(s: &str) -> String { format!("'{}'", s.replace('\'', "''")) }

fn uninstall_command(exe: &Path) -> String { format!("\"{}\" {UNINSTALL_ARG}", exe.display()) }

fn same(a: &Path, b: &Path) -> bool { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) }

fn is_me(exe: &Path) -> bool { std::env::current_exe().is_ok_and(|e| same(&e, exe)) }
pub fn in_program_files() -> bool { is_me(&machine_exe()) }
pub fn in_profile() -> bool { is_me(&profile_exe()) }
/// Запущены из папки установки.
pub fn is_installed() -> bool { in_program_files() || in_profile() }

/// Сборка разработчика (target\debug|release) — её не предлагаем ставить.
pub fn is_dev_build() -> bool {
    std::env::current_exe().is_ok_and(|e| e.to_string_lossy().to_lowercase().contains(r"\target\"))
}

fn shortcut(lnk: &Path, target: &Path, args: &str, desc: &str) -> Result<(), String> {
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath = {}; $s.Arguments = {}; \
         $s.WorkingDirectory = {}; $s.IconLocation = {}; $s.Description = {}; $s.Save()",
        ps_quote(&lnk.to_string_lossy()), ps_quote(&target.to_string_lossy()), ps_quote(args),
        ps_quote(&target.parent().unwrap_or(Path::new(".")).to_string_lossy()),
        ps_quote(&format!("{},0", target.display())), ps_quote(desc),
    );
    let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW).output().map_err(|e| format!("PowerShell не запустился: {e}"))?;
    if !out.status.success() { return Err(format!("ярлык не создался: {}", String::from_utf8_lossy(&out.stderr).trim())); }
    Ok(())
}

fn reg_sz(name: &str, val: &str) {
    let (k, n, v) = (wide(UNINSTALL_KEY), wide(name), wide(val));
    // SAFETY: строки с NUL живут до конца вызова, размер — в байтах вместе с NUL
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) };
}

fn reg_dword(name: &str, val: u32) {
    let (k, n) = (wide(UNINSTALL_KEY), wide(name));
    // SAFETY: DWORD по указателю, 4 байта
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_DWORD, (&val as *const u32).cast(), 4) };
}

fn reg_get(name: &str) -> String {
    let (k, n) = (wide(UNINSTALL_KEY), wide(name));
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: строки с NUL, буфер и его размер в байтах
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    if r == 0 { String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]) } else { String::new() }
}

/// Запущена установленная копия: всё, что Windows помнит о программе, ведёт к ней, а от прошлых копий не остаётся следов.
pub fn settle() {
    let Ok(me) = std::env::current_exe() else { return };
    if in_program_files() { remove_later(&profile_exe(), true); }
    if reg_get("DisplayVersion") != env!("CARGO_PKG_VERSION") || !same(Path::new(&reg_get("InstallLocation")), me.parent().unwrap_or(&me)) {
        let me = me.clone();
        // в фоне: PowerShell для ярлыков небыстрый
        std::thread::spawn(move || {
            if let Err(e) = shortcuts(&me) { rustshoter::log::line(&e); }
            // закреплённый на панели задач ярлык только перезаписываем: удалённый — открепится
            if pinned_path().exists() { let _ = shortcut(&pinned_path(), &me, "", "RustShoter — скриншоты"); }
            // Windows держит старый значок в своём кэше («Пуск», Проводник, панель задач) — просим перечитать
            let _ = Command::new("ie4uinit.exe").arg("-show").creation_flags(CREATE_NO_WINDOW).spawn();
            remove_old_name();
        });
    }
    register_uninstall(&me);
    let _ = winsys::set_autostart(Settings::load().autostart);
    let _ = std::fs::remove_file(crate::actions::print_file());
}

/// До 0.3.0 программа называлась RustShooter, а картинки для печати до 0.7.1 оставались во временной папке.
fn remove_old_name() {
    for lnk in ["RustShooter.lnk", "Удалить RustShooter.lnk"] { let _ = std::fs::remove_file(rusty_inc().join(lnk)); }
    remove_later(&winsys::known_folder_local_appdata().join(r"Programs\RustShooter\RustShooter.exe"), true);
    let (key, run, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustShooter"), wide(r"Software\Microsoft\Windows\CurrentVersion\Run"), wide("RustShooter"));
    // SAFETY: строки с NUL
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr());
        RegDeleteKeyValueW(HKEY_CURRENT_USER, run.as_ptr(), name.as_ptr());
    }
    for f in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if f.file_name().to_string_lossy().starts_with("RustShoter-print-") { let _ = std::fs::remove_file(f.path()); }
    }
}

/// Убрать хвосты обновления рядом с `exe`, а с `all` — и сам exe с его папкой (если в ней нет ничего чужого).
/// Запущенный exe не удалить, поэтому ждёт и удаляет cmd: копия, которая сейчас закроется, может быть и нашей.
pub fn remove_later(exe: &Path, all: bool) {
    let files: Vec<PathBuf> = all.then(|| exe.to_path_buf()).into_iter().chain(update::leftovers(exe)).collect();
    if !files.iter().any(|f| f.exists()) { return; }
    let list = files.iter().map(|f| format!("\"{}\"", f.display())).collect::<Vec<_>>().join(" ");
    let dir = if all { format!(" & rmdir \"{}\" 2>nul", exe.parent().unwrap_or(exe).display()) } else { String::new() };
    let _ = Command::new("cmd").raw_arg(format!("/c (for /l %i in (1,1,1000) do @for %f in ({list}) do @if exist %f (del /f /q %f & if exist %f ping -n 2 127.0.0.1)) >nul 2>nul{dir}"))
        .current_dir(winsys::known_folder_program_files()).creation_flags(CREATE_NO_WINDOW).spawn();
}

fn shortcuts(target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(rusty_inc()).map_err(|e| e.to_string())?;
    for (lnk, args, desc) in [(shortcut_path(), "", "RustShoter — скриншоты"), (uninstall_shortcut_path(), UNINSTALL_ARG, "Удалить RustShoter")] {
        // новый файл рядом, потом на место старого: перезапись того же .lnk «Пуск» может не заметить,
        // а если PowerShell запрещён, прежний ярлык останется цел
        let tmp = lnk.with_extension("new.lnk");
        shortcut(&tmp, target, args, desc)?;
        std::fs::rename(&tmp, &lnk).map_err(|e| format!("{}: {e}", lnk.display()))?;
    }
    Ok(())
}

/// Запись в «Параметры → Приложения» (и «Удалить» в контекстном меню ярлыка в «Пуске»).
fn register_uninstall(exe: &Path) {
    reg_sz("DisplayName", "RustShoter");
    reg_sz("DisplayVersion", env!("CARGO_PKG_VERSION"));
    reg_sz("Publisher", "Rusty Inc");
    reg_sz("DisplayIcon", &format!("{},0", exe.display()));
    reg_sz("InstallLocation", &exe.parent().unwrap_or(exe).to_string_lossy());
    reg_sz("UninstallString", &uninstall_command(exe));
    reg_sz("URLInfoAbout", env!("CARGO_PKG_REPOSITORY"));
    reg_dword("NoModify", 1);
    reg_dword("NoRepair", 1);
    reg_dword("EstimatedSize", std::fs::metadata(exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0));
}

/// Положить себя на место `target`: рядом и переименованием, чтобы обрыв не оставил полпрограммы.
fn copy_to(target: &Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if same(&me, target) { return Ok(()); }
    let new = target.with_extension("exe.new");
    std::fs::create_dir_all(target.parent().unwrap_or(target))
        .and_then(|()| std::fs::copy(&me, &new)).and_then(|_| std::fs::rename(&new, target))
        .map_err(|e| format!("{}: {e}", target.display()))
}

/// То, на что нужны права администратора: `on` — копия в Program Files и задача планировщика для неё,
/// `off` — убрать их, `update` — поставить туда последний релиз.
pub fn as_admin(what: &str) -> Result<(), String> {
    let exe = machine_exe();
    match what {
        "on" => { copy_to(&exe)?; admintask::create(&exe) }
        "off" => { admintask::delete()?; remove_later(&exe, true); Ok(()) }
        "update" => { update::install_latest(&exe)?; remove_later(&exe, false); Ok(()) }
        _ => Err(format!("непонятная команда {what}")),
    }
}

/// То же, но правами запасёмся сами: одно окно UAC, если их нет. Ждёт ответа — не вызывать в потоке окна.
pub fn ask_admin(what: &str) -> bool {
    if winsys::is_elevated() { return as_admin(what).is_ok(); }
    std::env::current_exe().is_ok_and(|e| winsys::run_elevated(&e, &format!("{} {what}", admintask::TASK_ARG)) == Some(0))
}

/// `on`, но отказ запоминаем и больше не спрашиваем: включить права можно в настройках.
pub fn ask_admin_on() -> bool {
    let ok = ask_admin("on");
    if !ok {
        let mut s = Settings::load();
        s.admin_start = false;
        let _ = s.save();
    }
    ok
}

/// Скопировать себя в папку установки; остальное копия сделает сама при запуске (`settle`). Возвращает путь к ней.
pub fn install() -> Result<PathBuf, String> {
    if Settings::load().admin_start && winsys::in_admin_group() && ask_admin_on() { return Ok(machine_exe()); }
    copy_to(&profile_exe()).map(|()| profile_exe())
}

pub fn launch(exe: &Path, arg: &str) -> Result<(), String> { Command::new(exe).arg(arg).spawn().map(drop).map_err(|e| e.to_string()) }

fn message(text: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide("RustShoter"));
    // SAFETY: строки с NUL, окна-владельца нет
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

/// `RustShoter.exe --uninstall`: спросить, закрыть работающую копию, убрать всё, кроме снимков.
pub fn uninstall() {
    if message("Удалить RustShoter?\n\nСкриншоты и видео останутся в своих папках.", MB_YESNO | MB_ICONQUESTION) != IDYES { return; }
    // сначала права: без них остались бы программа в Program Files и задача планировщика
    if (in_program_files() || admintask::exists()) && !ask_admin("off") {
        message("RustShoter не удалён: Windows не дала прав администратора.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    crate::tray::ask_running_to_quit();
    let _ = winsys::set_autostart(false);
    let _ = std::fs::remove_file(pinned_path());
    let _ = std::fs::remove_file(shortcut_path());
    let _ = std::fs::remove_file(uninstall_shortcut_path());
    let _ = std::fs::remove_dir(rusty_inc()); // только если там больше нет моих программ
    let k = wide(UNINSTALL_KEY);
    // SAFETY: строка с NUL
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
    if let Some(d) = rustshoter::settings::Settings::path().parent() { let _ = std::fs::remove_dir_all(d); }
    // история снимков — кэш программы, не папка пользователя
    if let Some(d) = rustshoter::history::dir().parent() { let _ = std::fs::remove_dir_all(d); }
    remove_later(&profile_exe(), true);
    message("RustShoter удалён.", MB_OK | MB_ICONINFORMATION);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_for_powershell() { assert_eq!(ps_quote(r"C:\Users\O'Neil\a.lnk"), r"'C:\Users\O''Neil\a.lnk'"); }

    #[test]
    fn shortcuts_straight_in_rusty_inc() {
        assert!(shortcut_path().ends_with(r"Programs\Rusty Inc\RustShoter.lnk"), "{}", shortcut_path().display());
        assert!(uninstall_shortcut_path().ends_with(r"Programs\Rusty Inc\Удалить RustShoter.lnk"));
        assert!(shortcut_path().is_absolute());
    }

    #[test]
    fn admin_copy_lives_where_only_admin_writes() {
        assert!(machine_exe().ends_with(r"Program Files\RustShoter\RustShoter.exe"), "{}", machine_exe().display());
        assert!(profile_exe().ends_with(r"AppData\Local\Programs\RustShoter\RustShoter.exe"), "{}", profile_exe().display());
        assert!(!is_installed() && as_admin("rm").is_err());
    }

    #[test]
    fn copies_itself_and_leaves_nothing_behind() {
        let d = tempfile::tempdir().unwrap();
        // пробел, скобки и & в пути: имя пользователя бывает любым
        let exe = d.path().join("a (b) & c").join("RustShoter.exe");
        copy_to(&exe).unwrap();
        assert_eq!(std::fs::metadata(&exe).unwrap().len(), std::fs::metadata(std::env::current_exe().unwrap()).unwrap().len());
        let wait = |p: &Path| (0..50).any(|_| { std::thread::sleep(std::time::Duration::from_millis(100)); !p.exists() });
        let old = exe.with_extension("exe.old");
        std::fs::write(&old, b"old").unwrap();
        remove_later(&exe, false);
        assert!(wait(&old) && exe.exists(), "хвост убран, программа на месте");
        // прошлая копия ещё закрывается: файл занят
        std::fs::write(&old, b"old").unwrap();
        let busy = std::fs::File::open(std::env::current_exe().unwrap()).and_then(|_| {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(1).open(&exe)
        }).unwrap();
        remove_later(&exe, true);
        assert!(wait(&old) && exe.exists(), "занятый файл ждёт");
        drop(busy);
        assert!(wait(exe.parent().unwrap()), "освободился — нет ни файла, ни папки");
        // чужой файл в папке не трогаем
        copy_to(&exe).unwrap();
        let foreign = exe.with_file_name("заметка.txt");
        std::fs::write(&foreign, b"1").unwrap();
        remove_later(&exe, true);
        assert!(wait(&exe) && foreign.exists());
    }

    #[test]
    fn uninstall_string_quoted() {
        assert_eq!(uninstall_command(Path::new(r"C:\a b\RustShoter.exe")), r#""C:\a b\RustShoter.exe" --uninstall"#);
    }
}
