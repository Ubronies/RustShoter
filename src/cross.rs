//! Крестик-прицел. Системный переворачивает цвет под собой и на сером не виден, а белая страница
//! под нашим затемнением как раз серая. Наш — белый с чёрной каймой: виден везде.
use std::cell::RefCell;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    /// Готовые курсоры по масштабу; живут до конца программы.
    static MADE: RefCell<Vec<(i32, HCURSOR)>> = const { RefCell::new(Vec::new()) };
}

/// Сторона картинки и две маски, по биту на точку: в первой 1 — прозрачно, во второй 1 — белое.
fn masks(k: i32) -> (i32, Vec<u8>, Vec<u8>) {
    let size = 32 * k;
    let (mut and, mut xor) = (vec![0xffu8; (size * size / 8) as usize], vec![0u8; (size * size / 8) as usize]);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = ((x / k - 15).abs(), (y / k - 15).abs());
            let near = |wide, long| (dx <= wide && dy <= long) || (dy <= wide && dx <= long);
            let (i, bit) = (((y * size + x) / 8) as usize, 0x80u8 >> (x % 8));
            if near(1, 12) { and[i] &= !bit; }
            if near(0, 11) { xor[i] |= bit; }
        }
    }
    (size, and, xor)
}

/// Крестик под масштаб монитора, где окно `h`.
pub fn cursor(h: HWND) -> HCURSOR {
    // SAFETY: чтение свойства окна; окна нет — 0
    let k = ((unsafe { GetDpiForWindow(h) } as i32 + 48) / 96).max(1);
    MADE.with(|m| {
        if let Some((_, c)) = m.borrow().iter().find(|(x, _)| *x == k) { return *c; }
        let (size, and, xor) = masks(k);
        let mid = 15 * k + k / 2;
        // SAFETY: маски — size × size бит, строки кратны слову
        let mut c = unsafe { CreateCursor(null_mut(), mid, mid, size, size, and.as_ptr().cast(), xor.as_ptr().cast()) };
        // SAFETY: системный курсор
        if c.is_null() { c = unsafe { LoadCursorW(null_mut(), IDC_CROSS) }; }
        m.borrow_mut().push((k, c));
        c
    })
}

/// Подменять системный крестик нашим в окне Slint: своих курсоров Slint пока не умеет.
pub fn watch(h: isize) {
    // SAFETY: своё окно этого потока; повторный вызов ничего не меняет
    unsafe { SetWindowSubclass(h as _, Some(swap), 1, 0) };
}

/// Стоит системный крестик — поставить наш.
pub fn fix(h: HWND) {
    // SAFETY: курсоры живы до конца программы
    unsafe { if GetCursor() == LoadCursorW(null_mut(), IDC_CROSS) { SetCursor(cursor(h)); } }
}

unsafe extern "system" fn swap(h: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, _: usize) -> LRESULT {
    // SAFETY: обычная обработка сообщений своего окна, курсоры живы до конца программы
    unsafe {
        // наш уже стоит — не даём winit ставить системный на каждое движение мыши, иначе крестик мигал бы
        if msg == WM_SETCURSOR && (l & 0xffff) as u32 == HTCLIENT && GetCursor() == cursor(h) { return 1; }
        let r = DefSubclassProc(h, msg, w, l);
        match msg {
            WM_SETCURSOR | WM_MOUSEMOVE => fix(h),
            WM_NCDESTROY => { RemoveWindowSubclass(h, Some(swap), id); }
            _ => {}
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Белое всегда в чёрной кайме, а точек, переворачивающих фон, нет: на сером такие пропадают.
    #[test]
    fn cross_is_visible_on_any_background() {
        for k in [1, 2, 3] {
            let (size, and, xor) = masks(k);
            let at = |m: &[u8], x: i32, y: i32| m[((y * size + x) / 8) as usize] & (0x80 >> (x % 8)) != 0;
            let (white, clear) = (|x, y| at(&xor, x, y), |x, y| at(&and, x, y));
            let mut whites = 0;
            for y in 0..size {
                for x in 0..size {
                    assert!(!(white(x, y) && clear(x, y)), "точка {x},{y} переворачивает фон");
                    if !white(x, y) { continue; }
                    whites += 1;
                    for (dx, dy) in [(-k, 0), (k, 0), (0, -k), (0, k)] { assert!(!clear(x + dx, y + dy), "у {x},{y} нет каймы"); }
                }
            }
            assert_eq!(whites, 45 * k * k);
            let mid = 15 * k + k / 2;
            assert!(white(mid, mid), "остриё — в середине креста");
        }
        assert!(!cursor(null_mut()).is_null());
        // SAFETY: системный курсор
        assert_ne!(cursor(null_mut()), unsafe { LoadCursorW(null_mut(), IDC_CROSS) }, "курсор создался свой");
    }
}
