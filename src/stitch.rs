//! Склейка скриншота с прокруткой: насколько уехала страница между двумя кадрами и что дописать снизу.
use image::RgbaImage;

/// Строку кадра сравниваем по средней яркости в стольких клетках: мелкие различия сглаживания текста не мешают.
const CELLS: usize = 32;
type Row = [u8; CELLS];

/// Яркость строк по клеткам; правый край (полоса прокрутки) не в счёт.
pub fn signature(img: &RgbaImage) -> Vec<Row> {
    let w = img.width() as usize;
    let used = if w > 200 { w - 24 } else { w };
    img.as_raw().chunks_exact(w * 4).map(|row| std::array::from_fn(|c| {
        let (x0, x1) = (c * used / CELLS, ((c + 1) * used / CELLS).max(c * used / CELLS + 1).min(w));
        let sum: u32 = row[x0 * 4..x1 * 4].chunks_exact(4).map(|p| (p[0] as u32 * 2 + p[1] as u32 * 5 + p[2] as u32) / 8).sum();
        (sum / (x1 - x0).max(1) as u32) as u8
    })).collect()
}

fn close(a: u8, b: u8) -> bool { a.abs_diff(b) <= 4 }

/// Кадры одинаковы: страница остановилась.
pub fn settled(a: &[Row], b: &[Row]) -> bool { a.iter().zip(b).all(|(a, b)| a.iter().zip(b).all(|(a, b)| close(*a, *b))) }

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Step {
    /// страница не сдвинулась — конец
    Same,
    /// дописано столько строк
    Added(u32),
    /// кадры не сошлись
    Lost,
}

pub struct Stitcher { w: u32, h: usize, out: Vec<u8>, prev: Vec<Row> }

impl Stitcher {
    pub fn new(first: &RgbaImage) -> Stitcher {
        Stitcher { w: first.width(), h: first.height() as usize, out: first.as_raw().clone(), prev: signature(first) }
    }

    pub fn height(&self) -> u32 { (self.out.len() / (self.w as usize * 4)) as u32 }

    /// Следующий кадр того же размера; `expect` — примерный сдвиг: решает спор, когда строки повторяются (таблица).
    pub fn add(&mut self, frame: &RgbaImage, expect: f32) -> Step {
        let sig = signature(frame);
        let Some((d, bottom)) = shift(&self.prev, &sig, expect) else { return Step::Lost };
        if d == 0 { return Step::Same; }
        let line = self.w as usize * 4;
        // закреплённый низ (панель, кнопка) убираем и ставим заново после новых строк
        self.out.truncate(self.out.len() - bottom * line);
        self.out.extend_from_slice(&frame.as_raw()[(self.h - bottom - d) * line..]);
        self.prev = sig;
        Step::Added(d as u32)
    }

    /// Нижние `rows` строк того, что уже склеено, без копирования.
    pub fn tail(&self, rows: u32) -> image::ImageBuffer<image::Rgba<u8>, &[u8]> {
        let rows = rows.min(self.height());
        image::ImageBuffer::from_raw(self.w, rows, &self.out[self.out.len() - (rows * self.w * 4) as usize..]).expect("целое число строк")
    }

    pub fn finish(self) -> RgbaImage {
        let h = self.height();
        RgbaImage::from_raw(self.w, h, self.out).expect("целое число строк")
    }
}

