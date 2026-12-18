//! 在遮罩显示前按 Z 序采集一次原生窗口几何信息。所有 HWND 均为临时借用。
use super::*;
use crate::{selection::Area, snap::Region};
use std::{
    collections::HashSet,
    mem::size_of,
    time::{Duration, Instant},
};
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};

// 限制其他进程动态创建或重排窗口时的遍历成本，优先保证整窗候选。
const MAX_ROOTS: usize = 1024;
const MAX_CHILDREN: usize = 2048;
const MAX_DEPTH: usize = 12;
const BUDGET: Duration = Duration::from_millis(12);

/// 先在屏幕坐标内裁剪，再平移。外部窗口边界可能超出 i32 可表示的宽高。
fn local(rect: RECT, desktop: Area, clip: Area) -> Option<Area> {
    let a = Area {
        l: rect.left.max(desktop.l).checked_sub(desktop.l)?,
        t: rect.top.max(desktop.t).checked_sub(desktop.t)?,
        r: rect.right.min(desktop.r).checked_sub(desktop.l)?,
        b: rect.bottom.min(desktop.b).checked_sub(desktop.t)?,
    }
    .intersect(clip);
    (a.l < a.r && a.t < a.b).then_some(a)
}

unsafe fn visible_info(hw: HWND) -> Option<WINDOWINFO> {
    let mut info = WINDOWINFO {
        cbSize: size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    let passthrough = WS_EX_LAYERED | WS_EX_TRANSPARENT;
    if GetWindowInfo(hw, &mut info) == 0
        || info.dwStyle & (WS_VISIBLE | WS_MINIMIZE) != WS_VISIBLE
        || info.dwExStyle & passthrough == passthrough
    {
        return None;
    }
    Some(info)
}

/// 仅用于顶层窗口。排除其他虚拟桌面、桌面壁纸和本进程，保留真正可见的弹窗。
unsafe fn frame(hw: HWND, fallback: RECT) -> Option<(RECT, u32)> {
    let mut pid = 0;
    if GetWindowThreadProcessId(hw, &mut pid) == 0 || pid == GetCurrentProcessId() {
        return None;
    }
    let mut name = [0u16; 32];
    let n = GetClassNameW(hw, name.as_mut_ptr(), name.len() as i32) as usize;
    let class = &name[..n];
    if class.iter().copied().eq("WorkerW".encode_utf16())
        || class.iter().copied().eq("Progman".encode_utf16())
    {
        return None;
    }
    // DWM 返回物理边界，可排除 GetWindowInfo 中不可见的缩放边框。
    let mut cloaked = 0u32;
    if DwmGetWindowAttribute(
        hw,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    ) >= 0
        && cloaked != 0
    {
        return None;
    }
    let mut rect = RECT::default();
    if DwmGetWindowAttribute(
        hw,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    ) >= 0
        && rect.left < rect.right
        && rect.top < rect.bottom
    {
        Some((rect, pid))
    } else {
        Some((fallback, pid))
    }
}

/// 记录已访问窗口，防止采集期间外部窗口重排形成循环。
struct Scan {
    desktop: Area,
    started: Instant,
    seen: HashSet<HWND>,
}

impl Scan {
    fn visit(&mut self, hw: HWND, limit: usize) -> bool {
        !hw.is_null()
            && self.seen.len() < limit
            && self.started.elapsed() < BUDGET
            && self.seen.insert(hw)
    }

    unsafe fn children(
        &mut self,
        parent: HWND,
        clip: Area,
        depth: usize,
        limit: usize,
    ) -> Vec<Region> {
        let mut nodes = Vec::new();
        if depth >= MAX_DEPTH || self.seen.len() >= limit || self.started.elapsed() >= BUDGET {
            return nodes;
        }
        let mut hw = GetTopWindow(parent);
        while self.visit(hw, limit) {
            if GetAncestor(hw, GA_PARENT) != parent {
                break;
            }
            if let Some(info) = visible_info(hw) {
                if let Some(area) = local(info.rcWindow, self.desktop, clip) {
                    let children = local(info.rcClient, self.desktop, area)
                        .map(|client| self.children(hw, client, depth + 1, limit))
                        .unwrap_or_default();
                    nodes.push(Region { area, children });
                }
            }
            hw = GetWindow(hw, GW_HWNDNEXT);
        }
        nodes
    }
}

/// 借用的窗口标识只用于重新核对目标。完整外框包含屏幕外的部分。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub handle: usize,
    pid: u32,
    pub bounds: Area,
}

impl Target {
    fn new(hw: HWND, pid: u32, rect: RECT) -> Self {
        Self {
            handle: hw as usize,
            pid,
            bounds: Area {
                l: rect.left,
                t: rect.top,
                r: rect.right,
                b: rect.bottom,
            },
        }
    }

