//! 隐藏窗口接收系统消息。设置和截图各有独立窗口，仅在交互期间存在。
use super::*;
use overlay::Overlay;
use settings::Hotkey;
use settings_window::{Action, Editor};
use std::cell::RefCell;
use tray::*;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};

const CLASS: &str = "SnipKit.Main.1";
const CANCEL: u32 = WM_APP + 6;
const DPI_CHANGE: u32 = WM_APP + 7;
thread_local! {
    static APP:RefCell<Option<App>>=const{RefCell::new(None)};
}

/// 生命周期与消息循环一致，所有 HWND 都由当前线程创建和销毁。
struct App {
    /// 常驻隐藏窗口，也负责剪贴板所有权。
    main: HWND,
    /// 通知区域图标，退出时销毁。
    icon: HICON,
    /// 资源管理器重启后广播的消息编号。
    taskbar: u32,
    /// 已配置的组合键，注册失败时仍保留用户偏好。
    key: Hotkey,
    /// 活动注册编号，零表示尚未注册。
    id: i32,
    /// 正在截图的窗口与会话。
    shot: Option<(HWND, Overlay)>,
    /// 设置窗口与未提交的草稿。
    editor: Option<(HWND, Editor)>,
}
impl App {
    fn key_name(&self) -> String {
        if self.id == 0 {
            "未注册".to_owned()
        } else {
            self.key.name()
        }
    }
    unsafe fn notify(&self, action: u32, text: &str) -> bool {
        notify(
            self.main,
            self.icon,
            action,
            &format!("SnipKit · 截图 {}", self.key_name()),
            text,
        )
    }
    unsafe fn close_shot(&mut self, restore: bool) {
        if let Some((w, overlay)) = self.shot.take() {
            if GetCapture() == w {
                ReleaseCapture();
            }
            WTSUnRegisterSessionNotification(w);
            DestroyWindow(w);
            if restore && !overlay.previous.is_null() {
                SetForegroundWindow(overlay.previous);
            }
        }
    }
    unsafe fn start(&mut self) {
        if self.shot.is_some() || self.editor.as_ref().is_some_and(|(_, e)| e.recording) {
            return;
        }
        let Some(mut session) = Overlay::start() else {
            self.notify(NIM_MODIFY, "无法采集桌面，请重试。");
            return;
        };
        let r = session.bounds;
        let w = window(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            "SnipKit 截图",
            r.l,
            r.t,
            r.w(),
            r.h(),
        );
        if w.is_null() {
            self.notify(NIM_MODIFY, "无法显示截图窗口");
            return;
        }
        // 只在截图会话期间接收当前登录会话的锁屏通知。
        WTSRegisterSessionNotification(w, NOTIFY_FOR_THIS_SESSION);
        session.sync_ime(w);
        self.shot = Some((w, session));
        ShowWindow(w, SW_SHOW);
        SetForegroundWindow(w);
        SetFocus(w);
        SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
        InvalidateRect(w, null(), 0);
    }
    unsafe fn edit(&mut self) {
        if self.shot.is_some() {
            return;
        }
        if let Some((hw, _)) = &self.editor {
            SetForegroundWindow(*hw);
            return;
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(m, &mut info);
        let r = info.rcWork;
        let (mut dx, mut dy) = (96, 96);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let (w, h) = (ui::scale(dx as i32, 404), ui::scale(dx as i32, 366));
        let hwnd = window(
            WS_EX_TOOLWINDOW,
            "SnipKit 设置",
            (r.left + r.right - w) / 2,
            (r.top + r.bottom - h) / 2,
            w,
            h,
        );
        if hwnd.is_null() {
            self.notify(NIM_MODIFY, "无法创建设置窗口");
            return;
        }
        let startup = settings::startup();
        let mut editor = Editor::new(self.key, matches!(startup, Ok(Some(_))), dx as i32);
        editor.error = if self.id == 0 {
            Some("快捷键注册失败，请尝试其他组合")
        } else if Self::path_changed() {
            Some("程序路径已变更，点击保存可更新启动项")
        } else {
            startup.err()
        };
        self.editor = Some((hwnd, editor));
        round(hwnd, dx as i32);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null(), 0);
    }
    unsafe fn path_changed() -> bool {
        matches!((settings::startup(),settings::command()),(Ok(Some(old)),Ok(actual)) if old!=actual)
    }
    unsafe fn save(&mut self, key: Hotkey, enabled: bool) -> Result<(), &'static str> {
        let old = settings::startup()?;
        let cmd = if enabled {
            Some(settings::command()?)
        } else {
            None
        };
        let change = self.id == 0 || key != self.key;
        let next = if self.id == 1 { 2 } else { 1 };
        if change && !key.register(self.main, next) {
            return Err("快捷键已被占用，请选择其他组合");
        }
        // 旧快捷键保留到写入完成，失败时只需撤销新注册。
        let result = if old != cmd && !settings::write_startup(cmd.as_deref()) {
            Err("无法更新登录启动项")
        } else if change && !key.write() {
            if old != cmd && !settings::write_startup(old.as_deref()) {
                Err("保存失败，请检查系统启动项")
            } else {
                Err("快捷键保存失败，请重试")
            }
        } else {
            Ok(())
        };
        if change {
            if result.is_err() {
                UnregisterHotKey(self.main, next);
            } else {
                if self.id != 0 {
                    UnregisterHotKey(self.main, self.id);
                }
                self.key = key;
                self.id = next;
                self.notify(NIM_MODIFY, "");
            }
        }
        result
    }
    unsafe fn settings_event(&mut self, hw: HWND, msg: u32, k: usize, l: isize) -> LRESULT {
        let (_, e) = self.editor.as_mut().unwrap();
        match msg {
            WM_PAINT => {
                let changed = self.id == 0
                    || Self::path_changed()
                    || e.hotkey != self.key
                    || matches!(settings::startup(), Ok(Some(_))) != e.enabled;
                e.paint(hw, changed);
            }
            DPI_CHANGE => {
                e.dpi = GetDpiForWindow(hw) as i32;
                round(hw, e.dpi);
                InvalidateRect(hw, null(), 0);
            }
            WM_CLOSE | WM_KEYDOWN | WM_SYSKEYDOWN | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                match e.input(msg, k, l) {
                    Action::Drag => {
                        PostMessageW(
                            hw,
                            WM_NCLBUTTONDOWN,
                            HTCAPTION as usize,
                            GetMessagePos() as isize,
                        );
                        return 0;
                    }
                    Action::Close => {
                        self.editor = None;
                        DestroyWindow(hw);
                        return 0;
                    }
                    Action::Save => {
                        let (key, enabled) = (e.hotkey, e.enabled);
                        match self.save(key, enabled) {
                            Ok(()) => {
                                self.editor = None;
                                DestroyWindow(hw);
                                return 0;
                            }
                            Err(msg) => {
                                if let Some((_, edit)) = self.editor.as_mut() {
                                    edit.error = Some(msg)
                                }
                            }
                        }
                    }
                    Action::None => {}
                }
                InvalidateRect(hw, null(), 0);
            }
            _ => return DefWindowProcW(hw, msg, k, l),
        }
        0
    }
    unsafe fn event(&mut self, hw: HWND, msg: u32, k: usize, l: isize) -> LRESULT {
        if let Some((w, session)) = self.shot.as_mut() {
            if *w == hw {
                match msg {
                    WM_PAINT
                    | WM_LBUTTONDOWN
                    | WM_LBUTTONUP
                    | WM_LBUTTONDBLCLK
                    | WM_RBUTTONDOWN
                    | WM_MOUSEMOVE
                    | WM_KEYDOWN
                    | WM_SYSKEYDOWN
                    | WM_CLOSE
                    | WM_CAPTURECHANGED
                    | WM_CHAR
                    | WM_TIMER
                    | WM_IME_STARTCOMPOSITION
                    | WM_IME_ENDCOMPOSITION
                    | WM_MOUSEWHEEL
                    | automation::READY => {
                        if session.event(hw, msg, k, l) {
                            self.close_shot(true)
                        } else if matches!(msg, WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION) {
                            return DefWindowProcW(hw, msg, k, l);
                        }
                    }
                    WM_SETCURSOR => return 1,
                    CANCEL => self.close_shot(false),
                    _ => return DefWindowProcW(hw, msg, k, l),
                }
                return 0;
            }
        }
        if self.editor.as_ref().is_some_and(|(w, _)| *w == hw) {
            return self.settings_event(hw, msg, k, l);
        }
        if hw != self.main {
            return DefWindowProcW(hw, msg, k, l);
        }
        match msg {
            WM_HOTKEY if self.id != 0 && k == self.id as usize => {
                if let Some((hw, e)) = self.editor.as_mut().filter(|(_, e)| e.recording) {
                    e.hotkey = self.key;
                    e.error = None;
                    e.recording = false;
                    InvalidateRect(*hw, null(), 0);
                } else {
                    self.start()
                }
            }
            SHOT => self.start(),
            EDIT => self.edit(),
            TOGGLE => {
                if let Ok(value) = settings::startup() {
                    let cmd = if value.is_none() {
                        match settings::command() {
                            Ok(v) => Some(v),
                            Err(error) => {
                                self.notify(NIM_MODIFY, error);
                                return 0;
                            }
                        }
                    } else {
                        None
                    };
                    if !settings::write_startup(cmd.as_deref()) {
                        self.notify(NIM_MODIFY, "无法修改自启动选项");
                    }
                }
            }
            TRAY => match l as u32 {
                WM_LBUTTONUP => {
                    PostMessageW(hw, SHOT, 0, 0);
                }
                WM_RBUTTONUP => menu(hw, &self.key_name(), self.editor.is_some()),
                _ => {}
            },
            EXIT | WM_CLOSE | WM_ENDSESSION if msg != WM_ENDSESSION || k != 0 => PostQuitMessage(0),
            _ if msg == self.taskbar && msg != 0 => {
                self.notify(NIM_ADD, "");
            }
            _ => return DefWindowProcW(hw, msg, k, l),
        }
        0
    }
}

