//! 在单一虚拟桌面窗口上显示各屏快照，拖动跨越不同缩放率的屏幕时仍保持物理坐标连续。
use super::*;
use selection::{Area, Mode};
use snap::{Levels, Selection};
use ui::*;

// 32 位色深下每个会话复用 2 MiB，避免大选区拖动时逐帧申请整屏位图。
const TILE_W: i32 = 1024;
const TILE_H: i32 = 512;

/// 缓冲仅归当前截图会话所有，位图在整个使用期内选入同一个内存 DC。
struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl BackBuffer {
    /// screen 必须是当前窗口有效的绘制 DC，仅在创建时借用。
    unsafe fn new(screen: HDC) -> Option<Self> {
        let dc = CreateCompatibleDC(screen);
        if dc.is_null() {
            return None;
        }
        let bitmap = CreateCompatibleBitmap(screen, TILE_W, TILE_H);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        let buffer = Self { dc, bitmap, old };
        if old.is_null() || SetBkMode(dc, TRANSPARENT as i32) == 0 {
            return None;
        }
        Some(buffer)
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            // 即使恢复原对象失败，销毁 DC 也会先解除位图的选入关系。
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
        }
    }
}

/// 逐块合成再回贴。缓冲路径失败时在窗口重画整个脏区，直接绘制也失败才返回 false。
unsafe fn paint_region(
    screen: HDC,
    buffer: Option<&BackBuffer>,
    dirty: Area,
    mut draw: impl FnMut(HDC, Area) -> bool,
) -> bool {
    if let Some(buf) = buffer {
        for y in (dirty.t..dirty.b).step_by(TILE_H as usize) {
            for x in (dirty.l..dirty.r).step_by(TILE_W as usize) {
                let tile = Area::at(x, y, TILE_W, TILE_H).intersect(dirty);
                // 源、目标都使用窗口逻辑坐标，回贴时无需再次切换原点。
                if SetWindowOrgEx(buf.dc, x, y, null_mut()) == 0
                    || !draw(buf.dc, tile)
                    || BitBlt(screen, x, y, tile.w(), tile.h(), buf.dc, x, y, SRCCOPY) == 0
                {
                    return draw(screen, dirty);
                }
            }
        }
        true
    } else {
        draw(screen, dirty)
    }
}

/// r 必须位于当前显示器 frame 内。选区直接复制原图，只压暗外围互不重叠的矩形。
unsafe fn draw_frame(dc: HDC, src: HDC, frame: Area, r: Area, selection: Area) -> bool {
    let dim = |part: Area| {
        if !part.valid() {
            return true;
        }
        let brush = GetStockObject(DC_BRUSH);
        SetDCBrushColor(dc, ui::color(0x08151d)) != CLR_INVALID
            && FillRect(dc, &rect(part), brush) != 0
            && AlphaBlend(
                dc,
                part.l,
                part.t,
                part.w(),
                part.h(),
                src,
                part.l - frame.l,
                part.t - frame.t,
                part.w(),
                part.h(),
                BLENDFUNCTION {
                    BlendOp: 0,
                    BlendFlags: 0,
                    SourceConstantAlpha: 141,
                    AlphaFormat: 0,
                },
            ) != 0
    };
    let c = r.intersect(selection);
    if !c.valid() {
        return dim(r);
    }
    BitBlt(
        dc,
        c.l,
        c.t,
        c.w(),
        c.h(),
        src,
        c.l - frame.l,
        c.t - frame.t,
        SRCCOPY,
    ) != 0
        && dim(Area { b: c.t, ..r })
        && dim(Area { t: c.b, ..r })
        && dim(Area {
            l: r.l,
            r: c.l,
            ..c
        })
        && dim(Area {
            l: c.r,
            r: r.r,
            ..c
        })
}

