//! Редактор поверх оверлея: пометки на выделенном кропе, итог — в буфер/файл/печать/OCR/закрепить.
use crate::{overlay, tray, Overlay, PxRect};
use image::RgbaImage;
use rustshoter::capture::{self, Shot};
use rustshoter::editor::{size_for, Doc, Pt, Shape, Tool};
use rustshoter::output;
use rustshoter::settings::Settings;
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// Порядок кнопок на панели = порядок `Overlay.tool`.
/// «Рука» в overlay.slint: не рисует, двигает рамку. Выбрана при каждом открытии редактора.
const HAND: i32 = 9;
pub const TOOLS: [Tool; 9] = [Tool::Arrow, Tool::Line, Tool::Pen, Tool::Marker, Tool::Rect, Tool::Ellipse, Tool::Text, Tool::Number, Tool::Blur];

struct Ed {
    shot: Shot,
    /// кроп в пикселях кадра
    rect: PxRect,
    doc: Doc,
    /// фигура, которую сейчас тянут мышью
    live: Option<Shape>,
    /// выбранная «Рукой» пометка
    sel: Option<usize>,
    grab: Option<Grab>,
    /// правят готовый текст: его номер и он сам, на экране вместо него — поле ввода
    retext: Option<(usize, Shape)>,
    /// серия мелких правок одной пометки (стрелки, ползунок толщины) отменяется целиком
    series: bool,
    settings: Settings,
    title: String,
    /// перерисовка уже запланирована: движения мыши между кадрами сливаются в одну
    pending: bool,
}

/// Что делают с выбранной пометкой, пока мышь нажата. Считаем от исходной фигуры: ошибки не копятся.
struct Grab { from: Pt, orig: Shape, handle: Option<usize>, moved: bool }

fn crop(shot: &Shot, r: &PxRect) -> RgbaImage {
    image::imageops::crop_imm(&shot.image, r.x as u32, r.y as u32, r.w as u32, r.h as u32).to_image()
}

pub fn rgb(c: slint::Color) -> u32 { (c.red() as u32) << 16 | (c.green() as u32) << 8 | c.blue() as u32 }

/// Начатая фигура инструмента в точке `p` (координаты кропа).
pub fn begin(tool: Tool, p: Pt, thickness: u8, color: u32, next_number: u32) -> Shape {
    let w = size_for(tool, thickness);
    match tool {
        Tool::Arrow => Shape::Arrow { a: p, b: p, w, color },
        Tool::Line => Shape::Line { a: p, b: p, w, color },
        Tool::Pen => Shape::Pen { pts: vec![p], w, color },
        Tool::Marker => Shape::Marker { pts: vec![p], w, color },
        Tool::Rect => Shape::Rect { a: p, b: p, w, color },
        Tool::Ellipse => Shape::Ellipse { a: p, b: p, w, color },
        Tool::Number => Shape::Number { at: p, n: next_number, r: w, color },
        Tool::Blur => Shape::Blur { a: p, b: p },
        // текст ставит отдельное поле ввода, сюда не попадает
        Tool::Text => Shape::Text { at: p, text: String::new(), size: w, color },
    }
}

/// Случайный клик стрелкой/прямоугольником не оставляет точку-мусор.
pub fn worth_keeping(s: &Shape) -> bool {
    let far = |a: &Pt, b: &Pt| (a.x - b.x).abs() + (a.y - b.y).abs() >= 3.0;
    match s {
        Shape::Arrow { a, b, .. } | Shape::Line { a, b, .. } | Shape::Rect { a, b, .. } | Shape::Ellipse { a, b, .. } | Shape::Blur { a, b } => far(a, b),
        _ => true,
    }
}

fn show(ui: &Overlay, ed: &mut Ed) {
    set_preview(ui, &ed.doc.render_with(ed.live.as_ref()));
    let on_screen = |p: Pt| (p.x.round() as i32 + ed.rect.x, p.y.round() as i32 + ed.rect.y);
    let sel = ed.sel.and_then(|i| ed.doc.shapes.get(i));
    ui.set_shape_sel(sel.map(|s| {
        let (lo, hi) = s.bounds();
        let ((x, y), (x1, y1)) = (on_screen(lo), on_screen(hi));
        PxRect { x, y, w: x1 - x, h: y1 - y }
    }).unwrap_or_default());
    ui.set_shape_handles(ModelRc::new(VecModel::from(sel.map(|s| s.handles()).unwrap_or_default().into_iter().map(|p| {
        let (x, y) = on_screen(p);
        PxRect { x, y, w: 0, h: 0 }
    }).collect::<Vec<_>>())));
    ui.set_locked(!ed.doc.shapes.is_empty());
    ui.set_preview_at(ed.rect.clone());
    ui.set_next_number(ed.doc.next_number() as i32);
    ui.set_can_undo(ed.doc.can_undo());
}