unsafe fn round(hw: HWND, dpi: i32) {
    let s = |n| ui::scale(dpi, n);
    let region = CreateRoundRectRgn(0, 0, s(404) + 1, s(366) + 1, s(24), s(24));
    if SetWindowRgn(hw, region, 1) == 0 {
        DeleteObject(region);
    }
}

unsafe fn window(ex: u32, title: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
    CreateWindowExW(
        ex,
        wide(CLASS).as_ptr(),
        wide(title).as_ptr(),
        WS_POPUP,
        x,
        y,
        w,
        h,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    )
}

unsafe extern "system" fn procedure(hw: HWND, msg: u32, k: usize, l: isize) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return 1,
        // 输入法可临时取得焦点。只有切出应用、锁屏或显示布局失效才结束截图。
        WM_ACTIVATEAPP if k == 0 => {
            PostMessageW(hw, CANCEL, 0, 0);
        }
        WM_WTSSESSION_CHANGE if k as u32 == WTS_SESSION_LOCK => {
            PostMessageW(hw, CANCEL, 0, 0);
        }
        WM_DISPLAYCHANGE => {
            PostMessageW(hw, CANCEL, 0, 0);
        }
        WM_DPICHANGED => {
            let r = *(l as *const RECT);
            PostMessageW(hw, CANCEL, 0, 0);
            SetWindowPos(
                hw,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            PostMessageW(hw, DPI_CHANGE, 0, 0);
            return 0;
        }
        WM_SYSKEYDOWN if k == VK_F4 as usize => {
            PostMessageW(hw, WM_CLOSE, 0, 0);
            return 0;
        }
        _ => {}
    }
    // Win32 创建和销毁窗口时会同步重入，嵌套消息不重复借用应用状态。
    // 默认输入法处理可能同步发送 WM_CHAR，必须在释放 App 借用之后调用。
    if matches!(
        msg,
        WM_IME_COMPOSITION | WM_IME_CHAR | WM_IME_SETCONTEXT | WM_IME_NOTIFY
    ) {
        return DefWindowProcW(hw, msg, k, l);
    }
    APP.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(app) = slot.as_mut() {
                return app.event(hw, msg, k, l);
            }
        }
        DefWindowProcW(hw, msg, k, l)
    })
}

