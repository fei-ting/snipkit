//! 以遮罩物理坐标筛选候选矩形，区分悬停、单击和拖动。不依赖窗口句柄或绘图接口。
use crate::selection::{Area, Drag, Mode};

/// 同级区域按前后层级排列。采集方负责将子区域裁剪到父级可见范围。
pub(crate) struct Region {
    pub area: Area,
    pub children: Vec<Region>,
}

/// 当前鼠标下从整窗到最小内容块的嵌套链。滚轮位置和手动选择只在悬停期间有效。
#[derive(Default)]
pub(crate) struct Levels {
    point: (i32, i32),
    root: Option<usize>,
    chain: Vec<Area>,
    details: Vec<Area>,
    index: usize,
    manual: bool,
    remainder: i32,
}

impl Levels {
    /// 鼠标位置和根窗口都以冻结快照为准。
    pub(crate) fn target(&self) -> Option<(usize, (i32, i32))> {
        Some((self.root?, self.point))
    }

    /// 空白位置没有自动选区。
    pub(crate) fn current(&self) -> Area {
        self.chain.get(self.index).copied().unwrap_or_default()
    }

    /// 在已显示区域内移动时保留细分结果，离开顶层窗口立即丢弃。
    pub(crate) fn hover(&mut self, roots: &[Region], point: (i32, i32)) {
        let root = roots.iter().position(|r| r.area.has(point.0, point.1));
        if root != self.root {
            self.details.clear();
            self.manual = false;
            self.remainder = 0;
        }
        self.root = root;
        self.point = point;
        self.rebuild(roots);
    }

    /// 新结果只补充可选层级，不覆盖滚轮已选定的范围。
    pub(crate) fn merge(&mut self, roots: &[Region], details: &[Area]) {
        let pinned = self.current();
        self.details.clear();
        // 快照不变，即使提供程序第二次返回的树不完整，也应保留用户滚轮选中的层。
        if self.manual {
            self.details.push(pinned);
        }
        self.details.extend_from_slice(details);
        self.rebuild(roots);
    }

    fn rebuild(&mut self, roots: &[Region]) {
        let previous = self.current();
        self.chain.clear();
        let Some(i) = self.root else { return };
        let root = &roots[i];
        self.chain.push(root.area);
        let covered = |a: Area| roots[..i].iter().any(|r| r.area.intersect(a).valid());
        refine(
            &root.children,
            self.point,
            root.area,
            &covered,
            &mut self.chain,
        );
        for &area in &self.details {
            if !area.has(self.point.0, self.point.1)
                || area.intersect(root.area) != area
                || area.w() < 48
                || area.h() < 32
                || covered(area)
            {
                continue;
            }
            // 不同来源的同一面板可能差几像素。保留原生边界，拒绝交叉但不包含的矩形。
            if self.chain.iter().all(|&a| {
                let overlap = a.intersect(area);
                (overlap == a || overlap == area)
                    && (a.w().abs_diff(area.w()) > 4 || a.h().abs_diff(area.h()) > 4)
            }) {
                self.chain.push(area);
            }
        }
        self.chain
            .sort_unstable_by_key(|a| (std::cmp::Reverse(a.w()), std::cmp::Reverse(a.h())));
        if self.manual {
            if let Some(index) = self.chain.iter().position(|a| *a == previous) {
                self.index = index;
                return;
            }
            self.manual = false;
        }
        if !previous.has(self.point.0, self.point.1) {
            self.remainder = 0;
        }
        self.index = self.chain.len() - 1;
    }

    /// 正向滚动扩大范围，负向缩小，累加高精度滚轮不足一格的增量。
    pub(crate) fn wheel(&mut self, delta: i16) {
        if self.chain.is_empty() {
            return;
        }
        self.remainder += i32::from(delta);
        let steps = self.remainder / 120;
        self.remainder %= 120;
        if steps != 0 {
            self.index = (self.index as i32 - steps).clamp(0, self.chain.len() as i32 - 1) as usize;
            self.manual = true;
        }
    }
}

