#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod tray;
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

fn main() {
    if std::env::args().any(|a| a == install::UNINSTALL_ARG) { return install::uninstall(); }
    // запуск после обновления: прошлая версия могла не успеть уйти (до 0.3.5 бывало подвисала) — попросить её закрыться
    if std::env::args().any(|a| a == install::ABOUT_ARG) { tray::ask_running_to_quit(); }
    if !tray::single() { return; }
    if rustshoter::settings::migrate_old_name() {
        let _ = rustshoter::winsys::set_autostart(rustshoter::settings::Settings::load().autostart);
    }
    // первый запуск: файла настроек ещё нет
    let first_run = !rustshoter::settings::Settings::path().exists();
    if install::is_installed() {
        // версия в «Приложениях» и путь автозапуска — к этой копии
        install::refresh_icons_if_updated();
        install::register_uninstall();
        let _ = rustshoter::winsys::set_autostart(rustshoter::settings::Settings::load().autostart);
    }
    // рисуем видеокартой (кадр 4K перерисовывается на каждое движение мыши); нет OpenGL — программно
    let sel = || slint::BackendSelector::new().with_winit_window_attributes_hook(overlay::window_attributes);
    if sel().renderer_name("femtovg".into()).select().is_err() { let _ = sel().renderer_name("software".into()).select(); }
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
        TrayCmd::Screenshot => later(Action::Region),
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
        TrayCmd::CheckUpdates => update_ui::check(true),
        TrayCmd::Quit => { let _ = slint::quit_event_loop(); }
    }});
    if cur.check_updates { update_ui::check(false); }
    // окон может не быть вовсе: программа живёт в трее
    slint::run_event_loop_until_quit().expect("цикл событий");
    tray::exit_now();
}

fn later(a: Action) { slint::Timer::single_shot(std::time::Duration::from_millis(200), move || flow::on_action(a)); }

/// Зарегистрировать хоткеи и «две кнопки мыши».
fn apply_hotkeys(s: &rustshoter::settings::Settings) -> Vec<(Action, Result<(), String>)> {
    let r = rustshoter::hotkeys::register_all(&s.hotkeys);
    rustshoter::hotkeys::set_mouse_both(s.mouse_both_screenshot, s.mouse_both_video);
    r
}
