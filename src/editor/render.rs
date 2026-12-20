//! Один растеризатор и для превью, и для файла: что видно в редакторе, то и сохранится.
use super::model::{Doc, Pt, Shape};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use image::RgbaImage;
use std::sync::OnceLock;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

impl Doc {
    /// База + все фигуры по порядку. База не меняется.
    pub fn render(&self) -> RgbaImage { self.render_with(None) }

    /// То же и ещё фигура, которую сейчас тянут мышью.
    pub fn render_with(&self, live: Option<&Shape>) -> RgbaImage {
        let (w, h) = self.base.dimensions();
        let mut pm = to_pixmap(&self.base);
        for s in self.shapes.iter().chain(live) { draw(&mut pm, s); }
        RgbaImage::from_raw(w, h, pm.take_demultiplied()).expect("размер совпадает")
    }
}

fn to_pixmap(img: &RgbaImage) -> Pixmap {
    let mut pm = Pixmap::new(img.width().max(1), img.height().max(1)).expect("ненулевой размер");
    // tiny-skia хранит цвет premultiplied
    for (d, s) in pm.data_mut().chunks_exact_mut(4).zip(img.as_raw().chunks_exact(4)) {
        let a = s[3] as u16;
        d.copy_from_slice(&[(s[0] as u16 * a / 255) as u8, (s[1] as u16 * a / 255) as u8, (s[2] as u16 * a / 255) as u8, s[3]]);
    }
    pm
}

fn paint(color: u32, alpha: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8((color >> 16) as u8, (color >> 8) as u8, color as u8, alpha);
    p.anti_alias = true;
    p
}

fn stroke(w: f32, cap: LineCap) -> Stroke {
    Stroke { width: w.max(1.0), line_cap: cap, line_join: LineJoin::Round, ..Stroke::default() }
}

