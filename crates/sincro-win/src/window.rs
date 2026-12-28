use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
    Graphics::Gdi::{InvalidateRect, ScreenToClient},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub const HEADER: f32 = 72.;
pub const BUTTON: f32 = 44.;
pub const INSET: f32 = 12.;

fn hwnd(window: &impl HasWindowHandle) -> Option<HWND> {
    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(HWND(handle.hwnd.get() as _))
}

pub fn round_corners(window: &impl HasWindowHandle) {
    if let Some(handle) = hwnd(window) {
        let value = DWMWCP_ROUND;
        // O empréstimo da janela e o valor permanecem vivos durante a chamada síncrona.
        unsafe {
            let _ = DwmSetWindowAttribute(
                handle,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::from_ref(&value).cast(),
                size_of_val(&value) as u32,
            );
        }
    }
}

pub fn frame(window: &impl HasWindowHandle, scale: f32) -> Option<[f32; 2]> {
    let handle = hwnd(window)?;
    // O HWND é emprestado na thread da janela. A subclasse guarda apenas a escala.
    unsafe {
        let _ = SetWindowSubclass(handle, Some(hit_test), 1, scale.to_bits() as usize);
        // HTMAXBUTTON recebe movimento fora da área cliente, invisível ao egui.
        let mut pt = POINT::default();
        if scale > 0.
            && GetCursorPos(&mut pt).is_ok()
            && WindowFromPoint(pt) == handle
            && ScreenToClient(handle, &mut pt).as_bool()
        {
            return Some([pt.x as f32 / scale, pt.y as f32 / scale]);
        }
    }
    None
}

fn zone(x: f32, right: f32, y: f32, bottom: f32, maximized: bool) -> u32 {
    if !maximized {
        match (x < 6., right < 6., y < 6., bottom < 6.) {
            (true, _, true, _) => return HTTOPLEFT,
            (_, true, true, _) => return HTTOPRIGHT,
            (true, _, _, true) => return HTBOTTOMLEFT,
            (_, true, _, true) => return HTBOTTOMRIGHT,
            (true, ..) => return HTLEFT,
            (_, true, ..) => return HTRIGHT,
            (_, _, true, _) => return HTTOP,
            (_, _, _, true) => return HTBOTTOM,
            _ => {}
        }
    }
    if right > INSET + BUTTON
        && right <= INSET + 2. * BUTTON
        && (HEADER / 2. - 18. ..HEADER / 2. + 18.).contains(&y)
    {
        HTMAXBUTTON
    } else if y < HEADER && right > 288. {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

unsafe extern "system" fn hit_test(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // O Windows fornece o HWND válido até WM_NCDESTROY. Nenhum ponteiro sobrevive à chamada.
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(h, Some(hit_test), id);
        } else if msg == WM_NCMOUSEMOVE && w.0 == HTMAXBUTTON as usize {
            let _ = InvalidateRect(Some(h), None, false);
        } else if msg == WM_NCLBUTTONDOWN && w.0 == HTMAXBUTTON as usize && data != 0 {
            let command = if IsZoomed(h).as_bool() {
                SC_RESTORE
            } else {
                SC_MAXIMIZE
            };
            let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0));
            return LRESULT(0);
        } else if msg == WM_NCHITTEST {
            if data == 0 {
                return LRESULT(HTCLIENT as isize);
            }
            // A janela maximizada inclui bordas invisíveis fora da área cliente.
            let mut pt = POINT {
                x: l.0 as i16 as i32,
                y: (l.0 >> 16) as i16 as i32,
            };
            let mut rect = RECT::default();
            if GetClientRect(h, &mut rect).is_ok() && ScreenToClient(h, &mut pt).as_bool() {
                let scale = f32::from_bits(data as u32);
                let x = pt.x;
                let y = pt.y;
                return LRESULT(zone(
                    (x - rect.left) as f32 / scale,
                    (rect.right - x) as f32 / scale,
                    (y - rect.top) as f32 / scale,
                    (rect.bottom - y) as f32 / scale,
                    IsZoomed(h).as_bool(),
                ) as isize);
            }
        }
        DefSubclassProc(h, msg, w, l)
    }
}

#[test]
fn window_regions() {
    assert_eq!(zone(1., 759., 2., 498., false), HTTOPLEFT);
    assert_eq!(zone(1., 759., 2., 498., true), HTCAPTION);
    assert_eq!(zone(680., 80., 36., 464., false), HTMAXBUTTON);
    for (right, expected) in [(100., HTMAXBUTTON), (56., HTCLIENT)] {
        assert_eq!(zone(760. - right, right, 18., 482., true), expected);
        assert_eq!(zone(760. - right, right, 54., 446., true), HTCLIENT);
    }
    for right in [34., 122., 215.] {
        assert_eq!(zone(760. - right, right, 36., 464., false), HTCLIENT);
    }
    assert_eq!(zone(400., 360., 75., 425., false), HTCLIENT);
}
