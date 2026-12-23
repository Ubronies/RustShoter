fn main() {
    slint_build::compile_with_config("ui/app.slint", slint_build::CompilerConfiguration::new().with_edition((1, 19))).unwrap();
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // id 1 — значок exe и окон; трей: 2/3 — под тёмную/светлую панель задач, 4/5 — они же во время записи, 6/7 — в тихом режиме (scripts/tray_moon.py)
        winresource::WindowsResource::new()
            .set_icon("ui/assets/icon.ico")
            .set_icon_with_id("ui/assets/tray-dark.ico", "2")
            .set_icon_with_id("ui/assets/tray-light.ico", "3")
            .set_icon_with_id("ui/assets/tray-rec-dark.ico", "4")
            .set_icon_with_id("ui/assets/tray-rec-light.ico", "5")
            .set_icon_with_id("ui/assets/tray-silent-dark.ico", "6")
            .set_icon_with_id("ui/assets/tray-silent-light.ico", "7")
            .set_manifest_file("app.manifest")
            .compile()
            .unwrap();
    }
}
