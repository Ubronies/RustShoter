//! Картинки для README из настоящих окон программы, в двойном размере. Сцены снимает scripts/readme/scenes.ps1:
//! `cargo test --bin rustshoter -- --ignored readme_shots` → docs/*.png.
use crate::{settings_ui, settings_ui::tests::full_window, test_ui, Cfg, HistoryWindow, Overlay, PxRect, RecordPanel, Theme, TrayPanel};
use image::{imageops, Rgba, RgbaImage};
use rustshoter::{editor::{Doc, Pt, Shape}, winsys};
use slint::{platform::WindowEvent, ComponentHandle, ModelRc, PhysicalSize, SharedPixelBuffer, VecModel};

const RED: u32 = 0xe5483b;

/// Последнее созданное окно размером `w`×`h` логических точек.
fn shot(win: &slint::Window, w: u32, h: u32) -> RgbaImage {
    win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
    win.set_size(PhysicalSize::new(w * 2, h * 2));
    let mut img = RgbaImage::from_raw(w * 2, h * 2, test_ui::render(w * 2, h * 2).concat()).unwrap();
    // отрисовка отдаёт цвета, уже умноженные на прозрачность, а в PNG они обычные
    for Rgba([r, g, b, a]) in img.pixels_mut() {
        if *a > 0 { for c in [r, g, b] { *c = (*c as u32 * 255 / *a as u32).min(255) as u8; } }
    }
    img
}

