use rustshoter::hotkeys::Action;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCmd { Click, Shot(Action), Video, History, ToggleSilent, Settings, About, Update, Install, Quit }

/// Пункты меню: номер, текст (после таба — подсказка справа), команда; номер 0 — разделитель.
/// Номер 7 («Обновить») показывается, только когда найдена новая версия.
pub const MENU: &[(usize, &str, Option<TrayCmd>)] = &[
    (1, "Сделать скриншот\tPrtScr", Some(TrayCmd::Shot(Action::Region))),
    (2, "Записать видео\tCtrl+Shift+PrtScr", Some(TrayCmd::Video)),
    (15, "Рисование на экране\tCtrl+Shift+D", Some(TrayCmd::Shot(Action::Draw))),
    (0, "", None),
    (4, "Тихий режим", Some(TrayCmd::ToggleSilent)),
    (3, "История", Some(TrayCmd::History)),
    (5, "Настройки", Some(TrayCmd::Settings)),
    (6, "О программе", Some(TrayCmd::About)),
    (7, "Обновить программу", Some(TrayCmd::Update)),
    (0, "", None),
    (9, "Установить в систему", Some(TrayCmd::Install)),
    (8, "Выход", Some(TrayCmd::Quit)),
];

/// Режимы скриншота: стрелка справа у «Сделать скриншот».
pub const MODES: &[(usize, &str, Option<TrayCmd>)] = &[
    (21, "Область\tPrtScr", Some(TrayCmd::Shot(Action::Region))),
    (22, "Окно\tAlt+PrtScr", Some(TrayCmd::Shot(Action::Window))),
    (23, "Экран\tShift+PrtScr", Some(TrayCmd::Shot(Action::Monitor))),
    (24, "Все экраны\tCtrl+PrtScr", Some(TrayCmd::Shot(Action::Desktop))),
];

pub fn find(id: usize) -> Option<&'static (usize, &'static str, Option<TrayCmd>)> {
    MENU.iter().chain(MODES).find(|row| row.0 == id && id != 0)
}
