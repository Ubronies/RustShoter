//! Пометки на скриншоте: список фигур поверх неизменной базы. Отмена возвращает список до последнего изменения.
use super::Tool;
use image::RgbaImage;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt { pub x: f32, pub y: f32 }

/// Цвет — 0xRRGGBB.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Arrow { a: Pt, b: Pt, w: f32, color: u32 },
    Line { a: Pt, b: Pt, w: f32, color: u32 },
    Pen { pts: Vec<Pt>, w: f32, color: u32 },
    /// Полупрозрачный, в 4 раза толще, плоские концы.
    Marker { pts: Vec<Pt>, w: f32, color: u32 },
    Rect { a: Pt, b: Pt, w: f32, color: u32 },
    Ellipse { a: Pt, b: Pt, w: f32, color: u32 },
    /// `at` — левый верхний угол строки, `size` — кегль в пикселях.
    Text { at: Pt, text: String, size: f32, color: u32 },
    /// Залитый круг радиуса `r` с белой цифрой.
    Number { at: Pt, n: u32, r: f32, color: u32 },
    Blur { a: Pt, b: Pt },
}

fn mv(p: Pt, dx: f32, dy: f32) -> Pt { Pt { x: p.x + dx, y: p.y + dy } }

/// Точка `p` с зажатым Shift: отрезок от `a` — строго по горизонтали, вертикали или под 45°.
fn straight(a: Pt, p: Pt) -> Pt {
    let (dx, dy) = (p.x - a.x, p.y - a.y);
    let (ax, ay) = (dx.abs(), dy.abs());
    if ax > 2.0 * ay { Pt { x: p.x, y: a.y } } else if ay > 2.0 * ax { Pt { x: a.x, y: p.y } } else { square(a, p) }
}

/// Угол квадрата от `a` в сторону `p`.
fn square(a: Pt, p: Pt) -> Pt {
    let side = (p.x - a.x).abs().max((p.y - a.y).abs());
    Pt { x: a.x + side.copysign(p.x - a.x), y: a.y + side.copysign(p.y - a.y) }
}

fn seg_dist(p: Pt, a: Pt, b: Pt) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
    (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
}

