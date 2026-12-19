use rustshoter::hotkeys::Action;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCmd { Click, Shot(Action), Video, History, ToggleSilent, Settings, Update, Install, Quit }

/// Пункты меню: номер, текст, команда, номер сочетания в `settings_ui::hotkey_list`; номер 0 — разделитель.
/// `TILES` — ряд кнопок с режимами снимка (`MODES`); «Обновить» показывается, только когда найдена новая версия.
pub type Row = (usize, &'static str, Option<TrayCmd>, Option<usize>);
pub const TILES: usize = 1;
pub const MENU: &[Row] = &[
    (TILES, "Сделать скриншот области", Some(TrayCmd::Shot(Action::Region)), None),
    (16, "Снимок с прокруткой", Some(TrayCmd::Shot(Action::Scroll)), Some(7)),
    (2, "Записать видео", Some(TrayCmd::Video), Some(4)),
    (15, "Рисование на экране", Some(TrayCmd::Shot(Action::Draw)), Some(6)),
    (0, "", None, None),
    (4, "Тихий режим", Some(TrayCmd::ToggleSilent), None),
    (3, "История", Some(TrayCmd::History), None),
    (5, "Настройки", Some(TrayCmd::Settings), None),
    (7, "Обновить программу", Some(TrayCmd::Update), None),
    (9, "Установить в систему", Some(TrayCmd::Install), None),
    (0, "", None, None),
    (8, "Выход", Some(TrayCmd::Quit), None),
];

/// Режимы снимка — кнопки в первом ряду меню.
pub const MODES: &[Row] = &[
    (21, "Область", Some(TrayCmd::Shot(Action::Region)), Some(0)),
    (22, "Окно", Some(TrayCmd::Shot(Action::Window)), Some(1)),
    (23, "Экран", Some(TrayCmd::Shot(Action::Monitor)), Some(2)),
    (24, "Все экраны", Some(TrayCmd::Shot(Action::Desktop)), Some(3)),
];

pub fn find(id: usize) -> Option<&'static Row> {
    MENU.iter().chain(MODES).find(|row| row.0 == id && id != 0)
}
