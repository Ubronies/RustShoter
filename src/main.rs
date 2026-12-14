#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod tray;
mod design_tokens;
mod overlay;
mod install;
mod actions;
mod editor_ui;
mod flow;
mod settings_ui;
mod record_ui;
mod layered;
mod draw_layer;
mod highlight_ui;
mod camera_ui;
mod history_ui;
mod update_ui;
#[cfg(test)]
mod test_ui;
use tray::TrayCmd;
use rustshoter::hotkeys::Action;
use rustshoter::settings::TrayClick;
use rustshoter::{admintask, winsys};

fn main() {
    if std::env::args().any(|a| a == install::UNINSTALL_ARG) { return install::uninstall(); }
    let args: Vec<String> = std::env::args().collect();
    // помощник, запущенный через UAC: создать или удалить задачу «с правами администратора»
    if let Some(i) = args.iter().position(|a| a == admintask::TASK_ARG) {
        std::process::exit(set_admin_task(args.get(i + 1).is_some_and(|v| v == "on")).is_err() as i32);
    }
    // запуск после обновления: прошлая версия могла не успеть уйти (до 0.3.5 бывало подвисала) — попросить её закрыться
    if std::env::args().any(|a| a == install::ABOUT_ARG) { tray::ask_running_to_quit(); }
    // первый запуск: файла настроек ещё нет (смотрим до того, как его может записать отказ в UAC)
    let first_run = !rustshoter::settings::Settings::path().exists();
    if args.iter().any(|a| a == admintask::AFTER_ARG) {
        // нас запустила задача: прошлая копия как раз уходит
        tray::wait_gone();
    } else if restart_as_admin() {
        return;
    }
    if !tray::single() { return; }
    rustshoter::log::start();
    let panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| { rustshoter::log::line(&format!("сбой: {p}")); panic(p) }));
    if rustshoter::settings::migrate_old_name() {
        let _ = rustshoter::winsys::set_autostart(rustshoter::settings::Settings::load().autostart);
    }
    if install::is_installed() {
        // версия в «Приложениях» и путь автозапуска — к этой копии
        install::refresh_icons_if_updated();
        install::register_uninstall();
        let _ = rustshoter::winsys::set_autostart(rustshoter::settings::Settings::load().autostart);
    }
    // по умолчанию программно: перерисовывается только изменившийся кусок, а OpenGL-драйвер держит ~300 МБ;
    // видеокартой — по настройке (плавнее на 4K), нет OpenGL — тоже программно
    let sel = || slint::BackendSelector::new().with_winit_window_attributes_hook(overlay::window_attributes);
    let gpu = rustshoter::settings::Settings::load().gpu_render;
    if !gpu || sel().renderer_name("femtovg".into()).select().is_err() { let _ = sel().renderer_name("software".into()).select(); }
    // хвост прошлого обновления
    if let Ok(exe) = std::env::current_exe() { rustshoter::update::cleanup(&exe); }
    rustshoter::capture::warm_up();
    overlay::prewarm();
    tray::set_can_install(!install::is_installed() && !install::is_dev_build());
    let settings = SettingsWindow::new().expect("окно настроек");
    // хоткеи приходят из своего потока — в цикл событий UI; регистрирует их setup ниже
    rustshoter::hotkeys::start(|a| { let _ = slint::invoke_from_event_loop(move || flow::on_action(a)); });
    let show_settings = settings_ui::setup(&settings);
    if first_run && rustshoter::winsys::snipping_prtscr_enabled() {
        // PrtScr забирают «Ножницы» — сразу показать плашку на вкладке горячих клавиш
        settings.set_page(1);
        show_settings();
        flow::update(|_| {});
    } else if std::env::args().any(|a| a == install::ABOUT_ARG) {
        settings_ui::show_about();
    } else if std::env::args().any(|a| a == install::SETTINGS_ARG) {
        show_settings();
    }
    let cur = flow::settings();
    tray::set_silent(cur.silent);
    tray::install(move |cmd| { match cmd {
        TrayCmd::Settings => show_settings(),
        TrayCmd::About => settings_ui::show_about(),
        // меню трея гаснет плавно — снимаем, когда его уже нет на экране
        TrayCmd::Shot(a) => later(a),
        TrayCmd::Video => later(Action::Record),
        TrayCmd::Click => match flow::settings().tray_click {
            TrayClick::ShowPanel => settings_ui::show_pick_panel(),
            TrayClick::Region => flow::on_action(Action::Region),
            TrayClick::Video => flow::on_action(Action::Record),
        },
        TrayCmd::ToggleSilent => {
            flow::update(|s| s.silent = !s.silent);
            tray::set_silent(flow::settings().silent);
        }
        TrayCmd::Install => match install::install().and_then(|exe| { tray::release(); install::launch(&exe, install::SETTINGS_ARG) }) {
            Ok(()) => tray::exit_now(),
            Err(e) => tray::toast("RustShoter", &format!("Не установилось: {e}")),
        },
        TrayCmd::History => history_ui::show(),
        // пункт есть только при найденной версии: «О программе» с полоской «Обновить»
        TrayCmd::Update => settings_ui::show_about(),
        TrayCmd::Quit => { let _ = slint::quit_event_loop(); }
    }});
    if cur.check_updates { update_ui::check(false); }
    // окон может не быть вовсе: программа живёт в трее
    slint::run_event_loop_until_quit().expect("цикл событий");
    tray::exit_now();
}

/// Создать (для установленного exe) или удалить задачу. Нужны права администратора.
fn set_admin_task(on: bool) -> Result<(), String> {
    if on { admintask::create(&install::installed_exe()) } else { admintask::delete() }
}

/// Обычный запуск у администратора, когда включено «с правами администратора»: перезапуститься через задачу
/// и выйти (true). Без прав PrtScr глохнет над окнами, запущенными от администратора (UIPI).
fn restart_as_admin() -> bool {
    // уже запущенная копия сама покажет настройки; сборки не из папки установки задачу не трогают
    if winsys::is_elevated() || !winsys::in_admin_group() || !install::is_installed() || tray::running() { return false; }
    if !rustshoter::settings::Settings::load().admin_start { return false; }
    if !admintask::exists() {
        // первый раз: задачу создаёт администратор — одно окно UAC
        let made = std::env::current_exe().ok()
            .and_then(|e| winsys::run_elevated(&e, &format!("{} on", admintask::TASK_ARG))) == Some(0);
        if !made {
            // отказались — больше не спрашиваем; включить можно в настройках
            let mut s = rustshoter::settings::Settings::load();
            s.admin_start = false;
            let _ = s.save();
            return false;
        }
    }
    admintask::run()
}

fn later(a: Action) { slint::Timer::single_shot(std::time::Duration::from_millis(200), move || flow::on_action(a)); }

/// Зарегистрировать хоткеи и «две кнопки мыши».
fn apply_hotkeys(s: &rustshoter::settings::Settings) -> Vec<(Action, Result<(), String>)> {
    let r = rustshoter::hotkeys::register_all(&s.hotkeys);
    rustshoter::hotkeys::set_mouse_both(s.mouse_both_screenshot, s.mouse_both_video);
    r
}
