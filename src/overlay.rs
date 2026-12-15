//! 在单一虚拟桌面窗口上显示各屏快照，拖动跨越不同缩放率的屏幕时仍保持物理坐标连续。
use super::*;
use selection::{Area, Drag, Mode};
use ui::*;

/// 持有当前选区与各屏冻结画面，关闭时一并释放。
pub(crate) struct Overlay {
    /// 虚拟桌面物理范围，原点可能为负数。
    pub bounds: Area,
    /// 每个显示器的独立原图，退出截图即释放。
    frames: Vec<capture::Surface>,
    /// 选区相对窗口左上角的像素范围。
    area: Area,
    /// 拖动时存在，松开左键后清空。
    drag: Option<Drag>,
    /// 写入失败时展示的操作提示。
    error: Option<&'static str>,
    /// 截图前的前台窗口，结束时尝试还原焦点。
    pub previous: HWND,
}

impl Overlay {
    pub(crate) unsafe fn start() -> Option<Self> {
        let bounds = Area::at(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );
        let previous = GetForegroundWindow();
        let frames = capture::desktop(bounds)?;
        Some(Self {
            bounds,
            frames,
            previous,
            area: Area::default(),
            drag: None,
            error: None,
        })
    }
    fn limits(&self) -> Area {
        Area::at(0, 0, self.bounds.w(), self.bounds.h())
    }
    unsafe fn layout(&self) -> (Area, Area, i32) {
        let a = self.area;
        let p = POINT {
            x: self.bounds.l + a.r - 1,
            y: self.bounds.t + a.b - 1,
        };
        let m = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(m, &mut info);
        let r = info.rcMonitor;
        let screen = Area {
            l: r.left,
            t: r.top,
            r: r.right,
            b: r.bottom,
        }
        .shift(-self.bounds.l, -self.bounds.t);
        let (mut dx, mut dy) = (96, 96);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let s = |n| scale(dx as i32, n);
        let (w, h, pad) = (s(179), s(46), s(14));
        let x = (a.r - w).clamp(screen.l, (screen.r - w).max(screen.l));
        let y = if a.b + pad + h <= screen.b {
            a.b + pad
        } else if a.t - pad - h >= screen.t {
            a.t - pad - h
        } else {
            (screen.b - pad - h).max(screen.t)
        };
        let label_screen = self
            .frames
            .iter()
            .find(|f| f.area.has(a.l, a.t))
            .map(|f| f.area)
            .unwrap_or(screen);
        let tw = s(165);
        let tx =
            a.l.clamp(label_screen.l, (label_screen.r - tw).max(label_screen.l));
        let ty = if a.t >= label_screen.t + s(40) {
            a.t - s(40)
        } else {
            (a.t + s(12)).min(label_screen.b - s(30))
        };
        (Area::at(x, y, w, h), Area::at(tx, ty, tw, s(29)), dx as i32)
    }
    unsafe fn paint(&self, hw: HWND) {
        let a = self.area;
        let (bar, label, dpi) = self.layout();
        let p = Paint::begin(hw, dpi);
        let s = |n| p.s(n);
        let dc = p.dc;
        let mut clip = RECT::default();
        GetClipBox(dc, &mut clip);
        let dirty = Area {
            l: clip.left,
            t: clip.top,
            r: clip.right,
            b: clip.bottom,
        };
        // 常量透明度混合免去第二份变暗的整屏位图。
        for f in &self.frames {
            let r = f.area.intersect(dirty);
            if !r.valid() {
                continue;
            }
            p.fill(r, 0x08151d);
            AlphaBlend(
                dc,
                r.l,
                r.t,
                r.w(),
                r.h(),
                f.dc,
                r.l - f.area.l,
                r.t - f.area.t,
                r.w(),
                r.h(),
                BLENDFUNCTION {
                    BlendOp: 0,
                    BlendFlags: 0,
                    SourceConstantAlpha: 141,
                    AlphaFormat: 0,
                },
            );
            let c = r.intersect(a);
            if c.valid() {
                BitBlt(
                    dc,
                    c.l,
                    c.t,
                    c.w(),
                    c.h(),
                    f.dc,
                    c.l - f.area.l,
                    c.t - f.area.t,
                    SRCCOPY,
                );
            }
        }
        if !a.valid() {
            return;
        }
        for (i, color) in [(1, TEAL), (0, MINT)] {
            let brush = GetStockObject(DC_BRUSH);
            SetDCBrushColor(dc, ui::color(color));
            FrameRect(
                dc,
                &rect(Area {
                    l: a.l - i,
                    t: a.t - i,
                    r: a.r + i,
                    b: a.b + i,
                }),
                brush,
            );
        }
        p.panel(label, 6, DARK, DARK);
        p.label(
            label,
            &format!("{} × {} px", a.w(), a.h()),
            14,
            WHITE,
            false,
            true,
        );
        if self.drag.is_some() {
            return;
        }
        for (x, y, dx, dy) in a.handles() {
            if (dx == 0 || dy == 0) && (a.w() <= s(24) || a.h() <= s(24)) {
                continue;
            }
            p.panel(Area::at(x - s(4), y - s(4), s(8), s(8)), 1, WHITE, TEAL);
        }
        p.panel(bar, 10, DARK, DARK);
        let b = |x, y, w, h| Area::at(bar.l + s(x), bar.t + s(y), s(w), s(h));
        p.panel(b(85, 6, 88, 34), 6, MINT, MINT);
        let pt = |x, y| (bar.l + s(x), bar.t + s(y));
        p.line(&[pt(19, 18), pt(29, 28)], WHITE, 2);
        p.line(&[pt(19, 28), pt(29, 18)], WHITE, 2);
        p.line(&[pt(101, 23), pt(106, 28), pt(115, 18)], 0x093e39, 2);
        p.label(b(39, 0, 44, 46), "取消", 14, WHITE, false, false);
        p.label(b(123, 0, 44, 46), "复制", 14, 0x093e39, true, false);
        if let Some(msg) = self.error {
            let e = Area::at(
                (bar.r - s(310)).max(0),
                (bar.t - s(40)).max(0),
                s(310),
                s(34),
            );
            p.panel(e, 5, DARK, DARK);
            p.label(e, msg, 14, WHITE, false, true);
        }
    }
    unsafe fn confirm(&mut self, hw: HWND) -> bool {
        if !self.area.valid() || self.drag.is_some() {
            return false;
        }
        match capture::copy(hw, &self.frames, self.area) {
            Ok(()) => true,
            Err(msg) => {
                self.error = Some(msg);
                InvalidateRect(hw, null(), 0);
                false
            }
        }
    }
    /// 返回是否关闭本次截图，取消路径不会接触剪贴板。
    pub(crate) unsafe fn event(&mut self, hw: HWND, msg: u32, key: usize, l: isize) -> bool {
        match msg {
            WM_PAINT => self.paint(hw),
            WM_RBUTTONDOWN | WM_CLOSE | WM_DISPLAYCHANGE => return true,
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if key == VK_ESCAPE as usize {
                    return true;
                }
                if key == VK_RETURN as usize {
                    return self.confirm(hw);
                }
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                let (mut x, mut y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                // 最后一列与最后一行的边界位于最后一个可见像素之外。
                if self.drag.is_some() {
                    if x == self.bounds.w() - 1 {
                        x += 1
                    }
                    if y == self.bounds.h() - 1 {
                        y += 1
                    }
                }
                let (bar, old_label, dpi) = self.layout();
                let toolbar = self.area.valid() && bar.has(x, y) && self.drag.is_none();
                let mode = self.area.hit(x, y, scale(dpi, 8));
                if msg == WM_MOUSEMOVE && self.drag.is_none() {
                    let cursor = if toolbar {
                        IDC_HAND
                    } else {
                        match mode {
                            Mode::New => IDC_CROSS,
                            Mode::Move => IDC_SIZEALL,
                            Mode::Edge(0, _) => IDC_SIZENS,
                            Mode::Edge(_, 0) => IDC_SIZEWE,
                            Mode::Edge(i, j) if i == j => IDC_SIZENWSE,
                            _ => IDC_SIZENESW,
                        }
                    };
                    SetCursor(LoadCursorW(null_mut(), cursor));
                    return false;
                }
                if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK {
                    if toolbar {
                        if x < bar.l + scale(dpi, 85) {
                            return true;
                        }
                        return self.confirm(hw);
                    }
                    if msg == WM_LBUTTONDBLCLK && self.area.has(x, y) {
                        return self.confirm(hw);
                    }
                    self.error = None;
                    self.drag = Some(Drag {
                        original: self.area,
                        start: (x, y, mode),
                    });
                    SetCapture(hw);
                }
                if let Some(d) = self.drag {
                    let old = self.area;
                    self.area = d.update(x, y, self.limits());
                    if msg == WM_LBUTTONUP {
                        self.drag = None;
                        ReleaseCapture();
                    }
                    // 拖动中只重绘新旧选区和尺寸标签所在区域。
                    if msg == WM_MOUSEMOVE && old.valid() && self.area.valid() {
                        InvalidateRect(hw, &rect(old_label), 0);
                        InvalidateRect(hw, &rect(self.layout().1), 0);
                        for a in [old, self.area] {
                            let pad = scale(dpi, 12);
                            let dirty = Area {
                                l: a.l - pad,
                                t: a.t - pad,
                                r: a.r + pad,
                                b: a.b + pad,
                            };
                            InvalidateRect(hw, &rect(dirty), 0);
                        }
                    } else {
                        InvalidateRect(hw, null(), 0);
                    }
                }
            }
            _ => {}
        }
        false
    }
}
