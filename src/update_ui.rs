//! Обновления: программа проверяет их сама и молча. О новой версии говорит только плашка в окне настроек;
//! оттуда же её и ставят. Сеть — в фоновом потоке.
use crate::settings_ui::{set_update, Update};
use rustshoter::update;
use std::cell::{Cell, RefCell};
use std::time::Duration;

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// ответа ждёт человек: нажал «Проверить обновления», хотя бы и посреди тихой проверки
    static ASKED: Cell<bool> = const { Cell::new(false) };
    // найденное обновление ждёт «Обновить»: откуда качать и какой exe подменить
    static PENDING: RefCell<Option<(String, std::path::PathBuf)>> = const { RefCell::new(None) };
    static TIMER: slint::Timer = slint::Timer::default();
}

const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Программа живёт в трее неделями: одной проверки при запуске мало.
const EVERY: Duration = Duration::from_secs(6 * 3600);

/// Проверить сейчас и дальше каждые шесть часов, пока это включено в настройках.
pub fn start() {
    // найденное ещё не поставили — новая проверка сбросила бы скачивание
    let auto = || if crate::flow::settings().check_updates && PENDING.with(|p| p.borrow().is_none()) { check(false) };
    auto();
    TIMER.with(|t| t.start(slint::TimerMode::Repeated, EVERY, auto));
}

fn mb(b: u64) -> f64 { b as f64 / (1024.0 * 1024.0) }

/// `manual` — нажали кнопку: отвечаем и «новее нет», и ошибкой сети. Сама программа молчит обо всём, кроме новой версии.
pub fn check(manual: bool) {
    if manual { ASKED.with(|a| a.set(true)); set_update(Update::Checking, "", 0.0); }
    if BUSY.with(|b| b.replace(true)) { return; }
    std::thread::spawn(move || {
        let r = update::latest();
        let _ = slint::invoke_from_event_loop(move || done(r, ASKED.with(Cell::take)));
    });
}

pub fn done(r: Result<Option<update::Release>, String>, manual: bool) {
    BUSY.with(|b| b.set(false));
    let say = |kind, text: &str| if manual { set_update(kind, text, 0.0) };
    let rel = match r {
        Ok(Some(rel)) if update::is_newer(&rel.version, CURRENT) => rel,
        Ok(_) => return say(Update::Idle, "Новее версии нет"),
        Err(e) => return say(Update::Idle, &format!("Не удалось проверить: {e}")),
    };
    let (Some(url), Ok(exe)) = (rel.exe_url, std::env::current_exe()) else {
        return set_update(Update::Failed, &format!("Вышла версия {}, но в выпуске нет файла программы", rel.version), 0.0);
    };
    PENDING.with(|p| *p.borrow_mut() = Some((url, exe)));
    set_update(Update::Offer, &format!("Вышла версия {}", rel.version), 0.0);
}

/// «Обновить» на плашке: скачать, подменить exe, запустить новую копию и сразу закрыть эту.
pub fn install_pending() {
    let Some((url, exe)) = PENDING.with(|p| p.borrow_mut().take()) else { return };
    BUSY.with(|b| b.set(true));
    set_update(Update::Loading, "Скачиваю обновление", 0.0);
    // в Program Files пишет только администратор: качает и подменяет копия с правами
    let by_admin = crate::install::in_program_files() && !rustshoter::winsys::is_elevated();
    std::thread::spawn(move || {
        let mut shown = u64::MAX;
        let r = if by_admin {
            if crate::install::ask_admin("update") { Ok(exe) } else { Err("нет разрешения Windows или связи с GitHub".into()) }
        } else { update::https_get(&url, |done, total| {
            // в окно — только когда сменился процент (или мегабайт, если размер неизвестен)
            let step = if total > 0 { done * 100 / total } else { done >> 20 };
            if step == shown { return; }
            shown = step;
            let text = if total > 0 { format!("Скачиваю: {:.1} из {:.1} МБ", mb(done), mb(total)) } else { format!("Скачиваю: {:.1} МБ", mb(done)) };
            let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
            let _ = slint::invoke_from_event_loop(move || set_update(Update::Loading, &text, frac));
        }).and_then(|b| update::swap_in(&exe, &b)).map(|()| exe) };
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.with(|b| b.set(false));
            let e = match r {
                Ok(exe) => {
                    let e = crate::tray::hand_over(|| crate::install::launch(&exe, crate::install::ABOUT_ARG));
                    match update::roll_back(&exe) {
                        Ok(()) => format!("Новая версия не запустилась: {e}. Осталась прежняя"),
                        Err(_) => format!("Обновилось, но не запустилось: {e}. Запустите RustShoter заново"),
                    }
                }
                Err(e) => format!("Не обновилось: {e}"),
            };
            // рядом ссылка «Скачать на GitHub»: у браузера может быть свой путь в сеть (прокси, VPN)
            set_update(Update::Failed, &e, 0.0);
        });
    });
}

/// «Скачать на GitHub» на плашке с ошибкой.
pub fn open_release_page() { crate::actions::open(&format!("{}/releases/latest", update::PAGE)); }
