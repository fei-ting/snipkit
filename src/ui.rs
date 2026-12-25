//! 设置与选区共用第一版配色。只在绘制期间借用窗口的设备上下文。
use super::*;
use selection::Area;
use std::cell::RefCell;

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
    /// 超采样缓冲的目标 DC，普通绘制时与 `dc` 相同。
    target: HDC,
    /// 超采样缓冲选入的位图。
    bitmap: HBITMAP,
    /// 位图原先选入的对象。
    previous_bitmap: HGDIOBJ,
    /// 绘制倍率，设置页使用 2 倍超采样。
    factor: i32,
    /// 等背景平滑合成后再直接绘制的文字。
    labels: RefCell<Vec<Label>>,
    /// 目标显示器的每英寸逻辑点数。
    pub dpi: i32,
}
struct Label {
    area: Area,
    text: String,
    size: i32,
    color: u32,
    bold: bool,
    center: bool,
}
impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            if !self.bitmap.is_null() {
                let mut client = RECT::default();
                GetClientRect(self.hwnd, &mut client);
                SetStretchBltMode(self.target, HALFTONE);
                StretchBlt(
                    self.target,
                    0,
                    0,
                    client.right,
                    client.bottom,
                    self.dc,
                    0,
                    0,
                    client.right * self.factor,
                    client.bottom * self.factor,
                    SRCCOPY,
                );
                for label in self.labels.get_mut() {
                    draw_label(
                        self.target,
                        self.dpi,
                        label.area,
                        &label.text,
                        label.size,
                        label.color,
                        label.bold,
                        label.center,
                    );
                }
                SelectObject(self.dc, self.previous_bitmap);
                DeleteObject(self.bitmap);
                DeleteDC(self.dc);
            }
            EndPaint(self.hwnd, &self.ps);
        }
    }
}
impl Paint {
    pub(crate) unsafe fn begin(hwnd: HWND, dpi: i32) -> Self {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        SetBkMode(dc, TRANSPARENT as i32);
        Self {
            hwnd,
            ps,
            dc,
            target: dc,
            bitmap: null_mut(),
            previous_bitmap: null_mut(),
            dpi,
            factor: 1,
            labels: RefCell::new(Vec::new()),
        }
    }
    /// 创建高分辨率临时画布，缩小时由 HALFTONE 混合边缘像素。
    pub(crate) unsafe fn begin_supersampled(hwnd: HWND, dpi: i32) -> Self {
        let mut paint = Self::begin(hwnd, dpi);
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);
        let factor = 2;
        let dc = CreateCompatibleDC(paint.target);
        let bitmap =
            CreateCompatibleBitmap(paint.target, client.right * factor, client.bottom * factor);
        if dc.is_null() || bitmap.is_null() {
            if !dc.is_null() {
                DeleteDC(dc);
            }
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            return paint;
        }
        let previous_bitmap = SelectObject(dc, bitmap);
        paint.dc = dc;
        paint.bitmap = bitmap;
        paint.previous_bitmap = previous_bitmap;
        paint.factor = factor;
        SetBkMode(paint.dc, TRANSPARENT as i32);
        paint
    }
    pub(crate) fn s(&self, n: i32) -> i32 {
        scale(self.dpi, n) * self.factor
    }
    fn area(&self, a: Area) -> RECT {
        RECT {
            left: a.l * self.factor,
            top: a.t * self.factor,
            right: a.r * self.factor,
            bottom: a.b * self.factor,
        }
    }
    pub(crate) unsafe fn fill(&self, a: Area, c: u32) {
        let brush = GetStockObject(DC_BRUSH);
        SetDCBrushColor(self.dc, color(c));
        FillRect(self.dc, &self.area(a), brush);
    }
    pub(crate) unsafe fn panel(&self, a: Area, r: i32, c: u32, border: u32) {
        let brush = SelectObject(self.dc, GetStockObject(DC_BRUSH));
        let pen = SelectObject(self.dc, GetStockObject(DC_PEN));
        SetDCBrushColor(self.dc, color(c));
        SetDCPenColor(self.dc, color(border));
        let a = self.area(a);
        RoundRect(
            self.dc,
            a.left,
            a.top,
            a.right,
            a.bottom,
            self.s(2 * r),
            self.s(2 * r),
        );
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
        if self.factor > 1 {
            self.labels.borrow_mut().push(Label {
                area: a,
                text: text.to_owned(),
                size,
                color: c,
                bold,
                center,
            });
            return;
        }
        draw_label(self.dc, self.dpi, a, text, size, c, bold, center);
    }
}

/// 在最终窗口 DC 上绘制文字，避免随超采样画布缩小而模糊。
unsafe fn draw_label(
    dc: HDC,
    dpi: i32,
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
        -scale(dpi, size),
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
    let prev = SelectObject(dc, font);
    SetTextColor(dc, color(c));
    DrawTextW(
        dc,
        wide(text).as_ptr(),
        -1,
        &mut rect(a),
        DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | if center { DT_CENTER } else { DT_LEFT },
    );
    SelectObject(dc, prev);
    DeleteObject(font);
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
    // 每个输出像素采样 8×8 次，覆盖率写入预乘 Alpha，减轻托盘缩放后的颗粒边缘。
    const SAMPLES: i32 = 8;
    for y in 0..32i32 {
        for x in 0..32i32 {
            let (mut red, mut green, mut blue, mut alpha) = (0u32, 0u32, 0u32, 0u32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    let d = (px - 16.0).powi(2) + (py - 16.0).powi(2);
                    let corner = |cx: f32, cy: f32| {
                        cx >= 4.0
                            && cy >= 4.0
                            && cx <= 21.0
                            && cy <= 21.0
                            && (cx <= 8.0 || cy <= 8.0)
                    };
                    let color = if corner(px, py) || corner(32.0 - px, 32.0 - py) || d <= 13.0 {
                        Some((0x58u32, 0xf3, 0xc8))
                    } else if d <= 250.0 {
                        Some((0x14u32, 0x26, 0x31))
                    } else {
                        None
                    };
                    if let Some((r, g, b)) = color {
                        red += r;
                        green += g;
                        blue += b;
                        alpha += 255;
                    }
                }
            }
            let count = (SAMPLES * SAMPLES) as u32;
            let px =
                (alpha / count) << 24 | (red / count) << 16 | (green / count) << 8 | blue / count;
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
