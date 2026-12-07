//! Проверка обновлений: на старте (если включено), из трея и кнопкой в «О программе».
//! Сеть — в фоновом потоке; вопрос «обновить?» — системным окном, итог — в «О программе» или уведомлением.
use rustshoter::update;
use std::cell::Cell;

thread_local! { static BUSY: Cell<bool> = const { Cell::new(false) }; }

const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Сообщить итог: строкой в «О программе»; если окно настроек закрыто и проверку просили руками — уведомлением.
fn report(text: &str, manual: bool) {
    let visible = crate::settings_ui::set_update_status(text, BUSY.with(Cell::get));
    if manual && !visible { crate::tray::toast("RustShoter", text); }
}

fn mb(b: u64) -> f64 { b as f64 / (1024.0 * 1024.0) }

/// Вопрос поверх окна настроек: без владельца окно вопроса у программы из трея открывалось свёрнутым — его не было видно.
fn ask(owner: isize, text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let w = rustshoter::winsys::wide;
    let (t, c) = (w(text), w("RustShoter"));
    // SAFETY: строки с NUL; владелец — наше окно настроек (или 0)
    unsafe { MessageBoxW(owner as _, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND) == IDYES }
}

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
    let Ok(exe) = std::env::current_exe() else { return };
    BUSY.with(|b| b.set(true));
    crate::settings_ui::show_about();
    let owner = crate::settings_ui::hwnd();
    // вопрос и загрузка — в фоне: окно MessageBox не должно держать цикл событий программы
    std::thread::spawn(move || {
        let r = if ask(owner, &format!("Доступна версия {} (у вас {CURRENT}). Обновить сейчас?", rel.version)) {
            let _ = slint::invoke_from_event_loop(|| {
                crate::settings_ui::set_update_status("Скачиваю обновление…", true);
                crate::settings_ui::set_update_progress(Some(0.0));
            });
            let mut shown = u64::MAX;
            update::https_get(&url, |done, total| {
                // в окно — только когда сменился процент (или мегабайт, если размер неизвестен)
                let step = if total > 0 { done * 100 / total } else { done >> 20 };
                if step == shown { return; }
                shown = step;
                let text = if total > 0 { format!("Скачиваю обновление… {step}% ({:.1} из {:.1} МБ)", mb(done), mb(total)) } else { format!("Скачиваю обновление… {:.1} МБ", mb(done)) };
                let frac = (total > 0).then(|| done as f32 / total as f32);
                let _ = slint::invoke_from_event_loop(move || {
                    crate::settings_ui::set_update_status(&text, true);
                    if let Some(f) = frac { crate::settings_ui::set_update_progress(Some(f)); }
                });
            }).and_then(|b| update::swap_in(&exe, &b)).map(|()| Some(exe))
        } else { Ok(None) };
        // не скачалось — предложить браузер: у него может быть свой путь в сеть (прокси, VPN)
        let browser = matches!(&r, Err(e) if ask(owner, &format!("Не обновилось: {e}

Открыть страницу версии в браузере, чтобы скачать вручную?")));
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.with(|b| b.set(false));
            crate::settings_ui::set_update_progress(None);
            if browser { crate::actions::open(&format!("{}/releases/latest", update::PAGE)); }
            match r {
                Ok(Some(exe)) => {
                    // новая копия стартует, эта уходит; мьютекс отпускаем заранее, иначе новая решит, что она вторая
                    crate::tray::release();
                    match crate::install::launch(&exe, crate::install::ABOUT_ARG) {
                        Ok(()) => { let _ = slint::quit_event_loop(); }
                        Err(e) => report(&format!("Обновилось, но не запустилось: {e}. Запустите RustShoter заново."), true),
                    }
                }
                Ok(None) => { crate::settings_ui::set_update_status("", false); }
                Err(e) => report(&format!("Не обновилось: {e}"), true),
            }
        });
    });
}
