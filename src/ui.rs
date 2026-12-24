//! 设置与选区共用第一版配色。只在绘制期间借用窗口的设备上下文。
use super::*;
use selection::Area;

pub(crate) const INK: u32 = 0x172933;
pub(crate) const TEAL: u32 = 0x006e62;
pub(crate) const WHITE: u32 = 0xffffff;
pub(crate) const MINT: u32 = 0x58f3c8;
pub(crate) const DARK: u32 = 0x142631;
pub(crate) const MUTED: u32 = 0x586771;

pub(crate) fn color(rgb: u32) -> u32 {
    rgb.swap_bytes() >> 8
}
pub(crate) fn rect(a: Area) -> RECT {
    RECT {
        left: a.l,
        top: a.t,
        right: a.r,
        bottom: a.b,
    }
}
pub(crate) fn scale(dpi: i32, n: i32) -> i32 {
    // 图标路径使用相对中心的偏移，负值应与正值对称取整。
    (n * dpi + n.signum() * 48) / 96
}

/// 作用域结束时提交绘制并归还设备上下文。
pub(crate) struct Paint {
    /// 当前接收 WM_PAINT 的窗口。
    hwnd: HWND,
    /// 由 BeginPaint 填充，仅供 EndPaint 使用。
    ps: PAINTSTRUCT,
    /// 窗口绘制句柄，有效期至本次绘制结束。
    pub dc: HDC,
    /// 目标显示器的每英寸逻辑点数。
    pub dpi: i32,
}
impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            EndPaint(self.hwnd, &self.ps);
        }
    }
}
impl Paint {
    pub(crate) unsafe fn begin(hwnd: HWND, dpi: i32) -> Self {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        SetBkMode(dc, TRANSPARENT as i32);
        Self { hwnd, ps, dc, dpi }
    }
    pub(crate) fn s(&self, n: i32) -> i32 {
        scale(self.dpi, n)
    }
    pub(crate) unsafe fn fill(&self, a: Area, c: u32) {
        let brush = GetStockObject(DC_BRUSH);
        SetDCBrushColor(self.dc, color(c));
        FillRect(self.dc, &rect(a), brush);
    }
    pub(crate) unsafe fn panel(&self, a: Area, r: i32, c: u32, border: u32) {
        let brush = SelectObject(self.dc, GetStockObject(DC_BRUSH));
        let pen = SelectObject(self.dc, GetStockObject(DC_PEN));
        SetDCBrushColor(self.dc, color(c));
        SetDCPenColor(self.dc, color(border));
        RoundRect(self.dc, a.l, a.t, a.r, a.b, self.s(2 * r), self.s(2 * r));
        SelectObject(self.dc, pen);
        SelectObject(self.dc, brush);
    }
    pub(crate) unsafe fn line(&self, coords: &[(i32, i32)], c: u32, width: i32) {
        let pen = CreatePen(PS_SOLID, self.s(width), color(c));
        let prev = SelectObject(self.dc, pen);
        for (i, &(x, y)) in coords.iter().enumerate() {
            if i == 0 {
                MoveToEx(self.dc, x, y, null_mut());
            } else {
                LineTo(self.dc, x, y);
            }
        }
        SelectObject(self.dc, prev);
        DeleteObject(pen);
    }
    pub(crate) unsafe fn label(
        &self,
        a: Area,
        text: &str,
        size: i32,
        c: u32,
        bold: bool,
        center: bool,
    ) {
        let face = if text.ends_with(" px") {
            "Consolas"
        } else {
            "Microsoft YaHei UI"
        };
        let font = CreateFontW(
            -self.s(size),
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide(face).as_ptr(),
        );
        let prev = SelectObject(self.dc, font);
        SetTextColor(self.dc, color(c));
        DrawTextW(
            self.dc,
            wide(text).as_ptr(),
            -1,
            &mut rect(a),
            DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | if center { DT_CENTER } else { DT_LEFT },
        );
        SelectObject(self.dc, prev);
        DeleteObject(font);
    }
}

/// 托盘和设置标题使用相同的取景框标志。
pub(crate) unsafe fn icon() -> HICON {
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: 40,
        biWidth: 32,
        biHeight: -32,
        biPlanes: 1,
        biBitCount: 32,
        ..Default::default()
    };
    let mut bits = null_mut();
    let img = CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if img.is_null() {
        return null_mut();
    }
    for y in 0..32i32 {
        for x in 0..32i32 {
            let d = (x - 16).pow(2) + (y - 16).pow(2);
            let corner = |x, y| x >= 4 && y >= 4 && x <= 20 && y <= 20 && (x <= 7 || y <= 7);
            let px = if corner(x, y) || corner(31 - x, 31 - y) || d <= 13 {
                0xff58f3c8u32
            } else if d <= 250 {
                0xff142631
            } else {
                0
            };
            bits.cast::<u32>().add((y * 32 + x) as usize).write(px);
        }
    }
    let mask = CreateBitmap(32, 32, 1, 1, [0u8; 128].as_ptr().cast());
    let ico = CreateIconIndirect(&ICONINFO {
        fIcon: 1,
        hbmMask: mask,
        hbmColor: img,
        ..Default::default()
    });
    DeleteObject(img);
    DeleteObject(mask);
    ico
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dpi_offsets_are_symmetric() {
        assert_eq!(scale(96, -10), -10);
        for dpi in [96, 120, 144, 168, 192] {
            for n in 0..=32 {
                assert_eq!(scale(dpi, -n), -scale(dpi, n));
            }
        }
    }
}