fn set_preview(ui: &Overlay, img: &RgbaImage) {
    ui.set_preview(Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height())));
}

/// Запомнить толщину и цвет (инструмент — нет: каждый снимок начинается с «Руки») и закрыть оверлей.
fn finish(ui: &Overlay) {
    let (thickness, color) = (ui.get_thickness().clamp(1, 20) as u8, rgb(ui.get_ink()));
    let s = crate::flow::settings();
    if (s.thickness, s.color) != (thickness, color) {
        crate::flow::update(|s| (s.thickness, s.color) = (thickness, color));
    }
    overlay::close();
}

/// Выделение готово: сразу отдать результат или открыть редактор на том же оверлее.
pub fn start(shot: Shot, rect: (u32, u32, u32, u32), title: String, settings: &Settings) {
    let r = PxRect { x: rect.0 as i32, y: rect.1 as i32, w: rect.2 as i32, h: rect.3 as i32 };
    let base = crop(&shot, &r);
    if !settings.always_editor {
        let done = output::deliver(&base, settings, &title);
        crate::history_ui::remember(&base);
        overlay::close();
        // редактора не было — говорим сами, что снимок готов
        return match done {
            Ok(file) => {
                let at = (shot.origin.0 + r.x + r.w / 2, shot.origin.1 + r.y + r.h / 2);
                crate::layered::flash(if file.is_some() { "Скопировано и сохранено" } else { "Скопировано" }, capture::monitor_under_cursor().scale, at);
            }
            Err(e) => tray::toast("RustShoter", &format!("Не сохранилось: {e}")),
        };
    }
    overlay::reveal(&edit(shot, r, base, title, settings));
}

