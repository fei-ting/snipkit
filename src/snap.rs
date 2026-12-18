//! 以遮罩物理坐标筛选候选矩形，区分悬停、单击和拖动。不依赖窗口句柄或绘图接口。
use crate::selection::{Area, Drag, Mode};

/// 同级区域按前后层级排列。采集方负责将子区域裁剪到父级可见范围。
pub(crate) struct Region {
    pub area: Area,
    pub children: Vec<Region>,
}

/// 仅沿鼠标点最前方的一条路径细化，遮挡或过小的子控件回退到可用父级。
pub(crate) fn pick(roots: &[Region], (x, y): (i32, i32)) -> Option<Area> {
    let index = roots.iter().position(|r| r.area.has(x, y))?;
    let root = &roots[index];
    let covered = |a: Area| roots[..index].iter().any(|r| r.area.intersect(a).valid());
    Some(refine(&root.children, (x, y), root.area, &covered))
}

/// 采集时已限制树深。沿路径借用每层的遮挡判断，鼠标移动时无需分配候选列表。
fn refine(
    layer: &[Region],
    point: (i32, i32),
    parent: Area,
    covered: &dyn Fn(Area) -> bool,
) -> Area {
    let Some(i) = layer.iter().position(|r| r.area.has(point.0, point.1)) else {
        return parent;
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
        a
    } else {
        parent
    };
    refine(&node.children, point, choice, &obscured)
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

    /// 使用原始鼠标位置判断抖动，只有真正拖动后才把屏幕末列和末行扩展至排除边界。
    pub(crate) fn track(&mut self, (x, y): (i32, i32), limits: Area, release: bool) {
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
                    return;
                }
                Drag {
                    original: Area::default(),
                    start: (start.0, start.1, Mode::New),
                }
            }
            Self::Dragging(d, _) => d,
            _ => return,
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
        s.track((98, 103), SCREEN, false);
        assert_eq!(s.display(), PANEL);
        assert_eq!(s.selected(), None);
        s.track((98, 103), SCREEN, true);
        assert_eq!(s.selected(), Some(PANEL));
    }

    #[test]
    fn crossing_threshold_is_irreversible_and_keeps_original_anchor() {
        let mut s = Selection::Hover(PANEL);
        s.press((300, 200), Mode::New, Some((4, 4)));
        s.track((308, 202), SCREEN, false);
        assert_eq!(s.display(), Area::at(300, 200, 8, 2));
        s.track((302, 201), SCREEN, true);
        assert_eq!(s.selected(), Some(Area::at(300, 200, 2, 1)));
    }

    #[test]
    fn release_alone_can_start_reverse_drag_and_bypass_allows_one_pixel() {
        let mut s = Selection::Hover(PANEL);
        s.press((300, 200), Mode::New, Some((4, 4)));
        s.track((250, 140), SCREEN, true);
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
