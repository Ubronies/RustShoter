fn main() {
    slint_build::compile("ui/app.slint").unwrap();
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // id 1 — значок exe, окон и трея
        winresource::WindowsResource::new()
            .set_icon("ui/assets/icon.ico")
            .set_manifest_file("app.manifest")
            .compile()
            .unwrap();
    }
}