/// Редактор на оверлее, ещё не показанный.
fn edit(shot: Shot, r: PxRect, base: RgbaImage, title: String, settings: &Settings) -> Overlay {
    let ui = overlay::prepare(&shot);
    ui.set_sel(r.clone());
    ui.set_has_sel(true);
    ui.set_done(true);
    ui.set_home(overlay::home(&shot, &r));
    ui.set_with_file(settings.also_save_file);
    ui.set_editing(true);
    ui.set_tool(HAND);
    ui.set_thickness(settings.thickness as i32);
    ui.set_ink(slint::Color::from_rgb_u8((settings.color >> 16) as u8, (settings.color >> 8) as u8, settings.color as u8));
    let ed = Rc::new(RefCell::new(Ed { shot, rect: r, doc: Doc::new(base), live: None, sel: None, grab: None, retext: None, series: false, settings: settings.clone(), title, pending: false }));

    let w = ui.as_weak();
    let e = ed.clone();
    ui.on_draw_begin(move |x, y| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        let p = Pt { x: (x - ed.rect.x) as f32 + 0.5, y: (y - ed.rect.y) as f32 + 0.5 };
        ed.sel = None;
        let s = begin(TOOLS[ui.get_tool().clamp(0, 8) as usize], p, ui.get_thickness().clamp(1, 20) as u8, rgb(ui.get_ink()), ed.doc.next_number());
        if matches!(s, Shape::Number { .. }) { ed.doc.push(s); } else { ed.live = Some(s); }
        show(&ui, &mut ed);
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_grab_shape(move |x, y| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return false };
        let p = Pt { x: (x - ed.rect.x) as f32 + 0.5, y: (y - ed.rect.y) as f32 + 0.5 };
        let near = |h: &Pt| (h.x - p.x).abs() <= 8.0 && (h.y - p.y).abs() <= 8.0;
        let handle = ed.sel.and_then(|i| ed.doc.shapes.get(i)).and_then(|s| s.handles().iter().position(near));
        if handle.is_none() { ed.sel = ed.doc.at(p); }
        ed.series = false;
        ed.grab = ed.sel.map(|i| Grab { from: p, orig: ed.doc.shapes[i].clone(), handle, moved: false });
        show(&ui, &mut ed);
        ed.sel.is_some()
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_deselect(move || {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        if ed.sel.take().is_some() { show(&ui, &mut ed); }
    });
    // правка выбранной пометки: 0 — цвет, 1 — толщина, 2 — сдвинуть на (dx, dy), 3 — удалить. false — ничего не выбрано
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_edit_shape(move |what, dx, dy| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return false };
        let Some(i) = ed.sel.filter(|i| *i < ed.doc.shapes.len()) else { return false };
        if what == 3 {
            ed.doc.remove(i);
            (ed.sel, ed.series) = (None, false);
        } else {
            // цвет — отдельный шаг отмены, остальное идёт серией
            if what == 0 || !ed.series { ed.doc.checkpoint(); }
            ed.series = what != 0;
            let s = &mut ed.doc.shapes[i];
            match what {
                0 => s.set_color(rgb(ui.get_ink())),
                1 => s.set_thickness(ui.get_thickness().clamp(1, 20) as u8),
                _ => s.translate(dx as f32, dy as f32),
            }
        }
        show(&ui, &mut ed);
        true
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_draw_move(move |x, y, shift| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        let p = Pt { x: (x - ed.rect.x) as f32 + 0.5, y: (y - ed.rect.y) as f32 + 0.5 };
        let ed_ = &mut *ed;
        if let Some(s) = ed_.live.as_mut() { s.extend(p, shift); }
        else if let (Some(g), Some(i)) = (ed_.grab.as_mut(), ed_.sel) {
            // просто клик по пометке — не правка
            if !g.moved && (p.x - g.from.x).abs() + (p.y - g.from.y).abs() < 2.0 { return; }
            if !std::mem::replace(&mut g.moved, true) { ed_.doc.checkpoint(); }
            let mut s = g.orig.clone();
            match g.handle { Some(h) => s.drag_handle(h, p, shift), None => s.translate(p.x - g.from.x, p.y - g.from.y) }
            ed_.doc.shapes[i] = s;
        } else { return; }
        // кадр 4K рисуется ~15 мс, а игровая мышь шлёт до 1000 движений в секунду — рисуем раз за проход цикла
        if std::mem::replace(&mut ed.pending, true) { return; }
        let (w, e) = (ui.as_weak(), e.clone());
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
            ed.pending = false;
            show(&ui, &mut ed);
        });
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_draw_end(move || {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        ed.grab = None;
        if let Some(s) = ed.live.take().filter(worth_keeping) { ed.doc.push(s); }
        show(&ui, &mut ed);
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_put_text(move |x, y, text| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        let at = Pt { x: (x - ed.rect.x) as f32, y: (y - ed.rect.y) as f32 };
        let size = if ui.get_text_px() > 0.0 { ui.get_text_px() } else { size_for(Tool::Text, ui.get_thickness().clamp(1, 20) as u8) };
        let mut new = Shape::Text { at, text: text.trim_end().into(), size, color: rgb(ui.get_ink()) };
        let empty = text.trim().is_empty();
        match ed.retext.take() {
            Some((i, old)) => {
                if let (Shape::Text { at, .. }, Shape::Text { at: was, .. }) = (&mut new, &old) { *at = *was; }
                ed.doc.shapes[i] = old.clone();
                if empty { ed.doc.remove(i); } else if new != old { ed.doc.checkpoint(); ed.doc.shapes[i] = new; }
            }
            None if empty => return,
            None => ed.doc.push(new),
        }
        show(&ui, &mut ed);
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_take_text(move |x, y| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return false };
        let p = Pt { x: (x - ed.rect.x) as f32 + 0.5, y: (y - ed.rect.y) as f32 + 0.5 };
        let Some(i) = ed.doc.at(p) else { return false };
        let old = ed.doc.shapes[i].clone();
        let Shape::Text { at, text, size, color } = &old else { return false };
        ui.set_text_x(at.x.round() as i32 + ed.rect.x);
        ui.set_text_y(at.y.round() as i32 + ed.rect.y);
        ui.set_text_px(*size);
        ui.set_ink(slint::Color::from_rgb_u8((color >> 16) as u8, (color >> 8) as u8, *color as u8));
        ui.set_typed(text.as_str().into());
        if let Shape::Text { text, .. } = &mut ed.doc.shapes[i] { text.clear(); }
        (ed.sel, ed.grab, ed.retext) = (None, None, Some((i, old)));
        show(&ui, &mut ed);
        true
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_drop_text(move || {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        if let Some((i, old)) = ed.retext.take() { ed.doc.shapes[i] = old; show(&ui, &mut ed); }
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_undo(move || {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        (ed.sel, ed.series) = (None, false);
        if ed.doc.undo() { show(&ui, &mut ed); }
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_redo(move || {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        (ed.sel, ed.series) = (None, false);
        if ed.doc.redo() { show(&ui, &mut ed); }
    });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_sel_changed(move |r| {
        let (Some(ui), mut ed) = (w.upgrade(), e.borrow_mut()) else { return };
        // пометки привязаны к экрану: рамка сдвинулась влево — в новом кропе они правее
        let (dx, dy) = ((ed.rect.x - r.x) as f32, (ed.rect.y - r.y) as f32);
        let base = crop(&ed.shot, &r);
        ed.doc.recrop(base, dx, dy);
        ed.rect = r;
        ui.set_home(overlay::home(&ed.shot, &ed.rect));
        show(&ui, &mut ed);
    });
    let e = ed.clone();
    ui.on_pick(move |x, y| {
        let ed = e.borrow();
        let p = ed.shot.image.get_pixel((x.max(0) as u32).min(ed.shot.image.width() - 1), (y.max(0) as u32).min(ed.shot.image.height() - 1));
        slint::Color::from_rgb_u8(p[0], p[1], p[2])
    });
    // закрыли с пометками — работа не пропадает, снимок остаётся в истории
    let leave = |ui: &Overlay, ed: &Ed| {
        if !ed.doc.shapes.is_empty() { crate::history_ui::remember(&ed.doc.render()); }
        finish(ui);
    };
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_cancel(move || { if let Some(ui) = w.upgrade() { leave(&ui, &e.borrow()); } });
    let (w, e) = (ui.as_weak(), ed.clone());
    ui.on_act(move |what| {
        let Some(ui) = w.upgrade() else { return };
        let ed = e.borrow();
        let img = ed.doc.render();
        // уведомление Windows под редактором не видно — говорим в нём самом
        let fail = |e: String| { rustshoter::log::line(&e); ui.set_status(e.as_str().into()) };
        ui.set_status("".into());
        // в историю — только то, что действительно ушло пользователю
        let done = |img: &RgbaImage| { crate::history_ui::remember(img); finish(&ui); };
        match what.as_str() {
            // при ошибке редактор остаётся открытым, снимок не потерян
            "deliver" => match output::deliver(&img, &ed.settings, &ed.title) {
                Ok(_) => done(&img),
                Err(e) => fail(format!("Не сохранилось: {e}")),
            },
            "copy" => match output::to_clipboard(&img) {
                Ok(()) => done(&img),
                Err(e) => fail(e),
            },
            "save-as" => match (crate::actions::save_as_dialog(overlay::hwnd_of(ui.window()), &img, &ed.settings, &ed.title), overlay::ignore_esc()).0 {
                Ok(Some(_)) => done(&img),
                Ok(None) => {}
                Err(e) => fail(format!("Не сохранилось: {e}")),
            },
            "print" => match crate::actions::print(&img) {
                Ok(()) => done(&img),
                Err(e) => fail(format!("Печать: {e}")),
            },
            "pin" => {
                let at = (ed.shot.origin.0 + ed.rect.x, ed.shot.origin.1 + ed.rect.y);
                done(&img);
                crate::actions::pin(img, at);
            }
            "ocr" => {
                ui.set_status("Распознаю текст…".into());
                let w = ui.as_weak();
                // распознавание идёт ~секунду — в фоне, редактор не замирает
                std::thread::spawn(move || {
                    let r = crate::actions::ocr(&img);
                    let _ = slint::invoke_from_event_loop(move || {
                        let msg = match r {
                            Ok(t) if !t.trim().is_empty() => match arboard::Clipboard::new().and_then(|mut c| c.set_text(t)) {
                                Ok(()) => "Текст скопирован в буфер обмена".to_string(),
                                Err(e) => format!("Буфер обмена: {e}"),
                            },
                            Ok(_) => "Текст не найден".to_string(),
                            Err(e) => format!("Распознавание: {e}"),
                        };
                        // редактор уже закрыли — тогда обычным уведомлением
                        match w.upgrade().filter(|ui| overlay::is_open() && ui.get_editing()) {
                            Some(ui) => {
                                ui.set_status(msg.as_str().into());
                                slint::Timer::single_shot(std::time::Duration::from_secs(3), move || {
                                    if let Some(ui) = w.upgrade() { if ui.get_status() == msg.as_str() { ui.set_status("".into()); } }
                                });
                            }
                            None => tray::toast("RustShoter", &msg),
                        }
                    });
                });
            }
            _ => leave(&ui, &ed),
        }
    });

    show(&ui, &mut ed.borrow_mut());
    ui
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_order_matches_toolbar() {
        assert_eq!(TOOLS[0], Tool::Arrow);
        assert_eq!(TOOLS[6], Tool::Text);
        assert_eq!(TOOLS[8], Tool::Blur);
    }

    /// Текст в две строки, правка двойным щелчком «Рукой», Esc возвращает прежний, отмена и возврат.
    #[test]
    fn text_is_edited_in_place() {
        use slint::platform::{Key, PointerEventButton, WindowEvent};
        crate::test_ui::init();
        let image = RgbaImage::from_pixel(400, 300, image::Rgba([255; 4]));
        let ui = edit(Shot { image: image.clone(), origin: (0, 0) }, PxRect { x: 0, y: 0, w: 400, h: 300 }, image, String::new(), &Settings::default());
        ui.show().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(400, 300));
        let w = ui.window();
        w.dispatch_event(WindowEvent::WindowActiveChanged(true));
        let ink = || ui.get_preview().to_rgba8().unwrap().as_slice().iter().filter(|p| p.g < 200).count();
        let key = |t: slint::SharedString| for e in [WindowEvent::KeyPressed { text: t.clone() }, WindowEvent::KeyReleased { text: t.clone() }] { w.dispatch_event(e); };
        let click = |x: f32, y: f32, n: usize| for _ in 0..n {
            let position = slint::LogicalPosition::new(x, y);
            for e in [WindowEvent::PointerPressed { position, button: PointerEventButton::Left }, WindowEvent::PointerReleased { position, button: PointerEventButton::Left }] { w.dispatch_event(e); }
        };
        // «Текст» — восьмая кнопка панели
        key("8".into());
        assert_eq!(ui.get_tool(), 6);
        click(40.0, 60.0, 1);
        key("Н".into());
        w.dispatch_event(WindowEvent::KeyPressed { text: Key::Shift.into() });
        key(Key::Return.into());
        w.dispatch_event(WindowEvent::KeyReleased { text: Key::Shift.into() });
        assert_eq!(ui.get_typed(), "Н\n", "Shift+Enter — новая строка");
        key("Н".into());
        key(Key::Return.into());
        let two = ink();
        assert!(two > 40 && ui.get_can_undo(), "две строки на снимке: {two}");

        // Esc во время правки возвращает прежний текст
        key("1".into());
        click(46.0, 72.0, 2);
        assert_eq!((ui.get_typed().as_str(), ink()), ("Н\nН", 0), "вместо текста — поле ввода");
        ui.invoke_escape();
        assert_eq!(ink(), two);
        // дописали букву
        click(46.0, 72.0, 2);
        key("Н".into());
        key(Key::Return.into());
        let three = ink();
        assert!(three > two, "{three} и {two}");
        ui.invoke_undo();
        assert_eq!(ink(), two);
        ui.invoke_redo();
        assert_eq!(ink(), three);
        overlay::close();
    }

    #[test]
    fn click_without_drag_is_dropped() {
        let p = Pt { x: 5.0, y: 5.0 };
        assert!(!worth_keeping(&begin(Tool::Rect, p, 4, 0, 1)));
        let mut s = begin(Tool::Arrow, p, 4, 0, 1);
        s.extend(Pt { x: 30.0, y: 5.0 }, false);
        assert!(worth_keeping(&s));
        // клик карандашом — точка остаётся
        assert!(worth_keeping(&begin(Tool::Pen, p, 4, 0, 1)));
    }

    #[test]
    fn number_uses_radius_from_thickness() {
        let Shape::Number { n, r, .. } = begin(Tool::Number, Pt { x: 0.0, y: 0.0 }, 4, 0, 3) else { panic!() };
        assert_eq!((n, r), (3, 16.0));
    }
}
