//! Настройки: %APPDATA%\RustShoter\settings.json. Недостающие поля — по умолчанию, битый файл уходит в .bak.
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TrayClick { #[default] ShowPanel, Region, Video }

/// Тема окон программы.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AppTheme { #[default] System, Light, Dark }

/// Colour identity is independent from the light/dark appearance mode.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Palette { Focus, #[default] Rusty, Iris, Grove }
impl Palette {
    pub fn index(self) -> i32 { match self { Self::Focus=>0,Self::Rusty=>1,Self::Iris=>2,Self::Grove=>3 } }
    pub fn from_index(index:i32) -> Self { match index {0=>Self::Focus,2=>Self::Iris,3=>Self::Grove,_=>Self::Rusty} }
}

#[cfg(test)]
mod palette_tests {
    use super::*;
    #[test]
    fn old_settings_keep_their_values_and_get_a_palette() {
        let value: Settings=serde_json::from_str(r#"{"silent":true,"theme":"Dark","thickness":7}"#).unwrap();
        assert!(value.silent);
        assert_eq!(value.theme,AppTheme::Dark);
        assert_eq!(value.thickness,7);
        assert_eq!(value.palette,Palette::Rusty);
    }
    #[test]
    fn palette_serialization_and_indices_remain_consistent() {
        for i in 0..4 {
            let p=Palette::from_index(i);
            assert_eq!(p.index(),i);
            assert_eq!(serde_json::from_str::<Palette>(&serde_json::to_string(&p).unwrap()).unwrap(),p);
        }
        assert_eq!(Palette::from_index(-1),Palette::Rusty);
        assert_eq!(Palette::from_index(99),Palette::Rusty);
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ImageFormat { #[default] Png, Jpeg, Webp }

/// Пресет качества видео: максимум размера, fps и битрейт — в `record::preset`.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum VideoQuality { Hd720, #[default] FullHd30, FullHd60, Qhd60, Uhd60 }

/// Размер круглого окна камеры.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CamSize { S, #[default] M, L }

/// Форма окна с камерой; меняется двойным щелчком по нему.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum CamShape { #[default] Circle, Square, Wide }

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct Hotkeys {
    pub region: String,
    pub window: String,
    pub monitor: String,
    pub desktop: String,
    pub record: String,
    pub pause: String,
    pub draw: String,
    pub scroll: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        let s = |v: &str| v.to_string();
        Hotkeys {
            region: s("PrtScr"),
            window: s("Alt+PrtScr"),
            monitor: s("Shift+PrtScr"),
            desktop: s("Ctrl+PrtScr"),
            record: s("Ctrl+Shift+PrtScr"),
            pause: s("Shift+Pause"),
            draw: s("Ctrl+Shift+D"),
            scroll: s("Ctrl+Alt+PrtScr"),
        }
    }
}

/// Запомненная рамка: координаты в пикселях монитора `monitor` (device name).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Area { pub monitor: String, pub x: i32, pub y: i32, pub w: u32, pub h: u32 }

impl Area {
    /// Подогнать под монитор; None — рамка целиком за его пределами (монитор сменился).
    pub fn clamp_to(&self, mon_w: u32, mon_h: u32) -> Option<Area> {
        let (mw, mh) = (mon_w as i64, mon_h as i64);
        let (x0, y0) = ((self.x as i64).max(0), (self.y as i64).max(0));
        let (x1, y1) = ((self.x as i64 + self.w as i64).min(mw), (self.y as i64 + self.h as i64).min(mh));
        if x1 - x0 < 2 || y1 - y0 < 2 { return None; }
        Some(Area { monitor: self.monitor.clone(), x: x0 as i32, y: y0 as i32, w: (x1 - x0) as u32, h: (y1 - y0) as u32 })
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub silent: bool,
    pub silent_auto_fullscreen: bool,
    pub autostart: bool,
    /// стартовать с правами администратора (через задачу планировщика, без окна UAC)
    pub admin_start: bool,
    pub check_updates: bool,
    /// OpenGL вместо программной отрисовки: плавнее на 4K, но драйвер держит ~300 МБ. Читается при запуске.
    pub gpu_render: bool,
    pub tray_click: TrayClick,
    pub theme: AppTheme,
    pub palette: Palette,
    pub hotkeys: Hotkeys,
    pub mouse_both_screenshot: bool,
    pub mouse_both_video: bool,
    pub also_save_file: bool,
    pub shots_dir: PathBuf,
    pub shot_name: String,
    pub format: ImageFormat,
    pub jpeg_quality: u8,
    pub always_editor: bool,
    pub remember_area: bool,
    pub last_area: Option<Area>,
    pub thickness: u8,
    pub color: u32,
    pub show_cursor: bool,
    pub video_dir: PathBuf,
    pub video_name: String,
    pub video_quality: VideoQuality,
    /// false — после выделения показывается кнопка «Старт»
    pub record_immediately: bool,
    /// id устройства; Some("") — по умолчанию, None — выключено
    pub mic: Option<String>,
    /// устройство вывода для loopback; та же схема, что у `mic`
    pub system_audio: Option<String>,
    /// symbolic link камеры; None — не подключена
    pub camera: Option<String>,
    pub cam_size: CamSize,
    /// размер, выставленный мышью, в логических px; 0 — по `cam_size`
    pub cam_px: u16,
    pub cam_shape: CamShape,
    pub highlight_cursor: bool,
    pub highlight_clicks: bool,
    pub mute_warning: bool,
    /// через сколько секунд рисунок поверх записи исчезает; 0 — остаётся
    pub draw_fade: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            silent: false,
            silent_auto_fullscreen: false,
            autostart: true,
            admin_start: true,
            check_updates: true,
            gpu_render: false,
            tray_click: TrayClick::ShowPanel,
            theme: AppTheme::System,
            palette: Palette::Rusty,
            hotkeys: Hotkeys::default(),
            mouse_both_screenshot: false,
            mouse_both_video: false,
            also_save_file: false,
            shots_dir: crate::winsys::known_folder_pictures().join("RustShoter"),
            shot_name: "Скриншот {YYYY}-{MM}-{DD} {hh}-{mm}-{ss}".into(),
            format: ImageFormat::Png,
            jpeg_quality: 90,
            always_editor: true,
            remember_area: false,
            last_area: None,
            thickness: 4,
            color: 0xE5483B,
            show_cursor: true,
            video_dir: crate::winsys::known_folder_videos().join("RustShoter"),
            video_name: "Видео {YYYY}-{MM}-{DD} {hh}-{mm}-{ss}".into(),
            video_quality: VideoQuality::FullHd30,
            record_immediately: true,
            mic: Some(String::new()),
            system_audio: None,
            camera: None,
            cam_size: CamSize::M,
            cam_px: 0,
            cam_shape: CamShape::Circle,
            highlight_cursor: false,
            highlight_clicks: false,
            mute_warning: true,
            draw_fade: 3,
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        // папка от самой Windows: переменная APPDATA бывает пустой, и тогда путь стал бы относительным
        crate::winsys::known_folder_roaming_appdata().join("RustShoter").join("settings.json")
    }

    pub fn load() -> Settings { Self::load_from(&Self::path()) }
    pub fn save(&self) -> io::Result<()> { self.save_to(&Self::path()) }

    pub fn load_from(p: &Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(p) else { return Settings::default() };
        match serde_json::from_str::<Settings>(&text) {
            Ok(s) => s.clamped(),
            Err(_) => {
                // битый файл не затираем молча: он остаётся рядом для разбора
                let _ = std::fs::rename(p, p.with_extension("json.bak"));
                Settings::default()
            }
        }
    }

    /// Через временный файл: выключение посреди записи не оставит полупустой JSON.
    pub fn save_to(&self, p: &Path) -> io::Result<()> {
        if let Some(dir) = p.parent() { std::fs::create_dir_all(dir)?; }
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        std::fs::rename(&tmp, p)
    }

    fn clamped(mut self) -> Settings {
        self.jpeg_quality = self.jpeg_quality.clamp(50, 100);
        self.thickness = self.thickness.clamp(1, 20);
        self
    }
}

/// Имя программы до 0.3.0.
pub const OLD_NAME: &str = "RustShooter";
const NAME: &str = "RustShoter";

/// Переезд со старого имени: папки настроек и истории, а папки снимков и видео — если в настройках стояли
/// они по умолчанию. `true` — настройки переехали (значит, это первый запуск после переименования).
/// shortcut: старую установку в Programs\RustShooter не переносим (её ставили единицы); убрать переезд через пару версий.
pub fn migrate_old_name() -> bool {
    use crate::winsys::*;
    migrate_in(&known_folder_roaming_appdata(), &known_folder_local_appdata(), &known_folder_pictures(), &known_folder_videos())
}

fn migrate_in(roaming: &Path, local: &Path, pictures: &Path, videos: &Path) -> bool {
    let mv = |root: &Path| {
        let (old, new) = (root.join(OLD_NAME), root.join(NAME));
        old.exists() && !new.exists() && std::fs::rename(&old, &new).is_ok()
    };
    mv(local);
    if !mv(roaming) { return false; }
    let p = roaming.join(NAME).join("settings.json");
    let mut s = Settings::load_from(&p);
    if s.shots_dir == pictures.join(OLD_NAME) && mv(pictures) { s.shots_dir = pictures.join(NAME); }
    if s.video_dir == videos.join(OLD_NAME) && mv(videos) { s.video_dir = videos.join(NAME); }
    let _ = s.save_to(&p);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::write;

    fn tmp() -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        (d, p)
    }

    #[test]
    fn video_defaults() {
        let s = Settings::default();
        assert_eq!(s.video_quality, VideoQuality::FullHd30);
        assert_eq!(s.mic, Some(String::new()));
        assert_eq!(s.system_audio, None);
        assert_eq!(s.camera, None);
        assert_eq!(s.cam_size, CamSize::M);
        assert!(s.record_immediately && s.mute_warning && !s.highlight_cursor && !s.highlight_clicks);
        assert!(s.video_dir.ends_with("RustShoter"));
        assert!(s.video_name.starts_with("Видео "));
    }

    #[test]
    fn old_json_gets_video_defaults() {
        let (_d, p) = tmp();
        write(&p, r#"{"silent": true, "format": "Jpeg"}"#).unwrap();
        let s = Settings::load_from(&p);
        assert!(s.silent);
        assert_eq!(s.video_quality, VideoQuality::FullHd30);
        assert_eq!(s.mic, Some(String::new()));
        // темы в старом файле нет — как в системе
        assert_eq!(s.theme, AppTheme::System);
        assert!(!s.gpu_render, "по умолчанию программная отрисовка");
    }

    #[test]
    fn roundtrip() {
        let (_d, p) = tmp();
        let mut s = Settings::default();
        s.jpeg_quality = 75;
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
    }

    #[test]
    fn partial_json_uses_defaults() {
        let (_d, p) = tmp();
        write(&p, r#"{"silent":true,"unknown_field":1}"#).unwrap();
        let s = Settings::load_from(&p);
        assert!(s.silent);
        assert_eq!(s.jpeg_quality, 90);
        assert_eq!(s.hotkeys.region, "PrtScr");
    }

    #[test]
    fn broken_json_keeps_backup() {
        let (_d, p) = tmp();
        write(&p, "{not json").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        assert!(p.with_extension("json.bak").exists());
    }

    #[test]
    fn missing_file_is_default() {
        let (_d, p) = tmp();
        assert_eq!(Settings::load_from(&p), Settings::default());
    }

    #[test]
    fn jpeg_quality_clamped() {
        let (_d, p) = tmp();
        write(&p, r#"{"jpeg_quality":10,"thickness":99}"#).unwrap();
        let s = Settings::load_from(&p);
        assert_eq!(s.jpeg_quality, 50);
        assert_eq!(s.thickness, 20);
    }

    #[test]
    fn defaults_match_spec() {
        let s = Settings::default();
        assert_eq!(s.hotkeys.window, "Alt+PrtScr");
        assert_eq!(s.hotkeys.monitor, "Shift+PrtScr");
        assert_eq!(s.hotkeys.desktop, "Ctrl+PrtScr");
        assert_eq!(s.hotkeys.record, "Ctrl+Shift+PrtScr");
        assert_eq!(s.hotkeys.pause, "Shift+Pause");
        assert_eq!(s.hotkeys.draw, "Ctrl+Shift+D");
        assert!(s.autostart && s.always_editor && s.show_cursor && !s.silent);
        assert!(s.admin_start, "с правами администратора по умолчанию: иначе PrtScr глохнет над админскими окнами");
        assert_eq!(s.format, ImageFormat::Png);
        assert!(s.shots_dir.ends_with("RustShoter"));
    }

    #[test]
    fn remembered_area_clamped() {
        let a = Area { monitor: "X".into(), x: 1800, y: 1000, w: 400, h: 300 };
        let c = a.clamp_to(1920, 1080).unwrap();
        assert!(c.x as u32 + c.w <= 1920 && c.y as u32 + c.h <= 1080);
        assert!(Area { monitor: "X".into(), x: 5000, y: 0, w: 10, h: 10 }.clamp_to(1920, 1080).is_none());
    }

    #[test]
    fn migrates_from_old_name() {
        let d = tempfile::tempdir().unwrap();
        let (roam, local, pics, vids) = (d.path().join("r"), d.path().join("l"), d.path().join("p"), d.path().join("v"));
        for x in [&roam, &local, &pics, &vids] { std::fs::create_dir_all(x.join("RustShooter")).unwrap(); }
        let mut old = Settings::default();
        old.shots_dir = pics.join("RustShooter");
        old.video_dir = d.path().join("custom");
        old.thickness = 7;
        old.save_to(&roam.join("RustShooter").join("settings.json")).unwrap();
        std::fs::write(local.join("RustShooter").join("h.png"), b"x").unwrap();

        assert!(migrate_in(&roam, &local, &pics, &vids));
        let s = Settings::load_from(&roam.join("RustShoter").join("settings.json"));
        assert_eq!(s.thickness, 7, "настройки переехали");
        assert_eq!(s.shots_dir, pics.join("RustShoter"), "папка снимков по умолчанию переименована");
        assert!(pics.join("RustShoter").exists() && !pics.join("RustShooter").exists());
        assert_eq!(s.video_dir, d.path().join("custom"), "своя папка видео не тронута");
        assert!(vids.join("RustShooter").exists());
        assert!(local.join("RustShoter").join("h.png").exists(), "история переехала");
        assert!(!migrate_in(&roam, &local, &pics, &vids), "второй раз — нечего переносить");
    }
}
