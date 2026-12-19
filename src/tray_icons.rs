// Embedded menu images, generated from the same StudioIcons set. Index = icon slot used by tray_menu.
macro_rules! set { ($brand:literal, $d:literal) => { [
    include_bytes!(concat!("../ui/tray-icons/", $brand, ".png")) as &[u8],
    include_bytes!(concat!("../ui/tray-icons/", $d, "/region.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/video.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/history.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/moon.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/settings.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/info.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/download.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/power.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/download.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/stop.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/pen.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/window.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/screen.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/screens.png")),
    include_bytes!(concat!("../ui/tray-icons/", $d, "/scroll.png")),
] } }
pub const COUNT: usize = 16;
pub fn images(dark: bool) -> [&'static [u8]; COUNT] {
    if dark { set!("brand-dark", "dark") } else { set!("brand-light", "light") }
}
/// Слот картинки для пункта меню.
pub fn slot(id: u32) -> usize { match id { 15 => 11, 16 => 15, 21 => 1, 22 => 12, 23 => 13, 24 => 14, n => n as usize } }
