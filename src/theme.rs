//! Colors, fonts and drawing helpers for the light and dark themes.
use crate::perf::Subject;
use rusttask::sys::wide;
use std::{mem, ptr};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{LibraryLoader::*, Registry::*},
    UI::{Controls::SetWindowTheme, HiDpi::*, WindowsAndMessaging::*},
};

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    r | g << 8 | b << 16
}

/// `a` moved toward `b` by `amount`, from 0 to 1.
pub fn mix(a: COLORREF, b: COLORREF, amount: f32) -> COLORREF {
    let channel = |shift: u32| {
        let (x, y) = ((a >> shift & 255) as f32, (b >> shift & 255) as f32);
        ((x + (y - x) * amount) as u32) << shift
    };
    channel(0) | channel(8) | channel(16)
}

pub struct Theme {
    pub dark: bool,
    pub background: COLORREF,
    pub header: COLORREF,
    pub text: COLORREF,
    pub dim: COLORREF,
    pub selection: COLORREF,
    /// Tints of a figure cell, from idle to busy.
    pub heat: [COLORREF; 2],
    pub line: COLORREF,
    pub accent: COLORREF,
    /// For a program that needs attention.
    pub alert: COLORREF,
    field: COLORREF,
    pub font: HFONT,
    pub medium: HFONT,
    pub large: HFONT,
    header_brush: HBRUSH,
    field_brush: HBRUSH,
    dpi: i32,
}

impl Theme {
    /// Follows the Windows app theme.
    pub fn load(dpi: i32) -> Self {
        let dark = is_dark();
        let pick = |d: COLORREF, l: COLORREF| if dark { d } else { l };
        let background = pick(rgb(28, 29, 31), rgb(255, 255, 255));
        let field = pick(rgb(43, 45, 48), rgb(255, 255, 255));
        // SAFETY: valid struct and sizes; the objects are freed in Drop.
        unsafe {
            let mut m = NONCLIENTMETRICSW {
                cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
                ..Default::default()
            };
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS,
                m.cbSize,
                (&raw mut m).cast(),
                0,
                dpi as u32,
            );
            let font = CreateFontIndirectW(&m.lfMessageFont);
            let height = m.lfMessageFont.lfHeight;
            m.lfMessageFont.lfHeight = height * 5 / 4;
            let medium = CreateFontIndirectW(&m.lfMessageFont);
            m.lfMessageFont.lfHeight = height * 3 / 2;
            let header = pick(rgb(38, 40, 43), rgb(240, 240, 240));
            Self {
                dark,
                background,
                field,
                header,
                text: pick(rgb(232, 233, 235), rgb(28, 29, 31)),
                dim: pick(rgb(155, 159, 166), rgb(98, 102, 110)),
                selection: pick(rgb(44, 72, 108), rgb(204, 224, 250)),
                heat: [
                    pick(rgb(48, 42, 30), rgb(255, 247, 214)),
                    pick(rgb(176, 98, 20), rgb(255, 167, 45)),
                ],
                line: pick(rgb(60, 62, 66), rgb(214, 214, 214)),
                accent: pick(rgb(96, 170, 255), rgb(0, 102, 180)),
                alert: pick(rgb(255, 120, 110), rgb(190, 30, 20)),
                font,
                medium,
                large: CreateFontIndirectW(&m.lfMessageFont),
                header_brush: CreateSolidBrush(header),
                field_brush: CreateSolidBrush(field),
                dpi,
            }
        }
    }

    pub fn px(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }

    /// Switches the native controls to this theme.
    pub fn apply(&self, window: HWND, themed: &[HWND]) {
        let on = i32::from(self.dark);
        let explorer = wide(if self.dark {
            "DarkMode_Explorer"
        } else {
            "Explorer"
        });
        // SAFETY: live windows and NUL-terminated names.
        unsafe {
            DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&raw const on).cast(),
                4,
            );
            for &w in themed {
                SetWindowTheme(w, explorer.as_ptr(), ptr::null());
            }
        }
    }

    pub fn fill(&self, dc: HDC, r: &RECT, color: COLORREF) {
        // SAFETY: the stock DC brush needs no cleanup.
        unsafe {
            SetDCBrushColor(dc, color);
            FillRect(dc, r, GetStockObject(DC_BRUSH));
        }
    }

    /// A one-pixel outline.
    pub fn frame(&self, dc: HDC, r: &RECT, color: COLORREF) {
        // SAFETY: the stock DC brush needs no cleanup.
        unsafe {
            SetDCBrushColor(dc, color);
            FrameRect(dc, r, GetStockObject(DC_BRUSH));
        }
    }

    /// Background of a figure cell; `load` runs from 0 to 1.
    pub fn tint(&self, load: f32) -> COLORREF {
        mix(self.heat[0], self.heat[1], load.clamp(0.0, 1.0))
    }

    pub fn graph_color(&self, subject: &Subject) -> COLORREF {
        let pick = |d, l| if self.dark { d } else { l };
        match subject {
            Subject::Cpu | Subject::Gpu(_) => pick(rgb(76, 168, 230), rgb(17, 125, 187)),
            Subject::Memory => pick(rgb(190, 105, 215), rgb(139, 18, 174)),
            Subject::Disk(_) => pick(rgb(112, 190, 84), rgb(66, 140, 20)),
            Subject::Net(_) => pick(rgb(214, 140, 70), rgb(167, 79, 1)),
            Subject::Power => pick(rgb(222, 184, 60), rgb(150, 112, 0)),
        }
    }

    /// One line of text, inset from the cell edges and cut with an ellipsis.
    pub fn write(&self, dc: HDC, text: &str, r: RECT, color: COLORREF, align: DRAW_TEXT_FORMAT) {
        self.write_in(self.font, dc, text, r, color, align);
    }

    pub fn write_in(
        &self,
        font: HFONT,
        dc: HDC,
        text: &str,
        mut r: RECT,
        color: COLORREF,
        align: DRAW_TEXT_FORMAT,
    ) {
        let text: Vec<u16> = text.encode_utf16().collect();
        r.left += self.px(6);
        r.right -= self.px(8);
        if text.is_empty() || r.right <= r.left {
            return;
        }
        let format = align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
        // SAFETY: the length is passed along; the previous font is restored.
        unsafe {
            let old = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, color);
            DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut r, format);
            SelectObject(dc, old);
        }
    }

    /// Group arrow centered on (x, y).
    pub fn arrow(&self, dc: HDC, x: i32, y: i32, open: bool) {
        let (a, b) = (self.px(4), self.px(2));
        let points = if open {
            [
                POINT { x: x - a, y: y - b },
                POINT { x: x + a, y: y - b },
                POINT { x, y: y + b },
            ]
        } else {
            [
                POINT { x: x - b, y: y - a },
                POINT { x: x + b, y },
                POINT { x: x - b, y: y + a },
            ]
        };
        // SAFETY: stock objects; the previous ones are restored.
        unsafe {
            SetDCBrushColor(dc, self.dim);
            let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
            let pen = SelectObject(dc, GetStockObject(NULL_PEN));
            Polygon(dc, points.as_ptr(), 3);
            SelectObject(dc, pen);
            SelectObject(dc, brush);
        }
    }

    /// Answer to WM_CTLCOLOR*.
    pub fn control_colors(&self, dc: HDC, field: bool) -> HBRUSH {
        // SAFETY: the control's own DC.
        unsafe {
            SetTextColor(dc, self.text);
            SetBkColor(dc, if field { self.field } else { self.header });
        }
        if field {
            self.field_brush
        } else {
            self.header_brush
        }
    }
}

