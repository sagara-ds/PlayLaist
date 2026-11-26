use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        UI::{
            Controls::{
                DRAWITEMSTRUCT, NMCUSTOMDRAW, ODS_DISABLED, ODS_FOCUS, ODS_HOTLIGHT, ODS_SELECTED,
                TBM_GETCHANNELRECT, TBM_GETRANGEMAX, TBM_GETRANGEMIN,
            },
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled},
            WindowsAndMessaging::{
                GWLP_USERDATA, GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowTextW,
                LB_GETTEXT, LB_GETTEXTLEN, SendMessageW, WM_GETFONT, WM_USER, WindowFromPoint,
            },
        },
    },
    core::HRESULT,
};

use crate::artwork::{COVER_BACKDROP, Cover};

const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(red as u32 | (green as u32) << 8 | (blue as u32) << 16)
}

pub const WINDOW: COLORREF = rgb(16, 21, 18);
pub const FOOTER: COLORREF = rgb(23, 30, 25);
pub const QUEUE: COLORREF = rgb(22, 28, 24);
pub const TEXT: COLORREF = rgb(241, 247, 238);
pub const MUTED: COLORREF = rgb(164, 185, 169);
pub const ACCENT: COLORREF = rgb(204, 242, 142);
const ART: COLORREF = rgb(COVER_BACKDROP[0], COVER_BACKDROP[1], COVER_BACKDROP[2]);
const SURFACE: COLORREF = rgb(35, 46, 38);
const EDGE: COLORREF = rgb(62, 79, 66);
const HOVER: COLORREF = rgb(48, 65, 53);
const ACTIVE: COLORREF = rgb(43, 61, 44);
const DISABLED: COLORREF = rgb(121, 143, 123);
const PRIMARY_HOVER: COLORREF = rgb(225, 253, 177);
const INK: COLORREF = rgb(20, 35, 19);
pub const TBM_GETPOS: u32 = WM_USER;

pub fn scaled(value: i32, dpi: i32) -> i32 {
    (value * dpi + 48) / 96
}

pub fn dpi(hwnd: HWND) -> i32 {
    (unsafe { GetDpiForWindow(hwnd) } as i32).max(96)
}

pub fn box_at(left: i32, top: i32, width: i32, height: i32) -> RECT {
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

pub fn fill(dc: HDC, area: &RECT, color: COLORREF) {
    unsafe {
        let brush = solid_brush(dc, color);
        let _ = FillRect(dc, area, brush);
    }
}

pub fn solid_brush(dc: HDC, color: COLORREF) -> HBRUSH {
    unsafe {
        let _ = SetDCBrushColor(dc, color);
        HBRUSH(GetStockObject(DC_BRUSH).0)
    }
}

pub fn use_text_color(dc: HDC, color: COLORREF) {
    unsafe {
        let _ = SetTextColor(dc, color);
        let _ = SetBkMode(dc, TRANSPARENT);
    }
}

fn shape(dc: HDC, interior: Option<COLORREF>, outline: COLORREF, draw: impl FnOnce()) {
    unsafe {
        let pen = SelectObject(dc, GetStockObject(DC_PEN));
        let brush = SelectObject(
            dc,
            GetStockObject(if interior.is_some() {
                DC_BRUSH
            } else {
                NULL_BRUSH
            }),
        );
        let _ = SetDCPenColor(dc, outline);
        if let Some(color) = interior {
            let _ = SetDCBrushColor(dc, color);
        }
        draw();
        let _ = SelectObject(dc, pen);
        let _ = SelectObject(dc, brush);
    }
}

fn rounded(dc: HDC, area: RECT, radius: i32, interior: Option<COLORREF>, outline: COLORREF) {
    shape(dc, interior, outline, || unsafe {
        let _ = RoundRect(
            dc,
            area.left,
            area.top,
            area.right,
            area.bottom,
            radius,
            radius,
        );
    });
}

fn circle(dc: HDC, x: i32, y: i32, radius: i32, interior: Option<COLORREF>, outline: COLORREF) {
    shape(dc, interior, outline, || unsafe {
        let _ = Ellipse(dc, x - radius, y - radius, x + radius, y + radius);
    });
}

fn text(
    dc: HDC,
    font: HFONT,
    area: RECT,
    color: COLORREF,
    content: &mut [u16],
    format: DRAW_TEXT_FORMAT,
) {
    unsafe {
        let previous = SelectObject(dc, font.into());
        use_text_color(dc, color);
        let mut area = area;
        let _ = DrawTextW(
            dc,
            content,
            &mut area,
            format | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let _ = SelectObject(dc, previous);
    }
}

pub fn spectrum(
    dc: HDC,
    area: RECT,
    dpi: i32,
    levels: &crate::spectrum::Levels,
    peaks: &crate::spectrum::Levels,
) {
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    if width < 1 || height < 1 {
        return;
    }
    unsafe {
        let memory = CreateCompatibleDC(Some(dc));
        if memory.is_invalid() {
            return;
        }
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory);
            return;
        }
        let previous = SelectObject(memory, bitmap.into());
        fill(memory, &area, WINDOW);
        let baseline = height - scaled(3, dpi);
        let top = scaled(10, dpi);
        let span = (baseline - top).max(1);
        let gap = scaled(3, dpi);
        let count = levels.len() as i32;
        for (index, &level) in levels.iter().enumerate() {
            let index_px = index as i32;
            let x = index_px * width / count;
            let bar = (((index_px + 1) * width / count) - x - gap).max(1);
            let body = (level * span as f32).round() as i32;
            let peak = (peaks[index] * span as f32).round() as i32;
            fill(memory, &box_at(x, baseline, bar, scaled(2, dpi)), EDGE);
            if body > 0 {
                let color = rgb(
                    (83. + 87. * level) as u8,
                    (139. + 76. * level) as u8,
                    (115. + 21. * level) as u8,
                );
                fill(memory, &box_at(x, baseline - body, bar, body), color);
            }
            if peak > 0 {
                fill(
                    memory,
                    &box_at(x, baseline - peak, bar, scaled(2, dpi)),
                    ACCENT,
                );
            }
        }
        let _ = BitBlt(dc, 0, 0, width, height, Some(memory), 0, 0, SRCCOPY);
        let _ = SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
    }
}