#[cfg(test)]
fn pick(roots: &[Region], point: (i32, i32)) -> Option<Area> {
    let mut levels = Levels::default();
    levels.hover(roots, point);
    levels.target().map(|_| levels.current())
}

/// 采集时已限制树深。沿路径借用每层的遮挡判断，复用当前候选列表。
fn refine(
    layer: &[Region],
    point: (i32, i32),
    parent: Area,
    covered: &dyn Fn(Area) -> bool,
    chain: &mut Vec<Area>,
) {
    let Some(i) = layer.iter().position(|r| r.area.has(point.0, point.1)) else {
        return;
    };
    let node = &layer[i];
    let a = node.area;
    let obscured =
        |rect: Area| covered(rect) || layer[..i].iter().any(|r| r.area.intersect(rect).valid());
    // 按物理像素跳过小图标、窄分隔线和近似重合的宿主，保留其内部可用的面板。
    let choice = if a.w() >= 48
        && a.h() >= 32
        && (parent.w() - a.w() > 4 || parent.h() - a.h() > 4)
        && !obscured(a)
    {
        chain.push(a);
        a
    } else {
        parent
    };
    refine(&node.children, point, choice, &obscured, chain)
}

/// 只有 Selected 能写入剪贴板。预览与待判定都不参与移动、缩放或工具栏命中。
#[derive(Clone, Copy)]
pub(crate) enum Selection {
    Hover(Area),
    Pressed {
        preview: Area,
        start: (i32, i32),
        tolerance: (i32, i32),
    },
    Dragging(Drag, Area),
    Selected(Area),
}

impl Selection {
    /// 当前绘制的矩形，空矩形表示无可见选区。
    pub(crate) fn display(self) -> Area {
        match self {
            Self::Hover(a) | Self::Dragging(_, a) | Self::Selected(a) => a,
            Self::Pressed { preview, .. } => preview,
        }
    }

    /// 已经松开左键并锁定的选区。
    pub(crate) fn selected(self) -> Option<Area> {
        match self {
            Self::Selected(a) => Some(a),
            _ => None,
        }
    }

    /// 鼠标捕获有效期间才接受拖动与松开事件。
    pub(crate) fn active(self) -> bool {
        matches!(self, Self::Pressed { .. } | Self::Dragging(..))
    }

    /// tolerance 为按下点所在屏幕的横纵容差（像素），None 表示直接手动框选。
    pub(crate) fn press(&mut self, start: (i32, i32), mode: Mode, tolerance: Option<(i32, i32)>) {
        if let (Self::Hover(preview), Some(tolerance)) = (*self, tolerance) {
            if preview.has(start.0, start.1) {
                *self = Self::Pressed {
                    preview,
                    start,
                    tolerance,
                };
                return;
            }
        }
        let original = self.selected().unwrap_or_default();
        let drag = Drag {
            original,
            start: (start.0, start.1, mode),
        };
        *self = Self::Dragging(
            drag,
            if mode == Mode::New {
                Area::default()
            } else {
                original
            },
        );
    }

    /// 仅在本次松开通过单击锁定预览时返回 true。抖动按原始鼠标位置判断，
    /// 只有真正拖动后才把屏幕末列和末行扩展至排除边界。
    pub(crate) fn track(&mut self, (x, y): (i32, i32), limits: Area, release: bool) -> bool {
        let drag = match *self {
            Self::Pressed {
                preview,
                start,
                tolerance,
            } => {
                if (x - start.0).abs() <= tolerance.0 && (y - start.1).abs() <= tolerance.1 {
                    if release {
                        *self = Self::Selected(preview);
                    }
                    return release;
                }
                Drag {
                    original: Area::default(),
                    start: (start.0, start.1, Mode::New),
                }
            }
            Self::Dragging(d, _) => d,
            _ => return false,
        };
        let x = if x == limits.r - 1 { limits.r } else { x };
        let y = if y == limits.b - 1 { limits.b } else { y };
        let area = drag.update(x, y, limits);
        *self = if !release {
            Self::Dragging(drag, area)
        } else if area.valid() {
            Self::Selected(area)
        } else {
            Self::Hover(Area::default())
        };
        false
    }