impl Drop for Theme {
    fn drop(&mut self) {
        // SAFETY: created in `load`, freed once.
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.medium);
            DeleteObject(self.large);
            DeleteObject(self.header_brush);
            DeleteObject(self.field_brush);
        }
    }
}

fn is_dark() -> bool {
    if let Some(dark) = crate::mock::dark() {
        return dark;
    }
    let (mut light, mut size) = (1u32, 4u32);
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    // SAFETY: a DWORD-sized buffer for a DWORD value; missing values leave `light` at 1.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("AppsUseLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&raw mut light).cast(),
            &mut size,
        )
    };
    light == 0
}

/// Lets menus and scrollbars follow the system theme (Windows 10 1903 and later).
pub fn allow_dark_mode() {
    // Allow, force dark or force light.
    let mode = crate::mock::dark().map_or(1, |dark| if dark { 2 } else { 3 });
    // SAFETY: uxtheme ordinal 135 is SetPreferredAppMode(int) since build 18362; it is undocumented,
    // so older builds, where it has another signature, are left alone.
    unsafe {
        type RtlGetNtVersionNumbers = unsafe extern "system" fn(*mut u32, *mut u32, *mut u32);
        type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
        let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
        let Some(version) = GetProcAddress(ntdll, c"RtlGetNtVersionNumbers".as_ptr().cast()) else {
            return;
        };
        let (mut major, mut minor, mut build) = (0, 0, 0);
        mem::transmute::<unsafe extern "system" fn() -> isize, RtlGetNtVersionNumbers>(version)(
            &mut major, &mut minor, &mut build,
        );
        if build & 0xffff < 18362 {
            return;
        }
        let uxtheme = LoadLibraryExW(
            wide("uxtheme.dll").as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if let Some(set) = GetProcAddress(uxtheme, 135 as *const u8) {
            mem::transmute::<unsafe extern "system" fn() -> isize, SetPreferredAppMode>(set)(mode);
        }
    }
}

/// The icon embedded in the program file, at the size of a title bar or the tray when `small`.
pub fn app_icon(small: bool) -> HICON {
    use std::sync::OnceLock;
    static ICONS: [OnceLock<isize>; 2] = [const { OnceLock::new() }; 2];
    let (width, height) = if small {
        (SM_CXSMICON, SM_CYSMICON)
    } else {
        (SM_CXICON, SM_CYICON)
    };
    *ICONS[usize::from(small)].get_or_init(|| {
        // SAFETY: resource 1 of this module, see build.rs. Kept for the life of the app.
        unsafe {
            LoadImageW(
                GetModuleHandleW(ptr::null()),
                ptr::without_provenance(1),
                IMAGE_ICON,
                GetSystemMetrics(width),
                GetSystemMetrics(height),
                LR_DEFAULTCOLOR,
            ) as isize
        }
    }) as HICON
}