fn rect(a: Pt, b: Pt) -> Option<Rect> {
    Rect::from_ltrb(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
}

fn polyline(pts: &[Pt]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(pts.first()?.x, pts[0].y);
    // одна точка (клик без движения) — короткий штрих, чтобы след остался
    if pts.len() == 1 { pb.line_to(pts[0].x + 0.1, pts[0].y); }
    for p in &pts[1..] { pb.line_to(p.x, p.y); }
    pb.finish()
}

/// Штрих от руки без дрожи: точки чаще 3 px прорежены, каждая подтянута к соседям не дальше 2 px
/// (повороты и углы остаются на месте), между ними — кривые, а не отрезки.
fn smooth(pts: &[Pt]) -> Vec<Pt> {
    let Some((&first, &last)) = pts.first().zip(pts.last()) else { return Vec::new() };
    let far = |a: Pt, b: Pt, d: f32| (a.x - b.x).hypot(a.y - b.y) >= d;
    let mut raw = vec![first];
    for &p in pts { if far(p, raw[raw.len() - 1], 3.0) { raw.push(p); } }
    if raw.len() > 1 && !far(last, raw[raw.len() - 1], 3.0) { raw.pop(); }
    if raw.len() == 1 && far(last, first, 0.5) || raw.len() > 1 { raw.push(last); }
    let mut out = raw.clone();
    for _ in 0..4 {
        let prev = out.clone();
        for i in 1..out.len().saturating_sub(1) {
            let avg = |f: fn(&Pt) -> f32| (f(&prev[i - 1]) + 2.0 * f(&prev[i]) + f(&prev[i + 1])) / 4.0;
            let (dx, dy) = (avg(|p| p.x) - raw[i].x, avg(|p| p.y) - raw[i].y);
            let k = (2.0 / dx.hypot(dy).max(1e-6)).min(1.0);
            out[i] = Pt { x: raw[i].x + dx * k, y: raw[i].y + dy * k };
        }
    }
    out
}

fn freehand(pts: &[Pt]) -> Option<tiny_skia::Path> {
    let p = smooth(pts);
    if p.len() < 3 { return polyline(&p); }
    let mut pb = PathBuilder::new();
    pb.move_to(p[0].x, p[0].y);
    for i in 1..p.len() - 1 {
        let end = if i + 2 == p.len() { p[i + 1] } else { Pt { x: (p[i].x + p[i + 1].x) / 2.0, y: (p[i].y + p[i + 1].y) / 2.0 } };
        pb.quad_to(p[i].x, p[i].y, end.x, end.y);
    }
    pb.finish()
}

/// Нарисовать фигуру поверх картинки.
pub fn draw(pm: &mut Pixmap, s: &Shape) {
    let id = Transform::identity();
    match s {
        Shape::Line { a, b, w, color } => {
            if let Some(p) = polyline(&[*a, *b]) { pm.stroke_path(&p, &paint(*color, 255), &stroke(*w, LineCap::Round), id, None); }
        }
        Shape::Arrow { a, b, w, color } => arrow(pm, *a, *b, *w, *color),
        Shape::Pen { pts, w, color } => {
            if let Some(p) = freehand(pts) { pm.stroke_path(&p, &paint(*color, 255), &stroke(*w, LineCap::Round), id, None); }
        }
        Shape::Marker { pts, w, color } => {
            if let Some(p) = freehand(pts) { pm.stroke_path(&p, &paint(*color, 0x66), &stroke(*w * 4.0, LineCap::Butt), id, None); }
        }
        Shape::Rect { a, b, w, color } => {
            if let Some(r) = rect(*a, *b) { pm.stroke_path(&PathBuilder::from_rect(r), &paint(*color, 255), &stroke(*w, LineCap::Square), id, None); }
        }
        Shape::Ellipse { a, b, w, color } => {
            let mut pb = PathBuilder::new();
            if let Some(r) = rect(*a, *b) { pb.push_oval(r); }
            if let Some(p) = pb.finish() { pm.stroke_path(&p, &paint(*color, 255), &stroke(*w, LineCap::Round), id, None); }
        }
        Shape::Blur { a, b } => pixelate(pm, *a, *b),
        Shape::Text { at, text, size, color } => {
            let f = font();
            let sf = f.as_scaled(em(f, *size));
            let mut y = at.y + sf.ascent();
            for line in text.lines() {
                glyphs(pm, f, line, at.x, y, *size, *color);
                y += sf.height() + sf.line_gap();
            }
        }
        Shape::Number { at, n, r, color } => {
            // белый кружок, кольцо и цифра — цветом инструмента. Пропорции те же, что у кружка под курсором (overlay.slint)
            let ring = (r * 0.2).max(2.0);
            if let Some(c) = PathBuilder::from_circle(at.x, at.y, *r) { pm.fill_path(&c, &paint(0xFFFFFF, 255), FillRule::Winding, id, None); }
            if let Some(c) = PathBuilder::from_circle(at.x, at.y, r - ring / 2.0) { pm.stroke_path(&c, &paint(*color, 255), &stroke(ring, LineCap::Round), id, None); }
            let text = n.to_string();
            let size = r * if text.len() > 1 { 0.8 } else { 1.0 };
            // центр по самим штрихам цифры, а не по строке
            if let Some(b) = ink_bounds(bold(), &text, size) {
                glyphs(pm, bold(), &text, at.x - (b.min.x + b.max.x) / 2.0, at.y - (b.min.y + b.max.y) / 2.0, size, *color);
            }
        }
    }
}

fn arrow(pm: &mut Pixmap, a: Pt, b: Pt, w: f32, color: u32) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 { return; }
    let (ux, uy) = (dx / len, dy / len);
    let head = (3.0 * w).max(10.0).min(len);
    let half = head * 0.6;
    let base = Pt { x: b.x - ux * head, y: b.y - uy * head };
    let id = Transform::identity();
    // линия заканчивается внутри наконечника, чтобы не торчала из острия
    let end = Pt { x: base.x + ux * head * 0.3, y: base.y + uy * head * 0.3 };
    if let Some(p) = polyline(&[a, end]) { pm.stroke_path(&p, &paint(color, 255), &stroke(w, LineCap::Round), id, None); }
    let mut pb = PathBuilder::new();
    pb.move_to(b.x, b.y);
    pb.line_to(base.x - uy * half, base.y + ux * half);
    pb.line_to(base.x + uy * half, base.y - ux * half);
    pb.close();
    if let Some(p) = pb.finish() { pm.fill_path(&p, &paint(color, 255), FillRule::Winding, id, None); }
}

