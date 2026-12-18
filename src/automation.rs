//! UI Automation 只在截图期间按目标窗口读取几何、类型和可见性。
//! COM 接口留在 MTA 线程，消息只作唤醒，跨线程传递的结果仅为遮罩坐标。
use crate::{selection::Area, window_bounds::Target};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, Thread},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    },
    UI::Accessibility::*,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub(crate) const READY: u32 = WM_APP + 8;
const SETTLE: Duration = Duration::from_millis(60);
const BUDGET: Duration = Duration::from_millis(300);
const DEPTH: usize = 16;
const NODES: i32 = 256;

// 旧提供程序若仍在阻塞，下次截图仍可使用原生候选，不能无限增开线程。
static RUNNING: AtomicBool = AtomicBool::new(false);
struct WorkerGuard;
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Query {
    target: Target,
    desktop: Area,
    point: (i32, i32),
}

/// 每个会话持有独立邮箱。新位置取代旧位置，不积压鼠标移动事件。
#[derive(Default)]
struct Mailbox {
    current: Option<Query>,
    generation: u64,
    result: Option<(Instant, Vec<Area>)>,
    closed: bool,
}

impl Mailbox {
    fn update(&mut self, query: Option<Query>) -> bool {
        if self.current == query {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.current = query;
        self.result = None;
        true
    }

    fn publish(&mut self, id: u64, start: Instant, areas: Vec<Area>) -> bool {
        if self.closed || self.generation != id || start.elapsed() > BUDGET {
            return false;
        }
        self.result = Some((start, areas));
        true
    }
}

/// UI 线程只写最新位置、取回结果和发出取消，不等待目标应用。
#[derive(Default)]
pub(crate) struct Inspector {
    inbox: Arc<Mutex<Mailbox>>,
    worker: Option<Thread>,
}

impl Inspector {
    /// notify 为本次遮罩的借用句柄。窗口销毁后旧消息也无法交付旧会话的结果。
    pub(crate) fn request(
        &mut self,
        notify: usize,
        desktop: Area,
        hit: Option<(Target, (i32, i32))>,
    ) {
        let query = hit.map(|(target, point)| Query {
            target,
            desktop,
            point,
        });
        let Ok(mut inbox) = self.inbox.lock() else {
            return;
        };
        let changed = inbox.update(query);
        drop(inbox);
        if let Some(worker) = &self.worker {
            if changed {
                worker.unpark();
            }
        } else if query.is_some() && !RUNNING.swap(true, Ordering::AcqRel) {
            let guard = WorkerGuard;
            let inbox = self.inbox.clone();
            self.worker = thread::Builder::new()
                .spawn(move || {
                    let _guard = guard;
                    run(inbox, notify)
                })
                .ok()
                .map(|h| h.thread().clone());
        }
    }