fn picture(img: &RgbaImage) -> slint::Image { slint::Image::from_rgba8(SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height())) }
fn at(x: f32, y: f32) -> Pt { Pt { x, y } }
fn dress(t: Theme<'_>, dark: bool) { t.set_dark(dark); t.set_motion(false); t.set_win10(winsys::is_win10()); }

const SEL: PxRect = PxRect { x: 216, y: 184, w: 1528, h: 800 };

/// Кусок страницы заказа с пометками.
fn marked(scene: &RgbaImage) -> RgbaImage {
    let sel = SEL;
    let mut doc = Doc::new(imageops::crop_imm(scene, sel.x as u32, sel.y as u32, sel.w as u32, sel.h as u32).to_image());
    for mut s in [
        Shape::Blur { a: at(434.0, 846.0), b: at(826.0, 950.0) },
        Shape::Marker { pts: vec![at(434.0, 767.0), at(730.0, 767.0)], w: 10.0, color: 0xfacc15 },
        Shape::Rect { a: at(1200.0, 567.0), b: at(1676.0, 626.0), w: 6.0, color: RED },
        Shape::Arrow { a: at(1040.0, 742.0), b: at(1188.0, 616.0), w: 7.0, color: RED },
        Shape::Text { at: at(872.0, 748.0), text: "Код принят,\nа скидки нет".into(), size: 38.0, color: RED },
        Shape::Number { at: at(1708.0, 438.0), n: 1, r: 26.0, color: RED },
        Shape::Number { at: at(1708.0, 597.0), n: 2, r: 26.0, color: RED },
    ] {
        s.translate(-sel.x as f32, -sel.y as f32);
        doc.push(s);
    }
    doc.render()
}

/// Редактор поверх страницы заказа.
fn editor(scene: &RgbaImage) -> RgbaImage {
    let o = Overlay::new().unwrap();
    dress(o.global::<Theme>(), true);
    o.set_shot(picture(scene));
    o.set_preview(picture(&marked(scene)));
    o.set_preview_at(SEL);
    o.set_sel(SEL);
    o.set_home(PxRect { x: 0, y: 0, w: scene.width() as i32, h: scene.height() as i32 });
    o.set_can_undo(true);
    o.set_has_sel(true);
    o.set_done(true);
    o.set_editing(true);
    o.set_locked(true);
    o.set_tool(0);
    o.set_thickness(7);
    o.show().unwrap();
    shot(o.window(), 980, 640)
}

/// Запись карты: рамка, рисунки, панель.
fn record(scene: &RgbaImage) -> RgbaImage {
    use tiny_skia::*;
    let mut doc = Doc::new(scene.clone());
    doc.push(Shape::Ellipse { a: at(1494.0, 192.0), b: at(1674.0, 360.0), w: 7.0, color: RED });
    doc.push(Shape::Arrow { a: at(1360.0, 474.0), b: at(1502.0, 340.0), w: 7.0, color: RED });
    doc.push(Shape::Text { at: at(1196.0, 462.0), text: "Вот сюда".into(), size: 46.0, color: RED });
    let mut img = doc.render();
    // рамка записи — как в record_ui::frame, вдвое крупнее
    let mut pm = Pixmap::new(img.width(), img.height()).unwrap();
    let mut p = Paint::default();
    p.set_color_rgba8(0xe5, 0x48, 0x3b, 255);
    let stroke = Stroke { width: 4.0, dash: StrokeDash::new(vec![16.0, 12.0], 0.0), ..Default::default() };
    pm.stroke_path(&PathBuilder::from_rect(Rect::from_ltrb(180.0, 148.0, 1780.0, 1050.0).unwrap()), &p, &stroke, Transform::identity(), None);
    imageops::overlay(&mut img, &RgbaImage::from_raw(pm.width(), pm.height(), pm.take_demultiplied()).unwrap(), 0, 0);

    let r = RecordPanel::new().unwrap();
    dress(r.global::<Theme>(), true);
    r.set_has_mic(true);
    r.set_has_sys(true);
    r.set_mic_level(0.6);
    r.set_sys_level(0.3);
    r.set_started(true);
    r.set_time("01:24".into());
    r.set_draw_ink(slint::Color::from_rgb_u8(0xe5, 0x48, 0x3b));
    r.set_draw_tool(0);
    r.set_drawing(true);
    r.show().unwrap();
    let panel = shot(r.window(), r.get_need_w() as u32, r.get_need_h() as u32);
    imageops::overlay(&mut img, &panel, 184, 1074);
    img
}

#[test]
#[ignore]
fn readme_shots() {
    test_ui::init();
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let scene = |name: &str| image::open(std::env::temp_dir().join("rustshoter-shots").join(name)).expect("сначала scripts/readme/scenes.ps1").to_rgba8();
    let (order, map) = (scene("scene-order.png"), scene("scene-map.png"));
    image::DynamicImage::from(editor(&order)).to_rgb8().save(docs.join("editor.png")).unwrap();
    image::DynamicImage::from(record(&map)).to_rgb8().save(docs.join("record.png")).unwrap();

    // миниатюры истории — куски тех же сцен
    let (order_marked, map_marked) = (marked(&order), record(&map));
    let cut = |img: &RgbaImage, (x, y, w, h): (u32, u32, u32, u32)| picture(&image::DynamicImage::from(imageops::crop_imm(img, x, y, w, h).to_image()).thumbnail(308, 172).to_rgba8());
    let cuts = [
        (&order_marked, (0, 0, 1528, 800)), (&map_marked, (186, 154, 1588, 890)), (&order, (1180, 302, 524, 636)), (&map, (1084, 152, 692, 480)), (&order, (0, 0, 1960, 1280)),
        (&order_marked, (964, 118, 564, 330)), (&order, (240, 300, 880, 340)), (&map, (184, 152, 540, 300)), (&map, (0, 0, 1960, 1280)), (&order, (240, 680, 880, 280)),
        (&map_marked, (1180, 160, 560, 400)), (&order_marked, (604, 356, 900, 420)), (&map, (300, 480, 900, 420)), (&order, (1200, 700, 500, 230)), (&map, (184, 700, 1592, 500)),
        (&order, (240, 310, 460, 150)), (&map, (1500, 200, 276, 420)), (&order, (240, 480, 460, 150)), (&map, (184, 152, 1592, 1048)), (&order, (184, 80, 1592, 1000)),
    ];
    let thumbs: Vec<_> = cuts.iter().map(|(img, r)| cut(img, *r)).collect();
    let times: Vec<slint::SharedString> = ["21.12, 11:52", "21.12, 11:40", "21.12, 11:38", "21.12, 11:21", "21.12, 10:47", "21.12, 10:46", "21.12, 10:02", "20.12, 19:15", "20.12, 19:14", "20.12, 18:30",
        "20.12, 17:52", "20.12, 16:08", "20.12, 16:05", "20.12, 12:33", "20.12, 11:20", "19.12, 21:44", "19.12, 21:40", "19.12, 20:18", "19.12, 14:09", "19.12, 14:02"].map(Into::into).into();

    for (dark, th) in [(true, "dark"), (false, "light")] {
        let save = |img: RgbaImage, name: &str| img.save(docs.join(format!("{name}-{th}.png"))).unwrap();
        let w = full_window();
        dress(w.global::<Theme>(), dark);
        w.global::<Cfg>().set_hotkeys(settings_ui::hotkey_model(&Default::default(), &Default::default()));
        save(shot(w.window(), 940, 620), "settings");

        let h = HistoryWindow::new().unwrap();
        dress(h.global::<Theme>(), dark);
        h.set_shots(ModelRc::new(VecModel::from(thumbs.clone())));
        h.set_times(ModelRc::new(VecModel::from(times.clone())));
        h.show().unwrap();
        save(shot(h.window(), 940, 620), "history");

        // обе панели трея рядом, по нижнему краю — как над панелью задач
        let [left, right] = [false, true].map(|full| {
            let p = TrayPanel::new().unwrap();
            dress(p.global::<Theme>(), dark);
            let (w, h) = crate::tray_panel::fill(&p, full);
            p.set_current(if full { -1 } else { 0 });
            p.show().unwrap();
            shot(p.window(), w as u32, h as u32)
        });
        let mut both = RgbaImage::new(left.width() + right.width() + 64, right.height());
        imageops::replace(&mut both, &left, 0, (right.height() - left.height()) as i64);
        imageops::replace(&mut both, &right, left.width() as i64 + 64, 0);
        save(both, "tray");
    }
}