/// Пикселизация крупными блоками среднего цвета: текст под ней не восстановить.
fn pixelate(pm: &mut Pixmap, a: Pt, b: Pt) {
    let (pw, ph) = (pm.width() as i64, pm.height() as i64);
    let x0 = (a.x.min(b.x).floor() as i64).clamp(0, pw);
    let y0 = (a.y.min(b.y).floor() as i64).clamp(0, ph);
    let x1 = (a.x.max(b.x).ceil() as i64).clamp(0, pw);
    let y1 = (a.y.max(b.y).ceil() as i64).clamp(0, ph);
    if x1 <= x0 || y1 <= y0 { return; }
    let block = ((x1 - x0).min(y1 - y0) / 12).max(10);
    let data = pm.data_mut();
    let idx = |x: i64, y: i64| ((y * pw + x) * 4) as usize;
    for by in (y0..y1).step_by(block as usize) {
        for bx in (x0..x1).step_by(block as usize) {
            let (ex, ey) = ((bx + block).min(x1), (by + block).min(y1));
            let mut sum = [0u64; 4];
            for y in by..ey { for x in bx..ex { let i = idx(x, y); for c in 0..4 { sum[c] += data[i + c] as u64; } } }
            let n = ((ex - bx) * (ey - by)) as u64;
            let avg = sum.map(|s| (s / n) as u8);
            for y in by..ey { for x in bx..ex { let i = idx(x, y); data[i..i + 4].copy_from_slice(&avg); } }
        }
    }
}

fn load_font(names: &[&str]) -> FontArc {
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
    names.iter()
        .find_map(|f| std::fs::read(dir.join(f)).ok().and_then(|d| FontArc::try_from_vec(d).ok()))
        .expect("нет системного шрифта (segoeui/arial/tahoma)")
}

fn font() -> &'static FontArc {
    static FONT: OnceLock<FontArc> = OnceLock::new();
    FONT.get_or_init(|| load_font(&["segoeui.ttf", "arial.ttf", "tahoma.ttf"]))
}

/// Жирный — для номеров в кружках: тонкая цифра на цветном круге плохо читается.
fn bold() -> &'static FontArc {
    static FONT: OnceLock<FontArc> = OnceLock::new();
    FONT.get_or_init(|| load_font(&["segoeuib.ttf", "arialbd.ttf", "segoeui.ttf", "arial.ttf"]))
}

/// Строка глифов от (x, baseline): покрытие глифа смешиваем с пикселями вручную.
/// `size` — кегль (em), как font-size в Slint; ab_glyph же считает PxScale высотой строки.
fn em(f: &FontArc, size: f32) -> PxScale { f.pt_to_px_scale(size).unwrap_or(PxScale::from(size)) }

/// Ширина и высота текста в пикселях — как его нарисует `draw`.
pub fn text_size(text: &str, size: f32) -> (f32, f32) {
    let f = font();
    let sf = f.as_scaled(em(f, size));
    let w = text.lines().map(|l| l.chars().map(|c| sf.h_advance(f.glyph_id(c))).sum::<f32>()).fold(0.0, f32::max);
    (w, (sf.height() + sf.line_gap()) * text.lines().count().max(1) as f32)
}

/// Рамка глифов строки с базовой линией в (0, 0).
fn ink_bounds(f: &FontArc, text: &str, size: f32) -> Option<ab_glyph::Rect> {
    let (scale, mut pen, mut out): (PxScale, f32, Option<ab_glyph::Rect>) = (em(f, size), 0.0, None);
    let sf = f.as_scaled(scale);
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        if let Some(og) = f.outline_glyph(id.with_scale_and_position(scale, ab_glyph::point(pen, 0.0))) {
            let b = og.px_bounds();
            out = Some(match out {
                None => b,
                Some(o) => ab_glyph::Rect { min: ab_glyph::point(o.min.x.min(b.min.x), o.min.y.min(b.min.y)), max: ab_glyph::point(o.max.x.max(b.max.x), o.max.y.max(b.max.y)) },
            });
        }
        pen += sf.h_advance(id);
    }
    out
}