    /// 结果自查询开始计时，超时后即使已在消息队列中也丢弃。
    pub(crate) fn take(&self) -> Option<Vec<Area>> {
        let (start, areas) = self.inbox.lock().ok()?.result.take()?;
        (start.elapsed() <= BUDGET).then_some(areas)
    }
}

impl Drop for Inspector {
    fn drop(&mut self) {
        if let Ok(mut m) = self.inbox.lock() {
            m.closed = true;
            m.result = None;
        }
        if let Some(w) = &self.worker {
            w.unpark();
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn run(inbox: Arc<Mutex<Mailbox>>, notify: usize) {
    // 仅本线程调用 COM，先释放 client 和缓存，再配对 CoUninitialize。
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }
    let _apartment = Apartment;
    let Ok(client) = (unsafe { Client::new() }) else {
        return;
    };
    let mut last = 0;
    let mut previous = None;
    loop {
        let (id, query) = {
            let Ok(m) = inbox.lock() else { return };
            if m.closed {
                return;
            }
            (m.generation, m.current)
        };
        let Some(query) = query.filter(|_| id != last) else {
            thread::park();
            continue;
        };
        last = id;
        let current = || inbox.lock().is_ok_and(|m| !m.closed && m.generation == id);
        if !settled(&current) || !query.target.unchanged() {
            continue;
        }
        let start = Instant::now();
        let valid = || start.elapsed() <= BUDGET && current();
        let mut result = unsafe { client.search(query, &valid) };
        // Chromium 首次接入时可能只暴露窗口外壳，短暂停留后再读一次内容树。
        // 两次读取共用预算，避免鼠标每次移动都重复访问同一个应用。
        if previous != Some(query.target)
            && !result.content
            && valid()
            && start.elapsed() < BUDGET / 2
        {
            if settled(&valid) && query.target.unchanged() {
                let retry = unsafe { client.search(query, &valid) };
                if retry.content || retry.areas.len() > result.areas.len() {
                    result = retry;
                }
            }
        }
        if !valid() || !query.target.unchanged() {
            continue;
        }
        previous = Some(query.target);
        if inbox
            .lock()
            .is_ok_and(|mut m| m.publish(id, start, result.areas))
        {
            // 不传指针。投递失败时保留原生预览，由下次请求或会话结束清空结果。
            unsafe {
                PostMessageW(notify as _, READY, 0, 0);
            }
        }
    }
}

/// unpark 也可能发生在进入等待之前，因此每次唤醒都核对当前请求。
fn settled(valid: &impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while valid() && start.elapsed() < SETTLE {
        thread::park_timeout(SETTLE.saturating_sub(start.elapsed()));
    }
    valid()
}

struct Client {
    api: IUIAutomation2,
    view: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
}

#[derive(Default)]
struct Matches {
    areas: Vec<Area>,
    content: bool,
}

impl Client {
    /// 调用线程必须已初始化 COM MTA。
    unsafe fn new() -> windows::core::Result<Self> {
        let api: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        api.SetConnectionTimeout(200)?;
        api.SetTransactionTimeout(200)?;
        let view = api.ControlViewCondition()?;
        let cache = api.CreateCacheRequest()?;
        cache.SetTreeFilter(&view)?;
        for property in [
            UIA_BoundingRectanglePropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            cache.AddProperty(property)?;
        }
        Ok(Self { api, view, cache })
    }

    /// 遮罩位于最上层，不能用 ElementFromPoint。只从冻结前保存的根进入子树。
    unsafe fn search(&self, q: Query, valid: &impl Fn() -> bool) -> Matches {
        let mut result = Matches::default();
        let Ok(root) = self.api.ElementFromHandle(HWND(q.target.handle as _)) else {
            return result;
        };
        let bounds = q.target.bounds.intersect(q.desktop);
        let point = (q.point.0 + q.desktop.l, q.point.1 + q.desktop.t);
        let mut stack = vec![(root, bounds, 0, false)];
        let mut remaining = NODES;
        while let Some((parent, clip, depth, missing)) = stack.pop() {
            if !valid() || remaining == 0 {
                break;
            }
            if depth >= DEPTH {
                continue;
            }
            let Ok(children) =
                parent.FindAllBuildCache(TreeScope_Children, &self.view, &self.cache)
            else {
                continue;
            };
            let count = children.Length().unwrap_or(0).clamp(0, remaining);
            remaining -= count;
            let mut paths = Vec::new();
            for i in 0..count {
                if !valid() {
                    return result;
                }
                let Ok(node) = children.GetElement(i) else {
                    continue;
                };
                let Ok(kind) = node.CachedControlType() else {
                    continue;
                };
                if node.CachedIsOffscreen().is_ok_and(|v| v.as_bool()) {
                    continue;
                }
                let bounds = node
                    .CachedBoundingRectangle()
                    .ok()
                    .filter(|r| r.left < r.right && r.top < r.bottom)
                    .map(|r| Area {
                        l: r.left,
                        t: r.top,
                        r: r.right,
                        b: r.bottom,
                    });
                let Some(a) = bounds else {
                    if !missing && container(kind) && paths.len() < 3 {
                        paths.push((node, clip, depth + 1, true));
                    }
                    continue;
                };
                let visible = clip.intersect(a);
                if !visible.has(point.0, point.1) {
                    continue;
                }
                if container(kind) || kind == UIA_ImageControlTypeId {
                    result.content |=
                        kind == UIA_DocumentControlTypeId || kind == UIA_ImageControlTypeId;
                    let area = visible.shift(-q.desktop.l, -q.desktop.t);
                    if !result.areas.contains(&area) {
                        result.areas.push(area);
                    }
                }
                // 保留透明的结构层级，如网页中的超链接可能包裹图片。
                if kind != UIA_ImageControlTypeId && kind != UIA_TextControlTypeId {
                    paths.push((node, visible, depth + 1, false));
                }
            }
            paths.sort_by_key(|(_, a, _, empty)| (*empty, i64::from(a.w()) * i64::from(a.h())));
            stack.extend(paths.into_iter().take(3).rev());
        }
        result
    }
}

fn container(kind: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_DocumentControlTypeId,
        UIA_GroupControlTypeId,
        UIA_PaneControlTypeId,
        UIA_CustomControlTypeId,
        UIA_ListControlTypeId,
        UIA_ListItemControlTypeId,
        UIA_TableControlTypeId,
        UIA_DataGridControlTypeId,
        UIA_DataItemControlTypeId,
        UIA_TreeControlTypeId,
        UIA_TabControlTypeId,
        UIA_ToolBarControlTypeId,
        UIA_EditControlTypeId,
    ]
    .contains(&kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_exclude_inline_text_and_buttons() {
        assert!(container(UIA_DocumentControlTypeId));
        assert!(container(UIA_TableControlTypeId));
        assert!(container(UIA_GroupControlTypeId));
        assert!(!container(UIA_TextControlTypeId));
        assert!(!container(UIA_ButtonControlTypeId));
    }

    #[test]
    fn mta_creates_real_automation_client_and_cache() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .expect("初始化 COM");
            let _apartment = Apartment;
            let client = Client::new().expect("创建 UIA 客户端");
            assert_eq!(client.api.ConnectionTimeout().unwrap(), 200);
            assert_eq!(client.api.TransactionTimeout().unwrap(), 200);
        }
    }
    #[test]
    fn stale_or_closed_session_cannot_publish() {
        let mut m = Mailbox::default();
        let start = Instant::now();
        m.generation = 2;
        assert!(!m.publish(1, start, vec![]));
        assert!(!m.publish(2, start - BUDGET - Duration::from_millis(1), vec![]));
        assert!(m.publish(2, start, vec![]));
        m.closed = true;
        assert!(!m.publish(2, start, vec![]));
    }
}