    /// 意外失去捕获时丢弃未完成的手势，不把它解释成一次单击。
    pub(crate) fn cancel_gesture(&mut self) {
        *self = match *self {
            Self::Dragging(d, _) if d.original.valid() => Self::Selected(d.original),
            Self::Dragging(..) | Self::Pressed { .. } => Self::Hover(Area::default()),
            state => state,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area {
        l: 0,
        t: 0,
        r: 1920,
        b: 1080,
    };
    const PANEL: Area = Area {
        l: 100,
        t: 90,
        r: 800,
        b: 650,
    };

    fn region(area: Area, children: Vec<Region>) -> Region {
        Region { area, children }
    }

    #[test]
    fn content_chain_deduplicates_hosts_and_switches_both_ways() {
        let roots = [region(SCREEN, vec![region(PANEL, vec![])])];
        let picture = Area::at(160, 160, 200, 120);
        let mut levels = Levels::default();
        levels.hover(&roots, (200, 200));
        levels.merge(&roots, &[PANEL, Area::at(101, 91, 698, 558), picture]);
        assert_eq!(levels.current(), picture);
        levels.wheel(60);
        assert_eq!(levels.current(), picture);
        levels.wheel(60);
        assert_eq!(levels.current(), PANEL);
        levels.wheel(120);
        assert_eq!(levels.current(), SCREEN);
        levels.wheel(-240);
        assert_eq!(levels.current(), picture);
    }

    #[test]
    fn manual_content_level_survives_partial_refresh_until_pointer_leaves() {
        let roots = [region(SCREEN, vec![])];
        let mut levels = Levels::default();
        levels.hover(&roots, (200, 200));
        let image = Area::at(160, 160, 200, 120);
        levels.merge(&roots, &[PANEL, image]);
        levels.wheel(120);
        assert_eq!(levels.current(), PANEL);
        levels.merge(&roots, &[image]);
        assert_eq!(levels.current(), PANEL);
        levels.hover(&roots, (900, 700));
        assert_eq!(levels.current(), SCREEN);
    }

    #[test]
    fn late_results_do_not_override_wheel_or_cross_windows() {
        let roots = [
            region(PANEL, vec![region(Area::at(120, 120, 500, 400), vec![])]),
            region(SCREEN, vec![]),
        ];
        let mut levels = Levels::default();
        levels.hover(&roots, (200, 200));
        levels.wheel(120);
        let picture = Area::at(160, 160, 200, 120);
        levels.merge(&roots, &[picture]);
        assert_eq!(levels.current(), PANEL);
        levels.hover(&roots, (201, 200));
        assert_eq!(levels.current(), PANEL);
        levels.wheel(-120);
        assert_eq!(levels.current(), Area::at(120, 120, 500, 400));
        levels.hover(&roots, (1000, 400));
        levels.merge(&roots, &[picture, Area::at(200, 120, 1000, 500)]);
        assert_eq!(levels.current(), SCREEN);
    }

    #[test]
    fn front_window_wins_and_obscured_panel_falls_back_to_root() {
        let popup = Area::at(730, 200, 300, 300);
        let roots = [
            region(popup, vec![]),
            region(SCREEN, vec![region(PANEL, vec![])]),
        ];
        assert_eq!(pick(&roots, (730, 200)), Some(popup));
        assert_eq!(pick(&roots, (729, 200)), Some(SCREEN));
        assert_eq!(pick(&roots, (1920, 200)), None);
    }

    #[test]
    fn nested_panels_survive_duplicate_hosts_and_skip_tiny_controls() {
        let icon = region(Area::at(120, 100, 16, 16), vec![]);
        let host = region(SCREEN, vec![region(PANEL, vec![icon])]);
        let roots = [region(SCREEN, vec![host])];
        assert_eq!(pick(&roots, (120, 100)), Some(PANEL));
        assert_eq!(pick(&roots, (799, 649)), Some(PANEL));
        assert_eq!(pick(&roots, (800, 649)), Some(SCREEN));
    }

    #[test]
    fn sibling_overlap_does_not_hide_an_unobstructed_descendant() {
        let floating = region(Area::at(700, 100, 200, 100), vec![]);
        let content = Area::at(120, 160, 300, 200);
        let panel = region(PANEL, vec![region(content, vec![])]);
        let roots = [region(SCREEN, vec![floating, panel])];
        assert_eq!(pick(&roots, (760, 120)), Some(Area::at(700, 100, 200, 100)));
        assert_eq!(pick(&roots, (690, 120)), Some(SCREEN));
        assert_eq!(pick(&roots, (121, 161)), Some(content));
    }

    #[test]
    fn empty_click_and_lost_capture_never_commit_a_preview() {
        let mut s = Selection::Hover(Area::default());
        s.press((900, 900), Mode::New, None);
        s.track((900, 900), SCREEN, true);
        assert_eq!(s.selected(), None);
        let mut s = Selection::Hover(PANEL);
        s.press((400, 250), Mode::New, Some((4, 4)));
        s.cancel_gesture();
        s.track((400, 250), SCREEN, true);
        assert_eq!(s.selected(), None);
        assert!(!s.active());
    }

    #[test]
    fn hover_is_not_copyable_and_small_jitter_locks_preview_on_release() {
        let mut s = Selection::Hover(PANEL);
        assert_eq!(s.selected(), None);
        s.press((101, 100), Mode::New, Some((4, 4)));
        assert!(!s.track((98, 103), SCREEN, false));
        assert_eq!(s.display(), PANEL);
        assert_eq!(s.selected(), None);
        assert!(s.track((98, 103), SCREEN, true));
        assert_eq!(s.selected(), Some(PANEL));
    }

    #[test]
    fn crossing_threshold_is_irreversible_and_keeps_original_anchor() {
        let mut s = Selection::Hover(PANEL);
        s.press((300, 200), Mode::New, Some((4, 4)));
        s.track((308, 202), SCREEN, false);
        assert_eq!(s.display(), Area::at(300, 200, 8, 2));
        assert!(!s.track((302, 201), SCREEN, true));
        assert_eq!(s.selected(), Some(Area::at(300, 200, 2, 1)));
    }

    #[test]
    fn release_alone_can_start_reverse_drag_and_bypass_allows_one_pixel() {
        let mut s = Selection::Hover(PANEL);
        s.press((300, 200), Mode::New, Some((4, 4)));
        assert!(!s.track((250, 140), SCREEN, true));
        assert_eq!(s.selected(), Some(Area::at(250, 140, 50, 60)));
        let mut s = Selection::Hover(PANEL);
        s.press((300, 200), Mode::New, None);
        s.track((301, 201), SCREEN, true);
        assert_eq!(s.selected(), Some(Area::at(300, 200, 1, 1)));
    }

    #[test]
    fn adjustment_does_not_snap_and_capture_loss_restores_selection() {
        let mut s = Selection::Selected(PANEL);
        s.press((200, 200), Mode::Move, None);
        s.track((240, 190), SCREEN, false);
        assert_eq!(s.display(), PANEL.shift(40, -10));
        s.cancel_gesture();
        assert_eq!(s.selected(), Some(PANEL));
        s.press((800, 200), Mode::Edge(1, 0), None);
        s.track((830, 200), SCREEN, true);
        assert_eq!(s.selected(), Some(Area { r: 830, ..PANEL }));
    }
}