/// 持有当前选区与各屏冻结画面，关闭时一并释放。
pub(crate) struct Overlay {
    /// 虚拟桌面物理范围，原点可能为负数。
    pub bounds: Area,
    /// 每个显示器的独立原图，退出截图即释放。
    frames: Vec<capture::Surface>,
    /// 首次绘制时按需创建，退出截图时释放。
    buffer: Option<BackBuffer>,
    /// 冻结前的窗口几何快照与目标标识，查询只在悬停时进行。
    regions: window_bounds::Snapshot,
    levels: Levels,
    inspector: automation::Inspector,
    selection: Selection,
    /// 只有已经画到屏幕的预览才能通过单击锁定。
    painted: Option<Area>,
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
        let regions = window_bounds::snapshot(bounds);
        let frames = capture::desktop(bounds)?;
        let mut pt = POINT::default();
        let mut levels = Levels::default();
        if GetCursorPos(&mut pt) != 0 && bounds.has(pt.x, pt.y) {
            levels.hover(&regions.roots, (pt.x - bounds.l, pt.y - bounds.t));
        }
        Some(Self {
            bounds,
            frames,
            buffer: None,
            previous,
            regions,
            selection: Selection::Hover(levels.current()),
            levels,
            inspector: automation::Inspector::default(),
            painted: None,
            error: None,
        })
    }
    fn limits(&self) -> Area {
        Area::at(0, 0, self.bounds.w(), self.bounds.h())
    }
    unsafe fn layout(&self, a: Area) -> (Area, Area, i32) {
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
    /// 无法呈现冻结画面时结束会话，避免用户在过期的选区上确认。
    unsafe fn paint(&mut self, hw: HWND) -> bool {
        let area = self.selection.display();
        let (bar, label, dpi) = self.layout(area);
        let mut p = Paint::begin(hw, dpi);
        let screen = p.dc;
        let mut clip = RECT::default();
        if screen.is_null() || GetClipBox(screen, &mut clip) == 0 {
            return false;
        }
        let dirty = Area {
            l: clip.left,
            t: clip.top,
            r: clip.right,
            b: clip.bottom,
        };
        if !dirty.valid() {
            return true;
        }
        if self.buffer.is_none() {
            self.buffer = BackBuffer::new(screen);
        }
        // 按实际屏幕分块，避免把复用位图中未覆盖的像素回贴到屏幕间隙。
        for f in &self.frames {
            let r = f.area.intersect(dirty);
            if !r.valid() {
                continue;
            }
            if !paint_region(screen, self.buffer.as_ref(), r, |dc, tile| {
                if !draw_frame(dc, f.dc, f.area, tile, area) {
                    return false;
                }
                p.dc = dc;
                self.draw_controls(&p, bar, label, tile);
                p.dc = screen;
                true
            }) {
                return false;
            }
        }
        self.painted = match self.selection {
            Selection::Hover(a) if a.valid() => Some(a),
            _ => None,
        };
        if matches!(self.selection, Selection::Hover(_)) {
            self.inspect(hw);
        }
        true
    }

    fn inspect(&mut self, hw: HWND) {
        let hit = self
            .levels
            .target()
            .map(|(i, point)| (self.regions.targets[i], point));
        self.inspector.request(hw as usize, self.bounds, hit);
    }

    unsafe fn draw_controls(&self, p: &Paint, bar: Area, label: Area, tile: Area) {
        let a = self.selection.display();
        let s = |n| p.s(n);
        let dc = p.dc;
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
        if label.intersect(tile).valid() {
            p.panel(label, 6, DARK, DARK);
            p.label(
                label,
                &format!("{} × {} px", a.w(), a.h()),
                14,
                WHITE,
                false,
                true,
            );
        }
        if self.selection.selected().is_none() {
            return;
        }
        for (x, y, dx, dy) in a.handles() {
            if (dx == 0 || dy == 0) && (a.w() <= s(24) || a.h() <= s(24)) {
                continue;
            }
            p.panel(Area::at(x - s(4), y - s(4), s(8), s(8)), 1, WHITE, TEAL);
        }
        if bar.intersect(tile).valid() {
            p.panel(bar, 10, DARK, DARK);
            let b = |x, y, w, h| Area::at(bar.l + s(x), bar.t + s(y), s(w), s(h));
            p.panel(b(85, 6, 88, 34), 6, MINT, MINT);
            let pt = |x, y| (bar.l + s(x), bar.t + s(y));
            p.line(&[pt(19, 18), pt(29, 28)], WHITE, 2);
            p.line(&[pt(19, 28), pt(29, 18)], WHITE, 2);
            p.line(&[pt(101, 23), pt(106, 28), pt(115, 18)], 0x093e39, 2);
            p.label(b(39, 0, 44, 46), "取消", 14, WHITE, false, false);
            p.label(b(123, 0, 44, 46), "复制", 14, 0x093e39, true, false);
        }
        if let Some(msg) = self.error {
            let e = Area::at(
                (bar.r - s(310)).max(0),
                (bar.t - s(40)).max(0),
                s(310),
                s(34),
            );
            if e.intersect(tile).valid() {
                p.panel(e, 5, DARK, DARK);
                p.label(e, msg, 14, WHITE, false, true);
            }
        }
    }
    unsafe fn confirm(&mut self, hw: HWND) -> bool {
        let Some(area) = self.selection.selected() else {
            return false;
        };
        match capture::copy(hw, &self.frames, area) {
            Ok(()) => true,
            Err(msg) => {
                self.error = Some(msg);
                InvalidateRect(hw, null(), 0);
                false
            }
        }
    }
    /// 预览与拖动都只刷新变化前后的矩形和尺寸标签。工具栏出现或消失时完整刷新。
    unsafe fn redraw(&self, hw: HWND, previous: Selection) {
        if previous.selected().is_some() != self.selection.selected().is_some() {
            InvalidateRect(hw, null(), 0);
            return;
        }
        let old = previous.display();
        let new = self.selection.display();
        if old == new {
            return;
        }
        for area in [old, new] {
            if area.valid() {
                let (_, label, dpi) = self.layout(area);
                InvalidateRect(hw, &rect(label), 0);
                let pad = scale(dpi, 12);
                let dirty = Area {
                    l: area.l - pad,
                    t: area.t - pad,
                    r: area.r + pad,
                    b: area.b + pad,
                };
                InvalidateRect(hw, &rect(dirty), 0);
            }
        }
    }

    /// 容差按手势起点所在屏幕计算，跨屏后沿用。Shift 允许跳过吸附直接画小选区。
    unsafe fn tolerance(&mut self, point: (i32, i32)) -> Option<(i32, i32)> {
        let a = self.painted?;
        if !matches!(self.selection, Selection::Hover(_))
            || GetKeyState(VK_SHIFT as i32) < 0
            || !a.has(point.0, point.1)
            || self
                .regions
                .roots
                .iter()
                .position(|r| r.area.has(point.0, point.1))
                != self.levels.target().map(|v| v.0)
        {
            return None;
        }
        // READY 和下一次 WM_PAINT 之间也可能收到按下，只锁定用户已经看到的层级。
        self.selection = Selection::Hover(a);
        let p = POINT {
            x: self.bounds.l + point.0,
            y: self.bounds.t + point.1,
        };
        let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        Some((
            GetSystemMetricsForDpi(SM_CXDRAG, dx).max(0),
            GetSystemMetricsForDpi(SM_CYDRAG, dy).max(0),
        ))
    }

    unsafe fn pointer(&mut self, hw: HWND, msg: u32, (x, y): (i32, i32)) -> bool {
        let previous = self.selection;
        if previous.active() {
            let release = msg == WM_LBUTTONUP;
            self.selection.track((x, y), self.limits(), release);
            // 先结束手势，再释放捕获，避免同步 WM_CAPTURECHANGED 误撤销选区。
            if release && GetCapture() == hw {
                ReleaseCapture();
            }
        } else if msg != WM_LBUTTONUP {
            let (toolbar, mode) = if let Some(area) = previous.selected() {
                let (bar, _, dpi) = self.layout(area);
                let toolbar = bar.has(x, y).then_some(x < bar.l + scale(dpi, 85));
                (toolbar, area.hit(x, y, scale(dpi, 8)))
            } else {
                (None, Mode::New)
            };
            if msg == WM_MOUSEMOVE {
                let cursor = if toolbar.is_some() {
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
            } else {
                // 整窗锁定后工具栏可能出现在第一击下方，双击仍按选区确认。
                if msg == WM_LBUTTONDBLCLK && previous.selected().is_some_and(|a| a.has(x, y)) {
                    return self.confirm(hw);
                }
                if let Some(cancel) = toolbar {
                    return cancel || self.confirm(hw);
                }
                SetCapture(hw);
                if GetCapture() != hw {
                    return false;
                }
                let tolerance = self.tolerance((x, y));
                self.error = None;
                self.selection.press((x, y), mode, tolerance);
                self.inspector.request(hw as usize, self.bounds, None);
                self.levels = Levels::default();
            }
        }
        if matches!(self.selection, Selection::Hover(_)) {
            self.levels.hover(&self.regions.roots, (x, y));
            self.selection = Selection::Hover(self.levels.current());
            self.inspect(hw);
        }
        self.redraw(hw, previous);
        false
    }

    /// 返回是否关闭本次截图，取消路径不会接触剪贴板。
    pub(crate) unsafe fn event(&mut self, hw: HWND, msg: u32, key: usize, l: isize) -> bool {
        match msg {
            WM_PAINT => return !self.paint(hw),
            automation::READY if matches!(self.selection, Selection::Hover(_)) => {
                if let Some(details) = self.inspector.take() {
                    let previous = self.selection;
                    self.levels.merge(&self.regions.roots, &details);
                    self.selection = Selection::Hover(self.levels.current());
                    self.redraw(hw, previous);
                }
            }
            WM_MOUSEWHEEL if matches!(self.selection, Selection::Hover(_)) => {
                // 滚轮消息携带屏幕坐标，与鼠标移动的客户区坐标不同。
                let point = (
                    l as i16 as i32 - self.bounds.l,
                    (l >> 16) as i16 as i32 - self.bounds.t,
                );
                let previous = self.selection;
                self.levels.hover(&self.regions.roots, point);
                self.levels.wheel((key >> 16) as i16);
                self.selection = Selection::Hover(self.levels.current());
                self.inspect(hw);
                self.redraw(hw, previous);
            }
            WM_RBUTTONDOWN | WM_CLOSE | WM_DISPLAYCHANGE => return true,
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if key == VK_ESCAPE as usize {
                    return true;
                }
                if key == VK_RETURN as usize {
                    return self.confirm(hw);
                }
            }
            WM_CAPTURECHANGED if self.selection.active() => {
                self.selection.cancel_gesture();
                InvalidateRect(hw, null(), 0);
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                return self.pointer(hw, msg, (l as i16 as i32, (l >> 16) as i16 as i32));
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn buffer() -> BackBuffer {
        let display = GetDC(null_mut());
        assert!(!display.is_null());
        let result = BackBuffer::new(display);
        ReleaseDC(null_mut(), display);
        result.expect("创建测试位图")
    }

    #[test]
    fn failed_present_repaints_entire_region_directly() {
        unsafe {
            let buf = buffer();
            let dirty = Area::at(37, 21, 50, 30);
            let mut attempts = Vec::new();
            // 空目标使真实 BitBlt 失败，检查是否把原始脏区交还给直接绘制路径。
            let ok = paint_region(null_mut(), Some(&buf), dirty, |dc, r| {
                attempts.push((dc, r));
                !dc.is_null()
            });
            assert!(!ok);
            assert_eq!(attempts, [(buf.dc, dirty), (null_mut(), dirty)]);
        }
    }

    #[test]
    fn tiled_repaint_preserves_seams_and_retries_failed_tile() {
        unsafe {
            let buf = buffer();
            let target = buffer();
            let dirty = Area::at(7, 9, TILE_W + 3, TILE_H + 5);
            let mut tiles = Vec::new();
            assert!(paint_region(target.dc, Some(&buf), dirty, |dc, r| {
                tiles.push((dc, r));
                tiles.len() != 4
            }));
            assert_eq!(
                tiles,
                [
                    (buf.dc, Area::at(7, 9, TILE_W, TILE_H)),
                    (buf.dc, Area::at(7 + TILE_W, 9, 3, TILE_H)),
                    (buf.dc, Area::at(7, 9 + TILE_H, TILE_W, 5)),
                    (buf.dc, Area::at(7 + TILE_W, 9 + TILE_H, 3, 5)),
                    (target.dc, dirty),
                ]
            );
        }
    }

    #[test]
    fn selected_pixels_are_exact_and_surroundings_dimmed_once() {
        unsafe {
            let src = buffer();
            let target = buffer();
            let buf = buffer();
            let frame = Area::at(30, 40, 8, 8);
            let dirty = Area::at(31, 41, 6, 6);
            let selected = Area::at(32, 42, 4, 4);
            for y in 0..8 {
                for x in 0..8 {
                    SetPixel(src.dc, x, y, 0xffffff);
                    SetPixel(target.dc, x + 30, y + 40, 0);
                }
            }
            SetPixel(src.dc, 2, 2, 0x123456);
            for a in [Area::default(), selected, frame, selected] {
                assert!(paint_region(target.dc, Some(&buf), dirty, |dc, r| {
                    assert_eq!(dc, buf.dc);
                    draw_frame(dc, src.dc, frame, r, a)
                }));
                GdiFlush();
                for y in 40..48 {
                    for x in 30..38 {
                        let pixel = GetPixel(target.dc, x, y);
                        if !dirty.has(x, y) {
                            assert_eq!(pixel, 0);
                        } else if a.has(x, y) {
                            assert_eq!(
                                pixel,
                                if (x, y) == (32, 42) {
                                    0x123456
                                } else {
                                    0xffffff
                                }
                            );
                        } else if (x, y) != (32, 42) {
                            for shift in [0, 8, 16] {
                                assert!((140..=156).contains(&((pixel >> shift) & 255)));
                            }
                        }
                    }
                }
            }
        }
    }
}