impl Shape {
    fn each(&mut self, mut f: impl FnMut(&mut Pt)) {
        match self {
            Shape::Arrow { a, b, .. } | Shape::Line { a, b, .. } | Shape::Rect { a, b, .. } | Shape::Ellipse { a, b, .. } | Shape::Blur { a, b } => { f(a); f(b); }
            Shape::Pen { pts, .. } | Shape::Marker { pts, .. } => pts.iter_mut().for_each(f),
            Shape::Text { at, .. } | Shape::Number { at, .. } => f(at),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) { self.each(|p| *p = mv(*p, dx, dy)); }

    /// Тянется к точке `p`; `shift` — ровная линия, квадрат или круг.
    pub fn extend(&mut self, p: Pt, shift: bool) {
        match self {
            Shape::Arrow { a, b, .. } | Shape::Line { a, b, .. } => *b = if shift { straight(*a, p) } else { p },
            Shape::Rect { a, b, .. } | Shape::Ellipse { a, b, .. } | Shape::Blur { a, b } => *b = if shift { square(*a, p) } else { p },
            Shape::Pen { pts, .. } | Shape::Marker { pts, .. } => {
                if shift { let a = pts[0]; *pts = vec![a, straight(a, p)]; } else { pts.push(p); }
            }
            Shape::Number { .. } | Shape::Text { .. } => {}
        }
    }

    /// Левый верхний и правый нижний углы (без толщины линии).
    pub fn bounds(&self) -> (Pt, Pt) {
        match self {
            Shape::Number { at, r, .. } => (mv(*at, -r, -r), mv(*at, *r, *r)),
            Shape::Text { at, text, size, .. } => { let (w, h) = super::render::text_size(text, *size); (*at, mv(*at, w, h)) }
            _ => {
                let (mut lo, mut hi) = (Pt { x: f32::MAX, y: f32::MAX }, Pt { x: f32::MIN, y: f32::MIN });
                self.clone().each(|p| { lo = Pt { x: lo.x.min(p.x), y: lo.y.min(p.y) }; hi = Pt { x: hi.x.max(p.x), y: hi.y.max(p.y) }; });
                (lo, hi)
            }
        }
    }

    /// Попали мышью: у контуров — по линии (внутри рамки пусто), у остального — по площади.
    pub fn hit(&self, p: Pt) -> bool {
        const NEAR: f32 = 6.0;
        let (lo, hi) = self.bounds();
        let inside = p.x >= lo.x && p.x <= hi.x && p.y >= lo.y && p.y <= hi.y;
        match self {
            Shape::Arrow { a, b, w, .. } | Shape::Line { a, b, w, .. } => seg_dist(p, *a, *b) <= w / 2.0 + NEAR,
            Shape::Pen { pts, w, .. } | Shape::Marker { pts, w, .. } => {
                let r = if matches!(self, Shape::Marker { .. }) { w * 2.0 } else { w / 2.0 } + NEAR;
                (pts.len() == 1 && seg_dist(p, pts[0], pts[0]) <= r) || pts.windows(2).any(|s| seg_dist(p, s[0], s[1]) <= r)
            }
            Shape::Rect { w, .. } => {
                let c = [lo, Pt { x: hi.x, y: lo.y }, hi, Pt { x: lo.x, y: hi.y }];
                (0..4).any(|i| seg_dist(p, c[i], c[(i + 1) % 4]) <= w / 2.0 + NEAR)
            }
            Shape::Ellipse { w, .. } => {
                let (rx, ry) = (((hi.x - lo.x) / 2.0).max(1.0), ((hi.y - lo.y) / 2.0).max(1.0));
                let k = ((p.x - lo.x - rx) / rx).hypot((p.y - lo.y - ry) / ry);
                (k - 1.0).abs() * rx.min(ry) <= w / 2.0 + NEAR
            }
            Shape::Text { .. } | Shape::Number { .. } | Shape::Blur { .. } => inside,
        }
    }

    /// Точки, за которые фигуру тянут: концы у линии и стрелки, углы — у остальных.
    pub fn handles(&self) -> Vec<Pt> {
        if let Shape::Arrow { a, b, .. } | Shape::Line { a, b, .. } = self { return vec![*a, *b]; }
        let (lo, hi) = self.bounds();
        vec![lo, Pt { x: hi.x, y: lo.y }, hi, Pt { x: lo.x, y: hi.y }]
    }

    /// Маркер `i` перетащили в `p`: противоположный конец или угол стоит на месте.
    pub fn drag_handle(&mut self, i: usize, p: Pt, shift: bool) {
        if let Shape::Arrow { a, b, .. } | Shape::Line { a, b, .. } = self {
            let (moved, fixed) = if i == 0 { (a, *b) } else { (b, *a) };
            *moved = if shift { straight(fixed, p) } else { p };
            return;
        }
        let h = self.handles();
        let (old, fixed) = (h[i % 4], h[(i + 2) % 4]);
        let p = if shift { square(fixed, p) } else { p };
        // у плоской фигуры (ровный штрих) вторую сторону не растянуть
        let k = |new: f32, old: f32| if old.abs() < 1.0 { 1.0 } else { new / old };
        let (kx, ky) = (k(p.x - fixed.x, old.x - fixed.x), k(p.y - fixed.y, old.y - fixed.y));
        // у текста и номера пропорции свои: размер — по большей стороне
        let even = kx.max(ky).max(0.0);
        match self {
            Shape::Text { at, size, .. } => {
                let k = (*size * even).clamp(8.0, 400.0) / *size;
                *size *= k;
                *at = Pt { x: fixed.x + (at.x - fixed.x) * k, y: fixed.y + (at.y - fixed.y) * k };
            }
            Shape::Number { at, r, .. } => {
                let k = (*r * even).clamp(6.0, 300.0) / *r;
                *r *= k;
                *at = Pt { x: fixed.x + (at.x - fixed.x) * k, y: fixed.y + (at.y - fixed.y) * k };
            }
            _ => self.each(|q| *q = Pt { x: fixed.x + (q.x - fixed.x) * kx, y: fixed.y + (q.y - fixed.y) * ky }),
        }
    }

    pub fn set_color(&mut self, c: u32) {
        match self {
            Shape::Arrow { color, .. } | Shape::Line { color, .. } | Shape::Pen { color, .. } | Shape::Marker { color, .. } | Shape::Rect { color, .. }
            | Shape::Ellipse { color, .. } | Shape::Text { color, .. } | Shape::Number { color, .. } => *color = c,
            Shape::Blur { .. } => {}
        }
    }

    /// Толщина с ползунка: у текста это кегль, у номера — радиус.
    pub fn set_thickness(&mut self, t: u8) {
        match self {
            Shape::Text { size, .. } => *size = size_for(Tool::Text, t),
            Shape::Number { r, .. } => *r = size_for(Tool::Number, t),
            Shape::Arrow { w, .. } | Shape::Line { w, .. } | Shape::Pen { w, .. } | Shape::Marker { w, .. } | Shape::Rect { w, .. } | Shape::Ellipse { w, .. } => *w = size_for(Tool::Line, t),
            Shape::Blur { .. } => {}
        }
    }
}

pub struct Doc {
    pub base: RgbaImage,
    pub shapes: Vec<Shape>,
    /// состояния до каждого изменения — для «Отменить»
    history: Vec<Vec<Shape>>,
    /// отменённое — для «Вернуть»; новая правка его забывает
    undone: Vec<Vec<Shape>>,
}

impl Doc {
    pub fn new(base: RgbaImage) -> Doc { Doc { base, shapes: Vec::new(), history: Vec::new(), undone: Vec::new() } }

