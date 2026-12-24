//! 浮动工具栏、属性面板及其下拉选项。绘制和命中共享按显示器 DPI 换算后的矩形。
use crate::{
    annotation::{Editor, Pt, Style, Tool, Tool::*, COLORS, TOOLS},
    selection::Area,
    ui::*,
    *,
};

const GREEN: u32 = 0x04ad65;
const ACTIVE: u32 = 0xe6f8ef;
const HOVER: u32 = 0xf0f4f5;
const EDGE: u32 = 0xd7dfe1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    Grip,
    Pick(Tool),
    Undo,
    Clear,
    Cancel,
    Copy,
    Color,
    Size,
    Bold,
    Choice(usize),
    Background,
}
use Action::*;
impl Action {
    fn tip(self) -> &'static str {
        match self {
            Grip => "拖动工具栏",
            Pick(t) => ["矩形", "椭圆", "箭头", "画笔", "文字", "马赛克"][t as usize],
            Undo => "撤销（Ctrl + Z）",
            Clear => "清空全部标注",
            Cancel => "取消截图",
            Copy => "复制截图",
            Color => "颜色",
            Size => "调整大小",
            Bold => "加粗",
            _ => "",
        }
    }
    pub(crate) fn enabled(self, e: &Editor) -> bool {
        match self {
            Undo => e.can_undo() && !e.typing(),
            Clear => e.locked(),
            Background => false,
            _ => true,
        }
    }
}

#[derive(Default)]
pub(crate) struct Toolbar {
    /// 用户指定的手柄中心，始终使用虚拟桌面相对坐标。
    pub position: Option<Pt>,
    pub drag: Option<Pt>,
    pub hover: Option<Action>,
    pub tooltip: bool,
    pub menu: Option<(Action, usize)>,
}
impl Toolbar {
    pub(crate) fn toggle(&mut self, action: Action, e: &Editor) {
        let Some((tool, style)) = e.panel() else {
            return;
        };
        let index = if action == Color {
            COLORS.iter().position(|c| *c == style.color)
        } else {
            tool.sizes().iter().position(|&s| s == style.size)
        };
        self.menu = Some((action, index.unwrap_or_default()));
    }
}

