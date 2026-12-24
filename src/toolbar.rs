//! 浮动工具栏、属性面板及其下拉选项。绘制和命中共享按显示器 DPI 换算后的矩形。
use crate::{
    annotation::{Editor, Pt, Style, Tool, Tool::*, COLORS, TOOLS},
    selection::Area,
    ui::*,
    *,
};

mod raster;
mod vector;

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Bar {
        active: Option<Tool>,
        undo: bool,
        clear: bool,
    },
    Panel(Tool, Style, Option<Action>),
    Menu(Tool, Style, Action, usize),
    Notice(&'static str),
}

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
    cache: std::cell::RefCell<raster::Cache>,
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
/// 控件的局部 DIP 矩形同时供矢量绘制与命中换算使用。
fn bar_buttons(mut add: impl FnMut(Action, Area)) {
    add(Grip, Area::at(2, 8, 30, 36));
    for (i, tool) in TOOLS.iter().enumerate() {
        add(Pick(*tool), Area::at(38 + 42 * i as i32, 8, 36, 36));
    }
    for (action, x, w) in [
        (Undo, 303, 36),
        (Clear, 345, 36),
        (Cancel, 396, 70),
        (Copy, 470, 66),
    ] {
        add(action, Area::at(x, 8, w, 36));
    }
}
fn field(tool: Tool, action: Action) -> Option<Area> {
    let (x, w) = match (tool, action) {
        (Mosaic, Size) => (6, 108),
        (Mosaic, _) => return None,
        (_, Color) => (6, 49),
        (Text, Size) => (118, 64),
        (Text, Bold) => (188, 32),
        (_, Size) => (61, 107),
        _ => return None,
    };
    Some(Area::at(x, 6, w, 32))
}
fn option_area(colors: bool, index: usize) -> Area {
    let n = index as i32;
    if colors {
        Area::at(8 + 34 * (n % 4), 8 + 34 * (n / 4), 34, 34)
    } else {
        Area::at(5, 5 + 32 * n, 116, 32)
    }
}