/// 在当前登录会话内保留单个常驻进程，第二次启动唤起设置。
pub(crate) unsafe fn run() {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let mutex = CreateMutexW(null(), 0, wide(r"Local\SnipKit.Instance.1").as_ptr());
    if mutex.is_null() {
        return;
    }
    if GetLastError() == ERROR_ALREADY_EXISTS {
        let first = FindWindowW(wide(CLASS).as_ptr(), wide("SnipKit").as_ptr());
        if !first.is_null() {
            PostMessageW(first, EDIT, 0, 0);
        }
        CloseHandle(mutex);
        return;
    }
    let icon = ui::icon();
    let class = wide(CLASS);
    let wc = WNDCLASSW {
        style: CS_DBLCLKS,
        hInstance: GetModuleHandleW(null()),
        hIcon: icon,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpfnWndProc: Some(procedure),
        lpszClassName: class.as_ptr(),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return;
    }
    let main = window(WS_EX_TOOLWINDOW, "SnipKit", 0, 0, 0, 0);
    if main.is_null() {
        return;
    }
    let key = Hotkey::read();
    let id = if key.register(main, 1) { 1 } else { 0 };
    let app = App {
        main,
        icon,
        key,
        id,
        shot: None,
        editor: None,
        taskbar: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
    };
    let first = settings::number("Welcome") == 0;
    let silent = std::env::args_os().any(|s| s == "--startup");
    let tip = if id == 0 {
        "快捷键不可用，请在设置中修改".to_owned()
    } else if !silent && App::path_changed() {
        "程序路径已变更，请打开设置并保存以更新启动项。".to_owned()
    } else if first && !silent {
        format!("按 {} 截图，右键托盘图标可修改快捷键。", key.name())
    } else {
        String::new()
    };
    if app.notify(NIM_ADD, &tip) && first && !silent {
        settings::save_number("Welcome", 1);
    }
    APP.with(|s| s.replace(Some(app)));
    if id == 0 && !silent {
        PostMessageW(main, EDIT, 0, 0);
    }
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if let Some(mut app) = APP.with(|s| s.take()) {
        app.close_shot(false);
        if let Some((w, _)) = app.editor {
            DestroyWindow(w);
        }
        if app.id != 0 {
            UnregisterHotKey(main, app.id);
        }
        app.notify(NIM_DELETE, "");
    }
    DestroyWindow(main);
    DestroyIcon(icon);
    CloseHandle(mutex);
}
