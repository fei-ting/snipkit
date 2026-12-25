//! 在单一虚拟桌面窗口上显示各屏快照，拖动跨越不同缩放率的屏幕时仍保持物理坐标连续。
use super::*;
use annotation::{
    render, text, Control, Editor, Property, Pt,
    Tool::{Arrow, Text},
    COLORS,
};
use selection::{Area, Mode};
use snap::{Levels, Selection};
use toolbar::{Action, Action::*, Layout, Toolbar};
use ui::*;
use windows_sys::Win32::UI::Input::Ime::{ImmAssociateContextEx, IACE_DEFAULT};

const TOOLTIP: usize = 101;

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

fn adjustment_cursor(handle: Option<usize>) -> *const u16 {
    match handle {
        None => IDC_SIZEALL,
        Some(0 | 2) => IDC_SIZENWSE,
        Some(1 | 3) => IDC_SIZENESW,
        Some(4 | 6) => IDC_SIZENS,
        _ => IDC_SIZEWE,
    }
}

/// 第一击改变了交互状态，系统识别出的第二击仍属于原手势。
enum FirstClick {
    CommittedText,
    LockedPreview,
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
    editor: Editor,
    toolbar: Toolbar,
    scratch: std::cell::RefCell<Vec<u32>>,
    // 工具光标用物理像素绘制，直径 0 表示精细十字。
    brush: Option<(Pt, i32)>,
    ime_enabled: bool,
    composing: bool,
    surrogate: Option<u16>,
    first_click: Option<FirstClick>,
    last_range: Option<Area>,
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
        Some(Self::new(bounds, frames, previous, regions, levels))
    }

    fn new(
        bounds: Area,
        frames: Vec<capture::Surface>,
        previous: HWND,
        regions: window_bounds::Snapshot,
        levels: Levels,
    ) -> Self {
        Self {
            bounds,
            frames,
            buffer: None,
            previous,
            regions,
            selection: Selection::Hover(levels.current()),
            editor: Editor::default(),
            toolbar: Toolbar::default(),
            scratch: Default::default(),
            brush: None,
            ime_enabled: true,
            composing: false,
            surrogate: None,
            first_click: None,
            last_range: None,
            levels,
            inspector: automation::Inspector::default(),
            painted: None,
            error: None,
        }
    }
    fn limits(&self) -> Area {
        Area::at(0, 0, self.bounds.w(), self.bounds.h())
    }
    fn monitor(&self, (x, y): Pt) -> (Area, i32) {
        unsafe {
            let m = MonitorFromPoint(
                POINT {
                    x: x + self.bounds.l,
                    y: y + self.bounds.t,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mut dx = 96;
            let mut dy = 96;
            GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            if GetMonitorInfoW(m, &mut info) == 0 {
                return (self.limits(), 96);
            }
            let r = info.rcMonitor;
            (
                Area {
                    l: r.left,
                    t: r.top,
                    r: r.right,
                    b: r.bottom,
                }
                .shift(-self.bounds.l, -self.bounds.t),
                dx as i32,
            )
        }
    }
    fn layout(&self, a: Area) -> Layout {
        let (screen, dpi) = self.monitor(self.toolbar.position.unwrap_or((a.r - 1, a.b - 1)));
        Layout::new(screen, dpi, a, &self.toolbar, &self.editor)
    }
    fn label(&self, a: Area) -> (Area, i32) {
        let (screen, dpi) = self.monitor((a.l, a.t));
        let s = |n| scale(dpi, n);
        let tw = s(165);
        let x = a.l.clamp(screen.l, (screen.r - tw).max(screen.l));
        let y = if a.t >= screen.t + s(40) {
            a.t - s(40)
        } else {
            (a.t + s(12)).min(screen.b - s(30))
        };
        (Area::at(x, y, tw, s(29)), dpi)
    }

    /// 临时像素缓冲只在首次标注后分配；直接回退路径同样按块处理，避免整屏临时图。
    unsafe fn preview(&self, dc: HDC, area: Area, tile: Area) -> bool {
        let r = area.intersect(tile);
        if !r.valid() || (!self.editor.locked() && self.editor.draft.is_none()) {
            return true;
        }
        let mut pixels = self.scratch.borrow_mut();
        for y in (r.t..r.b).step_by(TILE_H as usize) {
            for x in (r.l..r.r).step_by(TILE_W as usize) {
                let part = Area::at(x, y, TILE_W, TILE_H).intersect(r);
                if !self
                    .editor
                    .visible()
                    .any(|m| m.render_bounds().intersect(part).valid())
                {
                    continue;
                }
                let n = part.w() as usize * part.h() as usize;
                let extra = n.saturating_sub(pixels.len());
                if pixels.try_reserve(extra).is_err() {
                    return false;
                }
                pixels.resize(n, 0);
                capture::read_region(&self.frames, part, &mut pixels);
                if render::compose(&self.editor, &self.frames, area, part, &mut pixels).is_none() {
                    return false;
                }
                let info = BITMAPINFO {
                    bmiHeader: capture::header(part),
                    ..Default::default()
                };
                let rows = StretchDIBits(
                    dc,
                    x,
                    y,
                    part.w(),
                    part.h(),
                    0,
                    0,
                    part.w(),
                    part.h(),
                    pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                if rows == 0 || rows == -1 {
                    return false;
                }
            }
        }
        true
    }
    /// 无法呈现冻结画面时结束会话，避免用户在过期的选区上确认。
    unsafe fn paint(&mut self, hw: HWND) -> bool {
        let area = self.selection.display();
        let (label, dpi) = self.label(area);
        let layout = self.layout(area);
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
        // 多个重绘块共用同一份光标和溢出状态，避免提示跨块时缺边。
        let text_layout = self.text_layout();
        // 按实际屏幕分块，避免把复用位图中未覆盖的像素回贴到屏幕间隙。
        for f in &self.frames {
            let r = f.area.intersect(dirty);
            if !r.valid() {
                continue;
            }
            if !paint_region(screen, self.buffer.as_ref(), r, |dc, tile| {
                if !draw_frame(dc, f.dc, f.area, tile, area) || !self.preview(dc, area, tile) {
                    return false;
                }
                p.dc = dc;
                self.draw_controls(&p, &layout, label, tile, text_layout.as_ref());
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

    unsafe fn draw_controls(
        &self,
        p: &Paint,
        layout: &Layout,
        label: Area,
        tile: Area,
        text_layout: Option<&text::Layout>,
    ) {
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
        if !self.editor.locked() && self.editor.active.is_none() && !self.editor.typing() {
            for (x, y, dx, dy) in a.handles() {
                if (dx == 0 || dy == 0) && (a.w() <= s(24) || a.h() <= s(24)) {
                    continue;
                }
                p.panel(Area::at(x - s(4), y - s(4), s(8), s(8)), 1, WHITE, TEAL);
            }
        }
        if let Some(m) = self
            .editor
            .current()
            .filter(|_| self.editor.selected.is_some() || self.editor.typing())
        {
            let handles = m.handles();
            if m.tool == Text {
                self.draw_text_frame(p, m.bounds(), tile);
            } else if m.tool != Arrow {
                let b = m.bounds().intersect(a);
                let pen = CreatePen(PS_DASH, 1, color(MINT));
                if !pen.is_null() {
                    let old = SelectObject(dc, pen);
                    let brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                    Rectangle(dc, b.l, b.t, b.r, b.b);
                    SelectObject(dc, brush);
                    SelectObject(dc, old);
                    DeleteObject(pen);
                }
            }
            if let Some(l) = text_layout {
                if let Some((x, y)) = l.caret {
                    p.fill(
                        Area::at(x, y, 2, l.height).intersect(m.bounds()),
                        m.style.color,
                    );
                }
                if l.overflow {
                    self.draw_overflow(p, m.bounds());
                }
            }
            for (x, y) in handles {
                let n = scale(self.monitor((x, y)).1, 6);
                let handle = Area::at(x - n / 2, y - n / 2, n, n);
                if m.tool == Text {
                    p.fill(handle, TEAL);
                    p.fill(Area::at(handle.l + 1, handle.t + 1, n - 2, n - 2), MINT);
                } else {
                    p.fill(handle, MINT);
                }
            }
        }
        if let Some(((x, y), 0)) = self.brush {
            for (d, c) in [(1, 0), (0, WHITE)] {
                p.fill(Area::at(x - 8 - d, y - d, 17 + 2 * d, 1 + 2 * d), c);
                p.fill(Area::at(x - d, y - 8 - d, 1 + 2 * d, 17 + 2 * d), c);
            }
        } else if let Some(((x, y), n)) = self.brush {
            let pen = SelectObject(dc, GetStockObject(DC_PEN));
            let brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
            for (i, c) in [(1, 0), (0, WHITE)] {
                SetDCPenColor(dc, color(c));
                let radius = n / 2 + i;
                Ellipse(dc, x - radius, y - radius, x + radius, y + radius);
            }
            SelectObject(dc, brush);
            SelectObject(dc, pen);
        }
        layout.draw(dc, &self.toolbar, &self.editor, self.error, tile);
    }
    /// 在排版范围外侧绘制黑色虚线。
    unsafe fn draw_text_frame(&self, p: &Paint, a: Area, tile: Area) {
        let dpi = self.monitor((a.l, a.t)).1;
        let dash = scale(dpi, 5);
        let step = (dash + scale(dpi, 3)) as usize;
        let draw = |segment: Area, dx, dy| {
            if segment.intersect(tile).valid() {
                p.fill(segment, 0);
            }
            let edge = segment.shift(dx, dy);
            if edge.intersect(tile).valid() {
                p.fill(edge, 0);
            }
        };
        for x in (a.l..a.r).step_by(step) {
            let w = dash.min(a.r - x);
            draw(Area::at(x, a.t - 1, w, 1), 0, -1);
            draw(Area::at(x, a.b, w, 1), 0, 1);
        }
        for y in (a.t..a.b).step_by(step) {
            let h = dash.min(a.b - y);
            draw(Area::at(a.l - 1, y, 1, h), -1, 0);
            draw(Area::at(a.r, y, 1, h), 1, 0);
        }
    }

    /// 省略号位于下边中点与右下角之间。窄框放到下边外侧，避开控制点。
    unsafe fn draw_overflow(&self, p: &Paint, a: Area) {
        let x = a.r - a.w() / 4;
        let dpi = self.monitor((x, a.b)).1;
        let s = |n| scale(dpi, n);
        let (w, h) = (s(16), s(8));
        let y = if a.w() >= s(52) {
            a.b - h / 2
        } else {
            a.b + s(4)
        };
        let y = if y + h > self.bounds.h() {
            (a.b - s(4) - h).max(0)
        } else {
            y
        };
        let x = x.clamp(w / 2, (self.bounds.w() - w / 2).max(w / 2));
        p.fill(Area::at(x - w / 2, y, w, h), DARK);
        for offset in [-4, 0, 4] {
            p.fill(
                Area::at(x + s(offset) - s(1), y + h / 2 - s(1), s(2), s(2)),
                MINT,
            );
        }
    }
    fn text_layout(&self) -> Option<text::Layout> {
        let m = self.editor.current().filter(|m| m.tool == Text)?;
        let caret = self
            .editor
            .draft
            .as_ref()
            .filter(|_| self.editor.typing())
            .map(|d| d.caret);
        text::layout(m, caret)
    }
    unsafe fn confirm(&mut self, hw: HWND) -> bool {
        let Some(area) = self.selection.selected() else {
            return false;
        };
        if self.editor.dragging() || self.toolbar.drag.is_some() {
            return false;
        }
        self.editor.end_text(true);
        self.sync_ime(hw);
        match capture::copy(
            hw,
            &self.frames,
            area,
            self.editor.locked().then_some(&self.editor),
        ) {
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
                let (label, dpi) = self.label(area);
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

    /// 仅在原位文字编辑时关联输入法，避免未编辑时的按键唤起候选窗。hw 属于当前 UI 线程。
    pub(crate) unsafe fn sync_ime(&mut self, hw: HWND) {
        let enable = self.editor.typing();
        if enable != self.ime_enabled {
            if ImmAssociateContextEx(hw, null_mut(), if enable { IACE_DEFAULT } else { 0 }) != 0 {
                self.ime_enabled = enable;
            }
            self.composing = false;
            self.surrogate = None;
        }
    }
    unsafe fn refresh(&mut self, hw: HWND) {
        self.sync_ime(hw);
        if self.editor.typing() {
            if let Some(l) = self.text_layout() {
                text::position_ime(hw, &l);
            }
        }
        InvalidateRect(hw, null(), 0);
    }
    unsafe fn damage_mark(&self, hw: HWND) {
        if let Some(m) = self.editor.current() {
            let a = m.bounds();
            // 窄框的溢出提示可能在框外，按提示所在显示器的缩放率刷新。
            let pad = if m.tool == Text {
                scale(self.monitor((a.r - a.w() / 4, a.b)).1, 12).max(18)
            } else {
                18
            };
            Self::damage(hw, a, pad);
        }
    }
    unsafe fn damage(hw: HWND, a: Area, pad: i32) {
        InvalidateRect(
            hw,
            &rect(Area::at(
                a.l - pad,
                a.t - pad,
                a.w() + 2 * pad,
                a.h() + 2 * pad,
            )),
            0,
        );
    }
    unsafe fn hover(&mut self, hw: HWND, action: Option<Action>) {
        if self.toolbar.hover == action {
            return;
        }
        KillTimer(hw, TOOLTIP);
        self.toolbar.hover = action;
        self.toolbar.tooltip = false;
        if action.is_some() {
            SetTimer(hw, TOOLTIP, 500, None);
        }
        InvalidateRect(hw, null(), 0);
    }
    unsafe fn apply(&mut self, hw: HWND, action: Action, layout: &Layout, p: Pt) -> bool {
        let old = self.toolbar.menu.take();
        self.toolbar.tooltip = false;
        self.error = None;
        if action.enabled(&self.editor) {
            match action {
                Cancel => return true,
                Copy => return self.confirm(hw),
                Grip => {
                    SetCapture(hw);
                    if GetCapture() == hw {
                        self.toolbar.drag = Some((
                            p.0 - layout.bar.l - scale(layout.dpi, 16),
                            p.1 - layout.bar.t - scale(layout.dpi, 26),
                        ));
                    }
                }
                Pick(t) => {
                    let same = self.editor.active == Some(t);
                    self.editor.end_text(true);
                    self.editor.selected = None;
                    self.editor.active = (!same).then_some(t);
                }
                Undo => self.editor.undo(),
                Clear => {
                    self.editor.end_text(false);
                    self.editor.clear();
                }
                Color | Size => {
                    if old.is_none_or(|v| v.0 != action) {
                        self.toolbar.toggle(action, &self.editor);
                    }
                }
                Bold => {
                    if let Some((_, s)) = self.editor.panel() {
                        self.editor.change(Property::Bold(!s.bold));
                    }
                }
                Choice(i) => {
                    if let (Some((menu, _)), Some((tool, _))) = (old, self.editor.panel()) {
                        let property = if menu == Color {
                            COLORS.get(i).copied().map(Property::Color)
                        } else {
                            tool.sizes().get(i).copied().map(Property::Size)
                        };
                        if let Some(value) = property {
                            self.editor.change(value);
                        }
                    }
                }
                Background => {}
            }
        }
        self.refresh(hw);
        false
    }

    fn draft_control(&self, p: Pt) -> Option<Control> {
        if !self.selection.display().has(p.0, p.1) {
            return None;
        }
        self.editor
            .current()?
            .control_at(p, |q| scale(self.monitor(q).1, 10))
    }

    unsafe fn cursor(
        &mut self,
        hw: HWND,
        p: Pt,
        mode: Mode,
        action: Option<Action>,
        hit: Option<(usize, Option<usize>)>,
    ) {
        let a = self.selection.display();
        let inside = a.has(p.0, p.1);
        let mut brush = None;
        let cursor = if self.toolbar.drag.is_some() || action == Some(Grip) {
            IDC_SIZEALL
        } else if let Some(button) = action {
            if button.enabled(&self.editor) {
                IDC_HAND
            } else {
                IDC_ARROW
            }
        } else if self.toolbar.menu.is_some() {
            IDC_ARROW
        } else if self.editor.typing() {
            match self.draft_control(p) {
                Some(control) => adjustment_cursor(control.handle()),
                None if self
                    .editor
                    .current()
                    .is_some_and(|m| m.bounds().has(p.0, p.1)) =>
                {
                    IDC_IBEAM
                }
                None => IDC_ARROW,
            }
        } else if let Some(t) = self.editor.active {
            if !inside {
                IDC_ARROW
            } else if t == Text {
                IDC_IBEAM
            } else if t.continuous() {
                if let Some((_, style)) = self.editor.panel() {
                    brush = Some((p, style.size));
                }
                null()
            } else {
                brush = Some((p, 0));
                null()
            }
        } else if let Some((i, h)) = hit {
            if h.is_some() && self.editor.tool_at(i) == Arrow {
                IDC_CROSS
            } else {
                adjustment_cursor(h)
            }
        } else if self.editor.locked() {
            IDC_ARROW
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
        if brush != self.brush {
            for ((x, y), n) in [self.brush, brush].into_iter().flatten() {
                Self::damage(hw, Area::at(x - n / 2, y - n / 2, n, n), 18);
            }
            self.brush = brush;
        }
        SetCursor(if cursor.is_null() {
            null_mut()
        } else {
            LoadCursorW(null_mut(), cursor)
        });
    }

    unsafe fn pointer(&mut self, hw: HWND, msg: u32, p: Pt) -> bool {
        let (x, y) = p;
        let previous = self.selection;
        let release = msg == WM_LBUTTONUP;
        let moving = msg == WM_MOUSEMOVE;
        let double = msg == WM_LBUTTONDBLCLK;
        if msg == WM_LBUTTONDOWN {
            self.first_click = None;
        } else if double {
            match self.first_click.take() {
                Some(FirstClick::CommittedText) => return false,
                Some(FirstClick::LockedPreview) => {
                    // 新出现的工具栏可能盖住第一击，不能把第二击交给其按钮。
                    return previous.selected().is_some_and(|a| a.has(x, y)) && self.confirm(hw);
                }
                None => {}
            }
        }
        if previous.active() {
            let snapped = self.selection.track(p, self.limits(), release);
            if release {
                self.first_click = snapped.then_some(FirstClick::LockedPreview);
                // 在选区外单击而没有拖出有效范围时也会失去原范围，不能再恢复旧对象。
                let range = self.selection.selected();
                if self.last_range != range {
                    self.editor.range_changed();
                    self.last_range = range;
                }
                if GetCapture() == hw {
                    ReleaseCapture();
                }
            }
        } else if let Some(offset) = self.toolbar.drag {
            if moving || release {
                self.toolbar.position = Some((x - offset.0, y - offset.1));
                if release {
                    self.toolbar.drag = None;
                    if GetCapture() == hw {
                        ReleaseCapture();
                    }
                }
                InvalidateRect(hw, null(), 0);
            }
            return false;
        } else if self.editor.dragging() {
            let a = previous.display();
            let local_mosaic = self.editor.drawing_mosaic();
            if !local_mosaic {
                self.damage_mark(hw);
            }
            // 虚拟桌面的末列和末行无法继续向外拖，允许外框贴到排除边界。
            let mut point = p;
            if matches!(
                self.editor.active,
                Some(annotation::Tool::Rectangle | annotation::Tool::Oval)
            ) {
                if x == self.bounds.w() - 1 {
                    point.0 += 1;
                }
                if y == self.bounds.h() - 1 {
                    point.1 += 1;
                }
            }
            let dirty = self.editor.track(point, a);
            if local_mosaic {
                if dirty.valid() {
                    Self::damage(hw, dirty, 0);
                }
            } else {
                self.damage_mark(hw);
            }
            if self.editor.active.is_some() {
                self.cursor(hw, p, Mode::New, None, None);
            }
            if release {
                self.editor.finish(|m| render::covered(m, a, &self.frames));
                if GetCapture() == hw {
                    ReleaseCapture();
                }
                self.refresh(hw);
            }
            return false;
        } else if !release {
            let mut mode = Mode::New;
            if let Some(a) = previous.selected() {
                let layout = self.layout(a);
                let action = layout.hit(p);
                let hit = if self.editor.typing() || action.is_some() {
                    None
                } else {
                    self.editor.hit(p, a, |q| scale(self.monitor(q).1, 10))
                };
                let dpi = self.monitor(p).1;
                mode = a.hit(x, y, scale(dpi, 8));
                if moving {
                    self.hover(hw, action);
                    if let (Some((_, i)), Some(Choice(n))) = (&mut self.toolbar.menu, action) {
                        *i = n;
                    }
                    self.cursor(hw, p, mode, action, hit);
                    return false;
                }
                if let Some(button) = action {
                    self.brush = None;
                    return self.apply(hw, button, &layout, p);
                }
                if self.toolbar.menu.take().is_some() {
                    self.refresh(hw);
                    return false;
                }
                self.error = None;
                if self.editor.typing() {
                    if let Some(control) = self.draft_control(p) {
                        SetCapture(hw);
                        if GetCapture() == hw {
                            self.editor.adjust_draft(p, control.handle());
                        }
                    } else if let Some(d) = &mut self.editor.draft {
                        if d.mark.bounds().has(x, y) {
                            if let Some(offset) = text::caret_at(&d.mark, p) {
                                d.caret = offset;
                            }
                        } else {
                            self.editor.end_text(true);
                            self.first_click = Some(FirstClick::CommittedText);
                        }
                    }
                    self.refresh(hw);
                    return false;
                }
                if !a.has(x, y) && (self.editor.active.is_some() || self.editor.locked()) {
                    self.editor.dismiss();
                    self.refresh(hw);
                    return false;
                }
                if self.editor.active == Some(Text) {
                    self.editor.start_text(p, None, a);
                    self.refresh(hw);
                    return false;
                }
                if self.editor.active.is_some() || hit.is_some() {
                    if let Some((i, _)) =
                        hit.filter(|(i, _)| double && self.editor.tool_at(*i) == Text)
                    {
                        self.editor.start_text(p, Some(i), a);
                    } else {
                        SetCapture(hw);
                        if GetCapture() != hw {
                            return false;
                        }
                        if let Some((i, id)) = hit {
                            self.editor.adjust(p, i, id);
                        } else {
                            let tol = (
                                GetSystemMetricsForDpi(SM_CXDRAG, dpi as u32).max(0),
                                GetSystemMetricsForDpi(SM_CYDRAG, dpi as u32).max(0),
                            );
                            self.editor.begin(p, tol);
                        }
                    }
                    self.refresh(hw);
                    return false;
                }
                if double && a.has(x, y) {
                    return self.confirm(hw);
                }
                if self.editor.locked() {
                    self.editor.selected = None;
                    self.refresh(hw);
                    return false;
                }
            }
            if moving {
                self.cursor(hw, p, mode, None, None);
            } else {
                SetCapture(hw);
                if GetCapture() != hw {
                    return false;
                }
                let tolerance = self.tolerance(p);
                self.error = None;
                self.selection.press(p, mode, tolerance);
                self.inspector.request(hw as usize, self.bounds, None);
                self.levels = Levels::default();
            }
        }
        if matches!(self.selection, Selection::Hover(_)) {
            self.levels.hover(&self.regions.roots, p);
            self.selection = Selection::Hover(self.levels.current());
            self.inspect(hw);
        }
        self.redraw(hw, previous);
        false
    }

    unsafe fn cancel(&mut self, hw: HWND) -> bool {
        if self.toolbar.menu.take().is_none()
            && self.toolbar.drag.take().is_none()
            && !self.editor.dismiss()
        {
            return true;
        }
        if GetCapture() == hw {
            ReleaseCapture();
        }
        self.brush = None;
        SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
        self.refresh(hw);
        false
    }

    unsafe fn key(&mut self, hw: HWND, key: u16) -> bool {
        if self.composing && self.editor.typing() {
            return false;
        }
        if key == VK_ESCAPE {
            return self.cancel(hw);
        }
        if self.selection.selected().is_none() {
            return false;
        }
        if let Some((menu, i)) = self.toolbar.menu {
            if key == VK_RETURN {
                return self.apply(
                    hw,
                    Choice(i),
                    &self.layout(self.selection.display()),
                    (0, 0),
                );
            }
            let count = if menu == Color {
                8
            } else {
                self.editor.panel().map_or(1, |v| v.0.sizes().len())
            };
            let step = match key {
                VK_UP if menu == Color => -4,
                VK_DOWN if menu == Color => 4,
                VK_LEFT | VK_UP => -1,
                VK_RIGHT | VK_DOWN => 1,
                _ => return false,
            };
            self.toolbar.menu = Some((menu, (i as i32 + step).rem_euclid(count as i32) as usize));
        } else if self.editor.dragging() || self.selection.active() || self.toolbar.drag.is_some() {
            return false;
        } else if self.editor.typing() {
            match key {
                VK_RETURN if GetKeyState(VK_SHIFT as i32) < 0 => self.editor.insert("\n"),
                VK_RETURN => self.editor.end_text(true),
                VK_BACK | VK_LEFT | VK_RIGHT => {
                    self.editor.navigate(key == VK_RIGHT, key == VK_BACK)
                }
                VK_V if GetKeyState(VK_CONTROL as i32) < 0 => {
                    if let Some(s) = text::paste(hw) {
                        self.editor.insert(&s);
                    }
                }
                _ => return false,
            }
        } else {
            match key {
                VK_RETURN => return self.confirm(hw),
                VK_DELETE => self.editor.delete(),
                VK_Z if GetKeyState(VK_CONTROL as i32) < 0 => self.editor.undo(),
                _ => return false,
            }
        }
        self.refresh(hw);
        false
    }
    unsafe fn character(&mut self, hw: HWND, unit: u16) {
        if !self.editor.typing()
            || self.editor.dragging()
            || self.toolbar.menu.is_some()
            || unit < 32
            || unit == 127
        {
            return;
        }
        if (0xd800..=0xdbff).contains(&unit) {
            self.surrogate = Some(unit);
            return;
        }
        let pair = [self.surrogate.take().unwrap_or(0), unit];
        let first = usize::from(pair[0] == 0);
        if let Ok(s) = String::from_utf16(&pair[first..]) {
            self.editor.insert(&s);
            self.refresh(hw);
        }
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
            WM_RBUTTONDOWN => return self.cancel(hw),
            WM_CLOSE | WM_DISPLAYCHANGE => return true,
            WM_TIMER if key == TOOLTIP => {
                KillTimer(hw, TOOLTIP);
                self.toolbar.tooltip = self.toolbar.hover.is_some()
                    && !self.editor.dragging()
                    && self.toolbar.drag.is_none();
                InvalidateRect(hw, null(), 0);
            }
            WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION => {
                self.composing = self.editor.typing() && msg == WM_IME_STARTCOMPOSITION
            }
            WM_CHAR => self.character(hw, key as u16),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                // lParam 第 30 位表示此前已按下。一次 Enter 只确认一层，其他键保留连发。
                if key == VK_RETURN as usize && l & (1 << 30) != 0 {
                    return false;
                }
                return self.key(hw, key as u16);
            }
            WM_CAPTURECHANGED if self.editor.dragging() || self.toolbar.drag.is_some() => {
                self.cancel(hw);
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

    pub(super) unsafe fn buffer() -> BackBuffer {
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

#[cfg(test)]
mod input_tests {
    use super::*;
    use crate::annotation::Tool;

    /// 空帧会在裁剪前被拒绝，即使模拟确认也不能打开交互桌面的剪贴板。
    unsafe fn exercise(run: impl FnOnce(&mut Overlay, HWND)) {
        let w = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            800,
            600,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!w.is_null());
        let mut o = Overlay::new(
            Area::at(0, 0, 1920, 1080),
            vec![],
            null_mut(),
            Default::default(),
            Default::default(),
        );
        o.selection = Selection::Selected(Area::at(20, 20, 640, 380));
        o.last_range = o.selection.selected();
        o.toolbar.position = Some((32, 520));
        run(&mut o, w);
        if GetCapture() == w {
            ReleaseCapture();
        }
        DestroyWindow(w);
    }

    #[test]
    fn held_enter_commits_text_only_until_a_fresh_press() {
        unsafe {
            exercise(|o, w| {
                o.editor.start_text((70, 70), None, o.selection.display());
                o.character(w, '甲' as u16);
                let enter = VK_RETURN as usize;
                assert!(!o.event(w, WM_KEYDOWN, enter, 1));
                assert!(o.editor.locked() && !o.editor.typing() && o.error.is_none());
                for msg in [WM_KEYDOWN, WM_SYSKEYDOWN] {
                    assert!(!o.event(w, msg, enter, 0x4000_0001));
                    assert!(o.error.is_none());
                }
                // 再次独立按下才尝试复制，空帧使确认在访问剪贴板前失败。
                assert!(!o.event(w, WM_KEYDOWN, enter, 1));
                assert!(o.error.is_some());
            });
        }
    }

    #[test]
    fn smart_double_click_confirms_even_under_new_cancel_button() {
        unsafe {
            exercise(|o, w| {
                let area = o.monitor((0, 0)).0;
                o.selection = Selection::Hover(area);
                o.painted = Some(area);
                o.last_range = None;
                o.toolbar.position = None;
                let layout = o.layout(area);
                let p = (
                    layout.bar.l + scale(layout.dpi, 431),
                    layout.bar.t + scale(layout.dpi, 26),
                );
                assert!(area.has(p.0, p.1));
                assert_eq!(layout.hit(p), Some(Cancel));
                assert!(!o.pointer(w, WM_LBUTTONDOWN, p));
                assert!(!o.pointer(w, WM_LBUTTONUP, p));
                assert_eq!(o.selection.selected(), Some(area));
                assert!(!o.pointer(w, WM_MOUSEMOVE, p));
                assert!(!o.pointer(w, WM_LBUTTONDBLCLK, p));
                assert!(o.error.take().is_some());
                assert!(!o.pointer(w, WM_LBUTTONUP, p));
                assert!(o.error.is_none());
                assert_eq!(o.selection.selected(), Some(area));
                // 复制失败后，独立单击同一位置仍能取消。
                assert!(o.pointer(w, WM_LBUTTONDOWN, p));
            });
        }
    }

    #[test]
    fn menu_gesture_and_layered_cancel() {
        unsafe {
            exercise(|o, w| {
                o.editor.active = Some(Tool::Pen);
                o.toolbar.toggle(Color, &o.editor);
                o.pointer(w, WM_LBUTTONDOWN, (40, 40));
                o.pointer(w, WM_MOUSEMOVE, (80, 70));
                o.pointer(w, WM_LBUTTONUP, (80, 70));
                assert!(!o.editor.locked());
                assert_eq!(o.editor.active, Some(Tool::Pen));
                o.pointer(w, WM_LBUTTONDOWN, (40, 40));
                assert!(o.editor.dragging());
                assert!(!o.key(w, VK_RETURN) && o.error.is_none());
                assert!(!o.cancel(w));
                assert!(!o.editor.can_undo() && !o.editor.dragging());
                assert_eq!(o.editor.active, Some(Tool::Pen));
                o.pointer(w, WM_LBUTTONDOWN, (70, 70));
                o.pointer(w, WM_LBUTTONUP, (90, 80));
                assert!(o.editor.locked());
                assert!(!o.cancel(w));
                o.pointer(w, WM_LBUTTONDOWN, (70, 70));
                o.pointer(w, WM_LBUTTONUP, (70, 70));
                assert_eq!(o.editor.selected, Some(0));
                assert!(!o.key(w, VK_RETURN));
                assert!(o.error.is_some() && o.editor.can_undo());
                assert_eq!(o.editor.selected, Some(0));
                o.key(w, VK_DELETE);
                assert!(!o.editor.locked());
                o.pointer(w, WM_LBUTTONDOWN, (70, 70));
                o.pointer(w, WM_LBUTTONUP, (90, 80));
                assert!(!o.editor.can_undo());
                assert_eq!(o.selection.selected(), Some(Area::at(40, 30, 640, 380)));
            });
        }
    }
    #[test]
    fn text_box_drag_keeps_the_draft_and_ime_until_commit() {
        unsafe {
            exercise(|o, w| {
                let a = o.selection.display();
                o.editor.active = Some(Text);
                o.pointer(w, WM_LBUTTONDOWN, (655, 395));
                assert_eq!(
                    o.editor.current().unwrap().bounds(),
                    Area::at(460, 320, 200, 80)
                );
                assert_eq!(o.editor.current().unwrap().handles().len(), 8);
                o.character(w, '甲' as u16);
                o.pointer(w, WM_LBUTTONDOWN, (460, 360));
                o.pointer(w, WM_MOUSEMOVE, (390, 350));
                assert!(o.editor.dragging() && o.editor.typing() && o.ime_enabled);
                assert!(!o.key(w, VK_RETURN));
                assert_eq!(o.editor.current().unwrap().a, (390, 320));
                assert!(!o.key(w, VK_ESCAPE));
                assert!(o.editor.typing() && !o.editor.dragging());
                assert_eq!(o.editor.current().unwrap().a, (460, 320));
                o.pointer(w, WM_LBUTTONDOWN, (560, 320));
                o.pointer(w, WM_LBUTTONUP, (500, 260));
                o.pointer(w, WM_LBUTTONDOWN, (490, 260));
                o.pointer(w, WM_LBUTTONUP, (410, 200));
                assert_eq!(
                    o.editor.current().unwrap().bounds(),
                    Area::at(380, 200, 200, 140)
                );
                o.pointer(w, WM_LBUTTONDOWN, (490, 310));
                o.character(w, '乙' as u16);
                assert_eq!(o.editor.current().unwrap().content, "甲乙");
                assert!(!o.editor.can_undo());
                o.pointer(w, WM_LBUTTONDOWN, (30, 35));
                assert!(o.editor.locked() && !o.editor.typing());
                assert_eq!(o.selection.selected(), Some(a));
                assert!(!o.pointer(w, WM_LBUTTONDBLCLK, (30, 35)));
                assert!(o.error.is_none() && !o.editor.dragging());
                o.editor.undo();
                assert!(!o.editor.locked() && !o.editor.can_undo());
            });
        }
    }

    #[test]
    fn text_box_selected_drag_and_reedit_restore_the_correct_snapshot() {
        unsafe {
            exercise(|o, w| {
                let area = o.selection.display();
                o.editor.active = Some(Text);
                o.pointer(w, WM_LBUTTONDOWN, (100, 100));
                o.character(w, '甲' as u16);
                o.key(w, VK_RETURN);
                let original = o.editor.current().unwrap().clone();
                o.pointer(w, WM_LBUTTONDOWN, (300, 180));
                o.pointer(w, WM_MOUSEMOVE, (400, 210));
                assert!(!o.editor.typing() && !o.ime_enabled);
                o.pointer(w, WM_LBUTTONUP, (400, 210));
                let resized = o.editor.current().unwrap().clone();
                assert_eq!(resized.bounds(), Area::at(100, 100, 300, 110));
                o.pointer(w, WM_LBUTTONDBLCLK, (110, 112));
                o.character(w, '乙' as u16);
                let draft = o.editor.current().unwrap().clone();
                assert_ne!(draft.content, resized.content);
                o.pointer(w, WM_LBUTTONDOWN, (250, 210));
                o.pointer(w, WM_MOUSEMOVE, (250, 360));
                assert_eq!(o.editor.current().unwrap().b, (400, 360));
                o.event(w, WM_CAPTURECHANGED, 0, 0);
                assert!(o.editor.typing() && !o.editor.dragging());
                assert_eq!(o.editor.current(), Some(&draft));
                assert!(!o.event(w, WM_RBUTTONDOWN, 0, 0));
                assert_eq!(o.editor.current(), Some(&resized));
                o.editor.undo();
                assert_eq!(o.editor.visible().next(), Some(&original));
                assert_eq!(o.selection.selected(), Some(area));
            });
        }
    }

    #[test]
    fn text_box_paints_handles_caret_and_overflow_only_while_active() {
        unsafe {
            exercise(|o, w| {
                let area = o.selection.display();
                o.editor.start_text((90, 90), None, area);
                let target = super::tests::buffer();
                let mut paint = Paint::begin(w, 96);
                let old = paint.dc;
                paint.dc = target.dc;
                for state in 0..3 {
                    paint.fill(area, WHITE);
                    if state == 1 {
                        o.editor.adjust_draft((190, 170), Some(6));
                        o.editor.track((190, 150), area);
                        o.editor.finish(|_| true);
                        o.editor
                            .insert("这是第一行文字\n行尾自动换行\n二三四五六七八\n这里还有更多");
                    } else if state == 2 {
                        o.editor.end_text(true);
                        o.editor.dismiss();
                    }
                    let layout = o.text_layout();
                    let tile = Area::at(60, 60, 260, 150);
                    // 无真实帧，预览底色由 read_region 按屏幕间隙填黑。
                    assert!(o.preview(paint.dc, area, tile));
                    if state == 0 {
                        // 在白底上区分黑色虚线和透明间隔。
                        paint.fill(Area::at(110, 88, 35, 2), WHITE);
                    }
                    o.draw_controls(
                        &paint,
                        &o.layout(area),
                        Area::default(),
                        tile,
                        layout.as_ref(),
                    );
                    let pixel = |x, y| GetPixel(target.dc, x, y);
                    if state == 0 {
                        assert_eq!(pixel(90, 105), color(COLORS[0]));
                        assert_eq!(pixel(123, 90), color(0));
                        for y in [88, 89] {
                            assert!((110..145).any(|x| pixel(x, y) == color(0)));
                            assert!((110..145).any(|x| pixel(x, y) == color(WHITE)));
                        }
                        assert_eq!(pixel(150, 145), color(0));
                        for (x, y) in o.editor.current().unwrap().handles() {
                            assert_eq!(pixel(x, y), color(MINT));
                        }
                    } else if state == 1 {
                        assert!(layout.unwrap().overflow);
                        assert_eq!(pixel(240, 150), color(MINT));
                        assert_eq!(pixel(190, 150), color(MINT));
                    } else {
                        assert!(layout.is_none());
                        assert_eq!(pixel(240, 150), color(0));
                        assert_eq!(pixel(190, 150), color(0));
                    }
                }
                paint.dc = old;
            });
        }
    }

    /// 用合成底图测量调宽、折行和预览绘制，不采集桌面，不访问剪贴板。
    #[test]
    #[ignore = "单独运行 Release 文本框拖动采样"]
    fn text_box_resize_release_sample() {
        unsafe {
            exercise(|o, w| {
                let area = Area::at(0, 0, 1920, 1080);
                o.selection = Selection::Selected(area);
                o.toolbar.position = Some((1000, 800));
                o.editor.start_text((45, 60), None, area);
                o.editor.adjust_draft((245, 100), Some(5));
                o.editor.track((650, 100), area);
                o.editor.finish(|_| true);
                o.editor.insert(&"中文标注测试 ABC 123 ".repeat(48));
                o.editor.adjust_draft((650, 100), Some(5));
                let mut paint = Paint::begin(w, 96);
                let target = super::tests::buffer();
                let old = paint.dc;
                paint.dc = target.dc;
                let mut times = vec![];
                let mut baseline = 0;
                for i in 0..55 {
                    let start = std::time::Instant::now();
                    o.editor.track((650 - (i % 26) * 12, 100), area);
                    let text = o.text_layout().unwrap();
                    let layout = o.layout(area);
                    let dirty = Area::at(20, 35, 660, 1045);
                    for y in (dirty.t..dirty.b).step_by(TILE_H as usize) {
                        let tile = Area::at(dirty.l, y, dirty.w(), TILE_H).intersect(dirty);
                        assert_ne!(SetWindowOrgEx(target.dc, tile.l, tile.t, null_mut()), 0);
                        assert!(o.preview(target.dc, area, tile));
                        o.draw_controls(&paint, &layout, Area::default(), tile, Some(&text));
                    }
                    assert_ne!(GdiFlush(), 0);
                    if i >= 5 {
                        times.push(start.elapsed());
                    }
                    if i == 4 {
                        baseline = GetGuiResources(GetCurrentProcess(), 0);
                    }
                }
                paint.dc = old;
                times.sort_unstable();
                println!(
                    "1920 × 1080 合成画面，文本框调宽 50 帧，P95 = {:?}，GDI 对象 {} → {}",
                    times[47],
                    baseline,
                    GetGuiResources(GetCurrentProcess(), 0)
                );
                assert_eq!(baseline, GetGuiResources(GetCurrentProcess(), 0));
            });
        }
    }

    #[test]
    fn text_menu_ime_and_enter_do_not_confirm_capture() {
        unsafe {
            exercise(|o, w| {
                o.editor.active = Some(Text);
                o.pointer(w, WM_LBUTTONDOWN, (75, 70));
                assert!(o.editor.typing());
                o.event(w, WM_IME_STARTCOMPOSITION, 0, 0);
                o.key(w, VK_RETURN);
                o.key(w, VK_ESCAPE);
                assert!(o.editor.typing());
                for c in "测试🙂".encode_utf16() {
                    o.character(w, c);
                }
                o.event(w, WM_IME_ENDCOMPOSITION, 0, 0);
                o.key(w, VK_BACK);
                o.key(w, VK_DELETE);
                o.toolbar.toggle(Size, &o.editor);
                o.key(w, VK_DOWN);
                o.key(w, VK_RETURN);
                assert!(o.editor.typing() && o.toolbar.menu.is_none());
                o.event(w, WM_KEYDOWN, VK_RETURN as usize, 0x4000_0001);
                assert!(o.editor.typing());
                o.key(w, VK_RETURN);
                assert!(o.editor.locked() && !o.editor.typing() && o.error.is_none());
                let m = o.editor.current().unwrap();
                assert_eq!((m.content.as_str(), m.style.size), ("测试", 18));
                o.pointer(w, WM_LBUTTONDBLCLK, (76, 71));
                assert!(o.editor.typing());
                o.character(w, '新' as u16);
                assert!(!o.cancel(w));
                assert_eq!(o.editor.current().unwrap().content, "测试");
                assert!(!o.cancel(w));
                assert!(o.cancel(w));
            });
        }
    }
    #[test]
    fn abandoned_reselection_cannot_restore_objects_without_a_range() {
        unsafe {
            exercise(|o, w| {
                o.editor.active = Some(Tool::Pen);
                o.pointer(w, WM_LBUTTONDOWN, (80, 80));
                o.pointer(w, WM_LBUTTONUP, (80, 80));
                o.editor.clear();
                o.editor.dismiss();
                assert!(o.editor.can_undo());
                o.pointer(w, WM_LBUTTONDOWN, (750, 80));
                o.pointer(w, WM_LBUTTONUP, (750, 80));
                assert!(o.selection.selected().is_none());
                assert!(!o.editor.can_undo());
            });
        }
    }
}
