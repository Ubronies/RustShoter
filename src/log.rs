//! Журнал для разбора проблем на чужих ПК: %LOCALAPPDATA%\RustShoter\logs\ГГГГ-ММ-ДД.log, файлы старше 3 дней удаляются.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const KEEP: Duration = Duration::from_secs(3 * 24 * 3600);

pub fn dir() -> PathBuf { crate::winsys::known_folder_local_appdata().join("RustShoter").join("logs") }

/// Дописать строку со временем. Ошибки записи молча пропускаем: журнал не должен ломать программу.
pub fn line(msg: &str) { write_in(&dir(), chrono::Local::now().naive_local(), msg); }

fn write_in(dir: &Path, now: chrono::NaiveDateTime, msg: &str) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(format!("{}.log", now.format("%Y-%m-%d")));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {msg}", now.format("%H:%M:%S%.3f"));
    }
}

/// При запуске: стереть старые журналы и записать версию и мониторы (без них не понять, что снимали).
pub fn start() {
    purge(&dir(), SystemTime::now());
    line(&format!("запуск {} (права администратора: {})", env!("CARGO_PKG_VERSION"), crate::winsys::is_elevated()));
    for m in crate::capture::monitors() {
        line(&format!("монитор {} {}x{} в ({}, {}), масштаб {}%", m.device, m.rect.width(), m.rect.height(), m.rect.left, m.rect.top, (m.scale * 100.0).round()));
    }
}

fn purge(dir: &Path, now: SystemTime) {
    let Ok(d) = std::fs::read_dir(dir) else { return };
    for e in d.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| now.duration_since(t).unwrap_or_default() > KEEP);
        if old && e.path().extension().is_some_and(|x| x == "log") { let _ = std::fs::remove_file(e.path()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_purges_old() {
        let d = tempfile::tempdir().unwrap();
        let t = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap().and_hms_opt(9, 5, 7).unwrap();
        write_in(d.path(), t, "первая");
        write_in(d.path(), t, "вторая");
        let f = d.path().join("2026-12-11.log");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "09:05:07.000 первая\n09:05:07.000 вторая\n");
        std::fs::write(d.path().join("keep.txt"), "").unwrap();
        // через 2 дня файл живой, через 4 — стёрт; чужие файлы не трогаем
        purge(d.path(), SystemTime::now() + Duration::from_secs(2 * 24 * 3600));
        assert!(f.exists());
        purge(d.path(), SystemTime::now() + Duration::from_secs(4 * 24 * 3600));
        assert!(!f.exists() && d.path().join("keep.txt").exists());
    }
}
