use rustshoter::hotkeys::Action;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCmd { Click, Menu, Shot(Action), Video, History, ToggleSilent, Settings, Install, Quit }

/// Пункты меню: номер, текст, команда, номер сочетания в `settings_ui::hotkey_list`; номер 0 — черта.
/// Значок по номеру выбирает ui/tray.slint. До первой черты — способы съёмки: их показывает и левая кнопка.
pub type Row = (usize, &'static str, Option<TrayCmd>, Option<usize>);
pub const MENU: &[Row] = &[
    (21, "Область", Some(TrayCmd::Shot(Action::Region)), Some(0)),
    (22, "Окно", Some(TrayCmd::Shot(Action::Window)), Some(1)),
    (23, "Экран", Some(TrayCmd::Shot(Action::Monitor)), Some(2)),
    (24, "Все экраны", Some(TrayCmd::Shot(Action::Desktop)), Some(3)),
    (16, "Снимок с прокруткой", Some(TrayCmd::Shot(Action::Scroll)), Some(7)),
    (2, "Запись видео", Some(TrayCmd::Video), Some(4)),
    (15, "Рисование на экране", Some(TrayCmd::Shot(Action::Draw)), Some(6)),
    (0, "", None, None),
    (4, "Тихий режим", Some(TrayCmd::ToggleSilent), None),
    (3, "История", Some(TrayCmd::History), None),
    (5, "Настройки", Some(TrayCmd::Settings), None),
    (9, "Установить в систему", Some(TrayCmd::Install), None),
    (0, "", None, None),
    (8, "Выход", Some(TrayCmd::Quit), None),
];