    /// Запомнить пометки как есть: следующая «Отмена» вернёт их.
    pub fn checkpoint(&mut self) { self.history.push(self.shapes.clone()); self.undone.clear(); }

    pub fn push(&mut self, s: Shape) { self.checkpoint(); self.shapes.push(s); }

    pub fn remove(&mut self, i: usize) { if i < self.shapes.len() { self.checkpoint(); self.shapes.remove(i); } }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.history.pop() else { return false };
        self.undone.push(std::mem::replace(&mut self.shapes, s));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.undone.pop() else { return false };
        self.history.push(std::mem::replace(&mut self.shapes, s));
        true
    }

    pub fn can_undo(&self) -> bool { !self.history.is_empty() }

    /// Верхняя пометка под точкой.
    pub fn at(&self, p: Pt) -> Option<usize> { self.shapes.iter().rposition(|s| s.hit(p)) }

    /// Рамку передвинули или растянули: новая база, пометки сдвигаются на (dx, dy) — на экране они остаются на месте.
    /// Вышедшие за рамку не теряются: вернёшь рамку — появятся снова.
    pub fn recrop(&mut self, base: RgbaImage, dx: f32, dy: f32) {
        self.base = base;
        self.shapes.iter_mut().chain(self.history.iter_mut().chain(&mut self.undone).flatten()).for_each(|s| s.translate(dx, dy));
    }

    /// Следующий номер для кружка: на единицу больше самого большого (после отмены — пересчитывается сам).
    pub fn next_number(&self) -> u32 {
        self.shapes.iter().filter_map(|s| if let Shape::Number { n, .. } = s { Some(*n) } else { None }).max().unwrap_or(0) + 1
    }
}

