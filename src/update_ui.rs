//! Проверка обновлений: на старте (если включено), из трея и кнопкой в «О программе».
//! Сеть — в фоновом потоке; «обновить?» и загрузка — выезжающей полоской сверху окна настроек.
use rustshoter::update;
use std::cell::Cell;

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    // найденное обновление ждёт «Обновить»: откуда качать и какой exe подменить
    static PENDING: std::cell::RefCell<Option<(String, std::path::PathBuf)>> = const { std::cell::RefCell::new(None) };
}

const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Сообщить итог: строкой в «О программе»; если окно настроек закрыто и проверку просили руками — уведомлением.
fn report(text: &str, manual: bool) {
    let visible = crate::settings_ui::set_update_status(text, BUSY.with(Cell::get));
    if manual && !visible { crate::tray::toast("RustShoter", text); }
}

fn mb(b: u64) -> f64 { b as f64 / (1024.0 * 1024.0) }

/// `manual` — нажали кнопку: отвечаем и «у вас последняя версия», и ошибкой сети.
pub fn check(manual: bool) {
    if BUSY.with(|b| b.replace(true)) { return; }
    if manual { report("Проверяю обновления…", manual); }
    std::thread::spawn(move || {
        let r = update::latest();
        let _ = slint::invoke_from_event_loop(move || done(r, manual));
    });
}

fn done(r: Result<Option<update::Release>, String>, manual: bool) {
    BUSY.with(|b| b.set(false));
    let rel = match r {
        Ok(Some(rel)) if update::is_newer(&rel.version, CURRENT) => rel,
        Ok(_) => return report(&format!("У вас последняя версия ({CURRENT})"), manual),
        Err(e) => return report(&format!("Не удалось проверить обновления: {e}"), manual),
    };
    let Some(url) = rel.exe_url else {
        return report(&format!("Доступна версия {}, но в релизе нет exe — скачайте со страницы GitHub", rel.version), true);
    };
    report(&format!("Доступна версия {}", rel.version), false);
    crate::tray::set_update(Some(rel.version.clone()));
    let Ok(exe) = std::env::current_exe() else { return };
    PENDING.with(|p| *p.borrow_mut() = Some((url, exe)));
    // вопрос — полоской сверху в окне настроек, а не отдельным системным окном
    crate::settings_ui::set_banner(&format!("Доступна версия {} (у вас {CURRENT})", rel.version), crate::settings_ui::Banner::Offer);
    crate::settings_ui::show_about();
}

/// «Обновить» в полоске: скачать, подменить exe, запустить новую копию и сразу закрыть эту.
pub fn install_pending() {
    let Some((url, exe)) = PENDING.with(|p| p.borrow_mut().take()) else { return };
    BUSY.with(|b| b.set(true));
    crate::settings_ui::set_banner("Скачиваю обновление…", crate::settings_ui::Banner::Progress);
    crate::settings_ui::set_update_progress(Some(0.0));
    std::thread::spawn(move || {
        let mut shown = u64::MAX;
        let r = update::https_get(&url, |done, total| {
            // в окно — только когда сменился процент (или мегабайт, если размер неизвестен)
            let step = if total > 0 { done * 100 / total } else { done >> 20 };
            if step == shown { return; }
            shown = step;
            let text = if total > 0 { format!("Скачиваю обновление… {step}% ({:.1} из {:.1} МБ)", mb(done), mb(total)) } else { format!("Скачиваю обновление… {:.1} МБ", mb(done)) };
            let frac = (total > 0).then(|| done as f32 / total as f32);
            let _ = slint::invoke_from_event_loop(move || {
                crate::settings_ui::set_banner(&text, crate::settings_ui::Banner::Progress);
                if let Some(f) = frac { crate::settings_ui::set_update_progress(Some(f)); }
            });
        }).and_then(|b| update::swap_in(&exe, &b)).map(|()| exe);
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.with(|b| b.set(false));
            crate::settings_ui::set_update_progress(None);
            let e = match r {
                Ok(exe) => {
                    // новая копия стартует, эта уходит целиком; мьютекс отпускаем заранее, иначе новая решит, что она вторая
                    crate::tray::release();
                    match crate::install::launch(&exe, crate::install::ABOUT_ARG) {
                        Ok(()) => crate::tray::exit_now(),
                        Err(e) => format!("Обновилось, но не запустилось: {e}. Запустите RustShoter заново."),
                    }
                }
                Err(e) => format!("Не обновилось: {e}"),
            };
            // не скачалось — кнопка «Открыть страницу»: у браузера может быть свой путь в сеть (прокси, VPN)
            crate::settings_ui::set_banner(&e, crate::settings_ui::Banner::Failed);
        });
    });
}

/// «Открыть страницу» в полоске ошибки.
pub fn open_release_page() {
    crate::actions::open(&format!("{}/releases/latest", update::PAGE));
    crate::settings_ui::set_banner("", crate::settings_ui::Banner::Offer);
}
