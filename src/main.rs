#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod tray;
mod tray_panel;
mod frame;
mod overlay;
mod cross;
mod install;
mod actions;
mod editor_ui;
mod flow;
mod settings_ui;
mod record_ui;
mod scroll_ui;
mod layered;
mod draw_layer;
mod highlight_ui;
mod camera_ui;
mod history_ui;
mod update_ui;
#[cfg(test)]
mod test_ui;
#[cfg(test)]
mod readme_shots;
use tray::TrayCmd;
use rustshoter::hotkeys::Action;
use rustshoter::settings::TrayClick;
use rustshoter::{admintask, winsys};

fn main() {
    if std::env::args().any(|a| a == install::UNINSTALL_ARG) { return install::uninstall(); }
    let args: Vec<String> = std::env::args().collect();
    // помощник, запущенный через UAC
    if let Some(i) = args.iter().position(|a| a == admintask::TASK_ARG) {
        let r = install::as_admin(args.get(i + 1).map_or("", |v| v));
        if let Err(e) = &r { rustshoter::log::line(&format!("с правами администратора: {e}")); }
        std::process::exit(r.is_err() as i32);
    }
    // запуск после установки или обновления: прошлая копия могла не успеть уйти (до 0.3.5 бывало подвисала) — попросить её закрыться
    let show = args.iter().find(|a| [install::SETTINGS_ARG, install::ABOUT_ARG].contains(&a.as_str()));
    if show.is_some() { tray::ask_running_to_quit(); }
    // первый запуск: файла настроек ещё нет (смотрим до того, как его может записать отказ в UAC)
    let first_run = !rustshoter::settings::Settings::path().exists();
    if args.iter().any(|a| a == admintask::AFTER_ARG) {
        // нас запустила задача: прошлая копия как раз уходит
        tray::wait_gone();
    } else if restart_as_admin() {
        // ключи до копии с правами администратора не доходят — показать окно просим её саму
        let _ = show.is_some() && (0..100).any(|_| { std::thread::sleep(std::time::Duration::from_millis(100)); tray::ask_to_show() });
        return;
    }
    // копия с правами администратора, но в профиле (до 0.7.1 ставились только туда): переезжает в Program Files
    if winsys::is_elevated() && install::in_profile() && rustshoter::settings::Settings::load().admin_start && !tray::running() {
        let moved = install::as_admin("on").and_then(|()| install::launch(&install::machine_exe(), show.map_or(admintask::AFTER_ARG, |a| a)));
        let Err(e) = moved else { return };
        rustshoter::log::line(&format!("не переехали в Program Files: {e}"));
    }
    if !tray::single() { return; }
    rustshoter::log::start();
    let panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| { rustshoter::log::line(&format!("сбой: {p}")); panic(p) }));
    if install::is_installed() { install::settle(); }
    // по умолчанию программно: перерисовывается только изменившийся кусок, а OpenGL-драйвер держит ~300 МБ;
    // видеокартой — по настройке (плавнее на 4K), нет OpenGL — тоже программно
    let sel = || slint::BackendSelector::new().with_winit_window_attributes_hook(overlay::window_attributes);
    let gpu = rustshoter::settings::Settings::load().gpu_render;
    if !gpu || sel().renderer_name("femtovg".into()).select().is_err() { let _ = sel().renderer_name("software".into()).select(); }
    // хвост прошлого обновления
    if let Ok(exe) = std::env::current_exe() { install::remove_later(&exe, false); }
    rustshoter::capture::warm_up();
    overlay::prewarm();
    tray::set_can_install(!install::is_installed() && !install::is_dev_build());
    overlay::place_hidden();
    let settings = SettingsWindow::new().expect("окно настроек");
    // хоткеи приходят из своего потока — в цикл событий UI; регистрирует их setup ниже
    rustshoter::hotkeys::start(|a| { let _ = slint::invoke_from_event_loop(move || flow::on_action(a)); });
    let show_settings = settings_ui::setup(&settings);
    if first_run {
        // показать, что программа живёт в трее и какая клавиша снимает; PrtScr у «Ножниц» — там же плашка
        settings.global::<Cfg>().set_first_run(true);
        settings.set_page(0);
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
        // панель должна исчезнуть с экрана до снимка, иначе она попадает в кадр
        TrayCmd::Shot(a) => later(a),
        TrayCmd::Video => later(Action::Record),
        TrayCmd::Click => match flow::settings().tray_click {
            TrayClick::ShowPanel => tray_panel::show(false),
            TrayClick::Region => flow::on_action(Action::Region),
            TrayClick::Video => flow::on_action(Action::Record),
        },
        TrayCmd::Menu => tray_panel::show(true),
        TrayCmd::ToggleSilent => {
            flow::update(|s| s.silent = !s.silent);
            tray::set_silent(flow::settings().silent);
            settings_ui::refresh();
        }
        TrayCmd::Install => {
            // UAC ждём не в потоке окна
            std::thread::spawn(|| {
                let r = install::install();
                let _ = slint::invoke_from_event_loop(move || {
                    let e = match r { Ok(exe) => tray::hand_over(|| install::launch(&exe, install::SETTINGS_ARG)), Err(e) => e };
                    tray::toast("RustShoter", &format!("Не установилось: {e}"));
                });
            });
        }
        TrayCmd::History => history_ui::show(),
        TrayCmd::Quit => { let _ = slint::quit_event_loop(); }
    }});
    update_ui::start();
    // окон может не быть вовсе: программа живёт в трее
    slint::run_event_loop_until_quit().expect("цикл событий");
    tray::exit_now();
}

/// Обычный запуск у администратора, когда включено «с правами администратора»: перезапуститься через задачу
/// и выйти (true). Без прав PrtScr глохнет над окнами, запущенными от администратора (UIPI).
fn restart_as_admin() -> bool {
    // уже запущенная копия сама покажет настройки; сборки не из папки установки задачу не трогают
    if winsys::is_elevated() || !winsys::in_admin_group() || !install::is_installed() || tray::running() { return false; }
    if !rustshoter::settings::Settings::load().admin_start { return false; }
    // первый раз: программу в Program Files и задачу для неё ставит администратор — одно окно UAC
    if !admintask::exists() && !install::ask_admin_on() { return false; }
    admintask::run()
}

fn later(a: Action) { slint::Timer::single_shot(std::time::Duration::from_millis(200), move || flow::on_action(a)); }

/// Зарегистрировать хоткеи и «две кнопки мыши».
fn apply_hotkeys(s: &rustshoter::settings::Settings) -> Vec<(Action, Result<(), String>)> {
    let r = rustshoter::hotkeys::register_all(&s.hotkeys);
    rustshoter::hotkeys::set_mouse_both(s.mouse_both_screenshot, s.mouse_both_video);
    r
}