/// Ползунок толщины 1–20 → размер для инструмента: кегль текста, радиус номера или толщина линии.
pub fn size_for(tool: Tool, thickness: u8) -> f32 {
    let t = thickness as f32;
    match tool {
        Tool::Text => 10.0 + 2.0 * t,
        Tool::Number => 8.0 + 2.0 * t,
        _ => t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(w: u32, h: u32) -> Doc { Doc::new(image::RgbaImage::new(w, h)) }
    fn num(n: u32) -> Shape { Shape::Number { at: Pt { x: 10.0, y: 10.0 }, n, r: 12.0, color: 0xFF0000 } }

    #[test]
    fn numbers_increment_and_undo() {
        let mut d = doc(100, 100);
        assert_eq!(d.next_number(), 1);
        d.push(num(d.next_number()));
        d.push(num(d.next_number()));
        assert_eq!(d.next_number(), 3);
        assert!(d.undo());
        assert_eq!(d.next_number(), 2);
    }

    #[test]
    fn redo_returns_undone_until_new_change() {
        let mut d = doc(100, 100);
        assert!(!d.can_undo() && !d.redo());
        d.push(num(1));
        d.push(num(2));
        assert!(d.undo() && d.undo() && !d.can_undo());
        // рамку между отменой и возвратом сдвинули — возвращённое стоит на своём месте экрана
        d.recrop(image::RgbaImage::new(100, 100), 5.0, 0.0);
        assert!(d.redo());
        let mut moved = num(1);
        moved.translate(5.0, 0.0);
        assert_eq!(d.shapes, [moved]);
        d.push(num(7));
        assert!(!d.redo(), "после новой пометки возвращать нечего");
        assert_eq!(d.shapes.len(), 2);
    }

    #[test]
    fn recrop_keeps_shapes_on_screen() {
        // рамку расширили на 30 влево и 20 вверх: пометки сдвигаются внутри кропа, на экране стоят на месте
        let mut d = doc(100, 100);
        d.push(Shape::Arrow { a: Pt { x: 1.0, y: 2.0 }, b: Pt { x: 5.0, y: 6.0 }, w: 4.0, color: 0 });
        d.push(Shape::Pen { pts: vec![Pt { x: 0.0, y: 0.0 }], w: 4.0, color: 0 });
        d.push(num(1));
        d.recrop(image::RgbaImage::new(130, 120), 30.0, 20.0);
        assert_eq!(d.base.width(), 130);
        assert_eq!(d.shapes[0], Shape::Arrow { a: Pt { x: 31.0, y: 22.0 }, b: Pt { x: 35.0, y: 26.0 }, w: 4.0, color: 0 });
        assert_eq!(d.shapes[1], Shape::Pen { pts: vec![Pt { x: 30.0, y: 20.0 }], w: 4.0, color: 0 });
        assert!(matches!(d.shapes[2], Shape::Number { at: Pt { x: 40.0, y: 30.0 }, .. }));
    }

    fn pt(x: f32, y: f32) -> Pt { Pt { x, y } }
    fn rect() -> Shape { Shape::Rect { a: pt(10.0, 10.0), b: pt(50.0, 30.0), w: 2.0, color: 1 } }

    #[test]
    fn edits_and_delete_are_undone() {
        let mut d = doc(100, 100);
        d.push(rect());
        d.checkpoint();
        d.shapes[0].translate(5.0, 5.0);
        d.shapes[0].set_color(7);
        d.remove(0);
        assert!(d.shapes.is_empty());
        d.undo();
        assert!(matches!(d.shapes[0], Shape::Rect { color: 7, .. }));
        // рамку двигали между правкой и отменой: старое состояние сдвигается вместе с ней
        d.recrop(image::RgbaImage::new(100, 100), 100.0, 0.0);
        d.undo();
        assert_eq!(d.shapes[0], Shape::Rect { a: pt(110.0, 10.0), b: pt(150.0, 30.0), w: 2.0, color: 1 });
    }

    #[test]
    fn hit_finds_top_shape_by_its_lines() {
        let mut d = doc(100, 100);
        d.push(Shape::Blur { a: pt(0.0, 0.0), b: pt(60.0, 60.0) });
        d.push(rect());
        assert_eq!(d.at(pt(10.0, 20.0)), Some(1), "по линии рамки");
        assert_eq!(d.at(pt(30.0, 20.0)), Some(0), "внутри рамки пусто — под ней размытие");
        assert_eq!(d.at(pt(90.0, 90.0)), None);
        let e = Shape::Ellipse { a: pt(0.0, 0.0), b: pt(80.0, 40.0), w: 2.0, color: 0 };
        assert!(e.hit(pt(0.0, 20.0)) && e.hit(pt(40.0, 40.0)) && !e.hit(pt(40.0, 20.0)));
    }

    #[test]
    fn handles_resize_around_opposite_corner() {
        let mut s = rect();
        s.drag_handle(2, pt(90.0, 50.0), false);
        assert_eq!(s.bounds(), (pt(10.0, 10.0), pt(90.0, 50.0)));
        s.drag_handle(0, pt(50.0, 30.0), false);
        assert_eq!(s.bounds(), (pt(50.0, 30.0), pt(90.0, 50.0)));
        let mut n = num(1);
        n.drag_handle(2, pt(46.0, 46.0), false); // был круг r=12 в (10,10): углы (-2,-2)…(22,22)
        assert_eq!(n, Shape::Number { at: pt(22.0, 22.0), n: 1, r: 24.0, color: 0xFF0000 });
        let mut a = Shape::Arrow { a: pt(0.0, 0.0), b: pt(10.0, 0.0), w: 1.0, color: 0 };
        a.drag_handle(1, pt(40.0, 3.0), true);
        assert!(matches!(a, Shape::Arrow { b: Pt { x: 40.0, y: 0.0 }, .. }));
    }

    #[test]
    fn shift_makes_lines_straight_and_boxes_square() {
        let mut l = Shape::Line { a: pt(0.0, 0.0), b: pt(0.0, 0.0), w: 1.0, color: 0 };
        l.extend(pt(5.0, 40.0), true);
        assert!(matches!(l, Shape::Line { b: Pt { x: 0.0, y: 40.0 }, .. }));
        l.extend(pt(-30.0, 28.0), true);
        assert!(matches!(l, Shape::Line { b: Pt { x: -30.0, y: 30.0 }, .. }), "45°");
        let mut r = Shape::Rect { a: pt(10.0, 10.0), b: pt(10.0, 10.0), w: 1.0, color: 0 };
        r.extend(pt(0.0, 40.0), true);
        assert!(matches!(r, Shape::Rect { b: Pt { x: -20.0, y: 40.0 }, .. }));
        let mut m = Shape::Marker { pts: vec![pt(0.0, 0.0), pt(3.0, 9.0)], w: 1.0, color: 0 };
        m.extend(pt(50.0, 4.0), true);
        assert!(matches!(m, Shape::Marker { pts, .. } if pts == vec![pt(0.0, 0.0), pt(50.0, 0.0)]));
    }

    #[test]
    fn undo_empty_is_false() { assert!(!doc(10, 10).undo()); }

    #[test]
    fn size_for_tools() {
        assert_eq!(size_for(Tool::Text, 4), 18.0);
        assert_eq!(size_for(Tool::Number, 4), 16.0);
        assert_eq!(size_for(Tool::Arrow, 4), 4.0);
    }
}
