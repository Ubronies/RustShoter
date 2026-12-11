#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCmd { Click, Screenshot, Video, History, ToggleSilent, Settings, About, CheckUpdates, Install, Quit }

pub const MENU: &[(usize, &str, Option<TrayCmd>)] = &[
    (1, "Сделать скриншот\tPrtScr", Some(TrayCmd::Screenshot)),
    (2, "Записать видео\tCtrl+Shift+PrtScr", Some(TrayCmd::Video)),
    (0, "", None),
    (3, "История", Some(TrayCmd::History)),
    (4, "Тихий режим", Some(TrayCmd::ToggleSilent)),
    (5, "Настройки", Some(TrayCmd::Settings)),
    (6, "О программе", Some(TrayCmd::About)),
    (7, "Проверить обновления", Some(TrayCmd::CheckUpdates)),
    (0, "", None),
    (9, "Установить в систему", Some(TrayCmd::Install)),
    (8, "Выход", Some(TrayCmd::Quit)),
];