/// 屏幕边界与选区均为客户区物理坐标。
pub(crate) struct Layout {
    pub bar: Area,
    pub screen: Area,
    pub dpi: i32,
    panel: Option<Area>,
    popup: Option<Area>,
    buttons: Vec<(Action, Area)>,
}
fn fit(start: i32, length: i32, lo: i32, hi: i32) -> i32 {
    start.clamp(lo, (hi - length).max(lo))
}
impl Layout {
    /// 按手柄所在屏幕或选区右下角所在屏幕布局，主栏与面板均限制在该屏内。
    pub(crate) fn new(screen: Area, dpi: i32, r: Area, t: &Toolbar, e: &Editor) -> Self {
        let dpi = dpi
            .min((screen.w() * 96 / 544).max(1))
            .min((screen.h() * 96 / 478).max(1));
        let s = |n| scale(dpi, n);
        let (w, h, pad) = (s(544), s(52), s(10));
        let (x, y) = t.position.map_or_else(
            || {
                let y = if r.b + pad + h <= screen.b {
                    r.b + pad
                } else if r.t - pad - h >= screen.t {
                    r.t - pad - h
                } else {
                    screen.b - h - pad
                };
                (r.r - w, y)
            },
            |(x, y)| (x - s(16), y - s(26)),
        );
        let bar = Area::at(
            fit(x, w, screen.l, screen.r),
            fit(y, h, screen.t, screen.b),
            w,
            h,
        );
        let mut buttons = Vec::new();
        let mut add = |action, x, w| {
            buttons.push((action, Area::at(bar.l + s(x), bar.t + s(8), s(w), s(36))))
        };
        add(Grip, 2, 29);
        for (i, tool) in TOOLS.iter().enumerate() {
            add(Pick(*tool), 38 + 42 * i as i32, 36);
        }
        add(Undo, 302, 36);
        add(Clear, 344, 36);
        add(Cancel, 396, 70);
        add(Copy, 470, 66);
        let mut panel = None;
        let mut popup = None;
        if let Some((tool, _)) = e.panel().filter(|_| !e.dragging()) {
            let tw = s(match tool {
                Text => 194,
                Mosaic => 104,
                _ => 148,
            });
            let h = s(38);
            let anchor = buttons[tool as usize + 1].1;
            let x = fit(anchor.l + anchor.w() / 2 - tw / 2, tw, screen.l, screen.r);
            let below = bar.b + s(6);
            let above = bar.t - s(6) - h;
            let down = above < screen.t || below + h <= screen.b && bar.t + bar.b >= r.t + r.b;
            let y = if down { below } else { above };
            panel = Some(Area::at(x, y, tw, h));
            let field = |left, width| Area::at(x + s(left), y + s(5), s(width), s(28));
            if tool != Mosaic {
                buttons.push((Color, field(5, 42)));
            }
            let size = match tool {
                Text => field(97, 54),
                Mosaic => field(5, 94),
                _ => field(52, 91),
            };
            buttons.push((Size, size));
            if tool == Text {
                buttons.push((Bold, field(156, 32)));
            }
            if let Some((action, _)) = t.menu {
                let colors = action == Color;
                let (w, h) = if colors {
                    (s(132), s(72))
                } else {
                    (s(108), s(10 + tool.sizes().len() as i32 * 28))
                };
                let mut x = fit(if colors { x } else { size.l }, w, screen.l, screen.r);
                let below = y + s(44);
                let above = y - s(6) - h;
                let y = if down && below + h <= screen.b {
                    below
                } else if !down && above >= screen.t {
                    above
                } else if down && bar.t - h - s(6) >= screen.t {
                    bar.t - h - s(6)
                } else if !down && bar.b + s(6) + h <= screen.b {
                    bar.b + s(6)
                } else {
                    // 高缩放下两侧均不足时移到属性面板旁边，避免遮住当前字段。
                    let field = panel.unwrap_or(bar);
                    x = if field.r + s(6) + w <= screen.r {
                        field.r + s(6)
                    } else {
                        field.l - s(6) - w
                    };
                    if bar.t - screen.t >= screen.b - bar.b {
                        bar.t - h - s(6)
                    } else {
                        bar.b + s(6)
                    }
                };
                let y = fit(y, h, screen.t, screen.b);
                popup = Some(Area::at(x, y, w, h));
                for i in 0..if colors { 8 } else { tool.sizes().len() } {
                    let n = i as i32;
                    let a = if colors {
                        Area::at(
                            x + s(6 + 30 * (n % 4)),
                            y + s(6 + 30 * (n / 4)),
                            s(30),
                            s(30),
                        )
                    } else {
                        Area::at(x + s(5), y + s(5 + 28 * n), s(98), s(28))
                    };
                    buttons.push((Choice(i), a));
                }
            }
        }
        Self {
            bar,
            screen,
            dpi,
            panel,
            popup,
            buttons,
        }
    }
    /// 按最上层控件优先命中，面板空隙也会拦截画布操作。
    pub(crate) fn hit(&self, (x, y): Pt) -> Option<Action> {
        let in_menu = self.popup.is_some_and(|p| p.has(x, y));
        self.buttons
            .iter()
            .rev()
            .find(|(a, r)| r.has(x, y) && (!in_menu || matches!(a, Choice(_))))
            .map(|p| p.0)
            .or_else(|| {
                (in_menu || self.bar.has(x, y) || self.panel.is_some_and(|p| p.has(x, y)))
                    .then_some(Background)
            })
    }
    fn notice(&self, x: i32, w: i32) -> Area {
        let s = |n| scale(self.dpi, n);
        let top = self.panel.map_or(self.bar.t, |a| a.t.min(self.bar.t));
        let bottom = self.panel.map_or(self.bar.b, |a| a.b.max(self.bar.b));
        let y = if top - s(38) >= self.screen.t {
            top - s(38)
        } else {
            bottom + s(6)
        };
        Area::at(fit(x - w / 2, w, self.screen.l, self.screen.r), y, w, s(32))
    }
    /// p 只借用本次绘制的 DC。图标以 36 DIP 按钮中心为原点。
    pub(crate) unsafe fn draw(
        &self,
        p: &Paint,
        t: &Toolbar,
        e: &Editor,
        error: Option<&str>,
        tile: Area,
    ) {
        let s = |v| p.s(v);
        for a in [Some(self.bar), self.panel, self.popup]
            .into_iter()
            .flatten()
        {
            if a.intersect(tile).valid() {
                p.panel(a, 9, WHITE, EDGE);
            }
        }
        if self.bar.intersect(tile).valid() {
            for x in [32, 293, 391] {
                p.fill(
                    Area::at(self.bar.l + s(x), self.bar.t + s(14), 1, s(24)),
                    EDGE,
                );
            }
        }
        if let Some(panel) = self.panel.filter(|a| a.intersect(tile).valid()) {
            if e.panel().is_some_and(|v| v.0 == Text) {
                p.label(
                    Area::at(panel.l + s(48), panel.t, s(48), panel.h()),
                    "宋体",
                    13,
                    INK,
                    false,
                    true,
                );
            }
        }
        for &(action, r) in &self.buttons {
            if !r.intersect(tile).valid() {
                continue;
            }
            let (x, y) = (r.l + r.w() / 2, r.t + r.h() / 2);
            let over = t.hover == Some(action);
            let enabled = action.enabled(e);
            let on = match action {
                Pick(tool) => e.active == Some(tool) || e.typing() && tool == Text,
                Bold => e.panel().is_some_and(|v| v.1.bold),
                Choice(i) => t.menu.is_some_and(|v| v.1 == i),
                _ => t.menu.is_some_and(|v| v.0 == action),
            };
            let c = if !enabled {
                0xbcc7c9
            } else if on {
                GREEN
            } else {
                INK
            };
            let bg = if action == Copy {
                if over {
                    0x008f52
                } else {
                    GREEN
                }
            } else if on {
                ACTIVE
            } else if enabled && over {
                0xdfeaec
            } else if matches!(action, Color | Size) {
                HOVER
            } else {
                WHITE
            };
            if bg != WHITE {
                p.panel(r, 6, bg, bg);
            }
            let line = |points: &[Pt]| {
                p.line(
                    &points
                        .iter()
                        .map(|&(a, b)| (x + s(a), y + s(b)))
                        .collect::<Vec<_>>(),
                    c,
                    2,
                )
            };
            match action {
                Grip => {
                    for dx in [-3, 3] {
                        for dy in [-6, 0, 6] {
                            p.fill(
                                Area::at(x + s(dx) - s(1), y + s(dy) - s(1), s(3), s(3)),
                                0x93a3a6,
                            );
                        }
                    }
                }
                Pick(Tool::Rectangle) => line(&[(-10, -8), (10, -8), (10, 8), (-10, 8), (-10, -8)]),
                Pick(Oval) => ring(p, (x, y), s(11), s(9), c, bg),
                Pick(Arrow) => {
                    line(&[(-9, 9), (8, -8), (-4, -8)]);
                    line(&[(8, -8), (8, 4)]);
                }
                Pick(Pen) => {
                    line(&[(-9, 9), (-8, 4), (6, -10), (10, -6), (-4, 8), (-9, 9)]);
                    line(&[(2, -6), (6, -2)]);
                }
                Pick(Text) => {
                    line(&[(-9, -6), (-9, -9), (9, -9), (9, -6)]);
                    line(&[(0, -9), (0, 9)]);
                    line(&[(-4, 9), (4, 9)]);
                }
                Pick(Mosaic) => {
                    for i in 0..9 {
                        p.fill(
                            Area::at(x + s(i % 3 * 7 - 10), y + s(i / 3 * 7 - 10), s(6), s(6)),
                            if i % 2 == 0 { c } else { 0xa3b1b4 },
                        );
                    }
                }
                Undo => {
                    line(&[(-4, -10), (-10, -4), (-4, 2)]);
                    line(&[
                        (-10, -4),
                        (4, -4),
                        (8, -2),
                        (10, 2),
                        (9, 6),
                        (5, 9),
                        (-5, 9),
                    ]);
                }
                Clear => {
                    line(&[(-10, -6), (10, -6)]);
                    line(&[(-8, -6), (-7, 10), (7, 10), (8, -6)]);
                    line(&[(-4, -6), (-4, -9), (4, -9), (4, -6)]);
                    for i in [-3, 3] {
                        line(&[(i, -2), (i, 6)]);
                    }
                }
                Cancel | Copy => {
                    let c = if action == Cancel {
                        line(&[(-25, -6), (-13, 6)]);
                        line(&[(-25, 6), (-13, -6)]);
                        INK
                    } else {
                        p.line(
                            &[(x - s(25), y), (x - s(21), y + s(5)), (x - s(12), y - s(5))],
                            WHITE,
                            2,
                        );
                        WHITE
                    };
                    p.label(
                        Area::at(x - s(9), r.t, s(36), r.h()),
                        if action == Cancel { "取消" } else { "复制" },
                        15,
                        c,
                        action == Copy,
                        true,
                    );
                }
                Bold => p.label(r, "B", 15, c, true, true),
                Color | Size | Choice(_) => {
                    if let Some((tool, style)) = e.panel() {
                        field(p, r, action, t, tool, style, on);
                    }
                }
                Background => {}
            }
        }
        let hint = t
            .hover
            .filter(|_| t.tooltip && t.menu.is_none())
            .and_then(|a| self.buttons.iter().find(|b| b.0 == a))
            .map(|&(a, r)| (a.tip(), r.l + r.w() / 2));
        if let Some((msg, x)) = error
            .map(|s| (s, self.bar.r - p.s(158)))
            .or(hint)
            .filter(|v| !v.0.is_empty())
        {
            let a = self.notice(x, s(msg.chars().count() as i32 * 14 + 26));
            if a.intersect(tile).valid() {
                p.panel(a, 6, DARK, DARK);
                p.label(a, msg, 13, WHITE, false, true);
            }
        }
    }
}

