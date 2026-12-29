//! Native hit testing for the custom title bar and the inner resize border.
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Input::KeyboardAndMouse::{VK_PRINT, VK_SNAPSHOT},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, Default)]
struct Caption {
    height: i32,
    controls_width: i32,
}

impl Caption {
    fn contains(self, x: i32, y: i32, width: i32) -> bool {
        (0..self.height).contains(&y) && (0..width - self.controls_width).contains(&x)
    }
}

// The single client window is laid out and hit-tested on the UI thread.
thread_local! {
    static CAPTION: Cell<Caption> = Cell::new(Caption::default());
}

pub(super) fn set_caption(bounds: gpui::Bounds<gpui::Pixels>, w: &gpui::Window) {
    // Hit tests can precede the next paint while sizing. Anchor the buttons
    // to the live right edge instead of caching the last painted width.
    let device = |p: gpui::Pixels| (f32::from(p) * w.scale_factor()).round() as i32;
    CAPTION.set(Caption {
        height: device(bounds.bottom()),
        controls_width: device(w.viewport_size().width - bounds.right()),
    });
}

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
unsafe extern "system" fn frame_proc(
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
        // GPUI may consume the press as an ordinary click before Windows can
        // start moving or sizing the window. HTLEFT..HTBOTTOMRIGHT covers all
        // four edges and all four corners.
        if matches!(msg, WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK)
            && matches!(wp as u32, HTCAPTION | HTLEFT..=HTBOTTOMRIGHT)
        {
            return DefWindowProcW(h, msg, wp, lp);
        }
        if msg == WM_NCHITTEST && IsIconic(h) == 0 {
            let mut point = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            let mut rect = RECT::default();
            if ScreenToClient(h, &mut point) != 0 && GetClientRect(h, &mut rect) != 0 {
                let POINT { x, y } = point;
                if IsZoomed(h) == 0
                    && let Some(hit) = edge_hit(x, y, rect.right, rect.bottom, data as i32)
                {
                    return hit as isize;
                }
                if CAPTION.get().contains(x, y, rect.right) {
                    return HTCAPTION as isize;
                }
            }
        } else if msg == WM_NCDESTROY {
            RemoveWindowSubclass(h, Some(frame_proc), id);
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

// The outer frame is clipped, so keep a six-pixel grip inside the client.
fn resize_grip(scale: f32) -> i32 {
    (6. * scale).round() as i32
}

pub(super) fn install_frame(h: HWND, scale: f32) -> bool {
    unsafe { SetWindowSubclass(h, Some(frame_proc), 0x4e58, resize_grip(scale) as usize) != 0 }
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
        use nexora::store::Preferences;
        let w = Preferences::MIN_WIDTH as i32;
        let h = Preferences::MIN_HEIGHT as i32;
        let grip = resize_grip(1.);
        assert_eq!(grip, 6);
        for (x, y, hit) in [
            (1, 7, HTTOPLEFT),
            (w - 8, 3, HTTOPRIGHT),
            (8, h - 2, HTBOTTOMLEFT),
            (w - 3, h - 10, HTBOTTOMRIGHT),
            (grip - 1, 150, HTLEFT),
            (w - grip, 150, HTRIGHT),
            (128, grip - 1, HTTOP),
            (130, h - grip, HTBOTTOM),
        ] {
            assert_eq!(edge_hit(x, y, w, h, grip), Some(hit));
        }
        assert_eq!(edge_hit(w - 25, 18, w, h, grip), None);
        assert_eq!(edge_hit(grip, grip, w, h, grip), None);
        assert_eq!(edge_hit(w - grip - 1, h - grip - 1, w, h, grip), None);
    }
    #[test]
    fn resize_grip_tracks_display_scale() {
        for (scale, grip) in [(1.25, 8), (1.5, 9), (2., 12)] {
            assert_eq!(resize_grip(scale), grip);
        }
    }
}