pub fn artwork(
    dc: HDC,
    area: RECT,
    dpi: i32,
    cover: Option<&Cover>,
    hint: Option<&str>,
    font: HFONT,
) {
    fill(dc, &area, WINDOW);
    rounded(dc, area, scaled(18, dpi), Some(ART), EDGE);
    let x = (area.left + area.right) / 2;
    let y = (area.top + area.bottom) / 2;
    let padding = scaled(17, dpi);
    let width = (area.right - area.left - 2 * padding).max(1);
    let height = (area.bottom - area.top - 2 * padding).max(1);
    if let Some(cover) = cover {
        let scale = (f64::from(width) / f64::from(cover.width))
            .min(f64::from(height) / f64::from(cover.height));
        let width = (f64::from(cover.width) * scale).round() as i32;
        let height = (f64::from(cover.height) * scale).round() as i32;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cover.width,
                biHeight: -cover.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let _ = SetStretchBltMode(dc, HALFTONE);
            let _ = SetBrushOrgEx(dc, 0, 0, None);
            StretchDIBits(
                dc,
                x - width / 2,
                y - height / 2,
                width,
                height,
                0,
                0,
                cover.width,
                cover.height,
                Some(cover.bgra.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        return;
    }

    let radius = (height.min(width) / 3).min(scaled(108, dpi));
    let center = y - if hint.is_some() { scaled(16, dpi) } else { 0 };
    circle(dc, x, center, radius, Some(QUEUE), EDGE);
    for groove in [90, 80, 70, 60] {
        circle(dc, x, center, radius * groove / 100, None, SURFACE);
    }
    circle(dc, x, center, radius / 3, Some(ACTIVE), EDGE);
    circle(dc, x, center, scaled(3, dpi), Some(ACCENT), ACCENT);
    if let Some(hint) = hint {
        let mut hint: Vec<_> = hint.encode_utf16().collect();
        text(
            dc,
            font,
            box_at(
                area.left + padding,
                center + radius + scaled(11, dpi),
                width,
                scaled(24, dpi),
            ),
            MUTED,
            &mut hint,
            DT_CENTER,
        );
    }
}

pub fn button(draw: &DRAWITEMSTRUCT, primary: bool, shuffle: bool, toolbar: bool) {
    let hwnd = draw.hwndItem;
    let dc = draw.hDC;
    let dpi = dpi(hwnd);
    let area = draw.rcItem;
    fill(dc, &area, if toolbar { WINDOW } else { FOOTER });
    let mut cursor = POINT::default();
    let highlighted =
        unsafe { GetCursorPos(&mut cursor).is_ok() && WindowFromPoint(cursor) == hwnd }
            || draw.itemState.0 & ODS_HOTLIGHT.0 != 0;
    let focused = draw.itemState.0 & ODS_FOCUS.0 != 0;
    let down = draw.itemState.0 & ODS_SELECTED.0 != 0;
    let disabled = draw.itemState.0 & ODS_DISABLED.0 != 0;
    let active = shuffle && unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } != 0;
    let (background, color, outline) = if disabled {
        (FOOTER, DISABLED, SURFACE)
    } else if primary {
        (
            if highlighted || down {
                PRIMARY_HOVER
            } else {
                ACCENT
            },
            INK,
            ACCENT,
        )
    } else if down || highlighted {
        (HOVER, if active { ACCENT } else { TEXT }, EDGE)
    } else if active {
        (ACTIVE, ACCENT, EDGE)
    } else {
        (SURFACE, TEXT, EDGE)
    };
    let radius = scaled(if primary { 20 } else { 11 }, dpi);
    rounded(
        dc,
        area,
        radius,
        Some(background),
        if focused { TEXT } else { outline },
    );
    if focused {
        let inset = scaled(3, dpi);
        rounded(
            dc,
            RECT {
                left: area.left + inset,
                top: area.top + inset,
                right: area.right - inset,
                bottom: area.bottom - inset,
            },
            radius - inset,
            None,
            if primary { INK } else { ACCENT },
        );
    }
    let mut label = [0; 80];
    let length = unsafe { GetWindowTextW(hwnd, &mut label) }.max(0) as usize;
    let mut text_area = area;
    if shuffle {
        let x = area.left + scaled(21, dpi);
        let y = (area.top + area.bottom) / 2;
        let indicator = if active { ACCENT } else { MUTED };
        circle(
            dc,
            x,
            y,
            scaled(3, dpi),
            active.then_some(indicator),
            indicator,
        );
        text_area.left += scaled(17, dpi);
    }
    text(
        dc,
        control_font(hwnd),
        text_area,
        color,
        &mut label[..length],
        DT_CENTER,
    );
}

pub fn queue_row(draw: &DRAWITEMSTRUCT) {
    let area = draw.rcItem;
    let dc = draw.hDC;
    let dpi = dpi(draw.hwndItem);
    let active = draw.itemData == 1;
    let selected = draw.itemState.0 & ODS_SELECTED.0 != 0;
    fill(dc, &area, QUEUE);
    if draw.itemID == u32::MAX {
        return;
    }
    let inset = scaled(5, dpi);
    if active || selected {
        rounded(
            dc,
            RECT {
                left: area.left + inset,
                right: area.right - inset,
                top: area.top + 1,
                bottom: area.bottom - 1,
            },
            scaled(8, dpi),
            Some(if active { ACTIVE } else { SURFACE }),
            if draw.itemState.0 & ODS_FOCUS.0 != 0 {
                ACCENT
            } else {
                EDGE
            },
        );
    }
    if active {
        let center = (area.top + area.bottom) / 2;
        for (index, height) in [6, 12, 9].into_iter().enumerate() {
            let height = scaled(height, dpi);
            fill(
                dc,
                &box_at(
                    area.left + scaled(17 + index as i32 * 4, dpi),
                    center - height / 2,
                    scaled(2, dpi),
                    height,
                ),
                ACCENT,
            );
        }
    }
    let length = control_message(draw.hwndItem, LB_GETTEXTLEN, draw.itemID as usize, 0);
    if length < 0 {
        return;
    }
    let mut title = vec![0u16; length as usize + 1];
    let len = control_message(
        draw.hwndItem,
        LB_GETTEXT,
        draw.itemID as usize,
        title.as_mut_ptr() as isize,
    );
    if len >= 0 {
        text(
            dc,
            control_font(draw.hwndItem),
            RECT {
                left: area.left + scaled(38, dpi),
                right: area.right - scaled(16, dpi),
                ..area
            },
            if active { ACCENT } else { TEXT },
            &mut title[..len as usize],
            DT_LEFT,
        );
    }
}

pub fn slider(draw: &NMCUSTOMDRAW) {
    let hwnd = draw.hdr.hwndFrom;
    let dc = draw.hdc;
    let dpi = dpi(hwnd);
    let mut area = RECT::default();
    let mut channel = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut area);
    }
    let _ = control_message(
        hwnd,
        TBM_GETCHANNELRECT,
        0,
        &mut channel as *mut RECT as isize,
    );
    let minimum = control_message(hwnd, TBM_GETRANGEMIN, 0, 0);
    let maximum = control_message(hwnd, TBM_GETRANGEMAX, 0, 0);
    let position = control_message(hwnd, TBM_GETPOS, 0, 0) - minimum;
    let width = channel.right - channel.left;
    let x = channel.left + (width as isize * position / (maximum - minimum).max(1)) as i32;
    let y = (area.bottom + area.top) / 2;
    let rail = scaled(4, dpi);
    let enabled = unsafe { IsWindowEnabled(hwnd) }.as_bool();
    fill(dc, &area, FOOTER);
    let track = box_at(channel.left, y - rail / 2, width, rail);
    rounded(dc, track, rail, Some(EDGE), EDGE);
    if enabled {
        if x > channel.left {
            rounded(dc, RECT { right: x, ..track }, rail, Some(ACCENT), ACCENT);
        }
        if unsafe { GetFocus() } == hwnd {
            circle(dc, x, y, scaled(9, dpi), None, TEXT);
        }
        circle(dc, x, y, scaled(5, dpi), Some(ACCENT), ACCENT);
    }
}

fn control_font(hwnd: HWND) -> HFONT {
    HFONT(control_message(hwnd, WM_GETFONT, 0, 0) as _)
}

fn control_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(hwnd, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0 }
}

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: HWND,
        attribute: i32,
        value: *const c_void,
        size: u32,
    ) -> HRESULT;
}

pub fn decorate_title_bar(hwnd: HWND) {
    const USE_IMMERSIVE_DARK_MODE: i32 = 20;
    const CAPTION_COLOR: i32 = 35;
    const TEXT_COLOR: i32 = 36;
    for (attribute, value) in [
        (USE_IMMERSIVE_DARK_MODE, 1),
        (CAPTION_COLOR, WINDOW.0),
        (TEXT_COLOR, MUTED.0),
    ] {
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&value as *const u32).cast(),
                size_of::<u32>() as u32,
            );
        }
    }
}