unsafe fn field(
    p: &Paint,
    r: Area,
    action: Action,
    t: &Toolbar,
    tool: Tool,
    style: Style,
    on: bool,
) {
    let s = |n| p.s(n);
    let y = r.t + r.h() / 2;
    let selected;
    let choice = if let Choice(i) = action {
        Some(i)
    } else {
        None
    };
    let colors = action == Color || choice.is_some() && t.menu.is_some_and(|v| v.0 == Color);
    let mut tick = r.r - s(14);
    let mut ink = GREEN;
    if colors {
        let color = choice.map_or(style.color, |i| COLORS[i]);
        tick = r.l + s(15);
        selected = color == style.color;
        if color != WHITE {
            ink = WHITE;
        }
        ring(
            p,
            (tick, y),
            s(9),
            s(9),
            if color == WHITE { EDGE } else { color },
            color,
        );
    } else {
        let size = choice.map_or(style.size, |i| tool.sizes()[i]);
        selected = size == style.size;
        let value = if tool == Text {
            size.to_string()
        } else {
            format!("{size} px")
        };
        let x = r.l + s(16);
        if tool == Mosaic {
            let rad = s(size / 6 + 1);
            ring(p, (x, y), rad, rad, INK, INK);
        } else if tool != Text {
            p.line(&[(x - s(9), y), (x + s(9), y)], INK, (size / 2).max(1));
        }
        p.label(
            Area::at(
                r.l + s(if tool == Text { 2 } else { 30 }),
                r.t,
                r.w() - s(if tool == Text { 20 } else { 49 }),
                r.h(),
            ),
            &value,
            13,
            INK,
            false,
            true,
        );
    }
    if choice.is_none() {
        let x = r.r - s(11);
        let h = s(2) * if on { -1 } else { 1 };
        p.line(
            &[(x - s(4), y - h), (x, y + h), (x + s(4), y - h)],
            MUTED,
            1,
        );
    } else if selected {
        p.line(
            &[
                (tick - s(4), y),
                (tick - s(1), y + s(3)),
                (tick + s(5), y - s(3)),
            ],
            ink,
            2,
        );
    }
}
/// 绘制椭圆或圆形色块，退出前恢复借用的画笔和画刷。
unsafe fn ring(p: &Paint, (x, y): Pt, w: i32, h: i32, c: u32, bg: u32) {
    let pen = CreatePen(PS_SOLID, p.s(2), color(c));
    if pen.is_null() {
        return;
    }
    let old = SelectObject(p.dc, pen);
    let brush = SelectObject(p.dc, GetStockObject(DC_BRUSH));
    SetDCBrushColor(p.dc, color(bg));
    Ellipse(p.dc, x - w, y - h, x + w + 1, y + h + 1);
    SelectObject(p.dc, brush);
    SelectObject(p.dc, old);
    DeleteObject(pen);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layouts_stay_visible_and_buttons_share_hit_regions() {
        for (screen, dpi) in [
            (Area::at(0, 500, 1920, 1080), 96),
            (Area::at(2200, 0, 2560, 1440), 144),
            (Area::at(0, 0, 1920, 1080), 192),
        ] {
            for position in [
                None,
                Some((screen.r - 1, screen.t)),
                Some((screen.l, screen.b - 1)),
                Some((screen.l + 700, screen.t + 500)),
            ] {
                let mut bar = Toolbar {
                    position,
                    ..Default::default()
                };
                let mut e = Editor::default();
                for tool in TOOLS {
                    e.active = Some(tool);
                    bar.menu = None;
                    let base = Layout::new(screen, dpi, screen, &bar, &e);
                    for menu in [Color, Size] {
                        if menu == Color && tool == Mosaic {
                            continue;
                        }
                        bar.toggle(menu, &e);
                        let l = Layout::new(screen, dpi, screen, &bar, &e);
                        assert_eq!(l.bar, base.bar);
                        let panel = l.panel.unwrap();
                        let list = l.popup.unwrap();
                        assert!(
                            !l.bar.intersect(panel).valid()
                                && !l.bar.intersect(list).valid()
                                && !list.intersect(panel).valid()
                        );
                        for rect in [l.bar, panel, list] {
                            assert_eq!(rect.intersect(screen), rect);
                        }
                        for &(action, r) in &l.buttons {
                            assert_eq!(l.hit((r.l + r.w() / 2, r.t + r.h() / 2)), Some(action));
                        }
                    }
                }
            }
        }
    }
}