    /// UIA 读取的是实时窗口。拒绝关联进程改变或已经移动、隐藏的窗口。
    pub(crate) fn unchanged(self) -> bool {
        unsafe {
            let hw = self.handle as HWND;
            visible_info(hw)
                .and_then(|info| frame(hw, info.rcWindow))
                .is_some_and(|(rect, pid)| Self::new(hw, pid, rect) == self)
        }
    }
}

/// 同一轮枚举中的根区域与对应的查询目标，内部几何模块不接触 HWND。
#[derive(Default)]
pub(crate) struct Snapshot {
    pub roots: Vec<Region>,
    pub targets: Vec<Target>,
}

/// 在具备 Per-Monitor DPI 感知的 UI 线程调用，desktop 为虚拟桌面物理范围。
/// 即使遍历提前结束，已采集的前方窗口仍可使用，其他位置可自由框选。
pub(crate) unsafe fn snapshot(desktop: Area) -> Snapshot {
    let mut scan = Scan {
        desktop,
        started: Instant::now(),
        seen: HashSet::new(),
    };
    let limits = Area::at(0, 0, desktop.w(), desktop.h());
    let shell = GetShellWindow();
    let mut roots = Vec::new();
    let mut targets = Vec::new();
    let mut clients = Vec::new();
    let mut hw = GetTopWindow(null_mut());
    while scan.visit(hw, MAX_ROOTS) {
        if hw != shell {
            if let Some(info) = visible_info(hw) {
                if let Some((area, target)) = frame(hw, info.rcWindow).and_then(|(r, pid)| {
                    local(r, desktop, limits).map(|a| (a, Target::new(hw, pid, r)))
                }) {
                    targets.push(target);
                    if let Some(client) = local(info.rcClient, desktop, area) {
                        clients.push((roots.len(), hw, client));
                    }
                    roots.push(Region {
                        area,
                        children: Vec::new(),
                    });
                }
            }
        }
        hw = GetWindow(hw, GW_HWNDNEXT);
    }
    let limit = scan.seen.len() + MAX_CHILDREN;
    for (index, hw, client) in clients {
        roots[index].children = scan.children(hw, client, 0, limit);
    }
    Snapshot { roots, targets }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_children_respect_parent_client_and_visibility() {
        unsafe {
            // 父窗口始终隐藏，验证实际 HWND 层级时不抢焦点、不读取用户桌面内容。
            let window = |parent, style, a: Area| {
                CreateWindowExW(
                    0,
                    wide("STATIC").as_ptr(),
                    null(),
                    style,
                    a.l,
                    a.t,
                    a.w(),
                    a.h(),
                    parent,
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            let bounds = Area::at(0, 0, 800, 600);
            let root = window(null_mut(), WS_POPUP, bounds);
            assert!(!root.is_null());
            let panel = window(root, WS_CHILD | WS_VISIBLE, Area::at(50, 50, 400, 300));
            let inner = window(panel, WS_CHILD | WS_VISIBLE, Area::at(200, 120, 300, 250));
            let hidden = window(root, WS_CHILD, bounds);
            let mut scan = Scan {
                desktop: bounds,
                started: Instant::now(),
                seen: HashSet::new(),
            };
            let nodes = scan.children(root, bounds, 0, MAX_CHILDREN);
            DestroyWindow(root);
            assert!(!panel.is_null() && !inner.is_null() && !hidden.is_null());
            assert_eq!(nodes.len(), 1);
            assert_eq!(nodes[0].area, Area::at(50, 50, 400, 300));
            assert_eq!(nodes[0].children.len(), 1);
            assert_eq!(nodes[0].children[0].area, Area::at(250, 170, 200, 180));
        }
    }

    #[test]
    fn clip_before_translation_handles_negative_screens_and_extreme_edges() {
        let desktop = Area::at(-2560, -180, 4480, 1440);
        let rect = RECT {
            left: -320,
            top: 120,
            right: 480,
            bottom: 520,
        };
        assert_eq!(
            local(rect, desktop, Area::at(0, 0, 4480, 1440)),
            Some(Area::at(2240, 300, 800, 400))
        );
        let parent = Area::at(100, 90, 220, 180);
        let huge = RECT {
            left: i32::MIN,
            top: i32::MIN,
            right: i32::MAX,
            bottom: i32::MAX,
        };
        assert_eq!(local(huge, desktop, parent), Some(parent));
        assert_eq!(local(rect, desktop, parent), None);
        assert_eq!(local(RECT { top: 600, ..rect }, desktop, parent), None);
    }
}
