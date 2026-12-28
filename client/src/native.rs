//! The shaped window omits the invisible Windows resize border. Reserve a narrow
//! strip just inside the visible edge so resizing still works on every side.
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Input::KeyboardAndMouse::{VK_PRINT, VK_SNAPSHOT},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

fn edge_hit(x: i32, y: i32, width: i32, height: i32, edge: i32) -> Option<u32> {
    if x < 0 || y < 0 || x >= width || y >= height {
        return None;
    }
    let left = x < edge;
    let right = x >= width - edge;
    let top = y < edge;
    let bottom = y >= height - edge;
    let near = 3 * edge;
    if !left && !right && !top && !bottom {
        return None;
    }
    Some(
        match (x < near, x >= width - near, y < near, y >= height - near) {
            (true, _, true, _) => HTTOPLEFT,
            (_, true, true, _) => HTTOPRIGHT,
            (true, _, _, true) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            _ if top => HTTOP,
            _ if bottom => HTBOTTOM,
            _ if left => HTLEFT,
            _ => HTRIGHT,
        },
    )
}

fn system_print_key(msg: u32, key: usize) -> bool {
    matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP)
        && matches!(key as u16, VK_SNAPSHOT | VK_PRINT)
}
unsafe extern "system" fn resize_proc(
    h: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    id: usize,
    data: usize,
) -> isize {
    unsafe {
        // GPUI consumes unmapped keys. Leave Print Screen (including Alt+Print)
        // to Windows, without installing a hotkey or a system-wide keyboard hook.
        if system_print_key(msg, wp) {
            return DefWindowProcW(h, msg, wp, lp);
        }
        if msg == WM_NCHITTEST && IsZoomed(h) == 0 && IsIconic(h) == 0 {
            let mut point = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            let mut rect = RECT::default();
            if GetClientRect(h, &mut rect) != 0
                && ScreenToClient(h, &mut point) != 0
                && let Some(hit) = edge_hit(point.x, point.y, rect.right, rect.bottom, data as i32)
            {
                return hit as isize;
            }
        } else if msg == WM_NCDESTROY {
            RemoveWindowSubclass(h, Some(resize_proc), id);
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub(super) fn install_edges(h: HWND, scale: f32) -> bool {
    unsafe { SetWindowSubclass(h, Some(resize_proc), 0x4e58, (4. * scale).round() as usize) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn print_key_delegation_is_scoped() {
        for msg in [WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP] {
            assert!(system_print_key(msg, VK_SNAPSHOT as usize));
            assert!(system_print_key(msg, VK_PRINT as usize));
            assert!(!system_print_key(msg, b'P' as usize));
        }
        assert!(!system_print_key(WM_CHAR, VK_SNAPSHOT as usize));
    }
    #[test]
    fn resize_strips_preserve_caption_buttons() {
        for (x, y, hit) in [
            (1, 7, HTTOPLEFT),
            (392, 3, HTTOPRIGHT),
            (8, 598, HTBOTTOMLEFT),
            (397, 590, HTBOTTOMRIGHT),
            (0, 150, HTLEFT),
            (399, 150, HTRIGHT),
            (128, 2, HTTOP),
            (130, 598, HTBOTTOM),
        ] {
            assert_eq!(edge_hit(x, y, 400, 600, 4), Some(hit));
        }
        assert_eq!(edge_hit(375, 18, 400, 600, 4), None);
    }
}