impl Layout {
    /// 按手柄所在屏幕或选区右下角所在屏幕布局，主栏与面板均限制在该屏内。
    pub(crate) fn new(screen: Area, dpi: i32, r: Area, t: &Toolbar, e: &Editor) -> Self {
        // 预留 52 DIP 主栏以及两侧各 234 DIP 的最长字号菜单和间距，保证手动拖到中央后也可展开。
        let dpi = dpi
            .min((screen.w() * 96 / 544).max(1))
            .min((screen.h() * 96 / 536).max(1));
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
        let local = |x: i32, y: i32, b: Area| Area {
            l: x + s(b.l),
            t: y + s(b.t),
            r: x + s(b.r),
            b: y + s(b.b),
        };
        bar_buttons(|k, b| buttons.push((k, local(bar.l, bar.t, b))));
        let mut panel = None;
        let mut popup = None;
        if let Some((tool, _)) = e.panel().filter(|_| !e.dragging()) {
            let tw = s(match tool {
                Text => 226,
                Mosaic => 120,
                _ => 174,
            });
            let h = s(44);
            let anchor = buttons[tool as usize + 1].1;
            let x = fit(anchor.l + anchor.w() / 2 - tw / 2, tw, screen.l, screen.r);
            let below = bar.b + s(8);
            let above = bar.t - s(8) - h;
            let down = above < screen.t || below + h <= screen.b && bar.t + bar.b >= r.t + r.b;
            let y = if down { below } else { above };
            panel = Some(Area::at(x, y, tw, h));
            for k in [Color, Size, Bold] {
                if let Some(a) = field(tool, k) {
                    buttons.push((k, local(x, y, a)));
                }
            }
            if let Some((action, _)) = t.menu {
                let colors = action == Color;
                let (w, h) = if colors {
                    (s(152), s(84))
                } else {
                    (s(126), s(10 + tool.sizes().len() as i32 * 32))
                };
                let left = field(tool, action).map_or(0, |a| a.l);
                let mut x = fit(x + s(left), w, screen.l, screen.r);
                let below = y + s(44) + s(8);
                let above = y - s(8) - h;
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
                    let a = local(x, y, option_area(colors, i));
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
    /// dc 借用自当前遮罩绘制块，缓存键按控件拆分，面板变化不触发主栏重画。
    pub(crate) unsafe fn draw(
        &self,
        dc: HDC,
        t: &Toolbar,
        e: &Editor,
        error: Option<&'static str>,
        tile: Area,
    ) {
        let mut cache = t.cache.borrow_mut();
        let mut draw = |area: Area, content: Content, hover: Option<Action>| {
            let key = raster::Key {
                dpi: self.dpi,
                size: (area.w(), area.h()),
                content,
                hover,
            };
            cache.draw(dc, tile.intersect(self.screen), area, key);
        };
        let active = if e.typing() { Some(Text) } else { e.active };
        let bar = Content::Bar {
            active,
            undo: Undo.enabled(e),
            clear: Clear.enabled(e),
        };
        draw(
            self.bar,
            bar,
            t.hover
                .filter(|a| matches!(a, Grip | Pick(_) | Undo | Clear | Cancel | Copy)),
        );
        if let (Some(panel), Some((tool, style))) = (self.panel, e.panel()) {
            draw(
                panel,
                Content::Panel(tool, style, t.menu.map(|m| m.0)),
                t.hover.filter(|a| matches!(a, Color | Size | Bold)),
            );
            if let (Some(popup), Some((menu, index))) = (self.popup, t.menu) {
                draw(popup, Content::Menu(tool, style, menu, index), None);
            }
        }
        let hint = t
            .hover
            .filter(|_| t.tooltip && t.menu.is_none())
            .and_then(|a| self.buttons.iter().find(|b| b.0 == a))
            .map(|&(a, r)| (a.tip(), r.l + r.w() / 2));
        if let Some((msg, x)) = error
            .map(|s| (s, self.bar.r - scale(self.dpi, 158)))
            .or(hint)
            .filter(|v| !v.0.is_empty())
        {
            let w = scale(
                self.dpi,
                msg.chars()
                    .map(|c| if c.is_ascii() { 8 } else { 14 })
                    .sum::<i32>()
                    + 24,
            );
            draw(self.notice(x, w), Content::Notice(msg), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layouts_stay_visible_and_buttons_share_hit_regions() {
        for (screen, dpi) in [
            (Area::at(0, 500, 1920, 1080), 96),
            (Area::at(2200, 0, 2560, 1440), 144),
            (Area::at(20, 70, 1366, 768), 120),
            (Area::at(0, 0, 1280, 720), 192),
            (Area::at(0, 0, 1920, 1080), 192),
        ] {
            for position in [
                None,
                Some((screen.r - 1, screen.t)),
                Some((screen.l, screen.b - 1)),
                Some((screen.l + 700, screen.t + 500)),
                Some((screen.l + screen.w() / 2, screen.t + screen.h() / 2)),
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
    #[test]
    fn property_panel_and_menus_use_design_dimensions() {
        let r = Area::at(0, 0, 1920, 1080);
        for (tool, width) in [(Pen, 174), (Text, 226), (Mosaic, 120)] {
            let mut t = Toolbar::default();
            let mut e = Editor::default();
            e.active = Some(tool);
            t.toggle(Size, &e);
            let layout = Layout::new(r, 96, r, &t, &e);
            let panel = layout.panel.unwrap();
            assert_eq!((panel.w(), panel.h()), (width, 44));
            let menu = layout.popup.unwrap();
            assert_eq!(menu.h(), 10 + tool.sizes().len() as i32 * 32);
            if tool != Mosaic {
                t.toggle(Color, &e);
                let menu = Layout::new(r, 96, r, &t, &e).popup.unwrap();
                assert_eq!((menu.w(), menu.h()), (152, 84));
            }
        }
    }
}