fn glyphs(pm: &mut Pixmap, f: &FontArc, text: &str, x: f32, baseline: f32, size: f32, color: u32) {
    let scale = em(f, size);
    let sf = f.as_scaled(scale);
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let (r, g, b) = (((color >> 16) & 0xFF) as f32, ((color >> 8) & 0xFF) as f32, (color & 0xFF) as f32);
    let data = pm.data_mut();
    let mut pen = x;
    let mut prev = None;
    for ch in text.chars() {
        let id = f.glyph_id(ch);
        if let Some(p) = prev { pen += sf.kern(p, id); }
        let glyph = id.with_scale_and_position(scale, ab_glyph::point(pen, baseline));
        pen += sf.h_advance(id);
        prev = Some(id);
        let Some(og) = f.outline_glyph(glyph) else { continue };
        let bb = og.px_bounds();
        og.draw(|gx, gy, cov| {
            let (px, py) = (bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32);
            if px < 0 || py < 0 || px >= w || py >= h || cov <= 0.0 { return; }
            let i = ((py * w + px) * 4) as usize;
            let k = 1.0 - cov.min(1.0);
            for (c, v) in [r, g, b, 255.0].into_iter().enumerate() {
                data[i + c] = (v * cov.min(1.0) + data[i + c] as f32 * k).round() as u8;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::editor::model::*;
    use image::{Rgba, RgbaImage};

    fn pt(x: f32, y: f32) -> Pt { Pt { x, y } }
    fn doc(w: u32, h: u32) -> Doc { Doc::new(RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]))) }
    fn doc_checker(w: u32, h: u32) -> Doc {
        Doc::new(RgbaImage::from_fn(w, h, |x, y| if (x + y) % 2 == 0 { Rgba([0, 0, 0, 255]) } else { Rgba([255, 255, 255, 255]) }))
    }

    #[test]
    fn render_keeps_size() { assert_eq!(doc(123, 45).render().dimensions(), (123, 45)); }

    #[test]
    fn rect_draws_color() {
        let mut d = doc(50, 50);
        d.push(Shape::Rect { a: pt(10.0, 10.0), b: pt(40.0, 40.0), w: 4.0, color: 0xFF0000 });
        let img = d.render();
        let p = img.get_pixel(10, 25).0;
        assert!(p[0] > 200 && p[1] < 60, "{p:?}");
        assert_eq!(img.get_pixel(25, 25).0, [255, 255, 255, 255]); // внутри пусто
    }

    #[test]
    fn blur_destroys_detail() {
        let mut d = doc_checker(64, 64);
        d.push(Shape::Blur { a: pt(0.0, 0.0), b: pt(64.0, 64.0) });
        let img = d.render();
        assert_eq!(img.get_pixel(1, 0), img.get_pixel(0, 0));
        assert_eq!(img.get_pixel(0, 1), img.get_pixel(0, 0));
    }

    #[test]
    fn blur_reversed_corners() {
        let mut d = doc_checker(40, 40);
        d.push(Shape::Blur { a: pt(40.0, 40.0), b: pt(0.0, 0.0) });
        let img = d.render();
        assert_eq!(img.get_pixel(1, 0), img.get_pixel(0, 0));
    }

    #[test]
    fn base_untouched() {
        let mut d = doc(20, 20);
        let before = d.base.clone();
        d.push(Shape::Line { a: pt(0.0, 0.0), b: pt(20.0, 20.0), w: 3.0, color: 0 });
        d.render();
        assert_eq!(d.base, before);
    }

    #[test]
    fn freehand_loses_jitter_but_keeps_shape() {
        // рука дрожит на ±1 px вдоль прямой
        let wavy: Vec<Pt> = (0..40).map(|i| pt(i as f32 * 4.0, 50.0 + if i % 2 == 0 { 1.0 } else { -1.0 })).collect();
        let out = super::smooth(&wavy);
        assert!(out[2..out.len() - 2].iter().all(|p| (p.y - 50.0).abs() < 0.3), "{out:?}");
        assert_eq!((out[0], out[out.len() - 1]), (wavy[0], wavy[39]), "концы на месте");
        // прямой угол не уезжает дальше 2 px, как бы редко ни шли точки
        for step in [3.0, 40.0] {
            let corner: Vec<Pt> = (0..=5).map(|i| pt(i as f32 * step, 0.0)).chain((1..=5).map(|i| pt(5.0 * step, i as f32 * step))).collect();
            let at = pt(5.0 * step, 0.0);
            assert!(super::smooth(&corner).iter().any(|p| (p.x - at.x).hypot(p.y - at.y) <= 2.01), "шаг {step}");
        }
        assert_eq!(super::smooth(&[pt(5.0, 5.0)]), vec![pt(5.0, 5.0)]);
        assert_eq!(super::smooth(&[pt(5.0, 5.0), pt(7.0, 5.0)]), vec![pt(5.0, 5.0), pt(7.0, 5.0)]);
        assert!(super::freehand(&[]).is_none());
    }

    #[test]
    fn marker_is_translucent() {
        let mut d = doc(40, 40);
        d.push(Shape::Marker { pts: vec![pt(0.0, 20.0), pt(40.0, 20.0)], w: 4.0, color: 0x0000FF });
        let p = d.render().get_pixel(20, 20).0;
        assert!(p[2] > 200 && p[0] > 80 && p[0] < 230, "{p:?}"); // синий поверх белого, но белое просвечивает
    }

    #[test]
    fn number_color_ring_and_digit_on_white() {
        let mut d = doc(60, 60);
        d.push(Shape::Number { at: pt(30.0, 30.0), n: 1, r: 20.0, color: 0xFF0000 });
        let img = d.render();
        let red = |p: &image::Rgba<u8>| p.0[0] > 200 && p.0[1] < 80;
        assert!(red(img.get_pixel(30 - 19, 30)), "кольцо — цветом инструмента");
        let p = img.get_pixel(30 - 13, 30).0;
        assert!(p[0] > 230 && p[1] > 230 && p[2] > 230, "внутри круга белое: {p:?}");
        let digit = img.enumerate_pixels()
            .filter(|(x, y, _)| ((*x as f32 - 30.0).powi(2) + (*y as f32 - 30.0).powi(2)).sqrt() < 10.0)
            .filter(|(_, _, p)| red(p))
            .count();
        assert!(digit > 5, "цифра — цветом инструмента");
    }

    /// Рамка пикселей цвета `pred`: (x0, y0, x1, y1).
    fn bbox(img: &RgbaImage, pred: impl Fn(&image::Rgba<u8>) -> bool, within: impl Fn(u32, u32) -> bool) -> (u32, u32, u32, u32) {
        img.enumerate_pixels().filter(|(x, y, p)| within(*x, *y) && pred(p))
            .fold((u32::MAX, u32::MAX, 0, 0), |(a, b, c, d), (x, y, _)| (a.min(x), b.min(y), c.max(x), d.max(y)))
    }

    #[test]
    fn number_digit_centered_and_em_sized() {
        let mut d = doc(60, 60);
        d.push(Shape::Number { at: pt(30.0, 30.0), n: 8, r: 20.0, color: 0xFF0000 });
        let img = d.render();
        let (x0, y0, x1, y1) = bbox(&img, |p| p.0[0] > 200 && p.0[1] < 120, |x, y| (x as f32 - 30.0).powi(2) + (y as f32 - 30.0).powi(2) < 14.0f32.powi(2));
        let (cx, cy) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0);
        assert!((cx - 30.0).abs() <= 1.5 && (cy - 30.0).abs() <= 1.5, "цифра не по центру: ({cx}, {cy})");
        // кегль = радиус (20 px), как у кружка под курсором в Slint: высота цифры ~0.7 кегля
        assert!(y1 - y0 + 1 >= 13, "цифра мелкая: {} px", y1 - y0 + 1);
    }

    #[test]
    fn text_size_is_em_like_slint() {
        let mut d = doc(120, 80);
        d.push(Shape::Text { at: pt(5.0, 5.0), text: "H".into(), size: 40.0, color: 0x000000 });
        let (_, y0, _, y1) = bbox(&d.render(), |p| p.0[0] < 128, |_, _| true);
        // заглавная Segoe UI ~0.7 кегля = 28 px; с кеглем-как-высотой-строки было бы ~21
        assert!(y1 - y0 + 1 >= 26, "текст мельче, чем в поле ввода: {} px", y1 - y0 + 1);
    }

    #[test]
    fn text_draws_pixels() {
        let mut d = doc(200, 60);
        d.push(Shape::Text { at: pt(5.0, 5.0), text: "Привет".into(), size: 24.0, color: 0x000000 });
        let dark = d.render().pixels().filter(|p| p.0[0] < 80).count();
        assert!(dark > 50, "текст не нарисован: {dark}");
    }

    #[test]
    fn arrow_has_head() {
        let mut d = doc(100, 40);
        d.push(Shape::Arrow { a: pt(5.0, 20.0), b: pt(95.0, 20.0), w: 2.0, color: 0x000000 });
        let img = d.render();
        // у острия наконечник шире линии
        let col = |x| (0..40).filter(|&y| img.get_pixel(x, y).0[0] < 128).count();
        assert!(col(88) > col(40) + 4, "{} vs {}", col(88), col(40));
    }
}