/// На сколько строк `b` прокручен вниз относительно `a` и высота закреплённого низа. None — не сошлось.
fn shift(a: &[Row], b: &[Row], expect: f32) -> Option<(usize, usize)> {
    let h = a.len();
    // столбцы, где ничего не изменилось (поля, закреплённое боковое меню), о сдвиге не говорят
    let cols: Vec<usize> = (0..CELLS).filter(|&c| (0..h).any(|y| !close(a[y][c], b[y][c]))).collect();
    if cols.is_empty() { return Some((0, 0)); }
    let same = |x: &Row, y: &Row| cols.iter().filter(|&&c| !close(x[c], y[c])).count() * 8 <= cols.len();
    let exact = |y: usize| cols.iter().all(|&c| close(a[y][c], b[y][c]));
    let top = (0..h).take_while(|&y| exact(y)).count();
    let bottom = (0..h - top).take_while(|&i| exact(h - 1 - i)).count();
    let area = h - top - bottom;
    // изменился маленький кусок (курсор в поле, значок) — это не прокрутка
    if area < 40 { return Some((0, 0)); }
    // пустые строки похожи на любые другие — считаем только те, где что-то нарисовано
    let drawn = |rows: &[Row], y: usize| {
        let (lo, hi) = cols.iter().fold((255, 0), |(lo, hi), &c| (rows[y][c].min(lo), rows[y][c].max(hi)));
        hi - lo > 4 || (y > 0 && cols.iter().any(|&c| !close(rows[y][c], rows[y - 1][c])))
    };
    let (da, db): (Vec<bool>, Vec<bool>) = ((0..h).map(|y| drawn(a, y)).collect(), (0..h).map(|y| drawn(b, y)).collect());
    let score = |d: usize, from: usize, to: usize| {
        let (mut n, mut ok) = (0usize, 0usize);
        for y in from..to - d {
            if da[y + d] || db[y] { n += 1; ok += same(&a[y + d], &b[y]) as usize; }
        }
        if n < 8 { 0.0 } else { ok as f32 / n as f32 }
    };
    let found: Vec<(usize, f32)> = (1..area - (area / 10).max(24).min(area - 1)).map(|d| (d, score(d, top, h - bottom))).collect();
    let best = found.iter().map(|f| f.1).fold(0.0, f32::max);
    let still = score(0, 0, h);
    if still >= 0.8 && still > best { return Some((0, 0)); }
    if best < 0.8 { return None; }
    found.into_iter().filter(|f| f.1 >= best - 0.01)
        .min_by(|x, y| (x.0 as f32 - expect).abs().total_cmp(&(y.0 as f32 - expect).abs()))
        .map(|f| (f.0, bottom))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// «Страница»: строки текста разной длины, между ними пусто.
    fn page(h: u32) -> RgbaImage {
        let mut v = 7u32;
        let lines: Vec<Vec<bool>> = (0..h / 20 + 1).map(|_| (0..40).map(|_| { v = v.wrapping_mul(1_103_515_245).wrapping_add(12345); v >> 16 & 1 == 1 }).collect()).collect();
        RgbaImage::from_fn(400, h, |x, y| {
            let ink = y % 20 < 12 && lines[(y / 20) as usize][(x / 10) as usize];
            if ink { Rgba([30, 30, 30, 255]) } else { Rgba([250, 250, 250, 255]) }
        })
    }

    /// Окно 400×300 над страницей; `fixed` — закреплённые шапка 30 px, низ 20 px и боковое меню 100 px.
    fn view(p: &RgbaImage, at: u32, fixed: bool) -> RgbaImage {
        RgbaImage::from_fn(400, 300, |x, y| {
            if fixed && y < 30 { Rgba([(x / 2) as u8, 80, 160, 255]) }
            else if fixed && y >= 280 { Rgba([200, (x / 2) as u8, 0, 255]) }
            else if fixed && x < 100 { Rgba([(y / 2) as u8, 90, 90, 255]) }
            else { *p.get_pixel(x, at + y) }
        })
    }

    #[test]
    fn scrolled_page_is_restored() {
        let p = page(1000);
        let mut s = Stitcher::new(&view(&p, 0, false));
        for at in [100, 260, 431, 700] { assert!(matches!(s.add(&view(&p, at, false), 150.0), Step::Added(_)), "{at}"); }
        assert_eq!(s.add(&view(&p, 700, false), 150.0), Step::Same);
        assert!(s.tail(5000).dimensions() == (400, 1000) && s.tail(300).get_pixel(5, 7) == p.get_pixel(5, 707));
        assert!(s.finish() == image::imageops::crop_imm(&p, 0, 0, 400, 1000).to_image());
    }

    #[test]
    fn fixed_header_footer_and_menu_do_not_break_it() {
        let p = page(1000);
        let mut s = Stitcher::new(&view(&p, 0, true));
        assert_eq!(s.add(&view(&p, 120, true), 100.0), Step::Added(120));
        assert_eq!(s.add(&view(&p, 250, true), 100.0), Step::Added(130));
        let out = s.finish();
        assert_eq!(out.height(), 550);
        // содержимое непрерывно, закреплённый низ — один раз, в самом конце
        for y in 30..530 { assert_eq!(out.get_pixel(255, y), p.get_pixel(255, y), "строка {y}"); }
        assert_eq!(out.get_pixel(200, 540)[0], 200);
    }

    #[test]
    fn repeated_rows_follow_expected_shift() {
        let p = RgbaImage::from_fn(400, 2000, |x, y| if y % 40 < 20 && x % 80 < 40 { Rgba([0, 0, 0, 255]) } else { Rgba([255, 255, 255, 255]) });
        let mut s = Stitcher::new(&view(&p, 0, false));
        assert_eq!(s.add(&view(&p, 130, false), 125.0), Step::Added(130));
    }

    #[test]
    fn other_picture_is_lost_and_small_change_is_the_end() {
        let p = page(3000);
        let mut s = Stitcher::new(&view(&p, 0, false));
        assert_eq!(s.add(&view(&p, 2000, false), 100.0), Step::Lost);
        let mut blink = view(&p, 0, false);
        for y in 100..115 { blink.put_pixel(50, y, Rgba([255, 0, 0, 255])); }
        assert_eq!(s.add(&blink, 100.0), Step::Same);
    }
}
